//! Completed-Task maintenance. Immutable intent precedes every child; only a
//! fully bound, durable completion permits work cleanup. Task V1 is untouched.
use super::*;
use crate::maintenance_budget::MaintenanceBudget;
use crate::{FileTaskStore, TaskSnapshotV1};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::sync::atomic::{AtomicU64, Ordering};
#[path = "lane_sweep_children.rs"]
mod children;
const INTENT: &str = "lane-sweep-attempt.json";
pub(crate) const SWEEP_SIDECAR: &str = "lane-sweep.json";
const SCHEMA: &str = "kagiroi.task.lane_maintenance.v1";
/// The records of a payload retirement (#195, master 8537ca0d9), on this
/// file's attempt contract since #160 E11a review 11 (DESIGN.md §21).
const PAYLOAD_SCHEMA: &str = "kagiroi.task.lane_payload_maintenance.v1";
fn kind_schema(kind: c::LaneRetirementKind) -> &'static str {
    match kind {
        c::LaneRetirementKind::WholeLane => SCHEMA,
        c::LaneRetirementKind::RetainEvidence => PAYLOAD_SCHEMA,
    }
}
/// The kind an intent or a completion is bound to (§21.2-1): its schema,
/// and its `kind` when it names one (records before the payload kind name
/// none: the schema alone). A record whose two disagree is never taken for
/// either.
fn record_kind(record: &Value) -> Result<c::LaneRetirementKind, TaskError> {
    let by_schema = match record["schema"].as_str() {
        Some(SCHEMA) => c::LaneRetirementKind::WholeLane,
        Some(PAYLOAD_SCHEMA) => c::LaneRetirementKind::RetainEvidence,
        _ => return Err(rejected("maintenance_kind_unknown")),
    };
    match record.get("kind") {
        None | Some(Value::Null) => Ok(by_schema),
        Some(kind) if kind == by_schema.as_str() => Ok(by_schema),
        Some(_) => Err(rejected("maintenance_kind_mismatch:record")),
    }
}
/// The terminal status of a retirement of `kind`.
fn retired_status(kind: c::LaneRetirementKind) -> &'static str {
    match kind {
        c::LaneRetirementKind::WholeLane => "retired",
        c::LaneRetirementKind::RetainEvidence => "payload_retired",
    }
}
/// Either kind's terminal status.
fn is_retired(done: &Value) -> bool {
    matches!(done["status"].as_str(), Some("retired" | "payload_retired"))
}
/// What a retirement of `kind` leaves of the lane: none of it, or the same
/// directory (its evidence skeleton and root inode, the payload gone).
fn validate_retired_lane(
    lane: &Path,
    expected: &Value,
    kind: c::LaneRetirementKind,
) -> Result<(), TaskError> {
    match kind {
        c::LaneRetirementKind::WholeLane if !present(lane)? => Ok(()),
        c::LaneRetirementKind::RetainEvidence if present(lane)? && identity(lane)? == *expected => {
            Ok(())
        }
        _ => Err(rejected("maintenance_retired_lane_state_mismatch")),
    }
}
/// A lane identity as a closing line records it (§25.1, §26.3): the lane's
/// device and inode, nothing else. Its writer and its reader check it alike.
fn lane_identity_shape(identity: &Value) -> bool {
    identity["dev"].is_u64()
        && identity["ino"].is_u64()
        && identity.as_object().is_some_and(|id| id.len() == 2)
}
/// The completion a lane gone after a closing line is recorded from
/// (§26.2): the whole-lane chain that line began has no attempt yet.
fn superseded_previous() -> Value {
    json!({"schema":kind_schema(c::LaneRetirementKind::WholeLane),
        "kind":c::LaneRetirementKind::WholeLane.as_str(),"status":"kept",
        "no_progress_streak":0,"stalled_attempts":0})
}
static NEXT: AtomicU64 = AtomicU64::new(1);

// One finite custody allowance per attempt, prepaid from the ordinary pass.
// This retains the old reserve's caps, not a promise that every possible Task's
// originals and their repeated verification fit. Exhaustion or deadline expiry
// must preserve the work originals; neither permits a new allowance or cleanup.
const ATTEMPT_EVIDENCE_BYTES: u64 = 128 << 20;
const ATTEMPT_EVIDENCE_ENTRIES: u64 = 8192;

// Atomic no-replace publication with data and directory durability. A failed
// publication never authorizes a child or removal of its original evidence.
fn durable_new(path: &Path, bytes: &[u8], budget: &MaintenanceBudget) -> Result<(), TaskError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    hit(name, false)?;
    budget.entries(1)?;
    budget.hash_bytes(bytes.len() as u64)?;
    fault(path)?;
    // #160 E11a review 4 (M1): saving again what a stopped pass already
    // saved succeeds when the bytes are the same; other bytes conflict.
    if present(path)? {
        return same_record(path, name, bytes, budget);
    }
    let temp = path.with_extension(format!(
        "pending-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&temp)?;
    // #160 E11a review 5 (L3): a save that fails leaves no temporary file.
    if let Err(error) = f.write_all(bytes).and_then(|()| sync(&f)) {
        let _ = fs::remove_file(&temp);
        return Err(error.into());
    }
    hit(&format!("temp:{name}"), false)?;
    if let Err(error) = fs::hard_link(&temp, path) {
        let _ = fs::remove_file(&temp);
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            return same_record(path, name, bytes, budget);
        }
        return Err(error.into());
    }
    sync(&fs::File::open(
        path.parent()
            .ok_or_else(|| rejected("maintenance_parent_missing"))?,
    )?)?;
    hit(&format!("link:{name}"), false)?;
    fs::remove_file(temp)?;
    hit(name, true)?;
    Ok(())
}
use crate::durable::sync;
fn same_record(
    path: &Path,
    name: &str,
    bytes: &[u8],
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    if budget.read(path, MAX_RECORD_BYTES.max(bytes.len() as u64))? != bytes {
        return Err(rejected("maintenance_record_conflict"));
    }
    hit(name, true)
}
fn publish(path: &Path, value: &Value, budget: &MaintenanceBudget) -> Result<(), TaskError> {
    durable_new(
        path,
        &serde_json::to_vec(value).map_err(|e| rejected(e.to_string()))?,
        budget,
    )
}
#[cfg(not(test))]
fn fault(_path: &Path) -> Result<(), TaskError> {
    Ok(())
}
/// A point of an attempt where a test stops it (#160 E11a review 4): none
/// outside tests.
#[cfg(not(test))]
fn hit(_point: &str, _after: bool) -> Result<(), TaskError> {
    Ok(())
}
#[cfg(test)]
use inject::hit;
// #160 E11a §24.2: where a test stops the closeout's supersession of a payload
// chain (after the orphan's records are taken in, and after the closing
// line); a point of its own, so that the fault matrix's points are as they
// were. None outside tests.
#[cfg(test)]
thread_local! { pub(crate) static SUPERSEDE_STOP: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
fn supersede_stop(at: &str) -> Result<(), TaskError> {
    if SUPERSEDE_STOP.with(|stop| *stop.borrow() == Some(at)) {
        SUPERSEDE_STOP.with(|stop| *stop.borrow_mut() = None);
        return Err(rejected(format!("injected_supersede_stop:{at}")));
    }
    Ok(())
}
#[cfg(not(test))]
fn supersede_stop(_at: &str) -> Result<(), TaskError> {
    Ok(())
}
/// Fault injection for the exhaustive test of #160 E11a review 4: at a point
/// of an attempt (a durable write, before or after it; the start of a child;
/// the child running; the child ended) the next queued fault stops the pass
/// (`Stop`), expires its deadline (`Deadline`), ends the runtime (`Crash`, a
/// panic the test catches), or fails that step with an I/O error or a spawn
/// failure. Test builds only; the production path has no such point.
#[cfg(test)]
pub(crate) mod inject {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    // Some modes are injected only by the fault matrix (`fault-matrix`).
    #[cfg_attr(not(feature = "fault-matrix"), allow(dead_code))]
    pub(crate) enum Mode {
        Stop,
        Deadline,
        Crash,
        Eexist,
        Enospc,
        SpawnFailure,
        /// The runtime's process is killed (`SIGKILL`): only in a separate
        /// test process. Its supervisor sees it go and ends the child.
        Kill,
        /// The runtime and the child's supervisor are killed: the child is
        /// left an orphan, still running, and no supervisor record is made.
        KillAll,
    }
    #[derive(Clone, Debug, PartialEq, Eq)]
    // Queued only by the fault matrix.
    #[cfg_attr(not(feature = "fault-matrix"), allow(dead_code))]
    pub(crate) struct Fault {
        pub(crate) point: String,
        pub(crate) after: bool,
        pub(crate) mode: Mode,
        /// How many times in a row the point fails (a fault that persists
        /// over passes); 1 for once.
        pub(crate) times: u32,
    }
    thread_local! {
        pub(crate) static QUEUE: RefCell<VecDeque<Fault>> = const { RefCell::new(VecDeque::new()) };
        pub(crate) static SEEN: RefCell<Vec<(String, bool)>> = const { RefCell::new(Vec::new()) };
        pub(crate) static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
        /// Where the fixture child marks that it is running (`<phase>-held`).
        pub(crate) static CHILD_HELD: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
        /// The check of a child's end made to answer that none of it is
        /// left, whatever is running (to see that the tests catch it).
        pub(crate) static FORCE_GONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Each fault fired, in order (#160 E11a §28.2): its point, before
        /// or after, mode, and the times it had left.
        pub(crate) static FIRED: RefCell<Vec<Fault>> = const { RefCell::new(Vec::new()) };
        /// In a separate test process, the file each firing is appended to
        /// before it acts (a kill leaves the record behind).
        pub(crate) static FIRE_LOG: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
        /// §30.1: a crash waits, before it ends the runtime, until this path
        /// is gone (the child removed the lane), so that the order "the
        /// child removed the lane, then the runtime crashed" is fixed.
        pub(crate) static CRASH_AFTER_GONE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }
    /// The variable a separate test process of the fault matrix runs with;
    /// a kill fires only there (§28.2).
    pub(crate) const CHILD_PASS: &str = "KAGIROI_SWEEP_CHILD_PASS";
    /// A record's name without its attempt: `lane-sweep-<ms>-<pid>-<n>-plan-intent.json`
    /// is `plan-intent.json`; other names stay as they are.
    pub(crate) fn point(name: &str) -> String {
        if let Some((kind, rest)) = name.split_once(':') {
            return format!("{kind}:{}", point(rest));
        }
        if let Some(rest) = name.strip_prefix("lane-sweep-") {
            let parts: Vec<&str> = rest.splitn(4, '-').collect();
            if parts.len() == 4
                && parts[..3]
                    .iter()
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
            {
                return parts[3].to_owned();
            }
        }
        name.to_owned()
    }
    pub(crate) fn hit(name: &str, after: bool) -> Result<(), TaskError> {
        let point = self::point(name);
        SEEN.with(|seen| {
            let mut seen = seen.borrow_mut();
            if !seen.iter().any(|(p, a)| *p == point && *a == after) {
                seen.push((point.clone(), after));
            }
        });
        let fault = QUEUE.with(|queue| {
            let mut queue = queue.borrow_mut();
            let front = queue.front_mut()?;
            if front.point != point || front.after != after {
                return None;
            }
            if front.times > 1 {
                front.times -= 1;
                return Some(front.clone());
            }
            queue.pop_front()
        });
        let Some(fault) = fault else {
            return Ok(());
        };
        // §28.2: the firing is recorded before the fault acts.
        FIRED.with(|fired| fired.borrow_mut().push(fault.clone()));
        if let Some(path) = FIRE_LOG.with(|log| log.borrow().clone()) {
            use std::io::Write;
            let line = json!({"point":point,"after":after,"mode":format!("{:?}", fault.mode),
                "times":fault.times});
            let mut file = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
                .expect("fault fire log");
            file.write_all(format!("{line}\n").as_bytes())
                .expect("fault fire log");
            file.sync_all().expect("fault fire log");
        }
        if matches!(fault.mode, Mode::Kill | Mode::KillAll)
            && std::env::var_os(CHILD_PASS).is_none()
        {
            panic!("a kill fault fired outside a separate test process: {point}:{after}");
        }
        match fault.mode {
            Mode::Stop => {
                STOP.with(|stop| {
                    if let Some(stop) = stop.borrow().as_ref() {
                        stop.store(true, Ordering::SeqCst);
                    }
                });
                Ok(())
            }
            Mode::Deadline => {
                crate::maintenance_budget::EXPIRED.with(|expired| expired.set(true));
                Ok(())
            }
            Mode::Crash => {
                if let Some(path) = CRASH_AFTER_GONE.with(|gone| gone.borrow_mut().take()) {
                    let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
                    while fs::symlink_metadata(&path).is_ok() && std::time::Instant::now() < until {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                panic!("injected_runtime_crash:{point}:{after}")
            }
            Mode::Eexist => Err(std::io::Error::from_raw_os_error(libc::EEXIST).into()),
            Mode::Enospc => Err(std::io::Error::from_raw_os_error(libc::ENOSPC).into()),
            Mode::SpawnFailure => Err(rejected("command_spawn_failed:injected")),
            Mode::Kill | Mode::KillAll => {
                if fault.mode == Mode::KillAll {
                    // The fixture child wrote its own pid and its
                    // supervisor's (`<phase>-pids`).
                    let phase = point.rsplit(':').next().unwrap_or_default();
                    let pids = CHILD_HELD.with(|held| {
                        held.borrow().as_ref().and_then(|dir| {
                            fs::read_to_string(dir.join(format!("{phase}-pids"))).ok()
                        })
                    });
                    if let Some(supervisor) = pids
                        .as_deref()
                        .and_then(|pids| pids.split_whitespace().nth(1))
                        .and_then(|pid| pid.parse::<i32>().ok())
                    {
                        unsafe { libc::kill(supervisor, libc::SIGKILL) };
                    }
                }
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
        }
    }
}
#[cfg(test)]
thread_local! { static FAIL_NAME: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
fn fault(path: &Path) -> Result<(), TaskError> {
    if FAIL_NAME.with(|x| {
        x.borrow()
            .as_ref()
            .is_some_and(|n| path.file_name().unwrap().to_string_lossy().ends_with(n))
    }) {
        Err(rejected("injected_maintenance_save_failure"))
    } else {
        Ok(())
    }
}
fn read_bounded(path: &Path, budget: &MaintenanceBudget) -> Result<Value, TaskError> {
    serde_json::from_slice(&budget.read(path, MAX_RECORD_BYTES)?)
        .map_err(|e| rejected(e.to_string()))
}
fn save_file(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    budget: &MaintenanceBudget,
) -> Result<ArtifactRefV1, TaskError> {
    durable_new(&dir.join(name), bytes, budget)?;
    Ok(ArtifactRefV1 {
        name: name.into(),
        sha256: budget.digest(bytes)?,
        bytes: bytes.len() as u64,
    })
}
fn verified(dir: &Path, item: &Value, budget: &MaintenanceBudget) -> Result<Vec<u8>, TaskError> {
    let item: ArtifactRefV1 =
        serde_json::from_value(item.clone()).map_err(|_| rejected("maintenance_ref_invalid"))?;
    budget.verify_ref(dir, &item)
}
fn identity(path: &Path) -> Result<Value, TaskError> {
    let m = fs::symlink_metadata(path)?;
    if !m.is_dir() {
        return Err(rejected("maintenance_lane_not_directory"));
    }
    Ok(json!({"dev":m.dev(), "ino":m.ino()}))
}
/// Where a lane's maintenance keeps its records and reads its record again
/// (#452): a Task's own directory and record (every Task's lane but a
/// resident verification's), or a resident verification's lane home and the
/// record its run froze there ([`super::resident_lane`]).
#[derive(Clone, Copy)]
pub(crate) enum Home<'a> {
    Task(&'a FileTaskStore),
    Resident(&'a super::resident_lane::ResidentLane),
}
impl Home<'_> {
    fn dir(&self, task: &TaskSnapshotV1) -> Result<PathBuf, TaskError> {
        match self {
            Home::Task(store) => store.task_dir(&task.task_id),
            Home::Resident(lane) => Ok(lane.dir().to_path_buf()),
        }
    }
    fn load_bounded(
        &self,
        task: &TaskSnapshotV1,
        budget: &MaintenanceBudget,
    ) -> Result<TaskSnapshotV1, TaskError> {
        match self {
            Home::Task(store) => store.load_bounded(&task.task_id, budget),
            Home::Resident(lane) => lane.snapshot(budget),
        }
    }
}
/// The lane the records in `dir` are for (#452): a Task's own directory is
/// for the Task's lane; a resident verification's lane home is for the lane
/// it is named after.
fn lane_name_in(dir: &Path, task: &TaskSnapshotV1) -> String {
    super::resident_lane::home_lane_name(dir, &task.task_id)
        .unwrap_or_else(|| c::lane_name(&task.task_id))
}
fn required(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<Vec<ArtifactRefV1>, TaskError> {
    if let Some(reason) = crate::closeout::retirement_hold(task) {
        return Err(rejected(reason));
    }
    let refs = super::super::artifact_refs(task)?;
    for item in &refs {
        budget.verify_ref(&home.dir(task)?, item)?;
    }
    let refs: Vec<_> = refs
        .into_iter()
        .filter(|r| {
            matches!(
                r.name.as_str(),
                "development-cycle.json" | "gate-timing-report.json" | "lane-create.stdout"
            ) || r.name.starts_with("gate-") && r.name.ends_with(".verdict.json")
        })
        .collect();
    if !refs.iter().any(|r| r.name == "lane-create.stdout") {
        return Err(rejected("maintenance_lane_manifest_missing"));
    }
    Ok(refs)
}
fn recorded_lane(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    root: &Path,
    budget: &MaintenanceBudget,
) -> Result<PathBuf, TaskError> {
    let refs = super::super::artifact_refs(task)?;
    let manifest = refs
        .iter()
        .find(|r| r.name == "lane-create.stdout")
        .ok_or_else(|| rejected("maintenance_lane_manifest_missing"))?;
    let dir = home.dir(task)?;
    let raw = budget.verify_ref(&dir, manifest)?;
    c::created_lane(
        &raw,
        root,
        &lane_name_in(&dir, task),
        &task.request.source.commit,
        &c::lane_owner(&task.task_id),
    )
}
pub(crate) fn leftover_lane_bounded(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    budget: &MaintenanceBudget,
) -> Result<Option<PathBuf>, TaskError> {
    leftover_lane_in(Home::Task(store), task, root, budget)
}
/// [`leftover_lane_bounded`] for the lane of the records `home` keeps.
pub(super) fn leftover_lane_in(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    root: &Path,
    budget: &MaintenanceBudget,
) -> Result<Option<PathBuf>, TaskError> {
    budget.check()?;
    if !super::super::artifact_refs(task)?
        .iter()
        .any(|r| r.name == "lane-create.stdout")
    {
        return Ok(None);
    }
    let lane = recorded_lane(home, task, root, budget)?;
    budget.entries(1)?;
    match fs::symlink_metadata(&lane) {
        Ok(m) if m.is_dir() => Ok(Some(lane)),
        Ok(_) => Err(rejected("maintenance_lane_not_directory")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
fn file_name(attempt: &str, suffix: &str) -> String {
    format!("lane-sweep-{attempt}-{suffix}")
}
fn complete(receipt: &CommandReceipt) -> bool {
    receipt.child_started
        && receipt.child_reaped
        && receipt.outcome == "exited"
        && receipt.exit_code == Some(0)
        && receipt.supervisor.as_ref().is_some_and(|raw| {
            crate::domain::supervisor_termination_confirmed(
                raw,
                crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
                &json!(receipt.argv),
            )
        })
}
fn limited_argv(base: &[String], limits: &Value) -> Result<Vec<String>, TaskError> {
    let bytes = limits["hash_bytes"]
        .as_u64()
        .filter(|v| (1..=256 << 20).contains(v));
    let entries = limits["entries"]
        .as_u64()
        .filter(|v| (1..=25_000).contains(v));
    let seconds = limits["seconds"].as_u64().filter(|v| (1..=600).contains(v));
    let (Some(bytes), Some(entries), Some(seconds)) = (bytes, entries, seconds) else {
        return Err(rejected("maintenance_child_limits_invalid"));
    };
    if limits != &json!({"hash_bytes":bytes,"entries":entries,"seconds":seconds}) {
        return Err(rejected("maintenance_child_limits_invalid"));
    }
    let mut argv = base.to_vec();
    for (flag, value) in [
        ("--max-hash-bytes", bytes),
        ("--max-directory-entries", entries),
        ("--max-seconds", seconds),
    ] {
        argv.push(flag.into());
        argv.push(value.to_string());
    }
    Ok(argv)
}

/// The record that a phase's child never started (#160 E11a review 3,
/// M-1): written when the call that would start it failed before any child.
fn not_started(
    dir: &Path,
    attempt: &str,
    phase: &str,
    error: &TaskError,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    publish(
        &dir.join(file_name(attempt, &format!("{phase}-not-started.json"))),
        &json!({"phase": phase, "reason": error.to_string()}),
        budget,
    )
}
#[cfg(test)]
thread_local! { static LOSE_PROOF: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
fn command_phase(
    dir: &Path,
    attempt: &str,
    phase: &str,
    kind: c::LaneRetirementKind,
    mut command: c::LaneCommand,
    work: &Path,
    budget: &MaintenanceBudget,
    evidence: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let expected = c::LaneCommand {
        argv: command.argv.clone(),
        cwd: command.cwd.clone(),
        env: command.env.clone(),
    };
    let (bytes, entries) = budget.reserve_child()?;
    let limits = json!({"hash_bytes":bytes,"entries":entries,"seconds":budget.child_seconds()?});
    command.argv = limited_argv(&command.argv, &limits)?;
    let intent = json!({"phase":phase,"argv":command.argv,"cwd":command.cwd,"limits":limits});
    budget.check_effect()?;
    publish(
        &dir.join(file_name(attempt, &format!("{phase}-intent.json"))),
        &intent,
        budget,
    )?;
    let original = work.join(format!("{phase}.supervisor.json"));
    let deadline = budget.deadline();
    let wait_for_spawn_record = phase == "apply" && kind == c::LaneRetirementKind::RetainEvidence;
    let cmd = tree_supervised_command(
        command.argv,
        &command.cwd,
        command.env,
        &original,
        deadline,
        // Review 7 (§17 M1): the supervisor records the lifecycle's
        // identity right after its spawn.
        crate::cargo_domain::TreeLimits {
            child_record: Some(work.join(format!("{phase}.child.json"))),
            wait_for_spawn_record,
            ..c::lane_limits(&[])
        },
    )?;
    budget.check_effect()?;
    // #160 E11a review 2 (M5): the last record before the child starts. An
    // intent without it shows the child never started.
    publish(
        &dir.join(file_name(attempt, &format!("{phase}-launch.json"))),
        &json!({"phase": phase}),
        budget,
    )?;
    let cancel = || {
        // A test stops the child once it is running (its fixture says so).
        #[cfg(test)]
        if inject::CHILD_HELD.with(|held| {
            held.borrow()
                .as_ref()
                .is_none_or(|dir| dir.join(format!("{phase}-held")).exists())
        }) {
            let _ = hit(&format!("child:{phase}"), false);
        }
        budget.stopped()
    };
    // #160 E11a review 6 (§16.1): right after the spawn, the supervisor's
    // pid, start time and process group are recorded (`spawned.json`): what
    // shows later, with the process table, whether it has ended.
    let spawned = dir.join(file_name(attempt, &format!("{phase}-spawned.json")));
    let record_spawn = |pid: u32| -> std::io::Result<()> {
        // Review 8 (§18 L6): a supervisor gone before its identity was read
        // (exited; not yet reaped, so its pid is not another's) is recorded
        // as ended: a later process of that pid is never taken for it.
        let record = match children::process(pid as i32)? {
            Some(found) => found.process.json(),
            None => json!({"pid": pid, "start_us": 0, "pgid": 0, "ended": true}),
        };
        publish(&spawned, &record, evidence)
            .map_err(|error| std::io::Error::other(error.to_string()))
    };
    let executed = hit(&format!("spawn:{phase}"), false).and_then(|()| {
        crate::domain::execute_with_spawn_record(
            cmd,
            deadline,
            MAX_RECORD_BYTES,
            cancel,
            record_spawn,
        )
    });
    #[allow(unused_mut)]
    let mut receipt = match executed {
        Ok(receipt) => receipt,
        // #160 E11a review 3 (M-1), review 4 (M3): only a failed spawn shows
        // that no child exists. Any other failure of this call may come
        // after its child started; the next pass records what that child
        // left (`record_interrupted`).
        Err(error) => {
            if matches!(&error, TaskError::Rejected(reason) if reason.starts_with("command_spawn_failed:"))
            {
                not_started(dir, attempt, phase, &error, evidence)?;
            }
            return Err(error);
        }
    };
    #[cfg(test)]
    hit(&format!("ended:{phase}"), false)?;
    #[cfg(test)]
    inject_unknown(phase, &original, &mut receipt)?;
    #[cfg(test)]
    if LOSE_PROOF.with(|value| value.borrow().as_deref() == Some(phase)) {
        // The runtime stops here: the child ended, nothing of it is saved.
        return Err(rejected("injected_runtime_lost_child"));
    }
    // Both phases and their finalization share the attempt's prepaid slice.
    // Stop permits custody inside its original deadline, not extra quota/time.
    // Any capture failure leaves the work originals and unresolved intent.
    // #239 #320: a supervisor record that is there but not whole (its
    // supervisor killed between creating it and writing it) is a capture
    // failure, never the proof's raw record: the next pass decides the
    // child's end as for an absent record (`record_interrupted`), and this
    // pass's reason says the record was there.
    let raw = evidence
        .read(&original, MAX_RECORD_BYTES)
        .and_then(|bytes| {
            if whole_supervisor_record(&bytes).is_some() {
                Ok(bytes)
            } else {
                Err(unreadable_supervisor_record(bytes.len()))
            }
        });
    let mut first_error = None;
    fn capture<T>(result: Result<T, TaskError>, first: &mut Option<TaskError>) -> Option<T> {
        match result {
            Ok(value) => Some(value),
            Err(error) => {
                if first.is_none() {
                    *first = Some(error);
                }
                None
            }
        }
    }
    let raw = capture(raw, &mut first_error);
    let raw_ref = raw.as_ref().and_then(|raw| {
        capture(
            save_file(
                dir,
                &file_name(attempt, &format!("{phase}-raw.json")),
                raw,
                evidence,
            ),
            &mut first_error,
        )
    });
    let stdout = capture(
        save_file(
            dir,
            &file_name(attempt, &format!("{phase}-stdout")),
            &receipt.stdout,
            evidence,
        ),
        &mut first_error,
    );
    let stderr = capture(
        save_file(
            dir,
            &file_name(attempt, &format!("{phase}-stderr")),
            &receipt.stderr,
            evidence,
        ),
        &mut first_error,
    );
    let mut originals = Vec::new();
    for (relative, name) in phase_files(phase) {
        let path = work.join(relative);
        // #160 E11a review 4 (High): what a child that did not end with 0
        // left is saved when it is there. An apply stopped before its
        // journal removed nothing (the lifecycle's journal intent precedes
        // any removal).
        let required = complete(&receipt) && (phase != "plan" || *name == "plan.json");
        let bytes = match present(&path) {
            Ok(false) if !required => continue,
            Ok(_) => evidence.read(&path, MAX_RECORD_BYTES),
            Err(error) => Err(error),
        };
        if let Some(bytes) = capture(bytes, &mut first_error) {
            if let Some(item) = capture(
                save_file(dir, &file_name(attempt, name), &bytes, evidence),
                &mut first_error,
            ) {
                originals.push(item);
            }
        }
    }
    let proof = json!({"intent":intent,"receipt":receipt,"raw":raw_ref,"stdout":stdout,"stderr":stderr,"originals":originals});
    publish(
        &dir.join(file_name(attempt, &format!("{phase}-proof.json"))),
        &proof,
        evidence,
    )?;
    // Preserve the receipt as well as every readable original even when a
    // mandatory capture failed. Missing references remain invalid on reopen.
    if let Some(error) = first_error {
        return Err(error);
    }
    if serde_json::from_slice::<Value>(raw.as_deref().unwrap_or_default())
        .ok()
        .as_ref()
        != receipt.supervisor.as_ref()
    {
        return Err(rejected(format!(
            "maintenance_{phase}_termination_unknown_or_failed"
        )));
    }
    // Nonzero exit is accepted only by the exact, read-only plan verifier
    // below. No apply failure or unknown termination becomes retryable.
    phase_proof(dir, attempt, phase, &expected, evidence)?;
    Ok(proof)
}
/// #239 #320: whether a phase's supervisor record is whole: a JSON object of
/// the tree supervisor's schema with the fields every record of it carries.
/// One that is empty, not JSON, or without them (its supervisor killed while
/// writing it) is no record of the child's end: it is neither taken as the
/// proof's raw record nor as the supervisor's statement, and the process table
/// decides (`record_interrupted`).
fn whole_supervisor_record(bytes: &[u8]) -> Option<Value> {
    serde_json::from_slice::<Value>(bytes).ok().filter(|raw| {
        raw["schema"] == crate::cargo_domain::TREE_SUPERVISOR_SCHEMA
            && raw["argv"].is_array()
            && raw["outcome"].is_string()
            && raw["child_reaped"].is_boolean()
    })
}
/// The capture failure of a supervisor record that is there and not whole:
/// its size says that it was there.
fn unreadable_supervisor_record(bytes: usize) -> TaskError {
    rejected(format!(
        "maintenance_supervisor_record_unreadable:{bytes}_bytes"
    ))
}
/// #239 #320: the reason a pass holds at, with the failure of rebuilding an
/// unfinished attempt (`republish_unfinished_bounded`) that came before it.
/// That failure is what keeps the attempt open; the hold check after it only
/// finds the completion missing.
pub(crate) fn unresolved_reason(republished: &Result<bool, TaskError>, hold: String) -> String {
    match republished {
        Err(error) => format!("maintenance_unresolved:republish_unfinished:{error}; {hold}"),
        Ok(_) => hold,
    }
}
/// What a phase's child leaves in its work directory, and the names its
/// saved copies take.
fn phase_files(phase: &str) -> &'static [(&'static str, &'static str)] {
    if phase == "plan" {
        &[
            ("plan/plan.json", "plan.json"),
            ("plan/journal.jsonl", "plan-journal.jsonl"),
            ("plan/result.json", "plan-result.json"),
        ]
    } else {
        &[
            ("apply/journal.jsonl", "journal.jsonl"),
            ("apply/result.json", "result.json"),
        ]
    }
}
/// #160 E11a review 4 (High): a receipt's outcome and its supervisor's record
/// of the same end. The runtime ends a child (a stop request, its deadline, an
/// output bound) by closing its supervisor's liveness pipe: the supervisor
/// records `parent_disconnected`, or what ended the child first (its own exit,
/// the supervisor's own deadline).
fn outcomes_correspond(receipt: Option<&str>, raw: Option<&str>) -> bool {
    let (Some(receipt), Some(raw)) = (receipt, raw) else {
        return false;
    };
    receipt == raw
        || matches!(
            receipt,
            "cancelled"
                | "timed_out"
                | "output_budget_exceeded"
                | "file_stdout_budget_exceeded"
                | "output_read_failed"
        ) && matches!(raw, "parent_disconnected" | "exited" | "timed_out")
}
fn phase_proof(
    dir: &Path,
    attempt: &str,
    phase: &str,
    expected: &c::LaneCommand,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let intent = read_bounded(
        &dir.join(file_name(attempt, &format!("{phase}-intent.json"))),
        budget,
    )?;
    let mut expected_intent = json!({"phase":phase,"argv":expected.argv,"cwd":expected.cwd});
    let expected_argv = if let Some(limits) = intent.get("limits") {
        let argv = limited_argv(&expected.argv, limits)?;
        expected_intent["limits"] = limits.clone();
        expected_intent["argv"] = json!(argv);
        argv
    } else {
        expected.argv.clone()
    };
    if intent != expected_intent {
        return Err(rejected("maintenance_command_binding"));
    }
    let proof = read_bounded(
        &dir.join(file_name(attempt, &format!("{phase}-proof.json"))),
        budget,
    )?;
    let raw: Value = serde_json::from_slice(&verified(dir, &proof["raw"], budget)?)
        .map_err(|_| rejected("maintenance_raw_invalid"))?;
    for (field, suffix) in [
        ("raw", format!("{phase}-raw.json")),
        ("stdout", format!("{phase}-stdout")),
        ("stderr", format!("{phase}-stderr")),
    ] {
        if proof[field]["name"] != file_name(attempt, &suffix) {
            return Err(rejected("maintenance_attempt_ref_mismatch"));
        }
        verified(dir, &proof[field], budget)?;
    }
    let receipt = &proof["receipt"];
    // #160 E11a review 2 (M4), review 4 (High): every end of the child that
    // its supervisor confirms is admitted, the runtime's own stop included
    // (`outcomes_correspond`); `finish` classifies it by phase.
    let apply_refused = phase == "apply" && receipt["exit_code"] == 78;
    if proof["intent"] != intent
        || receipt["supervisor"] != raw
        || receipt["argv"] != json!(expected_argv)
        || receipt["child_started"] != true
        || receipt["child_reaped"] != true
        || !outcomes_correspond(receipt["outcome"].as_str(), raw["outcome"].as_str())
        || raw["exit_code"] != receipt["exit_code"]
        || !crate::domain::supervisor_termination_confirmed(
            &raw,
            crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
            &json!(expected_argv),
        )
    {
        return Err(rejected("maintenance_termination_unconfirmed"));
    }
    if apply_refused {
        apply_refused_before_effect(dir, attempt, &proof, budget)?;
    }
    Ok(proof)
}

/// Whether a journal holds the tail's own `tail_intent` (what a continuation
/// is planned from), not only a continuation's `tail_resume_intent`.
fn has_tail_intent(journal: &[u8]) -> bool {
    journal_lines(journal)
        .map(|lines| lines.iter().any(|line| line["phase"] == "tail_intent"))
        .unwrap_or(false)
}

/// #160 E11a (B): an apply that refused before any effect. The lifecycle
/// exits 78 with its rejection on stdout when it stops before its journal
/// holds a record (a changed or stale plan, an unusable artifact directory):
/// such an apply removed nothing, and the lane is planned afresh. An apply
/// that left a journal record, a result, or no verifiable rejection is not
/// this, and stays held. Returns the lifecycle's reason.
fn apply_refused_before_effect(
    dir: &Path,
    attempt: &str,
    proof: &Value,
    budget: &MaintenanceBudget,
) -> Result<String, TaskError> {
    let unconfirmed = || rejected("maintenance_apply_refusal_unconfirmed");
    let stdout = verified(dir, &proof["stdout"], budget)?;
    let rejection: Value =
        serde_json::from_slice(stdout.trim_ascii()).map_err(|_| unconfirmed())?;
    let reason = rejection["blocking_reason"]
        .as_str()
        .filter(|reason| !reason.is_empty())
        .ok_or_else(unconfirmed)?;
    if rejection["schema"] != "kagiroi.storage_lifecycle.rejection.v1"
        || rejection["blocked"] != true
        || rejection.get("evidence_save_error").is_some()
        || ["acceptance_eligible", "release_proof", "direct_merge"]
            .iter()
            .any(|flag| rejection[*flag] != false)
    {
        return Err(unconfirmed());
    }
    let originals: Vec<ArtifactRefV1> =
        serde_json::from_value(proof["originals"].clone()).map_err(|_| unconfirmed())?;
    for item in &originals {
        if item.name == file_name(attempt, "journal.jsonl") {
            if !budget.verify_ref(dir, item)?.is_empty() {
                return Err(unconfirmed());
            }
        } else {
            return Err(unconfirmed());
        }
    }
    Ok(reason.chars().take(256).collect())
}

// This is a completion of a non-destructive plan attempt, never an apply
// receipt or permission to delete. The caller reconstructs lifecycle_plan
// from the immutable Task intent; argv/cwd and supervisor were checked above.
/// How a read-only plan stopped by itself (#195, master 7628b4db5): at its
/// budget or at its own deadline, each settling as a retryable keep with
/// its own outcome and reason.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PlanStop {
    outcome: &'static str,
    reason: &'static str,
}
fn plan_stop(result: &Value) -> Option<PlanStop> {
    match (
        result["budget_exhausted"].as_bool(),
        result["deadline_reached"].as_bool(),
    ) {
        (Some(true), Some(false)) => Some(PlanStop {
            outcome: "read_only_budget_exhausted",
            reason: "maintenance_read_only_plan_budget_exhausted",
        }),
        // The child's own deadline (`--max-seconds`): its scope raised
        // MaintenanceDeadline and saved this one reason.
        (Some(false), Some(true))
            if result["blocking_reason"] == "maintenance_deadline_reached" =>
        {
            Some(PlanStop {
                outcome: "read_only_deadline_reached",
                reason: "maintenance_read_only_plan_deadline_reached",
            })
        }
        _ => None,
    }
}
fn readonly_plan_stop(
    dir: &Path,
    attempt: &str,
    proof: &Value,
    expected: &c::LaneCommand,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Result<PlanStop, TaskError> {
    let argv = &expected.argv;
    if argv.get(4).map(String::as_str) != Some("plan")
        || argv.get(5).map(String::as_str) != Some("--source")
        || argv.get(argv.len().saturating_sub(2)).map(String::as_str) != Some("--artifact-dir")
        || proof["intent"].get("limits").is_none()
        || present(&dir.join(file_name(attempt, "apply-intent.json")))?
    {
        return Err(rejected("maintenance_plan_budget_binding"));
    }
    let originals: Vec<ArtifactRefV1> = serde_json::from_value(proof["originals"].clone())
        .map_err(|_| rejected("maintenance_plan_budget_originals"))?;
    if originals.len() != 2 {
        return Err(rejected("maintenance_plan_budget_originals"));
    }
    let original = |suffix: &str| -> Result<Vec<u8>, TaskError> {
        let name = file_name(attempt, suffix);
        let item = originals
            .iter()
            .find(|item| item.name == name)
            .ok_or_else(|| rejected("maintenance_plan_budget_originals"))?;
        budget.verify_ref(dir, item)
    };
    let result: Value = serde_json::from_slice(&original("plan-result.json")?)
        .map_err(|_| rejected("maintenance_plan_budget_result"))?;
    let journal = original("plan-journal.jsonl")?;
    let lines: Vec<Value> = journal
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(serde_json::from_slice)
        .collect::<Result<_, _>>()
        .map_err(|_| rejected("maintenance_plan_budget_journal"))?;
    let limits = &proof["intent"]["limits"];
    let usage = &result["maintenance_budget"];
    let within = |key: &str, limit: &str| {
        usage[key]
            .as_u64()
            .zip(limits[limit].as_u64())
            .is_some_and(|(used, maximum)| used <= maximum)
    };
    if result["schema"] != "kagiroi.storage_lifecycle_result.v1"
        || result.get("plan_sha256") != Some(&Value::Null)
        || result["scope"].as_str() != argv.get(6).map(String::as_str)
        || result["evidence_root"].as_str() != argv.last().map(String::as_str)
        || result["kinds"] != json!([kind.as_str()])
        || result["selected"] != 0
        || result["applied"] != 0
        || result["kept"] != 0
        || result["blocked"] != true
        || result["partial_effect_possible"] != false
        || plan_stop(&result).is_none()
        || result["acceptance_eligible"] != false
        || result["release_proof"] != false
        || result["direct_merge"] != false
        || result["effect_class"] != "local_storage_maintenance"
        || result["authorization_mode"] != "explicit_plan_sha256_and_kinds"
        || result["blocking_reason"].as_str().is_none_or(str::is_empty)
        || usage["max_hash_bytes"] != limits["hash_bytes"]
        || usage["max_directory_entries"] != limits["entries"]
        || usage["max_seconds"] != limits["seconds"]
        || !within("hash_bytes", "hash_bytes")
        || !within("directory_entries", "entries")
        || lines
            != vec![json!({"schema":"kagiroi.storage_lifecycle_journal.v1",
            "phase":"blocked","reason":result["blocking_reason"]})]
    {
        return Err(rejected("maintenance_plan_budget_unconfirmed"));
    }
    plan_stop(&result).ok_or_else(|| rejected("maintenance_plan_budget_unconfirmed"))
}
// Bind a successful delete to the exact plan and actual lifecycle result. An
// exit code or absent directory alone cannot prove a completed apply.
// Attempts recorded before #160 E11a only (`validate_records`): their journal
// is an intent and its done record, without the tail of the lane's identity.
fn retired_legacy(
    plan: &[u8],
    result: &[u8],
    journal: &[u8],
    source: &Path,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Result<(), TaskError> {
    let p: Value =
        serde_json::from_slice(plan).map_err(|_| rejected("maintenance_plan_invalid"))?;
    let r: Value =
        serde_json::from_slice(result).map_err(|_| rejected("maintenance_result_invalid"))?;
    let lines: Vec<Value> = journal
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(serde_json::from_slice)
        .collect::<Result<_, _>>()
        .map_err(|_| rejected("maintenance_journal_invalid"))?;
    if r["schema"] != "kagiroi.storage_lifecycle_result.v1"
        || r["plan_sha256"] != budget.digest(plan)?
        || r["scope"].as_str() != source.to_str()
        || r["selected"] != 1
        || r["applied"] != 1
        || r["kept"] != 0
        || r["deadline_reached"] != false
        || r.get("budget_exhausted")
            .is_some_and(|value| value != false)
        || r.get("partial_effect_possible")
            .is_some_and(|value| value != false)
        || r["acceptance_eligible"] != false
        || r["release_proof"] != false
        || r["direct_merge"] != false
        || r["kinds"] != json!([kind.as_str()])
        || r["effect_class"] != "local_storage_maintenance"
        || r["authorization_mode"] != "explicit_plan_sha256_and_kinds"
        || p["actions"][0]["action_id"]
            .as_str()
            .is_none_or(str::is_empty)
        || lines.len() != 2
        || lines[0]["schema"] != "kagiroi.storage_lifecycle_journal.v1"
        || lines[0]["kind"] != kind.as_str()
        || lines[0]["phase"] != "intent"
        || lines[1]["phase"] != "done"
        || lines
            .iter()
            .any(|l| l["action_id"] != p["actions"][0]["action_id"])
        || lines[0]["path"] != p["actions"][0]["path"]
    {
        return Err(rejected("maintenance_apply_partial_or_unbound"));
    }
    Ok(())
}
/// #195: the apply's result and journal bind a stop at its own deadline:
/// one action selected and none applied, the journal's intent and its
/// `partial` or `kept` record for the plan's action, each for the deadline
/// (or no record at all when the deadline came before the action started).
/// Such an attempt is retried from a fresh plan of the same lane; any other
/// apply that did not retire the lane stays held.
fn interrupted_at_deadline(
    plan: &[u8],
    result: &[u8],
    journal: &[u8],
    source: &Path,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Result<bool, TaskError> {
    let p: Value =
        serde_json::from_slice(plan).map_err(|_| rejected("maintenance_plan_invalid"))?;
    let r: Value =
        serde_json::from_slice(result).map_err(|_| rejected("maintenance_result_invalid"))?;
    let lines: Vec<Value> = journal
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(serde_json::from_slice)
        .collect::<Result<_, _>>()
        .map_err(|_| rejected("maintenance_journal_invalid"))?;
    let action = &p["actions"][0];
    let bound = r["schema"] == "kagiroi.storage_lifecycle_result.v1"
        && r["plan_sha256"] == budget.digest(plan)?
        && r["scope"].as_str() == source.to_str()
        && r["selected"] == 1
        && r["applied"] == 0
        && r["deadline_reached"] == true
        && r["acceptance_eligible"] == false
        && r["release_proof"] == false
        && r["direct_merge"] == false
        && r["kinds"] == json!([kind.as_str()])
        && r["effect_class"] == "local_storage_maintenance"
        && r["authorization_mode"] == "explicit_plan_sha256_and_kinds"
        && action["action_id"]
            .as_str()
            .is_some_and(|id| !id.is_empty());
    let journal_bound = match lines.as_slice() {
        [] => r["kept"] == 0,
        [intent, stop] => {
            r["kept"] == 1
                && intent["schema"] == "kagiroi.storage_lifecycle_journal.v1"
                && intent["kind"] == kind.as_str()
                && intent["phase"] == "intent"
                && intent["path"] == action["path"]
                && intent["action_id"] == action["action_id"]
                && stop["action_id"] == action["action_id"]
                && matches!(stop["phase"].as_str(), Some("partial" | "kept"))
                && stop["reason"] == "maintenance_deadline_reached"
        }
        _ => false,
    };
    Ok(bound && journal_bound)
}
/// The directory identity a verification that left its lane `pending`
/// recorded (#195): a sweep reclaims that directory only.
fn pending_identity(task: &TaskSnapshotV1) -> Result<Option<Value>, TaskError> {
    let pending = task
        .events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ToolCompleted { step, receipt } if step == "lane-retire-record" => {
                Some(receipt)
            }
            _ => None,
        });
    match pending {
        Some(receipt) if receipt["outcome"] == "pending" => receipt
            .get("lane_identity")
            .filter(|identity| identity["dev"].is_u64() && identity["ino"].is_u64())
            .map(|identity| Some(json!({"dev": identity["dev"], "ino": identity["ino"]})))
            .ok_or_else(|| rejected("maintenance_pending_lane_identity_missing")),
        _ => Ok(None),
    }
}
/// #160 E11a: applies in a row that removed nothing before the lane is held
/// (`retry: none`). A fixed count, never an operating value.
pub(crate) const NO_PROGRESS_HOLD_AFTER: u64 = 3;
/// Plan keep reasons no fresh plan resolves while the Task and its lane stay
/// as they are (#160 E11a): such a lane is held (`retry: none`) and no new
/// attempt is made until either changes.
const TERMINAL_KEEPS: &[&str] = &[
    "gate_reuse_evidence_pinned",
    "task_lane_identity_layout_unknown",
    "task_lane_source_mismatch",
    "task_lane_owner_mismatch",
    "task_lane_tail_identity_changed",
    "task_lane_tail_not_pending",
    "task_lane_tail_journal_invalid",
    "task_lane_tail_journal_changed",
    "task_lane_crosses_filesystem",
    "task_lane_identity_listed_for_removal",
    "task_lane_reference_baseline_invalid",
    "task_lane_helper_contract_unsupported",
    // §22.1: a payload larger than its plan's whole budget; the same budget
    // lists it no better at the next pass.
    "reuse_retention_payload_exceeds_plan_budget",
    // §31 (#239 #259): a gate seed's claim pins the lane (also in its forms
    // after `:`); held on its key until the claim is gone.
    GATE_SEED_CLAIM_PINNED,
];
/// The keep reason of a lane a gate seed claims (#239, #259; DESIGN.md §31),
/// apart from the retention pin's: the gate seed's own typed keep
/// (`gate_seed::RETENTION_REASON`), one string for the runtime and the helper.
pub(super) const GATE_SEED_CLAIM_PINNED: &str = crate::gate_seed::RETENTION_REASON;
/// §32.3: whether a gate seed claims the lane, by the runtime itself (not
/// the helper): its pin (`gate_seed::LANE_PIN`; a change of it, made or
/// gone, reopens a hold) there, empty or unreadable as it may be (its
/// content is not read), or one that cannot be checked holds it; only its
/// absence (`NotFound`) does not. A path through something that is not a
/// directory (`ENOTDIR`) cannot be checked either: held (§32.4, as the
/// helper's `seed_claim_present`). The one judgement of every retirement's
/// entry: the bounded passes (`hold_key`), the verification's own retirement
/// (`canonical_verify::retire`) and the closeout's seed hold
/// (`gate_seed::lane_retention_hold`), all through `gate_seed::lane_pin_observed`.
pub(super) fn seed_claim_held(lane: &Path) -> bool {
    !matches!(crate::gate_seed::lane_pin_observed(lane), Ok(false))
}
/// What stopped an apply that removed nothing, when it does not go away by
/// itself (#160 E11a review 4): an OS refusal of the removal itself, a
/// terminal keep reason, a listing with nothing it may remove, or a listing
/// that does not shrink. Only these count toward `NO_PROGRESS_HOLD_AFTER`;
/// a deadline, a budget, a busy scheduler or broker, `EAGAIN` and the like
/// do not (a later pass may well progress).
const TERMINAL_STOPS: &[&str] = &[
    "EACCES",
    "EPERM",
    "EROFS",
    "EIO",
    "ENOTDIR",
    "EISDIR",
    "ELOOP",
    "EXDEV",
    "ENAMETOOLONG",
    "nothing_listed",
    "listing_not_decreasing",
];
fn terminal_keep(reason: &str) -> bool {
    reason
        .split([';', ':'])
        .any(|part| TERMINAL_KEEPS.contains(&part))
}
fn counts_toward_hold(reason: &str) -> bool {
    terminal_keep(reason)
        || reason
            .split([';', ':'])
            .any(|part| TERMINAL_STOPS.contains(&part))
}
/// #160 E11a review 2: attempts one Task's lane retirement may make; past
/// it the lane is held (`task_lane_retire_attempts_exhausted`). A fixed
/// count, never an operating value.
pub(crate) const MAX_LANE_ATTEMPTS: u64 = 64;
/// #160 E11a review 1/8: what a new attempt needs before it is recorded at
/// all: entry units for a plan child and an apply child, and time for both
/// after the record reserve. Short of it the pass makes no attempt
/// (`deferred_no_allowance`) and the last record stands.
const MIN_PLAN_ENTRIES: u64 = 1024;
const MIN_APPLY_ENTRIES: u64 = 512;
const MIN_CHILD_SECONDS: u64 = 1;
/// The contract the runtime applies (#160 E11a review 5). §32.5 (P1-B):
/// v2, whose whole-lane completion needs the root's confirmed removal
/// through its tombstone (`whole_lane_closed`); records of v1 (or of no
/// contract) are not taken as a completion.
pub(crate) const TASK_LANE_CONTRACT: &str = "partial_inventory.v2";
/// Whether an attempt was made under this contract (its intent's policy).
fn current_contract(intent: &Value) -> bool {
    intent["policy"]["task_lane_retire_contract"] == TASK_LANE_CONTRACT
}
/// #160 E11a review 4 (M2): attempts in a row stopped by the same passing
/// cause before the lane is held on that cause's observation (or for an
/// operator), and how far apart they are spaced: from `BACKOFF_BASE_MS`
/// after the attempt began, doubling with each, at most `BACKOFF_MAX_MS`.
/// Fixed counts, never operating values.
pub(crate) const TRANSIENT_HOLD_AFTER: u64 = 16;
pub(crate) const BACKOFF_BASE_MS: u64 = 60_000;
pub(crate) const BACKOFF_MAX_MS: u64 = 6 * 60 * 60 * 1000;
/// #160 E11a review 4 (L4): continuations of one tail whose journals an
/// attempt carries before the lane is held for an operator.
pub(crate) const TAIL_RESUME_CAP: u64 = 32;
#[cfg(not(test))]
fn transient_hold_after() -> u64 {
    TRANSIENT_HOLD_AFTER
}
#[cfg(test)]
thread_local! { static TRANSIENT_CAP: std::cell::Cell<u64> = const { std::cell::Cell::new(TRANSIENT_HOLD_AFTER) }; }
#[cfg(test)]
fn transient_hold_after() -> u64 {
    TRANSIENT_CAP.with(std::cell::Cell::get)
}
/// The constants an attempt is completed with, recorded in its intent
/// (review 2, M7).
fn policy() -> Value {
    json!({"no_progress_hold_after":NO_PROGRESS_HOLD_AFTER,"stalled_attempt_cap":MAX_LANE_ATTEMPTS,
        "task_lane_retire_contract":TASK_LANE_CONTRACT,"transient_hold_after":transient_hold_after(),
        "backoff_base_ms":BACKOFF_BASE_MS,"backoff_max_ms":BACKOFF_MAX_MS,
        "tail_resume_cap":TAIL_RESUME_CAP})
}
/// The time a backoff (review 4, M2) is compared with. Tests set it.
#[cfg(not(test))]
fn backoff_now() -> Option<u64> {
    Some(crate::closeout::now_unix_ms())
}
#[cfg(test)]
thread_local! { pub(crate) static BACKOFF_NOW: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }
#[cfg(test)]
fn backoff_now() -> Option<u64> {
    BACKOFF_NOW.with(std::cell::Cell::get)
}
/// The directory an attempt was made for: its lane's identity, or for an
/// attempt that recorded that directory gone, the identity it recorded.
fn recorded_identity(intent: &Value) -> &Value {
    if intent["lane_identity"].is_object() {
        &intent["lane_identity"]
    } else {
        &intent["recorded_lane_identity"]
    }
}
fn journal_lines(journal: &[u8]) -> Result<Vec<Value>, TaskError> {
    journal
        .split(|b| *b == b'\n')
        .filter(|s| !s.is_empty())
        .map(serde_json::from_slice)
        .collect::<Result<_, _>>()
        .map_err(|_| rejected("maintenance_journal_invalid"))
}
/// What one apply of a Task lane did (#160 E11a), bound to its plan, result
/// and journal.
enum Applied {
    /// The listing was whole, everything in it went and so did the lane's
    /// identity skeleton: the journal has the tail's `tail_done`.
    Retired,
    /// The lane is still there: what was removed, why the apply stopped and
    /// whether a tail it started is left to continue.
    Kept(Value),
}
#[allow(clippy::too_many_arguments)]
fn applied_outcome(
    plan: &[u8],
    result: &[u8],
    journal: &[u8],
    carried: &[Vec<u8>],
    source: &Path,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Result<Applied, TaskError> {
    let p: Value =
        serde_json::from_slice(plan).map_err(|_| rejected("maintenance_plan_invalid"))?;
    let r: Value =
        serde_json::from_slice(result).map_err(|_| rejected("maintenance_result_invalid"))?;
    let lines = journal_lines(journal)?;
    let unbound = || rejected("maintenance_apply_partial_or_unbound");
    let action = &p["actions"][0];
    let id = action["action_id"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(unbound)?;
    if r["schema"] != "kagiroi.storage_lifecycle_result.v1"
        || r["plan_sha256"] != budget.digest(plan)?
        || r["scope"].as_str() != source.to_str()
        || r["kinds"] != json!([kind.as_str()])
        || r["acceptance_eligible"] != false
        || r["release_proof"] != false
        || r["direct_merge"] != false
        || r["effect_class"] != "local_storage_maintenance"
        || r["authorization_mode"] != "explicit_plan_sha256_and_kinds"
        || action["kind"] != kind.as_str()
    {
        return Err(unbound());
    }
    let payload = kind == c::LaneRetirementKind::RetainEvidence;
    let counts = |key: &str| r[key].as_u64().ok_or_else(unbound);
    // The scope ran out before the apply reached the action.
    if r["selected"] == 0 {
        let stop = if r["budget_exhausted"] == true {
            "budget"
        } else if r["deadline_reached"] == true {
            "deadline"
        } else {
            return Err(unbound());
        };
        let blocked = json!({"schema":"kagiroi.storage_lifecycle_journal.v1",
            "phase":"blocked","reason":r["blocking_reason"]});
        if r["applied"] != 0
            || r["kept"] != 0
            || r["blocked"] != true
            || r["partial_effect_possible"] != false
            || !(lines.is_empty() || lines == vec![blocked])
        {
            return Err(unbound());
        }
        return Ok(Applied::Kept(
            json!({"apply_outcome":"no_progress","stop":stop,
            "reason":format!("task_lane_retire_no_progress:{stop}"),"removed_entries":0,
            "removed_allocated_bytes":0,"deferred_directories":0,"tail_pending":false,
            "partial_effect_possible":false}),
        ));
    }
    let (Some((first, rest)), true) = (lines.split_first(), r["selected"] == 1) else {
        return Err(unbound());
    };
    // #160 E11a review 5: only a helper of this contract reaches an apply.
    if r["task_lane_retire_contract"] != TASK_LANE_CONTRACT {
        return Err(unbound());
    }
    let (last, middle) = rest.split_last().ok_or_else(unbound)?;
    let all: Vec<&str> = middle.iter().filter_map(|l| l["phase"].as_str()).collect();
    let continued = action.get("tail").is_some();
    // §21.2-3: a payload retirement has no tail; a journal or a plan of one
    // that names it is no payload retirement.
    if payload
        && (continued
            || all.iter().any(|phase| phase.starts_with("tail_"))
            || r.get("tail").is_some_and(|tail| tail != "not_started"))
    {
        return Err(unbound());
    }
    // Each removal of the tail is followed by its `tail_step` (review 2 H3);
    // a continuation starts with its `tail_resume_intent` (H4).
    let opened = all.first().copied();
    let phases: Vec<&str> = all
        .iter()
        .copied()
        .filter(|phase| *phase != "tail_step" && *phase != "tail_resume_intent")
        .collect();
    let stepped_after_intent = all.iter().all(|phase| {
        !matches!(*phase, "tail_step" | "tail_resume_intent")
            || matches!(opened, Some("tail_intent" | "tail_resume_intent"))
    }) && (opened != Some("tail_resume_intent") || continued)
        && all
            .iter()
            .filter(|phase| **phase == "tail_resume_intent")
            .count()
            <= 1;
    if !stepped_after_intent {
        return Err(unbound());
    }
    if first["schema"] != "kagiroi.storage_lifecycle_journal.v1"
        || first["phase"] != "intent"
        || first["kind"] != kind.as_str()
        || first["action_id"] != id
        || first["path"] != action["path"]
        || last["action_id"] != id
        || !matches!(last["phase"].as_str(), Some("done" | "partial" | "kept"))
        || middle.iter().any(|l| l["action_id"] != id)
        || !match phases.as_slice() {
            [] | ["tail_intent"] => true,
            ["tail_intent", "tail_done"] => !continued,
            ["tail_done"] => continued,
            _ => false,
        }
    {
        return Err(unbound());
    }
    let tail_done = phases.contains(&"tail_done");
    let (removed, bytes, deferred) = (
        counts("removed_entries")?,
        counts("removed_allocated_bytes")?,
        counts("deferred_directories")?,
    );
    if last["phase"] == "done" {
        if r["applied"] != 1 || r["kept"] != 0 {
            return Err(unbound());
        }
        if r["lane_remaining"] == false && payload {
            // The payload is gone (every listing whole, nothing deferred):
            // the lane and its evidence stay (§21.2-3).
            if deferred != 0
                || r["deadline_reached"] != false
                || r.get("budget_exhausted").is_some_and(|v| v != false)
                || r.get("partial_effect_possible").is_some_and(|v| v != false)
            {
                return Err(unbound());
            }
            return Ok(Applied::Retired);
        }
        if r["lane_remaining"] == false {
            // §32.5 (P1-B): an apply that exited 0 is the lane's retirement
            // only on the completion every path uses: the tail's journals
            // (the one it continued, each continuation's, and this one)
            // show every entry removed, its root through its tombstone.
            let mut journals: Vec<&[u8]> = carried.iter().map(Vec::as_slice).collect();
            journals.push(journal);
            if !tail_done
                || r["tail"] != "done"
                || removed == 0
                || r["deadline_reached"] != false
                || r.get("budget_exhausted").is_some_and(|v| v != false)
                || r.get("partial_effect_possible").is_some_and(|v| v != false)
                || !whole_lane_closed(&journals)?
            {
                return Err(unbound());
            }
            return Ok(Applied::Retired);
        }
        if r["lane_remaining"] != true || !all.is_empty() || continued {
            return Err(unbound());
        }
    } else if r["applied"] != 0 || r["kept"] != 1 || r["lane_remaining"] != true || tail_done {
        return Err(unbound());
    }
    // A tail this apply started, or the one it was continuing, is left.
    let tail_pending = phases.contains(&"tail_intent") || continued;
    let watch = r
        .get("stop_watch")
        .or_else(|| r.get("lane_watch"))
        .cloned()
        .unwrap_or(Value::Null);
    let stop = if last["phase"] == "done" {
        "lane_remaining"
    } else {
        last["stop_class"].as_str().ok_or_else(unbound)?
    };
    let mut kept = json!({"stop":stop,"removed_entries":removed,
        "removed_allocated_bytes":bytes,"deferred_directories":deferred,
        "tail_pending":tail_pending,"watch":watch,"lane_watch":r["lane_watch"]});
    if removed > 0 {
        kept["apply_outcome"] = json!("progressed");
        kept["reason"] = json!(format!("maintenance_lane_retire_progressed:{stop}"));
        kept["partial_effect_possible"] = json!(true);
    } else {
        let reason = r["no_progress"]
            .as_str()
            .filter(|reason| reason.starts_with("task_lane_retire_no_progress:"))
            .ok_or_else(unbound)?;
        kept["apply_outcome"] = json!("no_progress");
        kept["reason"] = json!(reason);
        kept["partial_effect_possible"] = json!(r["partial_effect_possible"] == true);
    }
    Ok(Applied::Kept(kept))
}
/// The tail a verification left (#160 E11a, review 9): its apply started
/// removing the lane's identity skeleton and did not finish, whatever its
/// record says (pending, kept, or no record at all after a kill). The
/// Task's saved copy of that apply's journal is what a sweep continues from.
fn pending_tail(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<Option<ArtifactRefV1>, TaskError> {
    let Some(journal) = super::super::artifact_refs(task)?
        .into_iter()
        .find(|item| item.name == "lane-retire-journal.jsonl")
    else {
        return Ok(None);
    };
    Ok(super::tail_started(&budget.verify_ref(dir, &journal)?).then_some(journal))
}
/// The plan a later plan of this lane takes its referenced files' digests
/// from (#160 E11a review 8): the verification's own plan, only when it is a
/// plan of this lane under this contract (review 2 H1: a plan that kept the
/// lane names nothing).
fn run_baseline(
    dir: &Path,
    task: &TaskSnapshotV1,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Result<Option<ArtifactRefV1>, TaskError> {
    let Some(item) = super::super::artifact_refs(task)?
        .into_iter()
        .find(|item| item.name == "lane-retire-plan.json")
    else {
        return Ok(None);
    };
    let plan: Value = serde_json::from_slice(&budget.verify_ref(dir, &item)?).unwrap_or_default();
    let actions = plan["actions"].as_array();
    Ok(actions
        .filter(|actions| actions.len() == 1)
        .map(|actions| &actions[0])
        .filter(|action| {
            action["kind"] == "task_lane_retire"
                && action["path"].as_str() == lane.to_str()
                && action["task_lane_retire_contract"] == TASK_LANE_CONTRACT
        })
        .map(|_| item))
}
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn plan_command(
    source: &Path,
    root: &Path,
    lane: &Path,
    task: &TaskSnapshotV1,
    evidence: &[PathBuf],
    tail: Option<&ArtifactRefV1>,
    baseline: Option<&ArtifactRefV1>,
    dir: &Path,
    work: &Path,
    kind: c::LaneRetirementKind,
) -> Result<c::LaneCommand, TaskError> {
    // A payload retirement carries neither a tail nor a reference baseline
    // (its plan names no references): an intent that names one is not one.
    if kind == c::LaneRetirementKind::RetainEvidence && (tail.is_some() || baseline.is_some()) {
        return Err(rejected("maintenance_payload_tail_invalid"));
    }
    let journal = tail.map(|item| dir.join(&item.name));
    let first = baseline.map(|item| dir.join(&item.name));
    c::lifecycle_plan_kind(
        source,
        root,
        lane,
        &c::lane_owner(&task.task_id),
        evidence,
        journal
            .as_deref()
            .zip(tail.map(|item| item.sha256.as_str())),
        first
            .as_deref()
            .zip(baseline.map(|item| item.sha256.as_str())),
        dir,
        &work.join("plan"),
        kind,
    )
}
fn optional_ref(intent: &Value, key: &str) -> Result<Option<ArtifactRefV1>, TaskError> {
    match intent.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => serde_json::from_value(value.clone())
            .map(Some)
            .map_err(|_| rejected(format!("maintenance_{key}_invalid"))),
    }
}
/// The completion the saved records of an attempt establish (#160 E11a),
/// once its children ended: what the forward path publishes, what a reopen
/// recomputes to validate a published completion, and what a pass rebuilds
/// when the publication failed (F). With `observe`, the lane must still be
/// the recorded directory (or gone, for `retired`); an archived attempt is
/// validated without looking at today's lane.
/// How a lane held with `retry: none` is tried again (#160 E11a review 2,
/// M1): every hold names what reopens it. A hold nothing observable reopens
/// is `retry: operator` (runbook).
enum Hold {
    /// The retention pin and the helper digest (`hold_key`) reopen it.
    Key,
    /// These entries of the lane (`watch_entry`), compared by `watch_changed`.
    Watch(Value),
    /// Only an operator, with the records saved (runbook).
    Operator,
}
/// The key a held attempt's `retry: none` stands on (#160 E11a §32.5,
/// P2-A), once its completion validated against its records: the key the
/// completion recorded (an apply skipped for a gate seed's claim, §32.3) or
/// its intent's; and a hold whose reason is a gate seed's claim stands on
/// that claim (`gate_seed_claim: true`) whether or not the key its plan
/// started from named it (a claim made while the plan ran, §32.4 P2-1).
/// Nothing saved is rewritten: completions of either shape reopen alike.
fn hold_key_of(done: &Value, intent: &Value) -> Value {
    let mut key = done.get("hold_key").unwrap_or(&intent["hold_key"]).clone();
    if done["reason"].as_str().is_some_and(seed_claim_keep) {
        match key.as_object_mut() {
            Some(fields) => {
                fields.insert("gate_seed_claim".into(), json!(true));
            }
            None => key = json!({"gate_seed_claim": true}),
        }
    }
    key
}
/// Whether a keep reason is a gate seed's claim, in any of its forms (§31).
fn seed_claim_keep(reason: &str) -> bool {
    reason
        .split(';')
        .any(|keep| keep.split(':').next() == Some(GATE_SEED_CLAIM_PINNED))
}
fn hold_for_keep(reason: &str, watch: &Value) -> Hold {
    // §31: a gate seed's claim, in any of its forms, is held on its key
    // (the claim's pin is part of it), classified apart from the rest.
    if seed_claim_keep(reason) {
        return Hold::Key;
    }
    if reason.split([';', ':']).any(|part| {
        matches!(
            part,
            "gate_reuse_evidence_pinned"
                | "task_lane_helper_contract_unsupported"
                | "reuse_retention_payload_exceeds_plan_budget"
        )
    }) {
        Hold::Key
    } else if watch.as_array().is_some_and(|watch| !watch.is_empty()) {
        Hold::Watch(watch.clone())
    } else {
        Hold::Operator
    }
}
/// Whether any watched entry of a held lane is not as recorded.
fn watch_changed(lane: &Path, watch: &Value) -> bool {
    let Some(items) = watch.as_array() else {
        return true;
    };
    items.iter().any(|item| {
        let path = item["path"].as_str().unwrap_or_default();
        let target = if path.is_empty() {
            lane.to_path_buf()
        } else {
            lane.join(path)
        };
        match fs::symlink_metadata(&target) {
            Err(_) => item["state"] != "absent",
            Ok(meta) => {
                item["state"] == "absent"
                    || item["dev"] != meta.dev()
                    || item["ino"] != meta.ino()
                    || item["mode"] != meta.mode()
                    || item["uid"] != meta.uid()
                    || item["mtime_ns"] != meta.mtime() * 1_000_000_000 + meta.mtime_nsec()
                    || item["ctime_ns"] != meta.ctime() * 1_000_000_000 + meta.ctime_nsec()
            }
        }
    })
}
/// Where a phase of an attempt stands, from its records alone (#160 E11a
/// review 3, M-1).
enum PhaseState {
    /// Its child ended and its proof was saved.
    Proof(Value),
    /// Its child never started: the call that would start it failed, or its
    /// receipt says so (`child_started: false`).
    Unstarted(String),
    /// The runtime stopped while its child was running: what was found of it
    /// afterwards (`record_interrupted`).
    Interrupted(Value),
}
fn bound_phase_intent(
    dir: &Path,
    attempt: &str,
    phase: &str,
    expected: &c::LaneCommand,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let intent = read_bounded(
        &dir.join(file_name(attempt, &format!("{phase}-intent.json"))),
        budget,
    )?;
    let mut expected_intent = json!({"phase":phase,"argv":expected.argv,"cwd":expected.cwd});
    if let Some(limits) = intent.get("limits") {
        expected_intent["limits"] = limits.clone();
        expected_intent["argv"] = json!(limited_argv(&expected.argv, limits)?);
    }
    if intent != expected_intent {
        return Err(rejected("maintenance_command_binding"));
    }
    Ok(intent)
}
fn phase_state(
    dir: &Path,
    attempt: &str,
    phase: &str,
    expected: &c::LaneCommand,
    budget: &MaintenanceBudget,
) -> Result<PhaseState, TaskError> {
    let intent = bound_phase_intent(dir, attempt, phase, expected, budget)?;
    let named = |suffix: &str| dir.join(file_name(attempt, &format!("{phase}-{suffix}")));
    let proof = named("proof.json");
    if present(&named("not-started.json"))? && !present(&proof)? {
        let record = read_bounded(&named("not-started.json"), budget)?;
        return Ok(PhaseState::Unstarted(
            record["reason"]
                .as_str()
                .unwrap_or("not_started")
                .chars()
                .take(256)
                .collect(),
        ));
    }
    // Review 4: what a later pass found of a child whose proof was not saved,
    // or was saved without a record the child left, stands for it.
    if present(&named("interrupted.json"))? {
        let mut record = read_bounded(&named("interrupted.json"), budget)?;
        for key in ["raw", "journal", "result"] {
            if !record[key].is_null() {
                verified(dir, &record[key], budget)?;
            }
        }
        // Earlier interrupted records could copy exit fields even when only
        // the process table established the child's end.
        if record["terminated_by"] == "process_table" {
            record["outcome"] = Value::Null;
            record["exit_code"] = Value::Null;
        }
        return Ok(PhaseState::Interrupted(record));
    }
    if present(&proof)? {
        let saved = read_bounded(&proof, budget)?;
        if saved["intent"] == intent && saved["receipt"]["child_started"] == false {
            return Ok(PhaseState::Unstarted(format!(
                "child_not_started:{}",
                saved["receipt"]["outcome"].as_str().unwrap_or("unknown")
            )));
        }
        return Ok(PhaseState::Proof(phase_proof(
            dir, attempt, phase, expected, budget,
        )?));
    }
    Err(rejected(format!(
        "maintenance_{phase}_interrupted_unrecorded"
    )))
}
/// Whether a phase's saved proof lacks what its child left (#160 E11a review
/// 4): a capture cut short by the pass's stop, deadline or an I/O error. The
/// next pass records what is left (`record_interrupted`).
fn proof_incomplete(
    dir: &Path,
    attempt: &str,
    phase: &str,
    work: &Path,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    let proof = read_bounded(
        &dir.join(file_name(attempt, &format!("{phase}-proof.json"))),
        budget,
    )?;
    if proof["receipt"]["child_started"] == false {
        return Ok(false);
    }
    if ["raw", "stdout", "stderr"]
        .iter()
        .any(|key| proof[*key].is_null())
    {
        return Ok(true);
    }
    // #239 #320: a proof saved before the capture refused a supervisor record
    // that is not whole holds it as its raw record; it is no proof of the
    // child's end, and the next pass records what is left. A raw record that
    // cannot be read stops here (`?`), never counted as either.
    if whole_supervisor_record(&verified(dir, &proof["raw"], budget)?).is_none() {
        return Ok(true);
    }
    let originals: Vec<ArtifactRefV1> =
        serde_json::from_value(proof["originals"].clone()).unwrap_or_default();
    for (relative, name) in phase_files(phase) {
        if present(&work.join(relative))?
            && !originals
                .iter()
                .any(|item| item.name == file_name(attempt, name))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Saves what a lost child left under its own name; when a stopped earlier
/// save left other bytes there (a child still writing), under a name that
/// carries its digest (#160 E11a review 4, M1).
fn save_found(
    dir: &Path,
    attempt: &str,
    suffix: &str,
    bytes: &[u8],
    budget: &MaintenanceBudget,
) -> Result<ArtifactRefV1, TaskError> {
    match save_file(dir, &file_name(attempt, suffix), bytes, budget) {
        Err(TaskError::Rejected(reason)) if reason == "maintenance_record_conflict" => {
            let digest = budget.digest(bytes)?;
            save_file(
                dir,
                &file_name(attempt, &format!("{}-{suffix}", &digest[..16])),
                bytes,
                budget,
            )
        }
        other => other,
    }
}
/// #160 E11a review 3 (M-1): after the runtime stopped while a phase's child
/// was running (a restart), what is left of it is saved beside the attempt:
/// its supervisor's record, which shows whether the child's process group
/// ended, and the journal and result it left.
/// Review 6/7 (§16.1, §17): while the supervisor's record is absent or not
/// yet whole and a process of the attempt is left (`attempt_children`),
/// nothing is recorded and the attempt waits for a later pass. Returns
/// whether the record was made.
fn record_interrupted(
    dir: &Path,
    attempt: &str,
    phase: &str,
    work: &Path,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    let intent = read_bounded(
        &dir.join(file_name(attempt, &format!("{phase}-intent.json"))),
        budget,
    )?;
    let mut record = json!({"phase": phase, "terminated": false, "raw": null,
        "outcome": null, "exit_code": null, "journal": null, "result": null});
    let raw_path = work.join(format!("{phase}.supervisor.json"));
    let read_record = || -> Result<_, TaskError> {
        if !present(&raw_path)? {
            return Ok(None);
        }
        let bytes = budget.read(&raw_path, MAX_RECORD_BYTES)?;
        let whole = whole_supervisor_record(&bytes);
        Ok(Some((bytes, whole)))
    };
    let mut observed = read_record()?;
    if !matches!(observed, Some((_, Some(_)))) {
        if let children::Children::Running(_) = attempt_children(dir, attempt, work, budget)? {
            return Ok(false);
        }
        // The supervisor could have finished publishing while we inspected
        // the process table. Classify the very bytes that we will preserve.
        if let Some(settled) = read_record()? {
            observed = Some(settled);
        }
    }
    if let Some((_, Some(raw))) = &observed {
        record["terminated"] = json!(crate::domain::supervisor_termination_confirmed(
            raw,
            crate::cargo_domain::TREE_SUPERVISOR_SCHEMA,
            &intent["argv"],
        ));
        record["outcome"] = raw["outcome"].clone();
        record["exit_code"] = raw["exit_code"].clone();
    } else {
        if observed.is_some() {
            record["supervisor_record_unreadable"] = json!(true);
        } else if !present(&work.join(phase))? {
            record["never_ran"] = json!(true);
        }
        record["terminated"] = json!(true);
        record["terminated_by"] = json!("process_table");
    }
    if let Some((bytes, _)) = observed {
        record["raw"] = json!(save_found(
            dir,
            attempt,
            &format!("{phase}-interrupted-raw.json"),
            &bytes,
            budget,
        )?);
    }
    for (key, file) in [("journal", "journal.jsonl"), ("result", "result.json")] {
        let path = work.join(phase).join(file);
        if present(&path)? {
            let bytes = budget.read(&path, MAX_RECORD_BYTES)?;
            record[key] = json!(save_found(
                dir,
                attempt,
                &format!("{phase}-interrupted-{file}"),
                &bytes,
                budget,
            )?);
        }
    }
    publish(
        &dir.join(file_name(attempt, &format!("{phase}-interrupted.json"))),
        &record,
        budget,
    )?;
    Ok(true)
}
/// Whether this journal records a removal of the tail (review 3, L-1); an
/// entry found already gone (`state: absent`, review 4 L3) is none.
fn has_tail_step(journal: &[u8]) -> bool {
    journal_lines(journal)
        .map(|lines| {
            lines
                .iter()
                .any(|line| line["phase"] == "tail_step" && line["state"] != "absent")
        })
        .unwrap_or(false)
}
/// The tail left after an apply with this journal: the tail it started, the
/// one it continued with this journal added (review 3, M-4), or the one it
/// was given.
type TailLeft = Option<(Value, Vec<ArtifactRefV1>)>;
fn tail_after(
    journal: &[u8],
    journal_ref: &Value,
    carried: &TailLeft,
) -> Result<TailLeft, TaskError> {
    Ok(if has_tail_intent(journal) {
        Some((journal_ref.clone(), Vec::new()))
    } else if has_tail_resume(journal) {
        let own: ArtifactRefV1 = serde_json::from_value(journal_ref.clone())
            .map_err(|_| rejected("maintenance_apply_ref_wrong"))?;
        carried.clone().map(|(journal, mut resumed)| {
            resumed.push(own);
            (journal, resumed)
        })
    } else {
        carried.clone()
    })
}
fn has_tail_resume(journal: &[u8]) -> bool {
    journal_lines(journal)
        .map(|lines| {
            lines
                .iter()
                .any(|line| line["phase"] == "tail_resume_intent")
        })
        .unwrap_or(false)
}
/// The journals of the tail an attempt continues (#160 E11a review 3, M-4):
/// the one with its `tail_intent` and each continuation's.
fn tail_journals(intent: &Value) -> Result<(Option<ArtifactRefV1>, Vec<ArtifactRefV1>), TaskError> {
    let resumed: Vec<ArtifactRefV1> = match intent.get("tail_resume_journals") {
        None | Some(Value::Null) => Vec::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|_| rejected("maintenance_tail_resume_journals_invalid"))?,
    };
    Ok((optional_ref(intent, "tail_journal")?, resumed))
}
/// The completion the saved records of an attempt establish (#160 E11a),
/// once its children ended: what the forward path publishes, what a reopen
/// recomputes to validate a published completion, and what a pass rebuilds
/// when the publication failed (F). It reads records only, never the lane
/// as it is now (review 3, M-2): a lane that changed or went since is
/// judged when the next attempt starts.
/// #160 E11a §22.2: what a payload attempt that may have removed part of
/// the payload stands at. The payload kind is never retired over several
/// attempts (its apply needs the whole current list, and once part of it is
/// gone the source state its plan checks no longer holds): such an attempt
/// is kept with its effect, and the chain makes no other payload attempt;
/// the Task's whole-lane retirement supersedes it (§22.3).
const PAYLOAD_PARTIAL: &str = "payload_partial_awaiting_whole_lane";
fn finish(
    dir: &Path,
    task: &TaskSnapshotV1,
    lane: &Path,
    intent_bytes: &[u8],
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let mut done = finish_attempt(dir, task, lane, intent_bytes, budget)?;
    if done["kind"] == c::LaneRetirementKind::RetainEvidence.as_str()
        && done["status"] == "kept"
        && done["partial_effect_possible"] == true
        && done["work_retained"] != true
        && done["apply_outcome"] != "lane_absent"
    {
        done["stop_reason"] = done["reason"].take();
        done["reason"] = json!(PAYLOAD_PARTIAL);
        done["retry"] = json!("none");
        let fields = done.as_object_mut().expect("completion object");
        for key in [
            "next_attempt_after_unix_ms",
            "transient",
            "transient_exhausted",
            "hold_watch",
            "tail_journal",
            "tail_resume_journals",
        ] {
            fields.remove(key);
        }
    }
    Ok(done)
}
fn finish_attempt(
    dir: &Path,
    task: &TaskSnapshotV1,
    lane: &Path,
    intent_bytes: &[u8],
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let intent: Value =
        serde_json::from_slice(intent_bytes).map_err(|_| rejected("maintenance_intent_invalid"))?;
    let kind = record_kind(&intent)?;
    let attempt = intent["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    let root = Path::new(
        intent["lanes_root"]
            .as_str()
            .ok_or_else(|| rejected("maintenance_root_missing"))?,
    );
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    let source = Path::new(&task.request.source.repository);
    let refs: Vec<ArtifactRefV1> = serde_json::from_value(intent["evidence"].clone())
        .map_err(|_| rejected("maintenance_evidence_invalid"))?;
    let evidence: Vec<_> = refs.iter().map(|r| dir.join(&r.name)).collect();
    let (tail, resumed) = tail_journals(&intent)?;
    let baseline = optional_ref(&intent, "reference_baseline")?;
    for item in tail.iter().chain(resumed.iter()).chain(baseline.iter()) {
        budget.verify_ref(dir, item)?;
    }
    let prior = intent["no_progress_streak_before"]
        .as_u64()
        .ok_or_else(|| rejected("maintenance_intent_invalid"))?;
    let stalled_before = intent["stalled_attempts_before"]
        .as_u64()
        .ok_or_else(|| rejected("maintenance_intent_invalid"))?;
    // #160 E11a review 2 (M7): the attempt is completed with the constants
    // its own record names, not today's.
    let hold_after = intent["policy"]["no_progress_hold_after"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or_else(|| rejected("maintenance_intent_policy_invalid"))?;
    let previous_listing = &intent["previous_listing"];
    let carried_journals: Vec<Vec<u8>> = tail
        .iter()
        .chain(resumed.iter())
        .map(|item| budget.verify_ref(dir, item))
        .collect::<Result<_, _>>()?;
    let mut done = json!({"schema":kind_schema(kind),"kind":kind.as_str(),"attempt":attempt,
        "intent_sha256":budget.digest(intent_bytes)?,"status":"kept","by":"sweep","lane":lane,
        "acceptance_eligible":false,"release_proof":false});
    // #160 E11a review 3: however an attempt ends short of `retired`, the
    // tail it continued (with every continuation's journal, M-4) is carried
    // on, as is the plan whose references later plans take their digests
    // from (review 8). Every hold names what reopens it (review 2 M1), and
    // only attempts stopped by a lasting cause count toward the stall cap
    // (review 3 M-3).
    // Review 4 (M2, L4): the rest of the policy the attempt was made under.
    let policy = |key: &str| {
        intent["policy"][key]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| rejected("maintenance_intent_policy_invalid"))
    };
    let (transient_after, backoff_base, backoff_max, resume_cap) = (
        policy("transient_hold_after")?,
        policy("backoff_base_ms")?,
        policy("backoff_max_ms")?,
        policy("tail_resume_cap")?,
    );
    let started_ms: u64 = attempt
        .split('-')
        .next()
        .and_then(|ms| ms.parse().ok())
        .ok_or_else(|| rejected("maintenance_attempt_invalid"))?;
    let transient_before = &intent["transient_before"];
    let watch_or_operator = |watch: &Value| {
        if watch.as_array().is_some_and(|w| !w.is_empty()) {
            Hold::Watch(watch.clone())
        } else {
            Hold::Operator
        }
    };
    let settle = |done: &mut Value,
                  streak: u64,
                  progressed: bool,
                  counted: bool,
                  tail_left: TailLeft,
                  terminal: Option<Hold>,
                  streak_watch: &Value| {
        done["no_progress_streak"] = json!(streak);
        done["progressed"] = json!(progressed);
        done["stalled_attempts"] = json!(if progressed {
            0
        } else {
            stalled_before + u64::from(counted)
        });
        let passing = !progressed && !counted && terminal.is_none();
        let mut hold = terminal;
        if hold.is_none() && streak >= hold_after {
            hold = Some(watch_or_operator(streak_watch));
        }
        // Review 4 (M2): an attempt stopped by a passing cause. The same
        // cause in a row spaces the next attempt (doubling) and, past
        // `transient_hold_after` of them, holds the lane on the cause's
        // observation, or for an operator when it has none.
        if passing {
            let cause = done["reason"]
                .as_str()
                .unwrap_or("unknown")
                .split(':')
                .next()
                .unwrap_or("unknown")
                .to_owned();
            let in_a_row = if transient_before["cause"] == cause.as_str() {
                transient_before["streak"].as_u64().unwrap_or(0) + 1
            } else {
                1
            };
            let delay = backoff_base
                .saturating_mul(1u64 << (in_a_row - 1).min(32))
                .min(backoff_max);
            done["transient"] = json!({"cause": cause, "streak": in_a_row});
            done["next_attempt_after_unix_ms"] = json!(started_ms.saturating_add(delay));
            if hold.is_none() && in_a_row >= transient_after {
                done["transient_exhausted"] = json!(true);
                hold = Some(watch_or_operator(streak_watch));
            }
        }
        // Review 4 (L4): a tail continued too many times waits for an
        // operator.
        if hold.is_none()
            && tail_left
                .as_ref()
                .is_some_and(|(_, resumed)| resumed.len() as u64 >= resume_cap)
        {
            done["tail_resumes_exhausted"] = json!(true);
            hold = Some(Hold::Operator);
        }
        done["retry"] = json!(match &hold {
            Some(Hold::Operator) => "operator",
            Some(_) => "none",
            None if tail_left.is_some() => "tail",
            None => "fresh_plan",
        });
        if let Some(Hold::Watch(watch)) = hold {
            done["hold_watch"] = watch;
        }
        if let Some((journal, resumed)) = tail_left {
            done["tail_journal"] = journal;
            if !resumed.is_empty() {
                done["tail_resume_journals"] = json!(resumed);
            }
        }
    };
    let carried = tail.as_ref().map(|item| (json!(item), resumed.clone()));
    if let Some(item) = &baseline {
        done["reference_baseline"] = json!(item);
    }
    if !previous_listing.is_null() {
        done["applied_listing"] = previous_listing.clone();
    }
    // Review 3 (M-2): the lane was found gone when this attempt started; it
    // ran no child. Its tail's records decide whether the lane is retired.
    if intent["phase"] == "lane_absent" {
        let journals: Vec<&[u8]> = carried_journals.iter().map(Vec::as_slice).collect();
        if kind == c::LaneRetirementKind::RetainEvidence {
            // §21.2-3: a payload retirement keeps the lane; its lane gone is
            // never one, whatever an operator released (held for an
            // operator; once released, kept for good with what reopens it).
            done["apply_outcome"] = json!("lane_absent");
            done["partial_effect_possible"] = json!(true);
            if intent["released_absent"] == true {
                done["reason"] = json!("task_lane_payload_lane_gone");
                settle(
                    &mut done,
                    prior,
                    false,
                    true,
                    None,
                    Some(Hold::Key),
                    &Value::Null,
                );
            } else {
                done["reason"] = json!("task_lane_absent_unconfirmed");
                settle(
                    &mut done,
                    prior,
                    false,
                    false,
                    None,
                    Some(Hold::Operator),
                    &Value::Null,
                );
            }
            return Ok(done);
        }
        if whole_lane_closed(&journals)? {
            done["status"] = json!("retired");
            done["retired_by"] = json!("tail_steps");
            done["cold_release_recorded"] = json!(false);
        } else if intent["released_absent"] == true {
            // Review 5 (M2): released by an operator with the lane's path
            // empty (no directory of the recorded identity, no other).
            done["status"] = json!("retired");
            done["retired_by"] = json!("operator_release");
            done["cold_release_recorded"] = json!(false);
        } else {
            done["apply_outcome"] = json!("lane_absent");
            done["reason"] = json!("task_lane_absent_unconfirmed");
            done["partial_effect_possible"] = json!(true);
            settle(
                &mut done,
                prior,
                false,
                false,
                carried,
                Some(Hold::Operator),
                &Value::Null,
            );
        }
        return Ok(done);
    }
    let plan_command = plan_command(
        source,
        root,
        lane,
        task,
        &evidence,
        tail.as_ref(),
        baseline.as_ref(),
        dir,
        &work,
        kind,
    )?;
    let plan_journal_effect = |bytes: &[u8]| {
        journal_lines(bytes).map_or(true, |lines| {
            lines.iter().any(|line| line["phase"] == "intent")
        })
    };
    let planned = match phase_state(dir, attempt, "plan", &plan_command, budget)? {
        PhaseState::Proof(proof) => proof,
        // Review 3 (M-1): a plan is read-only. One that never started, or
        // whose run the runtime lost, is closed for a fresh plan unless its
        // journal holds an intent.
        state => {
            let reason = match &state {
                PhaseState::Unstarted(reason) => format!("plan_unbound_retry:{reason}"),
                PhaseState::Interrupted(record) => {
                    if !record["journal"].is_null()
                        && plan_journal_effect(&verified(dir, &record["journal"], budget)?)
                    {
                        return Err(rejected("maintenance_plan_journal_effect"));
                    }
                    // Review 5 (L2): a plan child not known to have ended
                    // keeps its work directory.
                    if record["terminated"] != true {
                        done["work_retained"] = json!(true);
                    }
                    "plan_unbound_retry:interrupted".into()
                }
                PhaseState::Proof(_) => unreachable!(),
            };
            done["plan_outcome"] = json!("unbound");
            done["reason"] = json!(reason);
            done["partial_effect_possible"] = json!(false);
            settle(&mut done, prior, false, false, carried, None, &Value::Null);
            return Ok(done);
        }
    };
    done["plan"] = json!(reference(
        dir,
        &file_name(attempt, "plan-proof.json"),
        budget
    )?);
    let receipt = &planned["receipt"];
    if !(receipt["outcome"] == "exited" && receipt["exit_code"] == 0) {
        // #160 E11a review 2 (M4, H2): a plan is read-only. Its journal must
        // hold no intent; then its end is closed whatever it was.
        let originals: Vec<ArtifactRefV1> = serde_json::from_value(planned["originals"].clone())
            .map_err(|_| rejected("maintenance_plan_originals_invalid"))?;
        // A journal the plan wrote and this attempt did not save cannot
        // show that it holds no intent (the work directory is there until
        // the completion is published).
        let saved_journal = originals
            .iter()
            .any(|item| item.name == file_name(attempt, "plan-journal.jsonl"));
        if !saved_journal && present(&work.join("plan/journal.jsonl"))? {
            return Err(rejected("maintenance_plan_journal_unsaved"));
        }
        for item in &originals {
            if item.name == file_name(attempt, "plan-journal.jsonl")
                && plan_journal_effect(&budget.verify_ref(dir, item)?)
            {
                return Err(rejected("maintenance_plan_journal_effect"));
            }
        }
        done["partial_effect_possible"] = json!(false);
        let stop = (receipt["exit_code"] == 78)
            .then(|| readonly_plan_stop(dir, attempt, &planned, &plan_command, budget, kind).ok())
            .flatten();
        if let Some(stop) = stop {
            done["plan_outcome"] = json!(stop.outcome);
            done["reason"] = json!(stop.reason);
            settle(&mut done, prior, false, false, carried, None, &Value::Null);
        } else if receipt["outcome"] == "exited" && receipt["exit_code"] == 2 {
            // A helper whose arguments do not include this contract's
            // (argparse usage error): an older helper. Tried again when the
            // helper changes.
            done["plan_outcome"] = json!("helper_rejected_arguments");
            done["reason"] = json!("task_lane_helper_contract_unsupported");
            settle(
                &mut done,
                prior,
                false,
                true,
                carried,
                Some(Hold::Key),
                &Value::Null,
            );
        } else {
            done["plan_outcome"] = json!("unbound");
            done["reason"] = json!(format!(
                "plan_unbound_retry:{}:{}",
                receipt["outcome"].as_str().unwrap_or("unknown"),
                receipt["exit_code"]
            ));
            settle(&mut done, prior, false, false, carried, None, &Value::Null);
        }
        return Ok(done);
    }
    let plan_ref = reference(dir, &file_name(attempt, "plan.json"), budget)?;
    let plan = budget.verify_ref(dir, &plan_ref)?;
    let (parsed, digest, kept) = super::read_plan_bounded_kind(
        &dir.join(file_name(attempt, "plan.json")),
        &verified(dir, &planned["stdout"], budget)?,
        lane,
        dir,
        &refs,
        true,
        budget,
        kind,
    )
    .map_err(rejected)?;
    if parsed != plan {
        return Err(rejected("maintenance_saved_plan_changed"));
    }
    done["plan_sha256"] = json!(digest);
    done["plan_file"] = json!(plan_ref);
    let plan_value = serde_json::from_slice::<Value>(&plan).unwrap_or_default();
    if let Some(reason) = kept {
        if present(&dir.join(file_name(attempt, "apply-intent.json")))? {
            return Err(rejected("maintenance_kept_unconfirmed"));
        }
        // A lasting cause (a terminal keep, or an OS refusal the plan met,
        // review 3 M-3) holds the lane with what reopens it.
        let lasting = terminal_keep(&reason) || counts_toward_hold(&reason);
        let hold = lasting.then(|| hold_for_keep(&reason, &plan_value["keeps"][0]["watch"]));
        // §32.5 (P2-A): the completion keeps its shape (no key of its own);
        // the key such a hold stands on is completed from its validated
        // reason when a pass decides whether it reopens (`hold_key_of`).
        done["reason"] = json!(reason);
        settle(
            &mut done,
            prior,
            false,
            lasting,
            carried,
            hold,
            &plan_value["keeps"][0]["watch"],
        );
        return Ok(done);
    }
    // A plan that names this lane is the baseline of the plans after it
    // (its references: the whole-lane kind's).
    if baseline.is_none() && tail.is_none() && kind == c::LaneRetirementKind::WholeLane {
        done["reference_baseline"] = json!(plan_ref);
    }
    let listing = plan_value["actions"][0]["inventory"].clone();
    let this_listing = listing
        .is_object()
        .then(|| json!({"entries": listing["entries"], "complete": listing["complete"]}));
    let not_started = |done: &mut Value, reason: String| {
        done["apply_outcome"] = json!("not_started");
        done["reason"] = json!(reason);
        done["partial_effect_possible"] = json!(false);
        settle(
            done,
            prior,
            false,
            false,
            carried.clone(),
            None,
            &Value::Null,
        );
    };
    // #160 E11a review 1, review 2 (M5): an apply whose child never started
    // (no intent, or no launch record after it) removed nothing. Review 3
    // (L-3): an apply skipped because the helper changed since the plan.
    if !present(&dir.join(file_name(attempt, "apply-launch.json")))? {
        let skipped = dir.join(file_name(attempt, "apply-skipped.json"));
        let skipped = if present(&skipped)? {
            read_bounded(&skipped, budget)?
        } else {
            Value::Null
        };
        let reason = skipped["reason"]
            .as_str()
            .unwrap_or("maintenance_apply_not_started")
            .to_owned();
        // §32.3: skipped for a gate seed's claim: held on the key the skip
        // recorded (`retry: none`), as the helper's keep would be.
        if reason == GATE_SEED_CLAIM_PINNED {
            done["apply_outcome"] = json!("not_started");
            done["reason"] = json!(reason);
            done["partial_effect_possible"] = json!(false);
            done["hold_key"] = skipped["hold_key"].clone();
            settle(
                &mut done,
                prior,
                false,
                true,
                carried,
                Some(Hold::Key),
                &Value::Null,
            );
            return Ok(done);
        }
        not_started(&mut done, reason);
        return Ok(done);
    }
    let apply_command = c::lifecycle_apply_kind(
        source,
        &work.join("plan/plan.json"),
        &digest,
        dir,
        &work.join("apply"),
        kind,
    )?;
    let journal_name = file_name(attempt, "journal.jsonl");
    // Where the apply's end and its journal and result are read from: its
    // proof, or what was found of it after the runtime lost it (review 3,
    // M-1), once its process group is known to have ended.
    let operator = |done: &mut Value, outcome: &str, reason: &str, tail_left: TailLeft| {
        done["apply_outcome"] = json!(outcome);
        done["reason"] = json!(reason);
        done["partial_effect_possible"] = json!(true);
        settle(
            done,
            prior,
            false,
            false,
            tail_left,
            Some(Hold::Operator),
            &Value::Null,
        );
    };
    let before_effect = |done: &mut Value| {
        done["apply_outcome"] = json!("interrupted_before_effect");
        done["reason"] = json!("maintenance_apply_interrupted_before_effect");
        done["partial_effect_possible"] = json!(false);
        settle(
            done,
            prior,
            false,
            false,
            carried.clone(),
            None,
            &Value::Null,
        );
    };
    let (exited_zero, outcome, journal_ref, result_ref) =
        match phase_state(dir, attempt, "apply", &apply_command, budget)? {
            PhaseState::Unstarted(reason) => {
                not_started(&mut done, format!("maintenance_apply_not_started:{reason}"));
                return Ok(done);
            }
            PhaseState::Proof(applied) => {
                done["apply"] = json!(reference(
                    dir,
                    &file_name(attempt, "apply-proof.json"),
                    budget
                )?);
                let receipt = &applied["receipt"];
                if receipt["exit_code"] == 78 {
                    let reason = format!(
                        "apply_refused:{}",
                        apply_refused_before_effect(dir, attempt, &applied, budget)?
                    );
                    if present(&dir.join(&journal_name))? {
                        done["journal"] = json!(reference(dir, &journal_name, budget)?);
                    }
                    let counted = counts_toward_hold(&reason);
                    done["apply_outcome"] = json!("refused_before_effect");
                    done["reason"] = json!(reason);
                    done["partial_effect_possible"] = json!(false);
                    settle(
                        &mut done,
                        prior + u64::from(counted),
                        false,
                        counted,
                        carried,
                        None,
                        &Value::Null,
                    );
                    return Ok(done);
                }
                // Review 5 (M1): whether the child exited 0 is what its
                // supervisor recorded (a stop may come after its own exit).
                let raw = &receipt["supervisor"];
                let exited_zero = raw["outcome"] == "exited" && raw["exit_code"] == 0;
                let result_name = file_name(attempt, "result.json");
                let result_ref = if exited_zero || present(&dir.join(&result_name))? {
                    Some(json!(reference(dir, &result_name, budget)?))
                } else {
                    None
                };
                // Review 4 (High): an apply that did not exit 0 may have
                // stopped before its journal; without one it removed nothing.
                let journal_ref = if exited_zero || present(&dir.join(&journal_name))? {
                    Some(json!(reference(dir, &journal_name, budget)?))
                } else {
                    None
                };
                (
                    exited_zero,
                    receipt["outcome"].as_str().unwrap_or("unknown").to_owned(),
                    journal_ref,
                    result_ref,
                )
            }
            PhaseState::Interrupted(record) => {
                done["apply_interrupted"] = json!(reference(
                    dir,
                    &file_name(attempt, "apply-interrupted.json"),
                    budget
                )?);
                let journal_ref = (!record["journal"].is_null()).then(|| record["journal"].clone());
                if record["never_ran"] == true {
                    not_started(&mut done, "maintenance_apply_not_started:never_ran".into());
                    return Ok(done);
                }
                if record["terminated"] != true {
                    // The child's process group may still be there: its work
                    // stays, and the tail it may have started or continued is
                    // carried on (review 4, M4).
                    let tail_left = match &journal_ref {
                        Some(item) => tail_after(&verified(dir, item, budget)?, item, &carried)?,
                        None => carried.clone(),
                    };
                    done["work_retained"] = json!(true);
                    operator(
                        &mut done,
                        "interrupted_unconfirmed",
                        "task_lane_apply_interrupted_unconfirmed",
                        tail_left,
                    );
                    return Ok(done);
                }
                let exited_zero = record["outcome"] == "exited" && record["exit_code"] == 0;
                (
                    exited_zero,
                    format!(
                        "interrupted:{}",
                        record["outcome"].as_str().unwrap_or("unknown")
                    ),
                    journal_ref,
                    (!record["result"].is_null()).then(|| record["result"].clone()),
                )
            }
        };
    let Some(journal_ref) = journal_ref else {
        before_effect(&mut done);
        return Ok(done);
    };
    // Review 2 (M2): later listings compare with this one, the last that an
    // apply ran on.
    if let Some(listing) = &this_listing {
        done["applied_listing"] = listing.clone();
    }
    let journal = verified(dir, &journal_ref, budget)?;
    done["journal"] = journal_ref.clone();
    let effects = journal_lines(&journal).map_or(true, |lines| {
        lines.iter().any(|line| line["phase"] == "intent")
    });
    // §21.2-3: a payload retirement has no tail; a journal of one that
    // names it is not one.
    if kind == c::LaneRetirementKind::RetainEvidence && super::tail_started(&journal) {
        return Err(rejected("maintenance_payload_tail_unbound"));
    }
    // The tail this apply started, or the one it was continuing with this
    // continuation's journal added (review 3, M-4).
    let tail_left = tail_after(&journal, &journal_ref, &carried)?;
    // Review 5 (M1): an apply known to have ended removed only what its plan
    // listed; one that stopped before its tail is planned afresh.
    let stopped_before_tail = |done: &mut Value, tail_left: TailLeft| {
        done["apply_outcome"] = json!("stopped_before_tail");
        done["reason"] = json!(format!("maintenance_apply_stopped:{outcome}"));
        done["partial_effect_possible"] = json!(true);
        settle(done, prior, false, false, tail_left, None, &Value::Null);
    };
    if !exited_zero {
        if !super::tail_started(&journal) {
            // An apply stopped, lost or failed before its tail.
            if effects {
                stopped_before_tail(&mut done, tail_left);
            } else {
                before_effect(&mut done);
            }
            return Ok(done);
        }
        // Review 9: confirmed ended while removing the identity skeleton.
        // Review 3 (L-1): it progressed only if this apply recorded a
        // removal of it.
        if let Some(result) = &result_ref {
            done["result"] = result.clone();
        }
        let progressed = has_tail_step(&journal);
        done["apply_outcome"] = json!("stopped_in_tail");
        done["reason"] = json!(format!("maintenance_lane_tail_stopped:{outcome}"));
        done["partial_effect_possible"] = json!(true);
        settle(
            &mut done,
            if progressed { 0 } else { prior },
            progressed,
            false,
            tail_left,
            None,
            &Value::Null,
        );
        return Ok(done);
    }
    let Some(result_ref) = result_ref else {
        // An interrupted apply that exited 0 and left no result.
        stopped_before_tail(&mut done, tail_left);
        return Ok(done);
    };
    let result = verified(dir, &result_ref, budget)?;
    done["result"] = result_ref;
    match applied_outcome(
        &plan,
        &result,
        &journal,
        &carried_journals,
        source,
        budget,
        kind,
    )? {
        Applied::Retired => {
            done["status"] = json!(retired_status(kind));
        }
        Applied::Kept(mut fields) => {
            // Review 2: progress is a planned listing that shrinks; a whole
            // listing no smaller than the last whole one an apply ran on is
            // no progress, whatever this apply removed.
            if fields["apply_outcome"] == "progressed"
                && listing["complete"] == true
                && previous_listing["complete"] == true
                && listing["entries"].as_u64() >= previous_listing["entries"].as_u64()
            {
                fields["apply_outcome"] = json!("no_progress");
                fields["reason"] = json!("task_lane_retire_no_progress:listing_not_decreasing");
                fields["watch"] = fields["lane_watch"].clone();
            }
            let progressed = fields["apply_outcome"] == "progressed";
            let counted =
                !progressed && counts_toward_hold(fields["reason"].as_str().unwrap_or(""));
            let streak = if progressed {
                0
            } else {
                prior + u64::from(counted)
            };
            for key in [
                "apply_outcome",
                "stop",
                "reason",
                "removed_entries",
                "removed_allocated_bytes",
                "deferred_directories",
                "partial_effect_possible",
            ] {
                done[key] = fields[key].clone();
            }
            let tail_left = if fields["tail_pending"] == true {
                tail_left
            } else {
                None
            };
            settle(
                &mut done,
                streak,
                progressed,
                counted,
                tail_left,
                None,
                &fields["watch"],
            );
        }
    }
    Ok(done)
}
/// The one completion of a whole-lane retirement (#160 E11a §32.5, P1-B),
/// taken by every path: an apply that exited 0 (`applied_outcome`, the
/// forward path, a reopen's validation and the rebuild of a lost
/// publication), the verification's own retirement (`canonical_verify`)
/// and a lane found gone (`finish`, `lane_absent`). The tail's records, in
/// the journal with its `tail_intent` and every continuation's after it,
/// show the skeleton gone (review 2 H3, review 3 M-2/M-4): a `tail_step` of
/// each recorded entry, and of the root (`path: ""`) its own confirmed
/// removal through the tombstone its `tail_intent` named (§32.5): never the
/// root found absent (§32.4 P1-2), nor a step without that tombstone (a
/// record of contract v1). Records only; whether the lane's name is empty
/// is observed by the caller.
pub(super) fn whole_lane_closed(journals: &[&[u8]]) -> Result<bool, TaskError> {
    let mut recorded: Option<Vec<Value>> = None;
    let mut steps = std::collections::BTreeSet::new();
    let mut root_steps = Vec::new();
    for journal in journals {
        for line in journal_lines(journal)? {
            match line["phase"].as_str() {
                Some("tail_intent") => recorded = line["entries"].as_array().cloned(),
                Some("tail_step") => {
                    if let Some(path) = line["path"].as_str() {
                        steps.insert(path.to_owned());
                        if path.is_empty() && line.get("state").is_none() {
                            root_steps.push(line["tombstone"].clone());
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let Some(entries) = recorded else {
        return Ok(false);
    };
    // §32.2 (review L1): the root's removal is recorded too, last.
    let tombstone = entries
        .last()
        .filter(|root| root["path"] == "")
        .and_then(|root| root["tombstone"].as_str())
        .filter(|name| name.starts_with('.') && !name.contains('/'));
    Ok(
        tombstone.is_some_and(|name| root_steps.iter().any(|step| step == name))
            && entries.iter().all(|entry| {
                entry["path"]
                    .as_str()
                    .is_some_and(|path| steps.contains(path))
            }),
    )
}
/// The attempt's intent names this Task, its recorded decision, its lane
/// and its recorded evidence; returns the lane.
fn checked_intent(
    dir: &Path,
    task: &TaskSnapshotV1,
    intent: &Value,
    budget: &MaintenanceBudget,
) -> Result<PathBuf, TaskError> {
    let attempt = intent["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    if attempt.split('-').count() != 3
        || !attempt
            .split('-')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(rejected("maintenance_attempt_invalid"));
    }
    let sequence = intent["decision_sequence"]
        .as_u64()
        .ok_or_else(|| rejected("maintenance_sequence_invalid"))?;
    let digest = task
        .events
        .iter()
        .find(|e| e.sequence == sequence)
        .map(|e| e.next_state_digest.as_str());
    let root = Path::new(
        intent["lanes_root"]
            .as_str()
            .ok_or_else(|| rejected("maintenance_root_missing"))?,
    );
    let lane_name = lane_name_in(dir, task);
    let lane = root.join(&lane_name);
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    if record_kind(intent).is_err()
        || !matches!(intent["phase"].as_str(), Some("plan" | "lane_absent"))
        || intent["task_id"] != task.task_id
        || intent["source"] != json!(task.request.source)
        || intent["owner"] != c::lane_owner(&task.task_id)
        || sequence > task.sequence
        || digest.is_none()
        || digest != intent["state_digest"].as_str()
        || intent["lane"].as_str() != lane.to_str()
        || intent["work"].as_str() != work.to_str()
    {
        return Err(rejected("maintenance_identity_mismatch"));
    }
    let refs: Vec<ArtifactRefV1> = serde_json::from_value(intent["evidence"].clone())
        .map_err(|_| rejected("maintenance_evidence_invalid"))?;
    let stored = super::super::artifact_refs(task)?;
    if refs.is_empty() || refs.iter().any(|r| !stored.contains(r)) {
        return Err(rejected("maintenance_evidence_not_recorded"));
    }
    for item in &stored {
        budget.verify_ref(dir, item)?;
    }
    let manifest = refs
        .iter()
        .find(|r| r.name == "lane-create.stdout")
        .ok_or_else(|| rejected("maintenance_manifest_missing"))?;
    c::created_lane(
        &budget.verify_ref(dir, manifest)?,
        root,
        &lane_name,
        &task.request.source.commit,
        &c::lane_owner(&task.task_id),
    )?;
    Ok(lane)
}
fn validate_records(
    dir: &Path,
    task: &TaskSnapshotV1,
    intent_path: &Path,
    result_path: &Path,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let intent_bytes = budget.read(intent_path, MAX_RECORD_BYTES)?;
    let intent: Value = serde_json::from_slice(&intent_bytes)
        .map_err(|_| rejected("maintenance_intent_invalid"))?;
    let lane = checked_intent(dir, task, &intent, budget)?;
    let attempt = intent["attempt"].as_str().unwrap_or_default();
    let root = Path::new(intent["lanes_root"].as_str().unwrap_or_default());
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    let source = Path::new(&task.request.source.repository);
    let refs: Vec<ArtifactRefV1> = serde_json::from_value(intent["evidence"].clone())
        .map_err(|_| rejected("maintenance_evidence_invalid"))?;
    let kind = record_kind(&intent)?;
    let done = read_bounded(result_path, budget)?;
    if record_kind(&done).ok() != Some(kind)
        || done["attempt"] != attempt
        || done["intent_sha256"] != budget.digest(&intent_bytes)?
    {
        return Err(rejected("maintenance_completion_unbound"));
    }
    // §32.5 (P2-B): a completion invalidated for re-verification stands on
    // the original it saved, bound to the same intent.
    if done["by"] == "invalidation" {
        validate_invalidation(dir, attempt, &done, budget)?;
        return Ok(done);
    }
    // §32.5 (P1-B): a retirement recorded under another contract (v1, or
    // before #160 E11a) is not taken; it is held for an operator.
    if is_retired(&done) && !current_contract(&intent) {
        return Err(rejected("maintenance_completion_contract_superseded"));
    }
    // #160 E11a: an attempt that records its no-progress count is complete
    // exactly as its saved records establish (`finish`).
    if intent.get("no_progress_streak_before").is_some() {
        if !intent["no_progress_streak_before"].is_u64()
            || finish(dir, task, &lane, &intent_bytes, budget)? != done
        {
            return Err(rejected("maintenance_completion_unbound"));
        }
        return Ok(done);
    }
    // Attempts recorded before #160 E11a (no `no_progress_streak_before`),
    // which Task stores still hold (current caller: their archives and
    // completions, validated on every pass of those Tasks). Deletion
    // condition: no store holds such an attempt. Diagnostic records only.
    // A kept attempt whose apply stopped at its deadline (#195).
    let deadline_kept = done["status"] == "kept" && done["apply_outcome"] == "deadline_reached";
    for phase in ["plan", "apply"] {
        if phase == "apply" && done["status"] == "kept" && !deadline_kept {
            continue;
        }
        if done[phase]["name"] != file_name(attempt, &format!("{phase}-proof.json")) {
            return Err(rejected("maintenance_phase_ref_wrong"));
        }
        verified(dir, &done[phase], budget)?;
    }
    let paths: Vec<_> = refs.iter().map(|r| dir.join(&r.name)).collect();
    let legacy_plan = c::lifecycle_plan_kind(
        source,
        root,
        &lane,
        &c::lane_owner(&task.task_id),
        &paths,
        None,
        None,
        dir,
        &work.join("plan"),
        kind,
    )?;
    let planned = phase_proof(dir, attempt, "plan", &legacy_plan, budget)?;
    if planned["receipt"]["exit_code"] != 0 || planned["receipt"]["outcome"] != "exited" {
        // Before #160 E11a a plan ended otherwise only at its read-only budget.
        if planned["receipt"]["exit_code"] != 78 {
            return Err(rejected("maintenance_termination_unconfirmed"));
        }
        let stop = readonly_plan_stop(dir, attempt, &planned, &legacy_plan, budget, kind)?;
        if done["status"] != "kept"
            || done["plan_outcome"] != stop.outcome
            || done["reason"] != stop.reason
            || done["retry"] != "fresh_plan"
            || done["partial_effect_possible"] != false
            || done["acceptance_eligible"] != false
            || done["release_proof"] != false
            || ["plan_file", "plan_sha256", "apply", "result", "journal"]
                .iter()
                .any(|field| done.get(field).is_some())
        {
            return Err(rejected("maintenance_plan_budget_completion_unbound"));
        }
        return Ok(done);
    }
    if done["plan_file"]["name"] != file_name(attempt, "plan.json") {
        return Err(rejected("maintenance_plan_ref_wrong"));
    }
    let plan = verified(dir, &done["plan_file"], budget)?;
    let plan_path = dir.join(file_name(attempt, "plan.json"));
    let stdout = verified(dir, &planned["stdout"], budget)?;
    let (parsed, digest, kept) =
        // Plans of attempts recorded before #160 E11a name no contract.
        // Current caller: those attempts in stores where master tried the
        // retirement; deletion condition: no such store is left.
        super::read_plan_bounded_kind(&plan_path, &stdout, &lane, dir, &refs, false, budget, kind)
            .map_err(rejected)?;
    if parsed != plan {
        return Err(rejected("maintenance_saved_plan_changed"));
    }
    if deadline_kept {
        if kept.is_some()
            || done["retry"] != "fresh_plan"
            || done["reason"] != "maintenance_deadline_reached"
            || done["partial_effect_possible"] != true
            || done["acceptance_eligible"] != false
            || done["release_proof"] != false
        {
            return Err(rejected("maintenance_kept_unconfirmed"));
        }
        legacy_apply_proof(
            dir,
            attempt,
            &c::lifecycle_apply_kind(
                source,
                &work.join("plan/plan.json"),
                &digest,
                dir,
                &work.join("apply"),
                kind,
            )?,
            budget,
        )?;
        for (key, suffix) in [("result", "result.json"), ("journal", "journal.jsonl")] {
            if done[key]["name"] != file_name(attempt, suffix) {
                return Err(rejected("maintenance_apply_ref_wrong"));
            }
        }
        if !interrupted_at_deadline(
            &plan,
            &verified(dir, &done["result"], budget)?,
            &verified(dir, &done["journal"], budget)?,
            source,
            budget,
            kind,
        )? {
            return Err(rejected("maintenance_kept_unconfirmed"));
        }
    } else if done["status"] == "kept" {
        if kept.is_none() || present(&dir.join(file_name(attempt, "apply-intent.json")))? {
            return Err(rejected("maintenance_kept_unconfirmed"));
        }
    } else if done["status"] == retired_status(kind) {
        if kept.is_some() {
            return Err(rejected("maintenance_apply_without_plan"));
        }
        legacy_apply_proof(
            dir,
            attempt,
            &c::lifecycle_apply_kind(
                source,
                &work.join("plan/plan.json"),
                &digest,
                dir,
                &work.join("apply"),
                kind,
            )?,
            budget,
        )?;
        for (key, suffix) in [("result", "result.json"), ("journal", "journal.jsonl")] {
            if done[key]["name"] != file_name(attempt, suffix) {
                return Err(rejected("maintenance_apply_ref_wrong"));
            }
        }
        retired_legacy(
            &plan,
            &verified(dir, &done["result"], budget)?,
            &verified(dir, &done["journal"], budget)?,
            source,
            budget,
            kind,
        )?;
        if kind == c::LaneRetirementKind::WholeLane && present(&lane)? {
            return Err(rejected("maintenance_retired_lane_present"));
        }
        // §22.4: a payload retirement keeps the directory it was made for.
        if kind == c::LaneRetirementKind::RetainEvidence {
            validate_retired_lane(&lane, recorded_identity(&intent), kind)?;
        }
    } else {
        return Err(rejected("maintenance_completion_unknown"));
    }
    Ok(done)
}
/// An apply of an attempt recorded before #160 E11a: one that exited 0, as
/// those records were validated then.
fn legacy_apply_proof(
    dir: &Path,
    attempt: &str,
    expected: &c::LaneCommand,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let proof = phase_proof(dir, attempt, "apply", expected, budget)?;
    if proof["receipt"]["outcome"] != "exited" || proof["receipt"]["exit_code"] != 0 {
        return Err(rejected("maintenance_termination_unconfirmed"));
    }
    Ok(())
}
fn present(path: &Path) -> Result<bool, TaskError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}
fn validate_finished(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    validate_records(
        dir,
        task,
        &dir.join(INTENT),
        &dir.join(SWEEP_SIDECAR),
        budget,
    )
}
/// #160 E11a review 2: the archived attempts of a Task's lane retirement are
/// sealed, once validated, in an append-only chain: each line names one
/// archive's intent and result by digest and the digest of the line before
/// it. A pass checks the chain's links and the newest sealed archive, not
/// every archive again: the cost of a pass does not grow with the number of
/// attempts (which `MAX_LANE_ATTEMPTS` bounds anyway).
const ARCHIVE_CHAIN: &str = "lane-sweep-archive-chain.jsonl";
/// The chain line by which the Task's whole-lane retirement closed a payload
/// chain (#160 E11a §22.3): the payload attempt it closed (archived), its
/// reason, and where the chain stood before the line. Not a completion: the
/// payload was not retired.
const SUPERSEDED: &str = "superseded_by_whole_lane";
const CHAIN_SCHEMA: &str = "kagiroi.task.lane_maintenance_archive_chain.v1";
/// Where the chain stood when an attempt was recorded (#160 E11a review 2,
/// H5/M6): its line count, its length, and the offset and digest of its
/// head line. A pass reads the chain from that head on: its cost follows
/// the lines added since, and a chain shorter than recorded, or gone, is
/// held (`maintenance_archive_chain_truncated`).
fn chain_state_empty() -> Value {
    json!({"lines": 0, "bytes": 0, "head_offset": 0, "head_sha256": null, "origin": null})
}
struct ChainRead {
    /// Every line read (from the recorded head on, or the whole chain).
    lines: Vec<Value>,
    end: Value,
}
fn chain_read(
    dir: &Path,
    from: Option<&Value>,
    budget: &MaintenanceBudget,
) -> Result<ChainRead, TaskError> {
    use std::io::{Read, Seek, SeekFrom};
    let truncated = || rejected("maintenance_archive_chain_truncated");
    let invalid = || rejected("maintenance_archive_chain_invalid");
    // Review 5 (L1), review 6 (§16.3): an operator started the chain anew
    // (the release tool's `restart_chain`): a state recorded in the chain
    // before it is void; one recorded since (its `origin` is the restart
    // line) is checked as any other.
    let restart = chain_restarted(dir)?;
    let from = from.filter(|state| {
        restart
            .as_deref()
            .is_none_or(|origin| state["origin"] == origin)
    });
    let start = from.map_or(Ok(chain_state_empty()), |state| {
        if state["lines"].is_u64() && state["bytes"].is_u64() && state["head_offset"].is_u64() {
            Ok(state.clone())
        } else {
            Err(invalid())
        }
    })?;
    let recorded_lines = start["lines"].as_u64().unwrap_or(0);
    let recorded_bytes = start["bytes"].as_u64().unwrap_or(0);
    let path = dir.join(ARCHIVE_CHAIN);
    if !present(&path)? {
        if recorded_lines > 0 {
            return Err(truncated());
        }
        return Ok(ChainRead {
            lines: Vec::new(),
            end: chain_state_empty(),
        });
    }
    budget.entries(1)?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let length = file.metadata()?.len();
    if length < recorded_bytes {
        return Err(truncated());
    }
    let offset = if recorded_lines > 0 {
        start["head_offset"].as_u64().unwrap_or(0)
    } else {
        0
    };
    if length - offset > MAX_RECORD_BYTES {
        return Err(invalid());
    }
    budget.hash_bytes(length - offset)?;
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(offset))?;
    file.take(length - offset).read_to_end(&mut bytes)?;
    let complete = complete_lines(&bytes);
    let mut lines = Vec::new();
    let mut previous: Option<(Value, u64)> = None;
    let mut prev_line: Option<Value> = None;
    let mut end = start.clone();
    let mut position = offset;
    for raw in complete.split_inclusive(|b| *b == b'\n') {
        budget.entries(1)?;
        let body = &raw[..raw.len() - 1];
        let digest = budget.digest(body)?;
        let line: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
        match &previous {
            // The recorded head itself.
            None if recorded_lines > 0 => {
                if json!(digest) != start["head_sha256"] || line["seq"] != recorded_lines {
                    return Err(truncated());
                }
            }
            prior => {
                let (prev, seq) = match prior {
                    Some((prev, seq)) => (prev.clone(), seq + 1),
                    None => (Value::Null, 1),
                };
                // An archive's seal, or an operator's release of the hold
                // (scripts/kagiroi_task_lane_release.py, review 3 M-3).
                let shape = if line["kind"] == "operator_release" {
                    line["released_attempt"].as_str().is_some()
                        && line["reason"].as_str().is_some()
                        && matches!(line["phase"].as_str(), Some("intent" | "done"))
                        && line["authorization_mode"] == "operator_release"
                } else if line["kind"] == SUPERSEDED {
                    // §22.3: the Task's whole-lane retirement closed a
                    // payload chain here, naming the attempt the line
                    // before archived or an operator released (§23.5 L2).
                    // §24.3 (L1): its fields have their shapes, and it
                    // follows the archive of the attempt it names or the
                    // carried-out release of it (never the chain's first
                    // line, nor a release still pending). §24.4 (L2): its
                    // evidence root is recorded, and read as any absolute
                    // path (the store's root may move).
                    let named = &line["superseded_attempt"];
                    let orphan = &line["orphan_records"];
                    let confirmed = match line["children_confirmed_by"].as_str() {
                        Some("supervisor_records") => orphan.is_null(),
                        Some("process_table") => orphan.as_object().is_some_and(|records| {
                            records.iter().all(|(phase, files)| {
                                matches!(phase.as_str(), "plan" | "apply")
                                    && files.as_object().is_some_and(|files| {
                                        files.iter().all(|(key, item)| {
                                            matches!(key.as_str(), "journal" | "result")
                                                && serde_json::from_value::<ArtifactRefV1>(
                                                    item.clone(),
                                                )
                                                .is_ok()
                                        })
                                    })
                            })
                        }),
                        _ => false,
                    };
                    named.as_str().is_some()
                        && line["superseded_kind"] == c::LaneRetirementKind::RetainEvidence.as_str()
                        && line["archive_chain"].is_object()
                        && line["effect_class"] == "task_lane_payload_chain_supersession"
                        && line["authorization_mode"] == "task_closeout_whole_lane_retirement"
                        && line["evidence_root"]
                            .as_str()
                            .is_some_and(|root| Path::new(root).is_absolute())
                        && line["children_confirmed_ended"] == true
                        && confirmed
                        && lane_identity_shape(&line["lane_identity"])
                        && line["acceptance_eligible"] == false
                        && line["release_proof"] == false
                        && line["direct_merge"] == false
                        && prev_line.as_ref().is_some_and(|before: &Value| {
                            before["attempt"] == *named
                                || (before["kind"] == "operator_release"
                                    && before["phase"] == "done"
                                    && before["released_attempt"] == *named)
                        })
                } else {
                    line["attempt"].as_str().is_some()
                };
                if line["schema"] != CHAIN_SCHEMA
                    || line["seq"] != seq
                    || line["prev"] != prev
                    || !shape
                {
                    return Err(invalid());
                }
            }
        }
        let seq = line["seq"].as_u64().ok_or_else(invalid)?;
        // The chain's first line names it (review 6, §16.3).
        let origin = if seq == 1 {
            json!(digest)
        } else {
            end["origin"].clone()
        };
        end = json!({"lines": seq, "bytes": position + raw.len() as u64,
            "head_offset": position, "head_sha256": digest, "origin": origin});
        previous = Some((json!(digest), seq));
        position += raw.len() as u64;
        prev_line = Some(line.clone());
        lines.push(line);
    }
    if recorded_lines > 0 && previous.is_none() {
        return Err(truncated());
    }
    Ok(ChainRead { lines, end })
}
/// The digest of the chain's first line when it is an operator's release
/// that started the chain anew (`restart_chain`, review 5 L1); the old
/// chain it names must be there, as recorded (review 6, §16.3).
fn chain_restarted(dir: &Path) -> Result<Option<String>, TaskError> {
    use std::io::Read;
    let path = dir.join(ARCHIVE_CHAIN);
    if !present(&path)? {
        return Ok(None);
    }
    let mut first = Vec::new();
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?
        .take(CHAIN_TAIL_BYTES)
        .read_to_end(&mut first)?;
    let Some(end) = first.iter().position(|b| *b == b'\n') else {
        return Ok(None);
    };
    let Ok(line) = serde_json::from_slice::<Value>(&first[..end]) else {
        return Ok(None);
    };
    if line["kind"] != "operator_release" || !line["restart_chain"].is_object() {
        return Ok(None);
    }
    let restart = &line["restart_chain"];
    if let Some(digest) = restart["previous_sha256"].as_str() {
        let name = restart["previous_name"]
            .as_str()
            .filter(|name| *name == format!("lane-sweep-archive-chain.{digest}.jsonl"))
            .ok_or_else(|| rejected("maintenance_restart_previous_invalid"))?;
        let budget = MaintenanceBudget::default();
        let kept = budget
            .read(&dir.join(name), 1 << 30)
            .map_err(|_| rejected("maintenance_restart_previous_missing"))?;
        if budget.digest(&kept)? != digest
            || restart["previous_bytes"].as_u64() != Some(kept.len() as u64)
        {
            return Err(rejected("maintenance_restart_previous_changed"));
        }
    }
    Ok(Some(crate::sha256(&first[..end])))
}
fn complete_lines(bytes: &[u8]) -> &[u8] {
    match bytes.iter().rposition(|b| *b == b'\n') {
        Some(end) => &bytes[..=end],
        None => &[],
    }
}
/// The newest sealed archive, its files checked against the chain: what a
/// pass carries on from when no attempt is open.
fn chain_head(
    dir: &Path,
    lines: &[Value],
    budget: &MaintenanceBudget,
) -> Result<Option<(Value, Value)>, TaskError> {
    let Some(head) = lines
        .iter()
        .rev()
        .find(|line| line["kind"] != "operator_release")
    else {
        return Ok(None);
    };
    // A chain closed since its newest archive (§22.3): nothing carries on.
    if head["kind"] == SUPERSEDED {
        return Ok(None);
    }
    let file = |key: &str| -> Result<Value, TaskError> {
        let item: ArtifactRefV1 = serde_json::from_value(head[key].clone())
            .map_err(|_| rejected("maintenance_archive_chain_invalid"))?;
        serde_json::from_slice(&budget.verify_ref(dir, &item)?)
            .map_err(|_| rejected("maintenance_archive_chain_invalid"))
    };
    Ok(Some((file("intent")?, file("result")?)))
}
/// Append the archive of `attempt` to the chain (durable), read from `from`
/// on, first cutting off a line a crash left without its newline. Returns
/// where the chain stands after it.
fn seal(
    dir: &Path,
    attempt: &str,
    from: Option<&Value>,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let read = chain_read(dir, from, budget)?;
    if read.lines.iter().any(|line| line["attempt"] == attempt) {
        return Ok(read.end);
    }
    append_chain(
        dir,
        &read.end,
        json!({"attempt":attempt,
            "intent":reference(dir,&file_name(attempt,"completed-intent.json"),budget)?,
            "result":reference(dir,&file_name(attempt,"completed-result.json"),budget)?}),
        budget,
    )
}
/// Append a line to the chain (durable) after `end`, where it stands, first
/// cutting off a line a crash left without its newline. Returns where the
/// chain stands after it.
fn append_chain(
    dir: &Path,
    end: &Value,
    mut line: Value,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let path = dir.join(ARCHIVE_CHAIN);
    let lines = end["lines"].as_u64().unwrap_or(0);
    let length = end["bytes"].as_u64().unwrap_or(0);
    line["schema"] = json!(CHAIN_SCHEMA);
    line["seq"] = json!(lines + 1);
    line["prev"] = end["head_sha256"].clone();
    let body = serde_json::to_vec(&line).map_err(|e| rejected(e.to_string()))?;
    let digest = budget.digest(&body)?;
    let mut bytes = body;
    bytes.push(b'\n');
    budget.check_effect()?;
    fault(&path)?;
    hit(ARCHIVE_CHAIN, false)?;
    let mut file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    if file.metadata()?.len() != length {
        file.set_len(length)?;
    }
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(length))?;
    file.write_all(&bytes)?;
    sync(&file)?;
    sync(&fs::File::open(dir)?)?;
    hit(ARCHIVE_CHAIN, true)?;
    let origin = if lines == 0 {
        json!(digest)
    } else {
        end["origin"].clone()
    };
    Ok(
        json!({"lines": lines + 1, "bytes": length + bytes.len() as u64,
        "head_offset": length, "head_sha256": digest, "origin": origin}),
    )
}
/// #160 E11a review 4 (L6): the chain read from the head its newest archive
/// recorded, when no attempt is open (after a release, or a discarded
/// attempt): the cost follows the lines since that attempt began, not the
/// chain's length. The newest archive is found in the chain's last
/// `CHAIN_TAIL_BYTES`.
const CHAIN_TAIL_BYTES: u64 = 64 << 10;
fn chain_from_head(dir: &Path, budget: &MaintenanceBudget) -> Result<ChainRead, TaskError> {
    use std::io::{Read, Seek, SeekFrom};
    let path = dir.join(ARCHIVE_CHAIN);
    if !present(&path)? {
        return chain_read(dir, None, budget);
    }
    let invalid = || rejected("maintenance_archive_chain_invalid");
    budget.entries(1)?;
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)?;
    let length = file.metadata()?.len();
    let window = length.min(CHAIN_TAIL_BYTES);
    budget.hash_bytes(window)?;
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(length - window))?;
    file.take(window).read_to_end(&mut bytes)?;
    let mut lines: Vec<&[u8]> = complete_lines(&bytes)
        .split_inclusive(|b| *b == b'\n')
        .collect();
    if window < length && !lines.is_empty() {
        // The window may begin inside a line.
        lines.remove(0);
    }
    let head = lines.iter().rev().find_map(|raw| {
        let line: Value = serde_json::from_slice(&raw[..raw.len() - 1]).ok()?;
        (line["kind"] != "operator_release").then_some(line)
    });
    let Some(head) = head else {
        // No archive in the window: a chain of releases only, read whole
        // when it fits the window.
        if window == length {
            return chain_read(dir, None, budget);
        }
        return Err(invalid());
    };
    // §22.3: the newest line closed a payload chain; it records where the
    // chain stood before it.
    if head["kind"] == SUPERSEDED {
        let read = chain_read(dir, Some(&head["archive_chain"]), budget)?;
        if !read
            .lines
            .iter()
            .any(|line| line["seq"] == head["seq"] && line["kind"] == SUPERSEDED)
        {
            return Err(invalid());
        }
        return Ok(read);
    }
    let item: ArtifactRefV1 =
        serde_json::from_value(head["intent"].clone()).map_err(|_| invalid())?;
    let intent: Value =
        serde_json::from_slice(&budget.verify_ref(dir, &item)?).map_err(|_| invalid())?;
    // Archives of attempts recorded before #160 E11a carry no chain state:
    // sealed first, before any of this contract, they are read from the start.
    let read = chain_read(dir, intent.get("archive_chain"), budget)?;
    if !read
        .lines
        .iter()
        .any(|line| line["seq"] == head["seq"] && line["attempt"] == head["attempt"])
    {
        return Err(invalid());
    }
    Ok(read)
}
/// Archives the attempts recorded before #160 E11a left (the retirement as
/// it was on master), validated once each and sealed in attempt order at the
/// first seal of the chain. Current caller: the stores of Tasks whose lane
/// retirement was tried on master. Deletion condition: no such store is
/// left. Their records are diagnostic only (`acceptance_eligible: false`).
fn archived_unsealed(dir: &Path, budget: &MaintenanceBudget) -> Result<Vec<String>, TaskError> {
    budget.entries(1)?;
    let mut attempts = Vec::new();
    for entry in fs::read_dir(dir)? {
        budget.entries(1)?;
        let name = entry?
            .file_name()
            .into_string()
            .map_err(|_| rejected("maintenance_filename_invalid"))?;
        if let Some(attempt) = name
            .strip_prefix("lane-sweep-")
            .and_then(|rest| rest.strip_suffix("-completed-result.json"))
        {
            attempts.push(attempt.to_owned());
        }
    }
    attempts.sort_by_key(|attempt| {
        attempt
            .split('-')
            .map(|part| part.parse::<u128>().unwrap_or(u128::MAX))
            .collect::<Vec<_>>()
    });
    Ok(attempts)
}
fn validate_archive(
    dir: &Path,
    task: &TaskSnapshotV1,
    attempt: &str,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let done = validate_records(
        dir,
        task,
        &dir.join(file_name(attempt, "completed-intent.json")),
        &dir.join(file_name(attempt, "completed-result.json")),
        budget,
    )?;
    if done["status"] != "kept" || done["attempt"] != attempt {
        return Err(rejected("maintenance_archive_invalid"));
    }
    Ok(())
}
fn validate_archives(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let _ = task;
    // From the head the open attempt recorded, or the newest archive's
    // (review 4, L6); master's archives (no chain yet) are validated when
    // they are sealed.
    let read = if present(&dir.join(INTENT))? {
        let intent = read_bounded(&dir.join(INTENT), budget)?;
        chain_read(dir, intent.get("archive_chain"), budget)?
    } else {
        chain_from_head(dir, budget)?
    };
    chain_head(dir, &read.lines, budget)?;
    Ok(())
}
pub(crate) fn maintenance_hold_bounded(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Option<String> {
    // #239 #320: the reason names the step that refused (and a record read
    // names its file), not only the error.
    let step = std::cell::Cell::new("retired_record");
    let check = (|| -> Result<(), TaskError> {
        // Review 4 (L5): a retired attempt is not validated on every pass.
        if present(&dir.join(INTENT))? && retired_record(dir, budget)?.is_some() {
            return Ok(());
        }
        step.set("validate_archives");
        validate_archives(dir, task, budget)?;
        // Review 6 (§16.1): an open attempt not completed while a process
        // of it is left waits for it (keyed by pid and start time).
        step.set("attempt_children");
        if present(&dir.join(INTENT))? && !present(&dir.join(SWEEP_SIDECAR))? {
            let intent = read_bounded(&dir.join(INTENT), budget)?;
            if let Some(attempt) = intent["attempt"].as_str() {
                let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
                if let children::Children::Running(running) =
                    attempt_children(dir, attempt, &work, budget)?
                {
                    // #239 #320: each key with the rule it was counted by
                    // (its record, its arguments, or arguments not read).
                    let keys: Vec<String> = running
                        .iter()
                        .map(|p| format!("{}@{}:{}", p.pid, p.start_us, p.found_by))
                        .collect();
                    return Err(rejected(format!(
                        "maintenance_child_running:{}",
                        keys.join(",")
                    )));
                }
            }
        }
        step.set("validate_finished");
        if present(&dir.join(INTENT))? {
            validate_finished(dir, task, budget)?;
        } else if present(&dir.join(SWEEP_SIDECAR))? {
            return Err(rejected("maintenance_intent_missing"));
        }
        Ok(())
    })();
    check
        .err()
        .map(|e| format!("maintenance_unresolved:{}:{e}", step.get()))
}
/// #160 E11a §22.3: the Task's whole-lane retirement closes the open (or
/// newest archived) payload chain, once its last attempt is completed and
/// the end of its children confirmed: by their supervisors' records, or
/// (§23.1) by the process table with what an orphan left (`orphan`, saved
/// and named here before its work goes). The chain's kind is not changed:
/// the closed chain ends with this line, and the whole-lane chain starts
/// after it. The line has the shape of an operator's release line
/// (§23.5 L3).
fn supersede_payload_chain(
    dir: &Path,
    task: &TaskSnapshotV1,
    done: &Value,
    open: bool,
    orphan: Option<&Value>,
    lane_identity: &Value,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    if done["status"] != "kept"
        || ((done["work_retained"] == true || done["released_unverified"] == true)
            && orphan.is_none())
    {
        return Err(rejected("maintenance_payload_chain_unresolved"));
    }
    // §26.3 (L1): the line's lane identity has the shape its reader takes.
    if !lane_identity_shape(lane_identity) {
        return Err(rejected("maintenance_superseded_lane_identity_invalid"));
    }
    let attempt = done["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    let end = if open {
        archive_kept(dir, task, done, budget)?
    } else {
        chain_from_head(dir, budget)?.end
    };
    budget.check_effect()?;
    let confirmed_by = if orphan.is_some() {
        "process_table"
    } else {
        "supervisor_records"
    };
    append_chain(
        dir,
        &end,
        json!({"kind":SUPERSEDED,"superseded_attempt":attempt,
            "superseded_kind":c::LaneRetirementKind::RetainEvidence.as_str(),
            "superseded_reason":done["reason"],
            "partial_effect_possible":done["partial_effect_possible"],
            "children_confirmed_ended":true,"children_confirmed_by":confirmed_by,
            "orphan_records":orphan,"archive_chain":end,
            // §25.1: the lane the superseded attempt was made for; the
            // whole-lane chain after this line starts on it or not at all.
            "lane_identity":lane_identity,
            "effect_class":"task_lane_payload_chain_supersession",
            "authorization_mode":"task_closeout_whole_lane_retirement",
            "evidence_root":dir,
            "acceptance_eligible":false,"release_proof":false,"direct_merge":false}),
        budget,
    )
}
fn archive_kept(
    dir: &Path,
    task: &TaskSnapshotV1,
    done: &Value,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    if done["status"] != "kept" {
        return Err(rejected("maintenance_not_retryable"));
    }
    let attempt = done["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    for (original, suffix) in [
        (INTENT, "completed-intent.json"),
        (SWEEP_SIDECAR, "completed-result.json"),
    ] {
        let bytes = budget.read(&dir.join(original), MAX_RECORD_BYTES)?;
        let archive = dir.join(file_name(attempt, suffix));
        if present(&archive)? {
            if budget.read(&archive, MAX_RECORD_BYTES)? != bytes {
                return Err(rejected("maintenance_archive_conflict"));
            }
        } else {
            durable_new(&archive, &bytes, budget)?;
        }
    }
    // Seal what came before the chain, then this archive, each once
    // validated in full.
    let intent = read_bounded(&dir.join(INTENT), budget)?;
    let state = seal_legacy(dir, task, attempt, intent.get("archive_chain"), budget)?;
    validate_archive(dir, task, attempt, budget)?;
    let state = seal(dir, attempt, state.as_ref(), budget)?;
    // Both originals remain until both immutable archives are durable. Either
    // single-file crash remainder is held on reopen; no child has started.
    budget.check_effect()?;
    hit("unlink:lane-sweep.json", false)?;
    fs::remove_file(dir.join(SWEEP_SIDECAR))?;
    sync(&fs::File::open(dir)?)?;
    hit("unlink:lane-sweep.json", true)?;
    budget.check_effect()?;
    hit("unlink:lane-sweep-attempt.json", false)?;
    fs::remove_file(dir.join(INTENT))?;
    sync(&fs::File::open(dir)?)?;
    hit("unlink:lane-sweep-attempt.json", true)?;
    // #160 E11a review 4: a work directory a stopped pass left is removed
    // with its attempt archived, unless its child's end is not confirmed.
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    if done["work_retained"] != true && fs::symlink_metadata(&work).is_ok_and(|m| m.is_dir()) {
        budget.check_effect()?;
        crate::closeout::remove_tree_bounded(&work, budget)?;
    }
    Ok(state)
}
/// #160 E11a review 6 (§16.1): the processes left of an attempt's children:
/// its supervisors (from the records of their spawns) and every process of
/// this user that names its work directory.
fn attempt_children(
    dir: &Path,
    attempt: &str,
    work: &Path,
    budget: &MaintenanceBudget,
) -> Result<children::Children, TaskError> {
    #[cfg(test)]
    if inject::FORCE_GONE.with(std::cell::Cell::get) {
        return Ok(children::Children::Gone);
    }
    // Review 7 (§17 M1): the records first (each supervisor, by the
    // runtime; each lifecycle, by its supervisor), and the table besides.
    let mut recorded = Vec::new();
    for phase in ["plan", "apply"] {
        for path in [
            dir.join(file_name(attempt, &format!("{phase}-spawned.json"))),
            work.join(format!("{phase}.child.json")),
        ] {
            if present(&path)? {
                let record = read_bounded(&path, budget)?;
                // Review 8 (§18 L6): gone when it was recorded.
                if record["ended"] == true {
                    continue;
                }
                recorded.push(children::Process {
                    pid: record["pid"]
                        .as_i64()
                        .and_then(|pid| i32::try_from(pid).ok())
                        .ok_or_else(|| rejected("maintenance_spawn_record_invalid"))?,
                    start_us: record["start_us"].as_u64().unwrap_or(0),
                    pgid: record["pgid"].as_i64().unwrap_or(0) as i32,
                    found_by: "",
                });
            }
        }
    }
    process_table(budget)?
        .children(&recorded, work)
        .map_err(|error| rejected(format!("maintenance_process_table_unavailable:{error}")))
}
/// The table of processes of this pass (review 7, §17 L1): read once per
/// pass (a pass is known by its deadline), with what it reads counted in
/// the pass's budget and its deadline kept.
fn process_table(budget: &MaintenanceBudget) -> Result<std::rc::Rc<children::Table>, TaskError> {
    thread_local! {
        static TABLE: std::cell::RefCell<Option<(std::time::Instant, std::rc::Rc<children::Table>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let deadline = budget.deadline();
    if let Some(table) = TABLE.with(|table| {
        table
            .borrow()
            .as_ref()
            .filter(|(at, _)| *at == deadline)
            .map(|(_, table)| table.clone())
    }) {
        return Ok(table);
    }
    budget.check()?;
    let mut charge = |entries: u64, bytes: u64| -> std::io::Result<()> {
        budget
            .entries(entries)
            .and_then(|()| budget.hash_bytes(bytes))
            .map_err(|error| std::io::Error::other(error.to_string()))
    };
    let table = std::rc::Rc::new(
        children::table(deadline, &mut charge)
            .map_err(|error| rejected(format!("maintenance_process_table_unavailable:{error}")))?,
    );
    TABLE.with(|slot| *slot.borrow_mut() = Some((deadline, table.clone())));
    Ok(table)
}
/// What a child that ran on after its attempt was completed left (#160
/// E11a review 6, §16.1), saved under that attempt once it has ended: its
/// journal and result, and the tail its journal shows (with `carried`, the
/// one it was given).
fn ingest_orphan(
    dir: &Path,
    attempt: &str,
    work: &Path,
    carried: &TailLeft,
    budget: &MaintenanceBudget,
) -> Result<(Value, Option<TailLeft>), TaskError> {
    let mut records = json!({});
    let mut tail = None;
    for phase in ["plan", "apply"] {
        for (key, file) in [("journal", "journal.jsonl"), ("result", "result.json")] {
            let path = work.join(phase).join(file);
            let saved = dir.join(file_name(attempt, &format!("{phase}-orphan-{file}")));
            // Review 7 (§17 M2): what a stopped pass saved is found again
            // (the work being gone already).
            let bytes = if present(&path)? {
                budget.read(&path, MAX_RECORD_BYTES)?
            } else if present(&saved)? {
                budget.read(&saved, MAX_RECORD_BYTES)?
            } else {
                continue;
            };
            {
                let item = json!(save_found(
                    dir,
                    attempt,
                    &format!("{phase}-orphan-{file}"),
                    &bytes,
                    budget,
                )?);
                if phase == "apply" && key == "journal" {
                    tail = Some(tail_after(&bytes, &item, carried)?);
                }
                records[phase][key] = item;
            }
        }
    }
    Ok((records, tail))
}
/// An attempt id read from a record, in its own form (`<ms>-<pid>-<n>`,
/// digits only) before it names any path (#160 E11a review 8, §18 L4).
fn attempt_id(id: &str) -> Result<&str, TaskError> {
    let parts: Vec<&str> = id.split('-').collect();
    if id.len() <= 64
        && parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        Ok(id)
    } else {
        Err(rejected("maintenance_attempt_id_invalid"))
    }
}
/// Removes the work of a child that ran on after its attempt (#160 E11a
/// review 7, §17 M2), once what it left is named in a durable intent.
fn remove_orphan_work(work: &Path, budget: &MaintenanceBudget) -> Result<(), TaskError> {
    if fs::symlink_metadata(work).is_ok_and(|meta| meta.is_dir()) {
        budget.check_effect()?;
        hit("remove-orphan-work", false)?;
        // §25.3: a test stops the removal part way, after one entry went.
        #[cfg(test)]
        if SUPERSEDE_STOP.with(|stop| *stop.borrow() == Some("mid_removal")) {
            if let Some(entry) = fs::read_dir(work)?.next() {
                let path = entry?.path();
                if fs::symlink_metadata(&path)?.is_dir() {
                    fs::remove_dir_all(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
            supersede_stop("mid_removal")?;
        }
        crate::closeout::remove_tree_bounded(work, budget)?;
        hit("remove-orphan-work", true)?;
    }
    Ok(())
}
/// #160 E11a review 5 (orphan): the open attempt keeps the work of a child
/// not known to have ended (`work_retained`), which the Task's scratch
/// reclaim must leave. Review 8: so does a sealed archive once an
/// operator's release sealed it, until an attempt takes in what the child
/// left (a pass that makes no attempt in between must not lose it).
/// §28.1 (P1): every work directory left under `out` is looked at, not the
/// newest completion only: the work of an attempt whose child's end was
/// not confirmed (`work_retained`, `released_unverified`) stays until a
/// durable record names what its child left (an attempt's intent, open or
/// archived, or a closing line), which is made only once that child is
/// known to have ended, whichever attempt came after it. What cannot be
/// read, and a work directory no record names, keeps the work.
///
/// §29.3 (L2): why the work stays, typed: `lane_maintenance_child_unconfirmed`
/// for a child whose end is not confirmed (or a record that cannot be read),
/// `lane_maintenance_work_unnamed` for a work directory no record names
/// (an operator looks at it; it is never removed by itself). None: every
/// work may go with the Task's scratch.
pub(crate) fn sweep_work_hold(dir: &Path) -> Option<&'static str> {
    let budget = MaintenanceBudget::default();
    let entries = match fs::read_dir(dir.join("out")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(_) => return Some(WORK_CHILD_UNCONFIRMED),
    };
    let open = match present(&dir.join(INTENT)) {
        Ok(true) => match read_bounded(&dir.join(INTENT), &budget) {
            Ok(intent) => Some(intent),
            Err(_) => return Some(WORK_CHILD_UNCONFIRMED),
        },
        Ok(false) => None,
        Err(_) => return Some(WORK_CHILD_UNCONFIRMED),
    };
    let mut hold = None;
    for entry in entries {
        let Ok(entry) = entry else {
            return Some(WORK_CHILD_UNCONFIRMED);
        };
        let name = entry.file_name();
        let Some(attempt) = name.to_str().and_then(|n| n.strip_prefix("lane-sweep-")) else {
            continue;
        };
        match work_state(dir, attempt, open.as_ref(), &budget) {
            WorkState::Released => {}
            WorkState::ChildUnconfirmed => return Some(WORK_CHILD_UNCONFIRMED),
            WorkState::Unnamed => hold = Some(WORK_UNNAMED),
        }
    }
    hold
}
#[cfg(test)]
pub(crate) fn sweep_work_retained(dir: &Path) -> bool {
    sweep_work_hold(dir).is_some()
}
/// The closeout's reasons to keep the work of the lane's attempts (§29.3).
pub(crate) const WORK_CHILD_UNCONFIRMED: &str = "lane_maintenance_child_unconfirmed";
pub(crate) const WORK_UNNAMED: &str = "lane_maintenance_work_unnamed";
enum WorkState {
    Released,
    ChildUnconfirmed,
    Unnamed,
}
/// Whether the work of `attempt` may go with the Task's scratch (§28.1),
/// and why not (§29.3).
fn work_state(
    dir: &Path,
    attempt: &str,
    open: Option<&Value>,
    budget: &MaintenanceBudget,
) -> WorkState {
    let Ok(attempt) = attempt_id(attempt) else {
        return WorkState::Unnamed;
    };
    let retained =
        |done: &Value| done["work_retained"] == true || done["released_unverified"] == true;
    let released = |yes: bool| {
        if yes {
            WorkState::Released
        } else {
            WorkState::ChildUnconfirmed
        }
    };
    if let Some(intent) = open {
        // Named, with what it left, by the open attempt.
        if intent["orphan_records"]["attempt"] == attempt {
            return WorkState::Released;
        }
        if intent["attempt"] == attempt {
            // The open attempt's own work: kept while its completion says
            // its child's end is unconfirmed.
            return released(
                !read_bounded(&dir.join(SWEEP_SIDECAR), budget).is_ok_and(|done| retained(&done)),
            );
        }
    }
    // A sealed archive: its completion decides, or a later record that
    // names what its child left. No archive of it: no record names it.
    let archived = dir.join(file_name(attempt, "completed-result.json"));
    match present(&archived) {
        Ok(false) => return WorkState::Unnamed,
        Ok(true) => {}
        Err(_) => return WorkState::ChildUnconfirmed,
    }
    match read_bounded(&archived, budget) {
        Ok(done) if !retained(&done) => WorkState::Released,
        Ok(_) => released(orphan_named(dir, attempt, budget).unwrap_or(false)),
        Err(_) => WorkState::ChildUnconfirmed,
    }
}
/// Whether a durable record names what the child of `attempt` left: an
/// archived intent's `orphan_records`, or a line closing a payload chain
/// over it with its orphan's records (§28.1).
fn orphan_named(dir: &Path, attempt: &str, budget: &MaintenanceBudget) -> Result<bool, TaskError> {
    for entry in fs::read_dir(dir)? {
        budget.entries(1)?;
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.starts_with("lane-sweep-")
            && name.ends_with("-completed-intent.json")
            && read_bounded(&dir.join(name), budget)?["orphan_records"]["attempt"] == attempt
        {
            return Ok(true);
        }
    }
    if !present(&dir.join(ARCHIVE_CHAIN))? {
        return Ok(false);
    }
    Ok(chain_read(dir, None, budget)?.lines.iter().any(|line| {
        line["kind"] == SUPERSEDED
            && line["superseded_attempt"] == attempt
            && line["orphan_records"].is_object()
    }))
}
/// #160 E11a review 5 (L3), review 6 (§16.2 e): temporary files of saves a
/// crash left are removed: one between its link and its removal (the
/// record itself, linked twice), and one never linked (its record was not
/// saved). Under the Task's run lock no save is under way.
pub(crate) fn tidy_pending_bounded(
    dir: &Path,
    budget: &MaintenanceBudget,
) -> Result<usize, TaskError> {
    if !present(&dir.join(INTENT))? && !present(&dir.join(ARCHIVE_CHAIN))? {
        return Ok(0);
    }
    budget.entries(1)?;
    let mut removed = 0;
    for entry in fs::read_dir(dir)? {
        budget.entries(1)?;
        let name = entry?.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((stem, _)) = name.split_once(".pending-") else {
            continue;
        };
        if !stem.starts_with("lane-sweep") {
            continue;
        }
        let temp = dir.join(name);
        // The temporary file is the record itself (a second link to it,
        // which also keeps the record from being read as a lone file).
        let Ok(found) = fs::symlink_metadata(&temp) else {
            continue;
        };
        // Review 6 (§16.2 e): one never linked is a save that did not
        // complete (under the Task's run lock no other save is under way).
        let named = name
            .split_once(".pending-")
            .and_then(|(_, rest)| rest.split_once('-'))
            .is_some_and(|(pid, n)| {
                !pid.is_empty()
                    && pid.bytes().all(|b| b.is_ascii_digit())
                    && !n.is_empty()
                    && n.bytes().all(|b| b.is_ascii_digit())
            });
        if named && found.is_file() {
            budget.check_effect()?;
            fs::remove_file(&temp)?;
            removed += 1;
        }
    }
    if removed > 0 {
        sync(&fs::File::open(dir)?)?;
    }
    Ok(removed)
}
/// The saved original of a completion invalidated for re-verification
/// (#160 E11a §32.5, P2-B).
const INVALIDATED: &str = "invalidated-completion.json";
/// §32.5 (P2-B): the open attempt's completion that this runtime does not
/// take, invalidated for re-verification once it is known so: a retirement
/// recorded under another contract (or an attempt of another contract
/// whose completion no longer validates, P1-B), or a whole-lane retirement
/// whose very directory is at the lane's path (`lane_present`, §32.4). The
/// original is saved byte for byte, and the completion is replaced by a
/// hold for an operator (`retry: operator`) bound to that original's digest,
/// the intent and the lane's identity; the release tool releases it, and the
/// attempt after the release plans the lane afresh (its content and every
/// protection checked again) before any retirement. Under the Task's run
/// lock; safe to repeat after a stop. Returns whether it invalidated.
pub(crate) fn invalidate_unadoptable_bounded(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    if !present(&dir.join(INTENT))? {
        return Ok(false);
    }
    let intent_bytes = budget.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
    let intent: Value = serde_json::from_slice(&intent_bytes)
        .map_err(|_| rejected("maintenance_intent_invalid"))?;
    let attempt = attempt_id(intent["attempt"].as_str().unwrap_or_default())?.to_owned();
    let saved = dir.join(file_name(&attempt, INVALIDATED));
    let sidecar = present(&dir.join(SWEEP_SIDECAR))?;
    let bytes = if sidecar {
        budget.read(&dir.join(SWEEP_SIDECAR), MAX_RECORD_BYTES)?
    } else if present(&saved)? {
        // An invalidation a stop interrupted: its original saved, its hold
        // not yet published.
        budget.read(&saved, MAX_RECORD_BYTES)?
    } else {
        return Ok(false);
    };
    let done: Value =
        serde_json::from_slice(&bytes).map_err(|_| rejected("maintenance_completion_invalid"))?;
    if done["by"] == "invalidation"
        || done["attempt"] != attempt.as_str()
        || done["intent_sha256"] != budget.digest(&intent_bytes)?
        || record_kind(&done).ok() != record_kind(&intent).ok()
    {
        return Ok(false);
    }
    let lane = checked_intent(dir, task, &intent, budget)?;
    let cause = if !current_contract(&intent)
        && (is_retired(&done) || !sidecar || validate_finished(dir, task, budget).is_err())
    {
        "contract_superseded"
    } else if done["status"] == "retired"
        && present(&lane)?
        && identity(&lane)? == *recorded_identity(&intent)
    {
        "lane_present"
    } else {
        return Ok(false);
    };
    invalidate(dir, &intent, &bytes, &done, cause, &lane, budget)?;
    Ok(true)
}
/// Save `bytes` (the completion `done` of the open attempt) as its
/// invalidated original and publish the hold that replaces it (§32.5).
fn invalidate(
    dir: &Path,
    intent: &Value,
    bytes: &[u8],
    done: &Value,
    cause: &str,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let kind = record_kind(intent)?;
    let attempt = attempt_id(intent["attempt"].as_str().unwrap_or_default())?.to_owned();
    budget.check_effect()?;
    let original = save_file(dir, &file_name(&attempt, INVALIDATED), bytes, budget)?;
    let lane_identity = if present(lane)? {
        identity(lane).ok()
    } else {
        None
    };
    let mut hold = json!({"schema":kind_schema(kind),"kind":kind.as_str(),"attempt":attempt,
        "intent_sha256":done["intent_sha256"],"status":"kept","by":"invalidation",
        "reason":format!("maintenance_completion_invalidated:{cause}"),"retry":"operator",
        "invalidated_completion":original,"invalidated_status":done["status"],
        "lane":lane,"lane_identity":lane_identity,"no_progress_streak":0,
        "stalled_attempts":0,"progressed":false,"partial_effect_possible":true,
        "acceptance_eligible":false,"release_proof":false});
    // What a later attempt carries on: the reference baseline; and the work
    // of a child whose end is not confirmed stays (§24.7).
    for key in ["reference_baseline", "work_retained"] {
        // A baseline plan of another contract is no baseline of this one.
        if key == "reference_baseline" && !current_contract(intent) {
            continue;
        }
        if done.get(key).is_some_and(|value| !value.is_null()) {
            hold[key] = done[key].clone();
        }
    }
    if present(&dir.join(SWEEP_SIDECAR))? {
        budget.check_effect()?;
        fs::remove_file(dir.join(SWEEP_SIDECAR))?;
        sync(&fs::File::open(dir)?)?;
    }
    publish(&dir.join(SWEEP_SIDECAR), &hold, budget)
}
/// The hold of an invalidated completion (§32.5): its original saved under
/// its name, bound to the same attempt and intent, of the status it names.
fn validate_invalidation(
    dir: &Path,
    attempt: &str,
    done: &Value,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let unbound = || rejected("maintenance_invalidation_unbound");
    if done["status"] != "kept"
        || done["retry"] != "operator"
        || !done["reason"]
            .as_str()
            .is_some_and(|reason| reason.starts_with("maintenance_completion_invalidated:"))
        || done["invalidated_completion"]["name"] != file_name(attempt, INVALIDATED)
        || done["acceptance_eligible"] != false
        || done["release_proof"] != false
    {
        return Err(unbound());
    }
    let original: Value =
        serde_json::from_slice(&verified(dir, &done["invalidated_completion"], budget)?)
            .map_err(|_| unbound())?;
    if original["attempt"] != attempt
        || original["intent_sha256"] != done["intent_sha256"]
        || original["status"] != done["invalidated_status"]
        || original["by"] == "invalidation"
    {
        return Err(unbound());
    }
    Ok(())
}
/// #160 E11a review 4 (L5): the open attempt's completion when it retired
/// the lane, bound to its intent by digest. A retired attempt was validated
/// in full when it was published.
fn retired_record(dir: &Path, budget: &MaintenanceBudget) -> Result<Option<Value>, TaskError> {
    if !present(&dir.join(SWEEP_SIDECAR))? {
        return Ok(None);
    }
    let done = read_bounded(&dir.join(SWEEP_SIDECAR), budget)?;
    if !is_retired(&done) {
        return Ok(None);
    }
    let intent = budget.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
    // §32.5 (P1-B): only a retirement of this contract skips validation.
    let current = serde_json::from_slice::<Value>(&intent).is_ok_and(|i| current_contract(&i));
    Ok((current && done["intent_sha256"] == budget.digest(&intent)?).then_some(done))
}
/// #160 E11a review 4: an operator's release, requested by
/// scripts/kagiroi_task_lane_release.py with an `operator_release` line of
/// `phase: intent`, is carried out here, under the Task's run lock and with
/// the runtime's own validation. The released open attempt is archived as it
/// is when its completion validates (`archive_kept`); otherwise with the
/// reason it does not (`released_unverified`), its tail and baseline carried
/// on. The work directory of a child whose end is not confirmed stays. A
/// `done` line closes the release. Every step is safe to repeat after a stop.
/// Returns whether a release was carried out.
pub(crate) fn release_pending_bounded(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    if !present(&dir.join(ARCHIVE_CHAIN))? {
        return Ok(false);
    }
    let open = present(&dir.join(INTENT))?;
    let read = if open {
        let intent = read_bounded(&dir.join(INTENT), budget)?;
        chain_read(dir, intent.get("archive_chain"), budget)?
    } else {
        chain_from_head(dir, budget)?
    };
    let Some(request) = read
        .lines
        .iter()
        .rev()
        .find(|line| line["kind"] == "operator_release")
        .cloned()
    else {
        return Ok(false);
    };
    if request["phase"] != "intent" {
        return Ok(false);
    }
    let attempt = request["released_attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_archive_chain_invalid"))?
        .to_owned();
    budget.check_effect()?;
    let mut end = read.end.clone();
    let mut archived = json!({"verified": null});
    if open {
        let intent_bytes = budget.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
        let intent: Value = serde_json::from_slice(&intent_bytes)
            .map_err(|_| rejected("maintenance_intent_invalid"))?;
        if intent["attempt"] != attempt.as_str() {
            return Err(rejected("maintenance_release_attempt_mismatch"));
        }
        let result = dir.join(file_name(&attempt, "completed-result.json"));
        // An archive a stopped release already wrote is sealed as it is,
        // unless it is the copy `archive_kept` makes.
        let written = present(&result)?
            && !(present(&dir.join(SWEEP_SIDECAR))?
                && budget.read(&result, MAX_RECORD_BYTES)?
                    == budget.read(&dir.join(SWEEP_SIDECAR), MAX_RECORD_BYTES)?);
        let validated = if written {
            None
        } else {
            Some(validate_finished(dir, task, budget))
        };
        archived["work_retained"] = json!(present(
            &dir.join("out").join(format!("lane-sweep-{attempt}"))
        )?);
        match validated {
            // Review 5 (M3): the attempt was completed as retired (by the
            // pass's republish): nothing to release, the retirement stands.
            Some(Ok(done)) if is_retired(&done) => {
                archived["verified"] = json!(true);
                archived["not_needed"] = done["status"].clone();
            }
            Some(Ok(done)) if done["status"] == "kept" => {
                end = archive_kept(dir, task, &done, budget)?;
                archived["verified"] = json!(true);
            }
            other => {
                if let Some(other) = other {
                    let why = match other {
                        Ok(done) => format!(
                            "maintenance_release_status:{}",
                            done["status"].as_str().unwrap_or("unknown")
                        ),
                        Err(error) => error.to_string(),
                    };
                    write_unverified(dir, &intent, &intent_bytes, &why, budget)?;
                }
                end = seal_released(dir, task, &attempt, &intent, budget)?;
                archived["verified"] = json!(false);
            }
        }
    }
    append_chain(
        dir,
        &end,
        json!({"kind":"operator_release","phase":"done","released_attempt":attempt,
            "reason":request["reason"],"authorization_mode":"operator_release",
            "effect_class":request["effect_class"],"evidence_root":request["evidence_root"],
            "archived":archived,"acceptance_eligible":false,"release_proof":false}),
        budget,
    )?;
    Ok(true)
}
/// The archive of a released attempt whose completion does not validate:
/// its intent byte for byte, its completion (if any) byte for byte as
/// `released-completion.json`, and a result naming why and what a later
/// attempt carries on: the tail (with this attempt's own journal when it
/// started or continued one) and the reference baseline.
fn write_unverified(
    dir: &Path,
    intent: &Value,
    intent_bytes: &[u8],
    why: &str,
    budget: &MaintenanceBudget,
) -> Result<(), TaskError> {
    let attempt = intent["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    durable_new(
        &dir.join(file_name(attempt, "completed-intent.json")),
        intent_bytes,
        budget,
    )?;
    let completion = if present(&dir.join(SWEEP_SIDECAR))? {
        let bytes = budget.read(&dir.join(SWEEP_SIDECAR), MAX_RECORD_BYTES)?;
        Some(save_file(
            dir,
            &file_name(attempt, "released-completion.json"),
            &bytes,
            budget,
        )?)
    } else {
        None
    };
    let (tail, resumed) = tail_journals(intent)?;
    let carried: TailLeft = tail.map(|item| (json!(item), resumed));
    let interrupted = dir.join(file_name(attempt, "apply-interrupted.json"));
    let journal = if present(&interrupted)? {
        let record = read_bounded(&interrupted, budget)?;
        (!record["journal"].is_null()).then(|| record["journal"].clone())
    } else if present(&dir.join(file_name(attempt, "journal.jsonl")))? {
        Some(json!(reference(
            dir,
            &file_name(attempt, "journal.jsonl"),
            budget
        )?))
    } else {
        None
    };
    let tail_left = match &journal {
        Some(item) => tail_after(&verified(dir, item, budget)?, item, &carried)?,
        None => carried,
    };
    let why: String = why.chars().take(256).collect();
    let kind = record_kind(intent)?;
    let mut done = json!({"schema":kind_schema(kind),"kind":kind.as_str(),"attempt":attempt,
        "intent_sha256":budget.digest(intent_bytes)?,"status":"kept","by":"operator_release",
        "released_unverified":true,"reason":format!("maintenance_release_unverified:{why}"),
        "retry":"fresh_plan","lane":intent["lane"],"no_progress_streak":0,"stalled_attempts":0,
        "progressed":false,"partial_effect_possible":true,
        "reference_baseline":intent["reference_baseline"],"released_completion":completion,
        "acceptance_eligible":false,"release_proof":false});
    // §24.7 (L5): the work of a child whose end nothing confirmed stays with
    // the archive, as `work_retained` (what an orphan left is taken in from
    // it, and the Task's scratch reclaim keeps it).
    let work = dir
        .join("out")
        .join(format!("lane-sweep-{}", attempt_id(attempt)?));
    done["work_retained"] = json!(fs::symlink_metadata(&work).is_ok_and(|meta| meta.is_dir()));
    if !intent["previous_listing"].is_null() {
        done["applied_listing"] = intent["previous_listing"].clone();
    }
    if let Some((journal, resumed)) = tail_left {
        done["tail_journal"] = journal;
        if !resumed.is_empty() {
            done["tail_resume_journals"] = json!(resumed);
        }
    }
    publish(
        &dir.join(file_name(attempt, "completed-result.json")),
        &done,
        budget,
    )
}
/// Seal a released attempt's archive and close the open attempt.
fn seal_released(
    dir: &Path,
    task: &TaskSnapshotV1,
    attempt: &str,
    intent: &Value,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let state = seal_legacy(dir, task, attempt, intent.get("archive_chain"), budget)?;
    let end = seal(dir, attempt, state.as_ref(), budget)?;
    for name in [SWEEP_SIDECAR, INTENT] {
        if present(&dir.join(name))? {
            budget.check_effect()?;
            hit(&format!("unlink:{name}"), false)?;
            fs::remove_file(dir.join(name))?;
            sync(&fs::File::open(dir)?)?;
            hit(&format!("unlink:{name}"), true)?;
        }
    }
    Ok(end)
}
/// The archives of attempts recorded before the chain (master's), validated
/// and sealed in attempt order when the chain holds no archive yet: it may
/// already hold an operator's release (review 4). `from` is the chain as the
/// open attempt `attempt` recorded it; only an attempt that began with the
/// chain empty sees all of it. Returns where the chain stands.
fn seal_legacy(
    dir: &Path,
    task: &TaskSnapshotV1,
    attempt: &str,
    from: Option<&Value>,
    budget: &MaintenanceBudget,
) -> Result<Option<Value>, TaskError> {
    let mut state = from.cloned();
    let began_empty = from.is_none_or(|state| state["lines"] == 0);
    // An operator who started the chain anew left master's archives
    // unsealed (review 5, L1).
    if began_empty
        && chain_restarted(dir)?.is_none()
        && chain_read(dir, from, budget)?
            .lines
            .iter()
            .all(|line| line["kind"] == "operator_release")
    {
        for earlier in archived_unsealed(dir, budget)? {
            if earlier != attempt {
                validate_archive(dir, task, &earlier, budget)?;
                state = Some(seal(dir, &earlier, state.as_ref(), budget)?);
            }
        }
    }
    Ok(state)
}
fn failed(error: TaskError, lane: &Path) -> Value {
    let observed = present(lane);
    json!({"status":"held","reason":error.to_string(),"lane_present":observed.as_ref().ok(),
        "presence_observation_error":observed.err().map(|e|e.to_string()),"partial_effect_possible":true,"acceptance_eligible":false,"release_proof":false})
}
fn reference(
    dir: &Path,
    name: &str,
    budget: &MaintenanceBudget,
) -> Result<ArtifactRefV1, TaskError> {
    let bytes = budget.read(&dir.join(name), MAX_RECORD_BYTES)?;
    Ok(ArtifactRefV1 {
        name: name.into(),
        sha256: budget.digest(&bytes)?,
        bytes: bytes.len() as u64,
    })
}
/// What a held lane's `retry: none` stands on besides the Task and the lane
/// (#160 E11a review 4): whether a retention index or its lock is there, and
/// the digest of the lifecycle helper the Task's source holds. A change of
/// either lets a pass try again.
fn hold_key(source: &Path, lane: &Path, budget: &MaintenanceBudget) -> Result<Value, TaskError> {
    budget.entries(3)?;
    let pinned = [
        ".git/kagiroi/gate-reuse-pins.v1.json",
        ".git/kagiroi/gate-reuse-pins.lock",
    ]
    .iter()
    .any(|name| fs::symlink_metadata(lane.join(name)).is_ok());
    let helper = budget.read(&source.join(c::LIFECYCLE), MAX_RECORD_BYTES)?;
    let mut key = json!({"pinned": pinned, "helper_sha256": budget.digest(&helper)?});
    // §31: a gate seed's claim (#239, #259), named only while it is there
    // (a key made before §31 stays as it was): its going reopens the hold.
    if seed_claim_held(lane) {
        key["gate_seed_claim"] = json!(true);
    }
    Ok(key)
}
/// What publishing a completion asks of the lane as it is now (#160 E11a
/// review 3, M-2; review 4, L1): the directory an attempt retired is not
/// there. A kept attempt is published whatever is at the lane's path: a
/// directory gone or replaced since is settled when the next attempt would
/// start, from the records.
fn settled_lane(done: &Value, lane: &Path, recorded: &Value) -> Result<(), TaskError> {
    if done["status"] == "retired" && present(lane)? && identity(lane)? == *recorded {
        return Err(rejected("maintenance_lane_not_retired"));
    }
    // A payload retirement keeps the very directory it was made for.
    if done["status"] == "payload_retired" {
        validate_retired_lane(lane, recorded, c::LaneRetirementKind::RetainEvidence)?;
    }
    Ok(())
}
fn deferred(reason: &str) -> Value {
    json!({"status":"kept","by":"sweep","reason":reason,"retry":"fresh_plan",
        "attempt_recorded":false,"acceptance_eligible":false,"release_proof":false})
}
/// #160 E11a review 1: an attempt whose plan child never started (its
/// intent, which precedes the child, is absent) did nothing; it is removed,
/// with its empty work directory, and the last completed record stands.
fn discard_unstarted(dir: &Path, budget: &MaintenanceBudget) -> Result<bool, TaskError> {
    let intent = read_bounded(&dir.join(INTENT), budget)?;
    let attempt = intent["attempt"]
        .as_str()
        .ok_or_else(|| rejected("maintenance_attempt_missing"))?;
    // An attempt that records a lane gone has no child: it is completed.
    if intent["phase"] == "lane_absent" {
        return Ok(false);
    }
    // The plan child's launch record is the last one before it starts
    // (review 2, M5): without it, the child never started. An attempt
    // whose plan intent was saved is completed instead (review 5, M4).
    if present(&dir.join(SWEEP_SIDECAR))?
        || present(&dir.join(file_name(attempt, "plan-launch.json")))?
        || present(&dir.join(file_name(attempt, "plan-intent.json")))?
    {
        return Ok(false);
    }
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    match fs::symlink_metadata(&work) {
        Ok(meta) if meta.is_dir() => {
            if fs::read_dir(&work)?.next().is_some() {
                return Ok(false);
            }
            fs::remove_dir(&work)?;
        }
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    fs::remove_file(dir.join(INTENT))?;
    sync(&fs::File::open(dir)?)?;
    Ok(true)
}
/// A whole-lane retirement pass (#160 E11a).
pub(crate) fn retire_leftover_bounded(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Value {
    retire_bounded_kind(
        store,
        task,
        root,
        lane,
        budget,
        c::LaneRetirementKind::WholeLane,
    )
}
/// [`retire_leftover_bounded`] for the lane of the records `home` keeps.
pub(super) fn retire_leftover_in(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Value {
    retire_bounded_kind_in(
        home,
        task,
        root,
        lane,
        budget,
        c::LaneRetirementKind::WholeLane,
    )
}
/// A payload retirement pass (#195, master 8537ca0d9), on the same attempt
/// contract (#160 E11a review 11, DESIGN.md §21).
pub(crate) fn retire_payload_bounded(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Value {
    retire_bounded_kind(
        store,
        task,
        root,
        lane,
        budget,
        c::LaneRetirementKind::RetainEvidence,
    )
}
/// What a pass of `kind` returns for a finished retirement: its record when
/// it is of that kind; for a whole-lane pass over a finished payload
/// retirement, the skeleton kept (no child, nothing written, master
/// a30c84ce2); otherwise a typed hold (§21.2-1). A payload retirement keeps
/// the very directory it was made for: one replaced or gone since is held
/// (§22.4, as on master).
fn finished_for(
    kind: c::LaneRetirementKind,
    done: Value,
    intent: &Value,
    lane: &Path,
) -> Result<Value, TaskError> {
    if done["status"] == "payload_retired" {
        validate_retired_lane(
            lane,
            recorded_identity(intent),
            c::LaneRetirementKind::RetainEvidence,
        )?;
    }
    // §32.4 (durability): a whole-lane retirement is taken only while the
    // very directory it retired is not at the lane's path (as when a removal
    // a power loss undid left it there); another directory there is not it.
    if done["status"] == "retired"
        && present(lane)?
        && identity(lane)? == *recorded_identity(intent)
    {
        return Err(rejected("maintenance_lane_not_retired"));
    }
    if done["status"] == retired_status(kind) {
        return Ok(done);
    }
    if kind == c::LaneRetirementKind::WholeLane && done["status"] == "payload_retired" {
        return Ok(json!({"status":"kept","by":"sweep",
            "reason":"payload_retired_evidence_skeleton_retained",
            "completed_status":"payload_retired","completed_attempt":done["attempt"],
            "lane":lane,"retry":"none","partial_effect_possible":false,
            "acceptance_eligible":false,"release_proof":false}));
    }
    Err(rejected("maintenance_completed_kind_mismatch"))
}
fn retire_bounded_kind(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Value {
    retire_bounded_kind_in(Home::Task(store), task, root, lane, budget, kind)
}
/// [`retire_bounded_kind`] for the lane of the records `home` keeps.
fn retire_bounded_kind_in(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    budget: &MaintenanceBudget,
    kind: c::LaneRetirementKind,
) -> Value {
    let dir = match home.dir(task) {
        Ok(dir) => dir,
        Err(e) => return json!({"status":"held","reason":e.to_string()}),
    };
    let result = (|| -> Result<Value, TaskError> {
        // #160 E11a §21: a pass of either kind first removes what a crash
        // left of a save and rebuilds a completion whose publication failed
        // (the whole-lane kind's runner pass did both before; the payload
        // kind's dispatch has no such pass around it). Both are idempotent.
        let _ = tidy_pending_bounded(&dir, budget);
        // #239 #320: its failure is kept for the hold it leaves (the steps
        // after it still run: an operator's release is carried out even
        // when the attempt cannot be rebuilt).
        let republished = republish_unfinished_bounded(&dir, task, budget);
        // #160 E11a review 4: an operator's release is carried out first.
        release_pending_bounded(&dir, task, budget)?;
        // §32.5 (P2-B): a completion this runtime does not take becomes a
        // hold an operator releases.
        invalidate_unadoptable_bounded(&dir, task, budget)?;
        if let Some(reason) = maintenance_hold_bounded(&dir, task, budget) {
            return Err(rejected(unresolved_reason(&republished, reason)));
        }
        let open = present(&dir.join(INTENT))?;
        // Review 7 (§17 M2): the work of an orphan named in the open
        // attempt's intent goes, if a stopped pass left it.
        if open {
            let intent = read_bounded(&dir.join(INTENT), budget)?;
            if let Some(old) = intent["orphan_records"]["attempt"].as_str() {
                let old = attempt_id(old)?;
                remove_orphan_work(&dir.join("out").join(format!("lane-sweep-{old}")), budget)?;
            }
        }
        // Review 4 (L5): a retired attempt was validated when it was
        // published; it is not validated on every pass after.
        if open && let Some(done) = retired_record(&dir, budget)? {
            let intent = read_bounded(&dir.join(INTENT), budget)?;
            return finished_for(kind, done, &intent, lane);
        }
        // The last completed attempt and its intent: the open one, or the
        // newest sealed archive (#160 E11a review 1/2: a pass that made no
        // attempt leaves what it carries on as it was).
        let mut released = false;
        let mut superseded_head: Option<Value> = None;
        let (previous, previous_intent) = if open {
            let done = validate_finished(&dir, task, budget)?;
            let intent = read_bounded(&dir.join(INTENT), budget)?;
            if is_retired(&done) {
                return finished_for(kind, done, &intent, lane);
            }
            (Some(done), Some(intent))
        } else {
            // Review 4 (L6): read from the head the newest archive recorded.
            let read = chain_from_head(&dir, budget)?;
            // An operator's release after the newest archive (review 3,
            // M-3) restarts its counts; its tail and baseline carry on.
            released = read
                .lines
                .last()
                .is_some_and(|line| line["kind"] == "operator_release");
            // §25.1: a closing line with no whole-lane chain after it yet.
            superseded_head = read
                .lines
                .iter()
                .rev()
                .find(|line| line["kind"] != "operator_release")
                .filter(|line| line["kind"] == SUPERSEDED)
                .cloned();
            // §23.1: the work of an orphan a closing line named goes, if a
            // stopped pass left it.
            if let Some(line) = read
                .lines
                .iter()
                .rev()
                .find(|line| line["kind"] != "operator_release")
                .filter(|line| line["kind"] == SUPERSEDED && line["orphan_records"].is_object())
            {
                let old = attempt_id(line["superseded_attempt"].as_str().unwrap_or_default())?;
                remove_orphan_work(&dir.join("out").join(format!("lane-sweep-{old}")), budget)?;
            }
            match chain_head(&dir, &read.lines, budget)? {
                Some((intent, done)) => (Some(done), Some(intent)),
                None => (None, None),
            }
        };
        // §21.2-1: a chain keeps its kind; a pass of the other kind holds,
        // except the Task's whole-lane retirement over a payload chain
        // (§22.3), which closes that chain and starts its own once the lane
        // is the one recorded (§23.2) and the chain's last attempt is
        // resolved (§23.1).
        let (mut previous, mut previous_intent) = (previous, previous_intent);
        let mut open = open;
        let mut supersede = false;
        if let Some(prior) = &previous_intent {
            let recorded = record_kind(prior)?;
            if recorded != kind {
                if !(kind == c::LaneRetirementKind::WholeLane
                    && recorded == c::LaneRetirementKind::RetainEvidence)
                {
                    return Err(rejected(format!(
                        "maintenance_kind_mismatch:{}",
                        recorded.as_str()
                    )));
                }
                if previous.is_none() {
                    return Err(rejected("maintenance_payload_chain_unresolved"));
                }
                supersede = true;
            }
        }
        let latest = home.load_bounded(task, budget)?;
        if latest != *task {
            return Err(rejected("maintenance_snapshot_changed"));
        }
        let refs = required(home, &latest, budget)?;
        if recorded_lane(home, &latest, root, budget)? != lane {
            return Err(rejected("maintenance_lane_binding"));
        }
        let lane_identity = identity(lane)?;
        // #160 E11a review 3 (M-2), review 4 (L1, L2): the directory the last
        // attempt was made for (open, or archived by a release) is gone from
        // the lane's path and another is there: the records decide (as for a
        // lane that went), and the other directory is not planned. An
        // absence already recorded is not recorded again until an operator
        // releases it.
        if let (Some(done), Some(prior)) = (&previous, &previous_intent) {
            let recorded = recorded_identity(prior);
            if recorded.is_object()
                && *recorded != lane_identity
                && !(prior["phase"] == "lane_absent" && !released)
            {
                return record_gone_lane(
                    home, &dir, task, root, lane, done, open, recorded, budget,
                );
            }
        }
        // §23.1 (H1): before the Task's whole-lane retirement closes the
        // payload chain, its last attempt is resolved as a continuation of
        // the same kind would resolve it: a child whose end its supervisor
        // did not confirm (`work_retained`, or an attempt an operator
        // released unverified) is looked for in the process table; while a
        // process of it is left the chain holds (and the next pass looks
        // again), and once none is, what it left is saved and named in the
        // closing line before its work goes.
        if supersede {
            let (Some(done), Some(prior)) = (&previous, &previous_intent) else {
                return Err(rejected("maintenance_payload_chain_unresolved"));
            };
            // §24.1 (H1): an absence of the lane recorded for the chain and
            // not released waits for an operator, as a continuation of the
            // same kind would: no closing line, the release tool can still
            // release it, and after the release the lane is compared above.
            if prior["phase"] == "lane_absent" && !released {
                if open {
                    return Ok(done.clone());
                }
                return Err(rejected(
                    "maintenance_payload_chain_unresolved:lane_absent_unreleased",
                ));
            }
            let orphan = if done["work_retained"] == true || done["released_unverified"] == true {
                let old = attempt_id(prior["attempt"].as_str().unwrap_or_default())?.to_owned();
                let old_work = dir.join("out").join(format!("lane-sweep-{old}"));
                if let children::Children::Running(running) =
                    attempt_children(&dir, &old, &old_work, budget)?
                {
                    let keys: Vec<String> = running
                        .iter()
                        .map(|p| format!("{}@{}", p.pid, p.start_us))
                        .collect();
                    return Err(rejected(format!(
                        "maintenance_payload_chain_unresolved:child_running:{}",
                        keys.join(",")
                    )));
                }
                let (records, _) = ingest_orphan(&dir, &old, &old_work, &None, budget)?;
                Some((records, old_work))
            } else {
                None
            };
            supersede_stop("after_ingest")?;
            supersede_payload_chain(
                &dir,
                task,
                done,
                open,
                orphan.as_ref().map(|(records, _)| records),
                recorded_identity(prior),
                budget,
            )?;
            supersede_stop("after_line")?;
            if let Some((_, old_work)) = &orphan {
                remove_orphan_work(old_work, budget)?;
            }
            let superseded_identity = recorded_identity(prior).clone();
            (previous, previous_intent, open, released) = (None, None, false, false);
            superseded_head = Some(json!({"lane_identity": superseded_identity}));
        }
        // §25.1 (M1): the whole-lane chain after a closing line starts on the
        // lane the superseded attempt was made for; another directory at the
        // lane's path holds (no plan, no intent).
        // §26.2 (M2): it is recorded as a lane gone is, right after the
        // line (an attempt of `phase: lane_absent`, held for an operator to
        // release); after the release the lane is compared again.
        if previous.is_none()
            && let Some(line) = &superseded_head
            && line["lane_identity"] != lane_identity
        {
            return record_gone_lane(
                home,
                &dir,
                task,
                root,
                lane,
                &superseded_previous(),
                false,
                &line["lane_identity"],
                budget,
            );
        }
        // §22.2, §23.3 (M2): once an attempt of a payload chain may have
        // removed part of the payload (whatever stopped it: a partial apply,
        // a child whose end is unconfirmed, an attempt released unverified),
        // the chain makes no other payload attempt, whatever its keys and
        // after a release too; only the whole-lane retirement goes on.
        // §24.6: an attempt whose plan child's end was unconfirmed removed
        // nothing (`partial_effect_possible: false`): not one of these.
        let payload_partial = previous.as_ref().is_some_and(|done| {
            done["partial_effect_possible"] == true || done["released_unverified"] == true
        });
        if kind == c::LaneRetirementKind::RetainEvidence
            && payload_partial
            && let Some(done) = &previous
        {
            // The open attempt's own record (an operator's hold among them)
            // stands as it is.
            if open {
                return Ok(done.clone());
            }
            return Ok(
                json!({"status":"kept","by":"sweep","reason":PAYLOAD_PARTIAL,
                "completed_attempt":done["attempt"],"completed_reason":done["reason"],
                "lane":lane,"retry":"none","partial_effect_possible":true,
                "attempt_recorded":false,"acceptance_eligible":false,"release_proof":false}),
            );
        }
        let source = Path::new(&task.request.source.repository);
        if !source.join(c::LIFECYCLE).is_file() {
            return Ok(
                json!({"status":"kept","reason":"storage_lifecycle_helper_missing","lane_present":true,"acceptance_eligible":false,"release_proof":false}),
            );
        }
        let key = hold_key(source, lane, budget)?;
        // #160 E11a (C, review 4): a lane held for a reason no fresh plan
        // resolves (`retry: none`) stays as recorded while the Task, the
        // lane, its retention pin and the helper are the ones that attempt
        // saw: no new attempt, no new archive.
        if let Some(done) = previous
            .as_ref()
            .filter(|done| open && done["retry"] == "none")
        {
            let intent = read_bounded(&dir.join(INTENT), budget)?;
            if intent["decision_sequence"] == latest.sequence
                && intent["state_digest"].as_str()
                    == latest.events.last().map(|e| e.next_state_digest.as_str())
                && intent["lane_identity"] == lane_identity
                && hold_key_of(done, &intent) == key
                && (done.get("hold_watch").is_none() || !watch_changed(lane, &done["hold_watch"]))
            {
                return Ok(done.clone());
            }
        }
        // Review 2: a hold nothing observable reopens waits for an operator
        // (runbook), with every record kept.
        if let Some(done) = previous
            .as_ref()
            .filter(|done| open && done["retry"] == "operator")
        {
            return Ok(done.clone());
        }
        // A verification that left this lane pending (#195) named the
        // directory to reclaim; another directory at its path is not it.
        if previous.is_none()
            && pending_identity(&latest)?.is_some_and(|expected| expected != lane_identity)
        {
            return Err(rejected("maintenance_pending_lane_identity_changed"));
        }
        // #160 E11a review 2 (H5): a bounded number of attempts in a row
        // that did not progress; an attempt that removed something resets it.
        let stalled = previous
            .as_ref()
            .filter(|_| !released)
            .and_then(|done| done["stalled_attempts"].as_u64())
            .unwrap_or(0);
        if stalled >= MAX_LANE_ATTEMPTS {
            return Ok(
                json!({"status":"held","by":"sweep","reason":"task_lane_retire_attempts_exhausted",
                "stalled_attempts":stalled,"retry":"operator","acceptance_eligible":false,"release_proof":false}),
            );
        }
        // Review 5/6 (orphan, §16.1): an attempt whose child was not known
        // to have ended keeps its work. No new attempt while a process of
        // it is left (a hold whose key is those processes: pid and start
        // time); once none is, what it left is saved with the next attempt,
        // and its work goes.
        let mut orphan = None;
        let mut orphan_work = None;
        if let (Some(done), Some(prior)) = (&previous, &previous_intent)
            && done["work_retained"] == true
        {
            let old = attempt_id(prior["attempt"].as_str().unwrap_or_default())?.to_owned();
            let old_work = dir.join("out").join(format!("lane-sweep-{old}"));
            if let children::Children::Running(running) =
                attempt_children(&dir, &old, &old_work, budget)?
            {
                return Ok(
                    json!({"status":"kept","by":"sweep","reason":"task_lane_child_running",
                    "retry":"none","hold_processes":running.iter().map(children::Process::json)
                        .collect::<Vec<_>>(),"attempt_recorded":false,
                    "acceptance_eligible":false,"release_proof":false}),
                );
            }
            // Review 7 (§17 M2): what it left is saved (or found saved by a
            // stopped pass) and named in the next attempt's intent; its work
            // goes only once that intent is durable.
            let carried: TailLeft = optional_ref(done, "tail_journal")?.map(|item| {
                (
                    json!(item),
                    serde_json::from_value(done["tail_resume_journals"].clone())
                        .unwrap_or_default(),
                )
            });
            let taken = ingest_orphan(&dir, &old, &old_work, &carried, budget)?;
            if taken.0 != json!({}) {
                orphan = Some(taken);
            }
            orphan_work = Some(old_work);
        }
        // Review 4 (M2): after an attempt a passing cause stopped, the next
        // waits for its time.
        if let Some(after) = previous
            .as_ref()
            .filter(|_| !released)
            .and_then(|done| done["next_attempt_after_unix_ms"].as_u64())
            && backoff_now().is_some_and(|now| now < after)
        {
            return Ok(
                json!({"status":"kept","by":"sweep","reason":"deferred_backoff",
                "next_attempt_after_unix_ms":after,"attempt_recorded":false,
                "retry":previous.as_ref().map(|done| done["retry"].clone()),
                "acceptance_eligible":false,"release_proof":false}),
            );
        }
        // What this attempt continues (#160 E11a): the tail of the lane's
        // identity skeleton an earlier apply started, the plan whose
        // references later plans take their digests from, how many applies
        // in a row removed nothing for a lasting cause, and the last listing.
        let carried = |key: &str| -> Result<Option<ArtifactRefV1>, TaskError> {
            previous
                .as_ref()
                .map_or(Ok(None), |done| optional_ref(done, key))
        };
        // A payload retirement has neither (§21.2-3): the verification's
        // tail and plan are the whole-lane kind's.
        let payload = kind == c::LaneRetirementKind::RetainEvidence;
        let tail = match &previous {
            Some(_) => carried("tail_journal")?,
            None if payload => None,
            None => pending_tail(&dir, &latest, budget)?,
        };
        let baseline = match &previous {
            Some(_) => carried("reference_baseline")?,
            None if payload => None,
            None => run_baseline(&dir, &latest, lane, budget)?,
        };
        let prior = previous
            .as_ref()
            .filter(|_| !released)
            .and_then(|done| done["no_progress_streak"].as_u64())
            .unwrap_or(0);
        let resumed = previous
            .as_ref()
            .map_or(Value::Null, |done| done["tail_resume_journals"].clone());
        // The tail an orphan child's journal shows replaces the one carried.
        let (tail, resumed) = match orphan.as_ref().and_then(|(_, tail)| tail.clone()) {
            Some(Some((journal, extra))) => (
                Some(
                    serde_json::from_value::<ArtifactRefV1>(journal)
                        .map_err(|_| rejected("maintenance_orphan_journal_invalid"))?,
                ),
                if extra.is_empty() {
                    Value::Null
                } else {
                    json!(extra)
                },
            ),
            _ => (tail, resumed),
        };
        let previous_listing = previous
            .as_ref()
            .map_or(Value::Null, |done| done["applied_listing"].clone());
        // Reserve before archiving an old attempt or publishing any new intent
        // or workspace. Failure here starts nothing and keeps prior originals.
        // Child admission, preapply checks and removal still use `budget`.
        let proof_budget =
            budget.reserve_evidence_slice(ATTEMPT_EVIDENCE_BYTES, ATTEMPT_EVIDENCE_ENTRIES)?;
        // #160 E11a review 1: no attempt unless both children can start.
        if !budget.admits_two_children(MIN_PLAN_ENTRIES, MIN_APPLY_ENTRIES, MIN_CHILD_SECONDS) {
            return Ok(deferred("deferred_no_allowance"));
        }
        let chain = match previous.as_ref().filter(|_| open) {
            Some(done) => archive_kept(&dir, task, done, budget)?,
            None => chain_from_head(&dir, budget)?.end,
        };
        let attempt = format!(
            "{}-{}-{}",
            crate::closeout::now_unix_ms(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
        let intent = json!({"schema":kind_schema(kind),"kind":kind.as_str(),"phase":"plan","task_id":task.task_id,"decision_sequence":task.sequence,
            "state_digest":task.events.last().map(|e| &e.next_state_digest),"source":task.request.source,
            "attempt":attempt,"lane":lane,"lanes_root":root,"owner":c::lane_owner(&task.task_id),"work":work,
            "lane_identity":lane_identity,"evidence":refs,"no_progress_streak_before":prior,
            "tail_journal":tail,"tail_resume_journals":resumed,
            "reference_baseline":baseline,"previous_listing":previous_listing,
            "hold_key":key,"stalled_attempts_before":stalled,"archive_chain":chain,
            "transient_before":previous.as_ref().filter(|_| !released)
                .map_or(Value::Null, |done| done["transient"].clone()),
            // Review 8 (§18 L3): named whenever its work is to go, even
            // when it left nothing.
            "orphan_records":orphan_work.as_ref().map(|_| {
                let mut records = orphan.as_ref().map_or(json!({}), |(records, _)| records.clone());
                records["attempt"] = previous_intent.as_ref().map_or(Value::Null, |prior| prior["attempt"].clone());
                records
            }),
            "lanes_root_identity":identity(root)?,
            "policy":policy()});
        budget.check_effect()?;
        publish(&dir.join(INTENT), &intent, budget)?;
        // Review 7 (§17 M2): the orphan's work goes once the intent that
        // names what it left is durable.
        if let Some(old_work) = &orphan_work {
            remove_orphan_work(old_work, budget)?;
        }
        let out = dir.join("out");
        budget.check_effect()?;
        match fs::create_dir(&out) {
            Ok(()) => sync(&fs::File::open(&dir)?)?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&out)?.is_dir() {
                    return Err(rejected("maintenance_work_parent_not_directory"));
                }
            }
            Err(e) => return Err(e.into()),
        }
        // Never follow a symlink or reuse another attempt's workspace.
        budget.check_effect()?;
        fs::create_dir(&work)?;
        sync(&fs::File::open(&out)?)?;
        let work_identity = identity(&work)?;
        let evidence: Vec<_> = refs.iter().map(|r| dir.join(&r.name)).collect();
        let plan_command = || {
            plan_command(
                source,
                root,
                lane,
                task,
                &evidence,
                tail.as_ref(),
                baseline.as_ref(),
                &dir,
                &work,
                kind,
            )
        };
        let proof = match command_phase(
            &dir,
            &attempt,
            "plan",
            kind,
            plan_command()?,
            &work,
            budget,
            &proof_budget,
        ) {
            Ok(proof) => proof,
            // Review 1: the plan child never started; nothing to complete.
            Err(error) => {
                if !present(&dir.join(file_name(&attempt, "plan-launch.json")))? {
                    if discard_unstarted(&dir, &proof_budget)? {
                        return Ok(deferred(&format!("deferred_not_started:{error}")));
                    }
                    // Review 5 (M4): its intent was saved: completed as a
                    // plan that never started (or by the next pass).
                    if !present(&dir.join(file_name(&attempt, "plan-not-started.json")))? {
                        not_started(&dir, &attempt, "plan", &error, &proof_budget)?;
                    }
                }
                // Review 3 (M-1): a plan child that never started, by its
                // own record, is closed by `finish`; anything else is held.
                if !present(&dir.join(file_name(&attempt, "plan-not-started.json")))?
                    && !present(&dir.join(file_name(&attempt, "plan-proof.json")))?
                {
                    return Err(error);
                }
                Value::Null
            }
        };
        if proof["receipt"]["outcome"] == "exited" && proof["receipt"]["exit_code"] == 0 {
            let plan_path = work.join("plan/plan.json");
            let (plan_bytes, digest, kept) = super::read_plan_bounded_kind(
                &plan_path,
                &verified(&dir, &proof["stdout"], budget)?,
                lane,
                &dir,
                &refs,
                true,
                budget,
                kind,
            )
            .map_err(rejected)?;
            let plan_ref = reference(&dir, &file_name(&attempt, "plan.json"), budget)?;
            if budget.verify_ref(&dir, &plan_ref)? != plan_bytes {
                return Err(rejected("maintenance_saved_plan_changed"));
            }
            #[cfg(test)]
            if FAIL_NAME.with(|x| x.borrow().as_deref() == Some("corrupt-saved-plan")) {
                fs::write(dir.join(&plan_ref.name), b"corrupted")?;
            }
            if kept.is_none() {
                let fresh = home.load_bounded(task, budget)?;
                if fresh != latest
                    || required(home, &fresh, budget)? != refs
                    || identity(lane)? != lane_identity
                {
                    return Err(rejected("maintenance_preapply_revalidation_failed"));
                }
                phase_proof(&dir, &attempt, "plan", &plan_command()?, budget)?;
                if budget.verify_ref(&dir, &plan_ref)? != plan_bytes {
                    return Err(rejected("maintenance_saved_plan_changed"));
                }
                // read_plan again immediately before apply: the saved original refs
                // cannot be replaced with freshly hashed files from a new plan.
                let (_, fresh_digest, fresh_kept) = super::read_plan_bounded_kind(
                    &plan_path,
                    &verified(&dir, &proof["stdout"], budget)?,
                    lane,
                    &dir,
                    &refs,
                    true,
                    budget,
                    kind,
                )
                .map_err(rejected)?;
                if fresh_digest != digest || fresh_kept.is_some() {
                    return Err(rejected("maintenance_plan_changed"));
                }
                // §32.3: a gate seed that claimed the lane since the plan
                // (or a claim that cannot be checked) holds it before any
                // apply child starts, whatever the helper does; the key it
                // is held on is the one seen now. §32.4 (P2-1): one
                // observation decides both (the key's own `gate_seed_claim`).
                let now = hold_key(source, lane, budget)?;
                if now.get("gate_seed_claim") == Some(&json!(true)) {
                    publish(
                        &dir.join(file_name(&attempt, "apply-skipped.json")),
                        &json!({"reason": GATE_SEED_CLAIM_PINNED, "hold_key": now}),
                        budget,
                    )?;
                // Review 3 (L-3): the helper the plan ran is the one the
                // apply runs; a changed helper is planned afresh.
                } else if now["helper_sha256"] != key["helper_sha256"] {
                    publish(
                        &dir.join(file_name(&attempt, "apply-skipped.json")),
                        &json!({"reason": "helper_changed_since_plan"}),
                        budget,
                    )?;
                } else if let Err(error) = command_phase(
                    &dir,
                    &attempt,
                    "apply",
                    kind,
                    c::lifecycle_apply_kind(
                        source,
                        &plan_path,
                        &digest,
                        &dir,
                        &work.join("apply"),
                        kind,
                    )?,
                    &work,
                    budget,
                    &proof_budget,
                ) {
                    // Review 1/2/3 (M5, M-1): an apply whose child never
                    // started (no launch record, or its own record that the
                    // call failed before any child, or a receipt that says
                    // so) is completed as such; any other failure stays held.
                    let named = |suffix: &str| dir.join(file_name(&attempt, suffix));
                    let unstarted = !present(&named("apply-launch.json"))?
                        || present(&named("apply-not-started.json"))?
                        || (present(&named("apply-proof.json"))?
                            && read_bounded(&named("apply-proof.json"), budget)?["receipt"]["child_started"]
                                == false);
                    if !unstarted {
                        return Err(error);
                    }
                }
            }
        }
        // #160 E11a: the completion is what the saved records establish; a
        // reopen recomputes the same value from them (`finish`).
        let evidence = &proof_budget;
        let intent_bytes = evidence.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
        let done = finish(&dir, &latest, lane, &intent_bytes, evidence)?;
        settled_lane(&done, lane, &lane_identity)?;
        publish(&dir.join(SWEEP_SIDECAR), &done, evidence)?;
        validate_finished(&dir, &latest, evidence)?;
        budget.check_effect()?;
        // Only the fully persisted and re-read result permits our work removal.
        if identity(&work)? != work_identity {
            return Err(rejected("maintenance_work_identity_changed"));
        }
        if done["work_retained"] == true {
            return Ok(done);
        }
        hit("remove-work", false)?;
        crate::closeout::remove_tree_bounded(&work, budget)?;
        hit("remove-work", true)?;
        Ok(done)
    })();
    result.unwrap_or_else(|e| failed(e, lane))
}

/// #160 E11a (F, review 1): an attempt whose children ended with every
/// record saved, but whose completion was never published (the publication
/// failed), is completed from those records exactly as the forward path
/// would have; one whose plan child never started is discarded. An attempt
/// whose records do not establish a completion stays held, as does every
/// attempt recorded before #160 E11a. Returns whether it changed anything.
pub(crate) fn republish_unfinished_bounded(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    if !present(&dir.join(INTENT))?
        || present(&dir.join(SWEEP_SIDECAR))?
        || crate::closeout::retirement_hold(task).is_some()
    {
        return Ok(false);
    }
    let intent_bytes = budget.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
    let intent: Value = serde_json::from_slice(&intent_bytes)
        .map_err(|_| rejected("maintenance_intent_invalid"))?;
    if !intent["no_progress_streak_before"].is_u64() {
        return Ok(false);
    }
    let lane = checked_intent(dir, task, &intent, budget)?;
    budget.check_effect()?;
    if discard_unstarted(dir, budget)? {
        return Ok(true);
    }
    // Review 3 (M-1): a phase whose child the runtime lost (a restart) is
    // recorded from what it left before the attempt is completed.
    let attempt = intent["attempt"].as_str().unwrap_or_default();
    let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
    // Review 5 (M4): a plan whose intent was saved and whose child was never
    // launched is completed as never started (and counted as a passing
    // cause), never left behind.
    let named = |suffix: &str| dir.join(file_name(attempt, suffix));
    if present(&named("plan-intent.json"))?
        && !present(&named("plan-launch.json"))?
        && !present(&named("plan-not-started.json"))?
    {
        not_started(
            dir,
            attempt,
            "plan",
            &rejected("maintenance_plan_not_launched"),
            budget,
        )?;
    }
    for phase in ["plan", "apply"] {
        let named = |suffix: &str| dir.join(file_name(attempt, &format!("{phase}-{suffix}")));
        let proof = present(&named("proof.json"))?;
        if present(&named("launch.json"))?
            && !present(&named("interrupted.json"))?
            && if proof {
                proof_incomplete(dir, attempt, phase, &work, budget)?
            } else {
                !present(&named("not-started.json"))?
            }
        {
            if !record_interrupted(dir, attempt, phase, &work, budget)? {
                return Ok(false);
            }
        }
    }
    let done = finish(dir, task, &lane, &intent_bytes, budget)?;
    let mut invalidated = false;
    if present(&lane)? {
        let recorded = intent["lane_identity"].clone();
        // §32.5 (P2-B): a retirement whose very directory is at the lane's
        // path is saved as the completion it would be, and invalidated.
        if done["status"] == "retired" && identity(&lane)? == recorded {
            let bytes = serde_json::to_vec(&done).map_err(|e| rejected(e.to_string()))?;
            invalidate(dir, &intent, &bytes, &done, "lane_present", &lane, budget)?;
            invalidated = true;
        } else {
            settled_lane(&done, &lane, &recorded)?;
        }
    }
    if !invalidated {
        budget.check_effect()?;
        publish(&dir.join(SWEEP_SIDECAR), &done, budget)?;
    }
    validate_finished(dir, task, budget)?;
    // Review 4 (M4): the work of a child whose end is not confirmed stays.
    if done["work_retained"] == true {
        return Ok(true);
    }
    let work = dir.join("out").join(format!(
        "lane-sweep-{}",
        intent["attempt"].as_str().unwrap_or_default()
    ));
    match fs::symlink_metadata(&work) {
        Ok(meta) if meta.is_dir() => {
            budget.check_effect()?;
            hit("remove-work", false)?;
            crate::closeout::remove_tree_bounded(&work, budget)?;
            hit("remove-work", true)?;
        }
        Ok(_) => return Err(rejected("maintenance_work_identity_changed")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(true)
}

/// #160 E11a review 3 (M-2): a lane gone while an attempt of its
/// retirement is open (a tail that removed it before its record, or a lane
/// removed between passes) is settled when the next attempt would start:
/// one attempt without children records the absence, and the tail's own
/// records decide it: `retired` (`retired_by: tail_steps`) when they show
/// every entry of the skeleton removed, otherwise
/// `task_lane_absent_unconfirmed` for an operator. Nothing to settle (no
/// open attempt, a retired one, or the lane is there) is None.
pub(crate) fn settle_absent_lane_bounded(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    budget: &MaintenanceBudget,
) -> Option<Value> {
    settle_absent_lane_in(Home::Task(store), task, root, budget)
}
/// [`settle_absent_lane_bounded`] for the lane of the records `home` keeps.
pub(super) fn settle_absent_lane_in(
    home: Home<'_>,
    task: &TaskSnapshotV1,
    root: &Path,
    budget: &MaintenanceBudget,
) -> Option<Value> {
    let dir = home.dir(task).ok()?;
    let lane = recorded_lane(home, task, root, budget).ok()?;
    let result = (|| -> Result<Option<Value>, TaskError> {
        release_pending_bounded(&dir, task, budget)?;
        invalidate_unadoptable_bounded(&dir, task, budget)?;
        if present(&lane)? {
            return Ok(None);
        }
        // §32.5 (P1-A): a tail stopped between its root's rename and the
        // tombstone's removal: the root is put back under its name, and the
        // next pass continues the tail as for any root left.
        if restore_tombstone(&dir, task, &lane, budget)? {
            return Ok(Some(
                json!({"status":"kept","by":"sweep","reason":"task_lane_tombstone_restored",
                "retry":"tail","attempt_recorded":false,"partial_effect_possible":true,
                "acceptance_eligible":false,"release_proof":false}),
            ));
        }
        // Review 5 (M2): released by an operator with no attempt open and
        // the lane's path empty: recorded gone, and so retired.
        if !present(&dir.join(INTENT))? {
            if !present(&dir.join(ARCHIVE_CHAIN))? {
                return Ok(None);
            }
            let read = chain_from_head(&dir, budget)?;
            let Some((prior, previous)) = chain_head(&dir, &read.lines, budget)? else {
                // §26.2: the lane gone after a closing line, with no
                // whole-lane attempt yet, is recorded as any lane gone is.
                if let Some(line) = read
                    .lines
                    .iter()
                    .rev()
                    .find(|line| line["kind"] != "operator_release")
                    .filter(|line| line["kind"] == SUPERSEDED)
                {
                    return record_gone_lane(
                        home,
                        &dir,
                        task,
                        root,
                        &lane,
                        &superseded_previous(),
                        false,
                        &line["lane_identity"],
                        budget,
                    )
                    .map(Some);
                }
                return Ok(None);
            };
            let recorded = recorded_identity(&prior).clone();
            return record_gone_lane(
                home, &dir, task, root, &lane, &previous, false, &recorded, budget,
            )
            .map(Some);
        }
        let intent = read_bounded(&dir.join(INTENT), budget)?;
        if !intent["no_progress_streak_before"].is_u64() {
            return Ok(None);
        }
        if let Some(reason) = maintenance_hold_bounded(&dir, task, budget) {
            return Err(rejected(reason));
        }
        let previous = validate_finished(&dir, task, budget)?;
        if is_retired(&previous) {
            return Ok(None);
        }
        if intent["phase"] == "lane_absent" {
            return Ok(Some(previous));
        }
        let recorded = recorded_identity(&intent).clone();
        record_gone_lane(
            home, &dir, task, root, &lane, &previous, true, &recorded, budget,
        )
        .map(Some)
    })();
    result.unwrap_or_else(|e| Some(failed(e, &lane)))
}
/// The journal of the tail the Task's lane retirement carries on, once the
/// child that last worked on it is known to have ended: the open attempt's
/// validated completion (not one whose child's end is unconfirmed), the
/// newest archive's, or the verification's own (§32.5).
fn carried_tail_journal(
    dir: &Path,
    task: &TaskSnapshotV1,
    budget: &MaintenanceBudget,
) -> Result<Option<Vec<u8>>, TaskError> {
    let done = if present(&dir.join(INTENT))? {
        if !present(&dir.join(SWEEP_SIDECAR))? {
            return Ok(None);
        }
        validate_finished(dir, task, budget)?
    } else if present(&dir.join(ARCHIVE_CHAIN))? {
        let read = chain_from_head(dir, budget)?;
        match chain_head(dir, &read.lines, budget)? {
            Some((_, done)) => done,
            None => return Ok(None),
        }
    } else {
        return pending_tail(dir, task, budget)?
            .map(|item| budget.verify_ref(dir, &item))
            .transpose();
    };
    if done["work_retained"] == true || done["released_unverified"] == true {
        return Ok(None);
    }
    optional_ref(&done, "tail_journal")?
        .map(|item| budget.verify_ref(dir, &item))
        .transpose()
}
/// The root a tail recorded (§32.5): its identity and its tombstone's name,
/// from the journal's `tail_intent`.
fn recorded_root(journal: &[u8], lane: &Path) -> Option<(u64, u64, String)> {
    let lines = journal_lines(journal).ok()?;
    let intent = lines.iter().find(|line| line["phase"] == "tail_intent")?;
    let root = intent["entries"].as_array()?.last()?;
    let name = lane.file_name()?.to_str()?;
    let tombstone = root["tombstone"]
        .as_str()
        .filter(|t| valid_tombstone(name, t))?;
    (root["path"] == "")
        .then(|| (root["dev"].as_u64(), root["ino"].as_u64()))
        .and_then(|(dev, ino)| Some((dev?, ino?, tombstone.to_owned())))
}
/// A tombstone's name for the lane `name` (§32.5): hidden, never a lane's.
fn valid_tombstone(name: &str, tombstone: &str) -> bool {
    tombstone
        .strip_prefix(&format!(".{name}.retire-"))
        .is_some_and(|rest| !rest.is_empty() && !rest.contains(['/', '\0']))
        && tombstone.len() <= 255
}
/// §32.5 (P1-A): the lane's path is empty and the root its tail recorded is
/// under that tail's tombstone (a helper stopped between the rename and the
/// removal): put back under the lane's name (no replace) and made durable.
/// Nothing is removed here. Anything else (no such tail, a child whose end
/// is unconfirmed, another directory or none under the tombstone) is left.
fn restore_tombstone(
    dir: &Path,
    task: &TaskSnapshotV1,
    lane: &Path,
    budget: &MaintenanceBudget,
) -> Result<bool, TaskError> {
    let Some(journal) = carried_tail_journal(dir, task, budget)? else {
        return Ok(false);
    };
    let (Some((dev, ino, tombstone)), Some(parent)) =
        (recorded_root(&journal, lane), lane.parent())
    else {
        return Ok(false);
    };
    let at = parent.join(&tombstone);
    budget.entries(1)?;
    match fs::symlink_metadata(&at) {
        Ok(meta) if meta.is_dir() && (meta.dev(), meta.ino()) == (dev, ino) => {}
        Ok(_) => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    }
    budget.check_effect()?;
    rename_noreplace(&at, lane)?;
    sync(&fs::File::open(parent)?)?;
    Ok(true)
}
/// Rename `from` to `to`, failing when `to` exists (macOS `renameatx_np`
/// with `RENAME_EXCL`); refused where it is not measured (§32.5).
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let from = std::ffi::CString::new(from.as_os_str().as_bytes())?;
        let to = std::ffi::CString::new(to.as_os_str().as_bytes())?;
        // SAFETY: both paths are NUL-terminated C strings that outlive the
        // call; the descriptors are AT_FDCWD.
        let result = unsafe {
            libc::renameatx_np(
                libc::AT_FDCWD,
                from.as_ptr(),
                libc::AT_FDCWD,
                to.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        if result != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (from, to);
        Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
    }
}
/// One attempt without children recording that the directory the last
/// attempt (`open`, or archived) was made for, `recorded`, is gone from the
/// lane's path (another directory may be there now, which is never touched).
/// The tail's records decide it (`finish`, phase `lane_absent`).
#[allow(clippy::too_many_arguments)]
fn record_gone_lane(
    home: Home<'_>,
    dir: &Path,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
    previous: &Value,
    open: bool,
    recorded: &Value,
    budget: &MaintenanceBudget,
) -> Result<Value, TaskError> {
    let dir = dir.to_path_buf();
    let lane = lane.to_path_buf();
    {
        let latest = home.load_bounded(task, budget)?;
        if latest != *task {
            return Err(rejected("maintenance_snapshot_changed"));
        }
        let refs = required(home, &latest, budget)?;
        // §28.1 (P1): that the lane is gone and that the last attempt's
        // child has ended are confirmed apart. A child whose end its
        // supervisor did not confirm (`work_retained`, or an attempt an
        // operator released unverified) is looked for as a continuation
        // looks for it: while a process of it is left, nothing is recorded
        // and its work stays (a hold whose key is those processes); once
        // none is, what it left is saved and named in this attempt's intent
        // before its work goes.
        let mut orphan = None;
        if previous["work_retained"] == true || previous["released_unverified"] == true {
            let old = attempt_id(previous["attempt"].as_str().unwrap_or_default())?.to_owned();
            let old_work = dir.join("out").join(format!("lane-sweep-{old}"));
            if let children::Children::Running(running) =
                attempt_children(&dir, &old, &old_work, budget)?
            {
                return Ok(
                    json!({"status":"kept","by":"sweep","reason":"task_lane_child_running",
                    "retry":"none","hold_processes":running.iter().map(children::Process::json)
                        .collect::<Vec<_>>(),"attempt_recorded":false,
                    "acceptance_eligible":false,"release_proof":false}),
                );
            }
            let carried: TailLeft = optional_ref(previous, "tail_journal")?.map(|item| {
                (
                    json!(item),
                    serde_json::from_value(previous["tail_resume_journals"].clone())
                        .unwrap_or_default(),
                )
            });
            let (records, tail) = ingest_orphan(&dir, &old, &old_work, &carried, budget)?;
            orphan = Some((records, tail, old, old_work));
        }
        budget.check_effect()?;
        let chain = if open {
            archive_kept(&dir, task, previous, budget)?
        } else {
            chain_from_head(&dir, budget)?.end
        };
        let replaced = present(&lane)?;
        // Review 5 (M2): the operator released the last attempt and nothing
        // is at the lane's path.
        // Review 6 (§16.4 L2): under the lanes root the attempt recorded
        // (the same directory, on the same mount).
        let read = chain_from_head(&dir, budget)?;
        let same_root = chain_head(&dir, &read.lines, budget)?.is_some_and(|(prior, _)| {
            identity(root).is_ok_and(|now| prior["lanes_root_identity"] == now)
        });
        let released_absent = !open
            && !replaced
            && same_root
            && read
                .lines
                .last()
                .is_some_and(|line| line["kind"] == "operator_release" && line["phase"] == "done");
        let attempt = format!(
            "{}-{}-{}",
            crate::closeout::now_unix_ms(),
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let work = dir.join("out").join(format!("lane-sweep-{attempt}"));
        let source = Path::new(&task.request.source.repository);
        let key = if source.join(c::LIFECYCLE).is_file() {
            hold_key(source, &lane, budget)?
        } else {
            Value::Null
        };
        // The chain's kind (§21.2-1): the attempt it closes keeps it.
        let kind = record_kind(previous)?;
        // The tail an orphan child's journal shows replaces the one carried.
        let (tail, resumed) = match orphan.as_ref().and_then(|(_, tail, _, _)| tail.clone()) {
            Some(Some((journal, extra))) => (
                journal,
                if extra.is_empty() {
                    Value::Null
                } else {
                    json!(extra)
                },
            ),
            _ => (
                previous["tail_journal"].clone(),
                previous["tail_resume_journals"].clone(),
            ),
        };
        // §28.1: the duty to keep the old attempt's work, carried to this
        // attempt by name (its attempt and work), with what it left.
        let orphan_records = orphan.as_ref().map(|(records, _, old, old_work)| {
            let mut records = records.clone();
            records["attempt"] = json!(old);
            records["work"] = json!(old_work);
            records
        });
        let intent = json!({"schema":kind_schema(kind),"kind":kind.as_str(),"phase":"lane_absent","lane_replaced":replaced,"task_id":task.task_id,
            "decision_sequence":task.sequence,
            "state_digest":task.events.last().map(|e| &e.next_state_digest),"source":task.request.source,
            "attempt":attempt,"lane":lane,"lanes_root":root,"owner":c::lane_owner(&task.task_id),"work":work,
            "lane_identity":null,"recorded_lane_identity":recorded,"released_absent":released_absent,
            "lanes_root_identity":identity(root)?,"evidence":refs,
            "no_progress_streak_before":previous["no_progress_streak"].as_u64().unwrap_or(0),
            "tail_journal":tail,"tail_resume_journals":resumed,
            "reference_baseline":previous["reference_baseline"],
            "previous_listing":previous["applied_listing"],"hold_key":key,
            "stalled_attempts_before":previous["stalled_attempts"].as_u64().unwrap_or(0),
            "archive_chain":chain,"orphan_records":orphan_records,
            "policy":policy()});
        budget.check_effect()?;
        publish(&dir.join(INTENT), &intent, budget)?;
        // The old work goes once the intent that names what it left is
        // durable (a stopped pass's next pass removes it, as it does for a
        // continuation).
        if let Some((_, _, _, old_work)) = &orphan {
            remove_orphan_work(old_work, budget)?;
        }
        let intent_bytes = budget.read(&dir.join(INTENT), MAX_RECORD_BYTES)?;
        let done = finish(&dir, &latest, &lane, &intent_bytes, budget)?;
        publish(&dir.join(SWEEP_SIDECAR), &done, budget)?;
        validate_finished(&dir, &latest, budget)?;
        Ok(done)
    }
}

#[cfg(test)]
pub(crate) fn retire_leftover(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
    lane: &Path,
) -> Value {
    retire_leftover_bounded(store, task, root, lane, &MaintenanceBudget::default())
}
#[cfg(test)]
pub(crate) fn maintenance_hold(dir: &Path, task: &TaskSnapshotV1) -> Option<String> {
    maintenance_hold_bounded(dir, task, &MaintenanceBudget::default())
}
#[cfg(test)]
pub(crate) fn leftover_lane(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    root: &Path,
) -> Option<PathBuf> {
    leftover_lane_bounded(store, task, root, &MaintenanceBudget::default())
        .ok()
        .flatten()
}
#[cfg(test)]
fn read(path: &Path) -> Result<Value, TaskError> {
    read_bounded(path, &MaintenanceBudget::default())
}

#[cfg(test)]
#[path = "lane_sweep_tests.rs"]
pub(super) mod tests;

#[cfg(test)]
thread_local! { static UNKNOWN_PHASE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }
#[cfg(test)]
fn inject_unknown(
    phase: &str,
    original: &Path,
    receipt: &mut CommandReceipt,
) -> Result<(), TaskError> {
    let budget = &MaintenanceBudget::default();
    if UNKNOWN_PHASE.with(|x| x.borrow().as_deref() == Some(phase)) {
        let mut raw = read_bounded(original, budget)?;
        raw["child_reaped"] = json!(false);
        raw["observation_complete"] = json!(false);
        raw["observation_errors"] = json!(["injected_receipt_observation_loss"]);
        fs::write(original, serde_json::to_vec(&raw).unwrap())?;
        receipt.supervisor = Some(raw);
        receipt.child_reaped = false;
        receipt.exit_code = None;
        receipt.outcome = "outcome_unknown".into();
    }
    // #239 #320: the state a supervisor killed between creating its record
    // and writing it leaves (the runner's wait after parent EOF ran out): the
    // record there and empty, and the receipt the runner then makes of it
    // (`domain::execute_with_live_setup`: `supervisor_cleanup_unknown`).
    if EMPTY_RECORD_PHASE.with(|x| x.borrow().as_deref() == Some(phase)) {
        fs::write(original, b"")?;
        receipt.supervisor = Some(json!({"argv":receipt.supervisor
            .as_ref().map_or(Value::Null, |raw| raw["argv"].clone()),
            "child_reaped":false,"error":"supervisor_cleanup_unknown"}));
        receipt.child_reaped = false;
        receipt.exit_code = None;
        receipt.outcome = "outcome_unknown".into();
    }
    Ok(())
}
#[cfg(test)]
thread_local! { static EMPTY_RECORD_PHASE: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) }; }

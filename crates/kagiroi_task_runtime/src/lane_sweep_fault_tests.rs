//! #160 E11a review 4/5: the fault-injection test of a Task lane's
//! retirement, the acceptance criterion of DESIGN.md §14 as made strict by
//! §15.1. The runtime crashes at every point an attempt passes; each other
//! way to stop it is injected at `STAGES`, a point of each stage of an
//! attempt.
//!
//! Where an attempt is stopped: each durable write before and after it and
//! between its link and the removal of its temporary file, the start of a
//! child, the child running (at its start, and for an apply after it removed
//! something), the child ended; the release an operator requests, carried
//! out by the runtime; the attempt that records a lane gone; and, with the
//! real lifecycle helper as the child, inside the helper (between a removal
//! and its record, between `tail_intent` and the first `tail_step`, between
//! `tail_step`s, around `done`) through a test-only wrapper.
//!
//! How: a stop request, its deadline, an I/O error (EEXIST, ENOSPC) once or
//! over several passes, a failed spawn once or over several passes, the
//! runtime ending in the test (a panic: its supervisor ends the child), the
//! runtime's process killed in a separate process (`SIGKILL`; its supervisor
//! ends the child), the runtime and the child's supervisor killed (the child
//! is left an orphan, still running at the next pass, with no supervisor
//! record), and a second fault on the path the first one left.
//!
//! What each must reach, repeating passes: the lane retired, recorded as
//! `status: retired` in a durable completion bound to its intent (a lane
//! that is merely gone is not enough); or a hold with a key (`retry: none`)
//! that goes on to retired once the key changes. `retry: operator`, retired
//! after the release tool of the runbook, is accepted only for the
//! combinations `operator_allowed` names, each with why no pass can go on by
//! itself. Throughout, nothing outside the plan is removed, no saved record
//! is removed or rewritten (the open attempt's two records are archived byte
//! for byte), a lane still there is never recorded as retired, the records
//! stay bounded (also over persisting faults), and no temporary file of a
//! save is left at the end.
use super::super::inject::{self, Fault, Mode};
use super::*;
use std::cell::Cell;
use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

/// Passes after the faulted one before a combination counts as stuck.
const PASSES: usize = 16;
/// Files a Task directory may hold over a whole combination.
const MAX_TASK_FILES: usize = 220;
/// Lines the archive chain may hold over a whole combination.
const MAX_CHAIN_LINES: usize = 28;
/// Each pass comes a day after the one before: after any backoff (review
/// 4, M2) and any wait for a supervisor's record (review 5, L4).
const DAY_MS: u64 = 86_400_000;

thread_local! {
    static PASS_CLOCK: Cell<u64> = const { Cell::new(0) };
    /// How far the test's clock moves before each pass.
    static CLOCK_STEP: Cell<u64> = const { Cell::new(DAY_MS) };
    /// The kind of retirement this thread's passes make: the payload kind
    /// (#160 E11a review 11, §21.3) or the whole lane.
    static PAYLOAD: Cell<bool> = const { Cell::new(false) };
    /// Discovery that records the points of the passes after the first.
    static SEEN_AFTER_FIRST: Cell<bool> = const { Cell::new(false) };
    /// How the last discovery's combination ended (§25.2).
    static LAST_ENDING: Cell<Option<Ending>> = const { Cell::new(None) };
    /// The faults the last combination of this thread fired (§28.2).
    static LAST_FIRED: std::cell::RefCell<Vec<Fired>> = const { std::cell::RefCell::new(Vec::new()) };
    /// The repeats of a persisting fault of the last combination of this
    /// thread that no later pass reached (§28.2).
    static LAST_REPEATS: Cell<u32> = const { Cell::new(0) };
}

/// A fault a combination fired (#160 E11a §28.2): in which pass, in a
/// separate process or this one, and how that pass ended.
#[derive(Clone, Debug)]
struct Fired {
    fault: Fault,
    pass: usize,
    separate: bool,
    ended: String,
}

fn next_clock() -> u64 {
    let step = CLOCK_STEP.with(Cell::get);
    PASS_CLOCK.with(|clock| {
        let now = clock.get().max(crate::closeout::now_unix_ms()) + step;
        clock.set(now);
        now
    })
}

/// Combinations run at once over all the tests of this binary: no more
/// than the host's processors (review 6, §16.5). Each runs in its own
/// temporary directory, with its own thread's hooks. Review 8 (§18.1): the
/// tests' own threads (at most the processors, libtest's) take no slot; a
/// combination and a test run side by side, each mostly waiting on its
/// children, so the children of both stay within twice the processors.
fn slots() -> &'static (std::sync::Mutex<usize>, std::sync::Condvar) {
    static SLOTS: std::sync::OnceLock<(std::sync::Mutex<usize>, std::sync::Condvar)> =
        std::sync::OnceLock::new();
    SLOTS.get_or_init(|| {
        let processors = std::thread::available_parallelism().map_or(4, usize::from);
        (
            std::sync::Mutex::new(processors.max(2)),
            std::sync::Condvar::new(),
        )
    })
}
struct CaseSlot;

impl CaseSlot {
    fn acquire() -> Self {
        let (count, freed) = slots();
        let mut available = count.lock().unwrap_or_else(|e| e.into_inner());
        while *available == 0 {
            available = freed.wait(available).unwrap_or_else(|e| e.into_inner());
        }
        *available -= 1;
        Self
    }
}

impl Drop for CaseSlot {
    fn drop(&mut self) {
        let (count, freed) = slots();
        *count.lock().unwrap_or_else(|e| e.into_inner()) += 1;
        freed.notify_one();
    }
}
/// The first field of a combination's line on the test binary's standard
/// error (review 9, §20.4; §28.3): what the dedicated gate compares,
/// combination by combination, with the plan it pins. Never on libtest's
/// standard output: with `RUST_TEST_THREADS=1` libtest leaves a result line
/// open while the test runs.
pub(super) const CASE_LINE: &str = "KAGIROI_FAULT_CASE_V1";
/// The first field of the record of what a combination fired (§28.2), on
/// the same stream: each fault's point, before or after, mode, the times it
/// had left, the pass, and how that pass ended, and the repeats of a
/// persisting fault no later pass reached (`repeats_unreached`). The gate's
/// verdict counts these; the combination fails by itself when a fault never
/// fired.
pub(super) const FIRED_LINE: &str = "KAGIROI_FAULT_FIRED_V1";
/// Reports one combination of the running test: `planned` for each before
/// any runs, `executed` once it ran to its end (whatever its outcome). The
/// line goes to the process's standard error directly, past libtest's
/// capture, whole (one write under the lock).
fn case_line(event: &str, test: &str, case: &str) {
    let case = case.replace(['\t', '\n', '\r'], " ");
    stderr_line(&format!("{CASE_LINE}\t{event}\t{test}\t{case}\n"));
}
fn stderr_line(line: &str) {
    use std::io::Write;
    let mut err = std::io::stderr().lock();
    err.write_all(line.as_bytes()).unwrap();
    err.flush().unwrap();
}
/// The record of what the combination just run on this thread fired.
fn fired_line(test: &str, case: &str) {
    let fired: Vec<Value> = LAST_FIRED.with(|last| {
        last.borrow_mut()
            .drain(..)
            .map(|fired| {
                json!({"point":fired.fault.point,"after":fired.fault.after,
                    "mode":format!("{:?}", fired.fault.mode),"times_left":fired.fault.times,
                    "pass":fired.pass,"separate":fired.separate,"ended":fired.ended})
            })
            .collect()
    });
    let case = case.replace(['\t', '\n', '\r'], " ");
    let repeats = LAST_REPEATS.with(Cell::get);
    stderr_line(&format!(
        "{FIRED_LINE}\t{test}\t{case}\t{}\n",
        json!({"fired": fired, "repeats_unreached": repeats})
    ));
}
/// Runs every job on a fresh thread. Reserve its slot before spawn so the
/// process never creates a waiting thread for every remaining case. Returns the
/// failures they report. Each job is a combination of the calling test, its
/// identity its `Debug` form.
fn parallel<T: Send + std::fmt::Debug>(
    jobs: Vec<T>,
    run: impl Fn(T) -> Option<String> + Sync,
) -> Vec<String> {
    assert!(!jobs.is_empty(), "no combination ran");
    let (count, began) = (jobs.len(), std::time::Instant::now());
    let test = std::thread::current().name().unwrap_or("?").to_owned();
    let jobs: Vec<(String, T)> = jobs
        .into_iter()
        .map(|job| (format!("{job:?}"), job))
        .collect();
    for (id, _) in &jobs {
        case_line("planned", &test, id);
    }
    let run = &run;
    let test = &test;
    std::thread::scope(|scope| {
        let handles: Vec<_> = jobs
            .into_iter()
            .map(|(id, job)| {
                let slot = CaseSlot::acquire();
                scope.spawn(move || {
                    LAST_FIRED.with(|last| last.borrow_mut().clear());
                    LAST_REPEATS.with(|left| left.set(0));
                    let outcome = run(job);
                    drop(slot);
                    fired_line(test, &id);
                    case_line("executed", test, &id);
                    outcome
                })
            })
            .collect();
        let failures = handles
            .into_iter()
            .filter_map(|handle| handle.join().unwrap_or_else(|_| Some("panicked".into())))
            .collect();
        if std::env::var_os("KAGIROI_FAULT_TIMING").is_some() {
            eprintln!(
                "FAULT_TIMING {} combinations={count} seconds={:.1}",
                std::thread::current().name().unwrap_or("?"),
                began.elapsed().as_secs_f64()
            );
        }
        failures
    })
}

fn summary(pass: Result<crate::runner::MaintenancePass, TaskError>) -> String {
    match pass {
        Ok(pass) => {
            let record = pass.closed.first().map(|(_, record)| record.clone());
            let sweep = record
                .as_ref()
                .map(|r| r.get("lane_retire").cloned().unwrap_or(r.clone()));
            format!(
                "{}",
                sweep.map_or(json!({"pass":"nothing"}), |r| json!({"status":r["status"],
                "reason":r["reason"],"retry":r["retry"],"failure":pass.failure.map(|e|e.to_string())}))
            )
        }
        Err(error) => format!("{{\"error\":\"{error}\"}}"),
    }
}

/// One maintenance pass in this process.
fn pass(f: &Fixture) -> String {
    let stop = Arc::new(AtomicBool::new(false));
    inject::STOP.with(|slot| *slot.borrow_mut() = Some(stop.clone()));
    let budget = MaintenanceBudget::new(Default::default(), stop);
    let store = FileTaskStore::open(f.store.root()).unwrap();
    BACKOFF_NOW.with(|now| now.set(Some(next_clock())));
    if PAYLOAD.with(Cell::get) {
        // The payload kind's pass (the runner starts it for a Task whose
        // isolated reuse request ended): the lane's retirement alone.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            let _lock = crate::domain::run_lock(&f.dir).unwrap();
            retire_payload_bounded(&store, &f.task, &f.root, &f.lane, &budget)
        }));
        crate::maintenance_budget::EXPIRED.with(|expired| expired.set(false));
        inject::STOP.with(|slot| *slot.borrow_mut() = None);
        BACKOFF_NOW.with(|now| now.set(None));
        return match outcome {
            Ok(record) => json!({"status":record["status"],"reason":record["reason"],
                "retry":record["retry"],"failure":null})
            .to_string(),
            Err(_) => "{\"crashed\":true}".into(),
        };
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| {
        crate::runner::reclaim_leftovers_bounded(&store, &f.config(), &budget, None)
    }));
    crate::maintenance_budget::EXPIRED.with(|expired| expired.set(false));
    inject::STOP.with(|slot| *slot.borrow_mut() = None);
    BACKOFF_NOW.with(|now| now.set(None));
    match outcome {
        Ok(pass) => summary(pass),
        Err(_) => "{\"crashed\":true}".into(),
    }
}

use inject::CHILD_PASS;

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Stop => "stop",
        Mode::Deadline => "deadline",
        Mode::Crash => "crash",
        Mode::Eexist => "eexist",
        Mode::Enospc => "enospc",
        Mode::SpawnFailure => "spawn",
        Mode::Kill => "kill",
        Mode::KillAll => "kill-all",
    }
}
fn mode_named(name: &str) -> Mode {
    [
        Mode::Stop,
        Mode::Deadline,
        Mode::Crash,
        Mode::Eexist,
        Mode::Enospc,
        Mode::SpawnFailure,
        Mode::Kill,
        Mode::KillAll,
    ]
    .into_iter()
    .find(|mode| mode_name(*mode) == name)
    .unwrap()
}

/// One maintenance pass in a separate process (this test binary run again
/// for `separate_process_pass`): the faults may kill it.
fn separate_pass(f: &Fixture, faults: &[Fault]) -> String {
    separate_pass_logged(f, faults, Some(&f.source), None)
}
/// `held`: where the child marks that it is running (the first pass's, or
/// this process's at the time); `log`: the file each firing is appended to
/// (§28.2).
fn separate_pass_logged(
    f: &Fixture,
    faults: &[Fault],
    held: Option<&Path>,
    log: Option<&Path>,
) -> String {
    let spec = json!({"store":f.store.root(),"root":f.root,"source":f.source,
        "now":next_clock(),"payload":PAYLOAD.with(Cell::get),"task":f.task.task_id,
        "held":held,"fire_log":log,
        "faults":faults.iter().map(|fault| json!({"point":fault.point,"after":fault.after,
            "mode":mode_name(fault.mode),"times":fault.times})).collect::<Vec<_>>()});
    // Its test is in the first whole-lane gate's module (§24.8).
    let name = format!(
        "{}::whole::a::separate_process_pass",
        module_path!().split_once("::").unwrap().1
    );
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &name, "--nocapture", "--test-threads", "1"])
        .env(CHILD_PASS, spec.to_string())
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    use std::os::unix::process::ExitStatusExt;
    match output.status.signal() {
        Some(signal) => format!("{{\"killed\":{signal}}}"),
        None => format!("{{\"separate\":{}}}", output.status.code().unwrap_or(-1)),
    }
}

/// Run only by `separate_pass`: one pass of the Task store it names, with
/// its faults; a test run without the variable does nothing.
fn separate_process_pass() {
    let Some(spec) = std::env::var_os(CHILD_PASS) else {
        return;
    };
    let spec: Value = serde_json::from_str(spec.to_str().unwrap()).unwrap();
    let path = |key: &str| PathBuf::from(spec[key].as_str().unwrap());
    let store = FileTaskStore::open(path("store")).unwrap();
    let config = crate::runner::RunnerConfig {
        task_lanes_root: Some(path("root")),
        failed_retention: crate::closeout::FailureRetention::NONE,
        ..Default::default()
    };
    inject::CHILD_HELD.with(|held| *held.borrow_mut() = spec["held"].as_str().map(PathBuf::from));
    inject::FIRE_LOG.with(|log| *log.borrow_mut() = spec["fire_log"].as_str().map(PathBuf::from));
    BACKOFF_NOW.with(|now| now.set(spec["now"].as_u64()));
    inject::QUEUE.with(|queue| {
        *queue.borrow_mut() = spec["faults"]
            .as_array()
            .unwrap()
            .iter()
            .map(|fault| Fault {
                point: fault["point"].as_str().unwrap().into(),
                after: fault["after"].as_bool().unwrap(),
                mode: mode_named(fault["mode"].as_str().unwrap()),
                times: fault["times"].as_u64().unwrap() as u32,
            })
            .collect()
    });
    let budget = MaintenanceBudget::default();
    if spec["payload"] == true {
        let task = store.load(spec["task"].as_str().unwrap()).unwrap();
        let dir = store.task_dir(&task.task_id).unwrap();
        let lane = path("root").join(c::lane_name(&task.task_id));
        let _lock = crate::domain::run_lock(&dir).unwrap();
        let _ = retire_payload_bounded(&store, &task, &path("root"), &lane, &budget);
        return;
    }
    let _ = crate::runner::reclaim_leftovers_bounded(&store, &config, &budget, None);
}

fn sweep_files(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.starts_with("lane-sweep-")
            && !name.contains(".pending-")
            && name != INTENT
            && name != ARCHIVE_CHAIN
        {
            files.insert(name.clone(), fs::read(dir.join(&name)).unwrap());
        }
    }
    files
}
fn pending_files(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.contains(".pending-"))
        .collect()
}

/// What a combination saw so far, for the invariants checked after each pass.
struct Watch<'a> {
    f: &'a Fixture,
    saved: BTreeMap<String, Vec<u8>>,
    chain: Vec<u8>,
    intent: Option<Vec<u8>>,
    sidecar: Option<Vec<u8>>,
    others: Vec<(PathBuf, Vec<u8>)>,
}
impl<'a> Watch<'a> {
    fn new(f: &'a Fixture) -> Self {
        // Outside the plan: another lane, the Task's evidence, the source.
        let other = f.root.join("other-lane");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("keep"), "another lane").unwrap();
        let mut others = vec![(other.join("keep"), b"another lane".to_vec())];
        for name in [
            "lane-create.stdout",
            "development-cycle.json",
            "gate-timing-report.json",
            "gate-fixture.verdict.json",
        ] {
            let path = f.dir.join(name);
            others.push((path.clone(), fs::read(&path).unwrap()));
        }
        if let Ok(bytes) = fs::read(f.source.join("fault")) {
            others.push((f.source.join("fault"), bytes));
        }
        Self {
            f,
            saved: BTreeMap::new(),
            chain: Vec::new(),
            intent: None,
            sidecar: None,
            others,
        }
    }
    fn check(&mut self) -> Result<(), String> {
        let dir = &self.f.dir;
        for (path, bytes) in &self.others {
            if fs::read(path).ok().as_ref() != Some(bytes) {
                return Err(format!("outside the plan changed: {}", path.display()));
            }
        }
        let sidecar = fs::read(dir.join(SWEEP_SIDECAR)).ok();
        if let Some(bytes) = &sidecar {
            let done: Value = serde_json::from_slice(bytes).unwrap();
            if done["status"] == "retired" && self.f.lane.exists() {
                return Err(format!("retired while the lane is there: {done}"));
            }
        }
        let now = sweep_files(dir);
        for (name, bytes) in &self.saved {
            if name == SWEEP_SIDECAR {
                continue;
            }
            if now.get(name) != Some(bytes) {
                return Err(format!("saved record removed or rewritten: {name}"));
            }
        }
        let chain = fs::read(dir.join(ARCHIVE_CHAIN)).unwrap_or_default();
        if !chain.starts_with(complete_lines(&self.chain)) {
            return Err("archive chain rewritten".into());
        }
        let kept = |old: &Vec<u8>| now.values().any(|bytes| bytes == old);
        let intent = fs::read(dir.join(INTENT)).ok();
        if let Some(old) = &self.intent
            && intent.as_ref() != Some(old)
            && !kept(old)
        {
            // Only an attempt whose plan child never started is discarded.
            let attempt = serde_json::from_slice::<Value>(old).unwrap()["attempt"]
                .as_str()
                .unwrap()
                .to_owned();
            if now.contains_key(&file_name(&attempt, "plan-launch.json")) {
                return Err(format!("open attempt {attempt} dropped unarchived"));
            }
        }
        if let Some(old) = &self.sidecar
            && sidecar.as_ref() != Some(old)
            && !kept(old)
        {
            return Err("a completion dropped unarchived".into());
        }
        let files = fs::read_dir(dir).unwrap().count();
        if files > MAX_TASK_FILES {
            return Err(format!("{files} files in the Task directory"));
        }
        let lines = complete_lines(&chain)
            .iter()
            .filter(|b| **b == b'\n')
            .count();
        if lines > MAX_CHAIN_LINES {
            return Err(format!("{lines} archive chain lines"));
        }
        self.saved.extend(now);
        self.chain = chain;
        self.intent = intent;
        self.sidecar = sidecar;
        Ok(())
    }
}

/// The lane retired, as a durable completion of the open attempt says.
fn retired(f: &Fixture) -> bool {
    let (Ok(done), Ok(intent)) = (
        read(&f.dir.join(SWEEP_SIDECAR)),
        fs::read(f.dir.join(INTENT)),
    ) else {
        return false;
    };
    // #160 E11a §21.3: the payload kind settles at a durable
    // `payload_retired`, the lane and its evidence kept.
    let (status, lane_left) = if PAYLOAD.with(Cell::get) {
        ("payload_retired", true)
    } else {
        ("retired", false)
    };
    // §25.2 (M2), §26.4 (L2): a payload retirement left none of the payload
    // (the fixture's `payload` and its marker) and kept every node the
    // lane's retention snapshot names, as it was.
    let payload_gone_evidence_kept = !lane_left
        || (!f.lane.join("payload").exists()
            && !f.lane.join("payload-removed").exists()
            && retained_evidence_intact(&f.lane));
    done["status"] == status
        && done["intent_sha256"] == crate::sha256(&intent)
        && f.lane.is_dir() == lane_left
        && payload_gone_evidence_kept
        && maintenance_hold(&f.dir, &f.task).is_none()
}
/// The retention snapshot of the payload kind's fixture lane (§26.4): as the
/// reuse retention index names what a payload retirement keeps
/// (`originals.*.required_nodes`), the evidence it names, by path and
/// digest.
const PIN_INDEX: &str = ".git/kagiroi/gate-reuse-pins.v1.json";
const PINNED: &str = "out/reactor/cycle/record.json";
fn pin_evidence(lane: &Path) {
    let evidence = lane.join(PINNED);
    fs::create_dir_all(evidence.parent().unwrap()).unwrap();
    fs::write(&evidence, b"{\"gate\": \"ok\"}\n").unwrap();
    let node = json!({"relative_path": PINNED, "kind": "file",
        "sha256": crate::sha256(&fs::read(&evidence).unwrap())});
    let index = lane.join(PIN_INDEX);
    fs::create_dir_all(index.parent().unwrap()).unwrap();
    fs::write(
        index,
        serde_json::to_vec(&json!({"schema": "kagiroi.gate_reuse_retention.v1",
            "originals": {"fixture": {"required_nodes": [node]}}}))
        .unwrap(),
    )
    .unwrap();
}
/// Every node the lane's retention snapshot names is there, as recorded.
fn retained_evidence_intact(lane: &Path) -> bool {
    let Ok(index) = read(&lane.join(PIN_INDEX)) else {
        return false;
    };
    let nodes: Vec<&Value> = index["originals"]
        .as_object()
        .into_iter()
        .flat_map(|originals| originals.values())
        .flat_map(|original| original["required_nodes"].as_array().into_iter().flatten())
        .collect();
    !nodes.is_empty()
        && nodes.iter().all(|node| {
            let path = lane.join(node["relative_path"].as_str().unwrap_or("/"));
            fs::read(&path).is_ok_and(|bytes| json!(crate::sha256(&bytes)) == node["sha256"])
        })
}

fn change_keys(f: &Fixture, done: &Value) {
    let helper = f.source.join(c::LIFECYCLE);
    let mut bytes = fs::read(&helper).unwrap();
    bytes.extend_from_slice(b"\n# the helper changed\n");
    fs::write(&helper, bytes).unwrap();
    for item in done["hold_watch"].as_array().into_iter().flatten() {
        let path = f.lane.join(item["path"].as_str().unwrap_or_default());
        if path.is_dir() {
            let marker = path.join(".changed");
            fs::write(&marker, "").unwrap();
            fs::remove_file(marker).unwrap();
        } else if path.exists() {
            fs::write(&path, "changed").unwrap();
        }
    }
}

/// The archive chain's lines.
fn sealed_lines(f: &Fixture) -> Vec<Value> {
    chain_read(&f.dir, None, &MaintenanceBudget::default())
        .map(|read| read.lines)
        .unwrap_or_default()
}

/// How a combination ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ending {
    Retired,
    KeyChanged,
    Released,
    /// The payload kind's attempt may have removed part of the payload: the
    /// chain made no other payload attempt, and the Task's whole-lane
    /// retirement superseded it and retired the lane (#160 E11a §22.2-3).
    Superseded,
}

/// What a combination starts from and how its first pass runs.
#[derive(Clone, Default)]
struct Case {
    fixture: &'static str,
    faults: Vec<Fault>,
    /// Where the fixture child waits in the first pass (`hold-<phase>-<where>`).
    hold: Option<String>,
    /// The first pass in a separate process (it may be killed).
    separate: bool,
    /// The real lifecycle helper as the child, through the test wrapper,
    /// and the points (one per apply) where it exits.
    real: Option<Vec<&'static str>>,
    /// The scenario itself is one an operator decides (and why).
    operator_scenario: Option<&'static str>,
    /// The test clock's step before each pass (default a day): small steps
    /// go through every wait.
    clock_step_ms: Option<u64>,
    /// After which pass a child left waiting goes on (default the second).
    orphan_until: Option<usize>,
    /// The payload kind of retirement (#160 E11a review 11, §21.3).
    payload: bool,
}

/// A combination's identity (its `Debug` form, what the dedicated gate's
/// plan pins): the whole-lane kind's as before the payload kind was added
/// (#160 E11a review 11), the payload kind's with `payload: true`.
impl std::fmt::Debug for Case {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut case = f.debug_struct("Case");
        case.field("fixture", &self.fixture)
            .field("faults", &self.faults)
            .field("hold", &self.hold)
            .field("separate", &self.separate)
            .field("real", &self.real)
            .field("operator_scenario", &self.operator_scenario)
            .field("clock_step_ms", &self.clock_step_ms)
            .field("orphan_until", &self.orphan_until);
        if self.payload {
            case.field("payload", &true);
        }
        case.finish()
    }
}

/// The combinations allowed to end at `retry: operator`, each with why no
/// pass can go on by itself (DESIGN.md §15.1, §15.3).
fn operator_allowed(case: &Case) -> Option<&'static str> {
    // Review 6 (§16.1): an orphan child is waited for, by its records and
    // the process table, and the attempt completed from what it left.
    case.operator_scenario
}

fn real_fixture(points: &[&str]) -> Fixture {
    let RealLane { f, .. } = real_lane(40);
    let scripts = f.source.join("scripts");
    fs::copy(
        scripts.join("kagiroi_storage_lifecycle.py"),
        scripts.join("production_lifecycle.py"),
    )
    .unwrap();
    fs::write(scripts.join("kagiroi_storage_lifecycle.py"), REAL_WRAPPER).unwrap();
    fs::write(f.source.join("lifecycle-test-exit"), points.join("\n")).unwrap();
    f
}

/// Runs one combination to its end: `Ok` names the outcome reached, `Err`
/// how it failed, with every pass's record.
fn converge(case: &Case) -> Result<Ending, String> {
    let f = match &case.real {
        Some(points) => real_fixture(points),
        None => {
            let f = Fixture::new(true);
            fs::write(f.source.join("fault"), case.fixture).unwrap();
            f
        }
    };
    run_case(&f, case, false)
}

/// One pass of a combination (#160 E11a §28.2) with the faults it has not
/// fired yet (`pending`, carried from pass to pass until each reaches its
/// point). A pass with a kill among them, and the first pass of a
/// combination run `separate`, run in a separate process; each firing is
/// recorded (`fired`) with the pass that fired it and how that pass ended,
/// and a pass that fired a kill must have ended by `SIGKILL` (one that did
/// not fire one must not have).
fn faulted_pass(
    f: &Fixture,
    n: usize,
    first_separate: bool,
    pending: &mut VecDeque<Fault>,
    fired: &mut Vec<Fired>,
) -> Result<String, String> {
    let kill = |mode: Mode| matches!(mode, Mode::Kill | Mode::KillAll);
    if (n == 0 && first_separate) || pending.iter().any(|fault| kill(fault.mode)) {
        let faults: Vec<Fault> = pending.iter().cloned().collect();
        let log = f._tmp.path().join(format!("fired-{n}.jsonl"));
        let _ = fs::remove_file(&log);
        let held = if n == 0 {
            Some(f.source.clone())
        } else {
            inject::CHILD_HELD.with(|held| held.borrow().clone())
        };
        let ended = separate_pass_logged(f, &faults, held.as_deref(), Some(&log));
        let mut killed = false;
        for line in fs::read_to_string(&log).unwrap_or_default().lines() {
            let line: Value = serde_json::from_str(line)
                .map_err(|error| format!("fire log of pass {n}: {error}"))?;
            let front = pending
                .front_mut()
                .ok_or_else(|| format!("pass {n} fired a fault not queued: {line}"))?;
            if line["point"] != front.point.as_str()
                || line["after"] != front.after
                || line["mode"] != format!("{:?}", front.mode)
            {
                return Err(format!("pass {n} fired {line} ahead of {front:?}"));
            }
            let fault = front.clone();
            if front.times > 1 {
                front.times -= 1;
            } else {
                pending.pop_front();
            }
            killed |= kill(fault.mode);
            fired.push(Fired {
                fault,
                pass: n,
                separate: true,
                ended: ended.clone(),
            });
        }
        let by_kill = ended == json!({"killed": libc::SIGKILL}).to_string();
        if killed != by_kill {
            return Err(format!(
                "pass {n} ended {ended}, a kill {}fired",
                if killed { "" } else { "not " }
            ));
        }
        // A killed runtime's supervisor ends the child and makes its
        // record; the next pass comes after that.
        wait_supervisors_gone(f);
        return Ok(ended);
    }
    inject::FIRED.with(|fired| fired.borrow_mut().clear());
    inject::QUEUE.with(|queue| *queue.borrow_mut() = std::mem::take(pending));
    let ended = pass(f);
    *pending = inject::QUEUE.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
    fired.extend(inject::FIRED.with(|fired| {
        fired
            .borrow_mut()
            .drain(..)
            .map(|fault| Fired {
                fault,
                pass: n,
                separate: false,
                ended: ended.clone(),
            })
            .collect::<Vec<_>>()
    }));
    Ok(ended)
}

/// `released`: the scenario was released by its operator before.
fn run_case(f: &Fixture, case: &Case, mut released: bool) -> Result<Ending, String> {
    PAYLOAD.with(|payload| payload.set(case.payload));
    if case.payload && f.lane.is_dir() && !f.lane.join(PIN_INDEX).exists() {
        pin_evidence(&f.lane);
    }
    let released_before = released;
    CLOCK_STEP.with(|step| step.set(case.clock_step_ms.unwrap_or(DAY_MS)));
    let orphan_until = case.orphan_until.unwrap_or(1);
    let held = case.hold.is_some()
        || case
            .real
            .as_ref()
            .is_some_and(|points| points.iter().any(|point| point.starts_with("hold:")));
    let mut invoked = None;
    let mut watch = Watch::new(f);
    // §28.2: the faults not fired yet, carried to the passes after.
    let mut pending: VecDeque<Fault> = case.faults.iter().cloned().collect();
    let mut fired = Vec::new();
    if let Some(hold) = &case.hold {
        fs::write(f.source.join(format!("hold-{hold}")), "").unwrap();
        inject::CHILD_HELD.with(|held| *held.borrow_mut() = Some(f.source.clone()));
    }
    let mut keyed = false;
    let mut superseded = false;
    let mut history = Vec::new();
    let result = (|| {
        for n in 0..PASSES {
            history.push(faulted_pass(f, n, case.separate, &mut pending, &mut fired)?);
            if !f.lane.exists() {
                history.push("lane:gone".into());
            }
            if n == 0 {
                if SEEN_AFTER_FIRST.with(Cell::get) {
                    inject::SEEN.with(|seen| seen.borrow_mut().clear());
                }
                if let Some(hold) = &case.hold {
                    inject::CHILD_HELD.with(|held| *held.borrow_mut() = None);
                    let _ = fs::remove_file(f.source.join(format!("hold-{hold}")));
                }
            }
            // Review 6 (§16.1): while a child left running lives, no new
            // attempt runs beside it. Review 8 (§18 M3): the children
            // invoked are counted from the end of the first pass (its
            // supervisors gone).
            let now = (f.calls("plan"), f.calls("apply"));
            if n == 0 {
                invoked = Some(now);
            } else if held && n <= orphan_until && invoked != Some(now) && child_alive(f) {
                return Err(format!(
                    "a new attempt ran beside a running child; invoked: {invoked:?} -> {now:?}"
                ));
            }
            if n == orphan_until && held {
                // A child left waiting goes on, and ends.
                fs::write(f.source.join("release"), "").unwrap();
                wait_children_gone(f);
            }
            watch.check()?;
            if retired(f) {
                // What a crash left of a save goes at the next pass, and the
                // retirement stands.
                if !pending_files(&f.dir).is_empty() {
                    history.push(faulted_pass(f, n, false, &mut pending, &mut fired)?);
                    watch.check()?;
                    if !retired(f) {
                        return Err("the retirement did not stand".into());
                    }
                }
                let pending = pending_files(&f.dir);
                if !pending.is_empty() {
                    return Err(format!("temporary files left: {pending:?}"));
                }
                if superseded
                    && !sealed_lines(f)
                        .iter()
                        .any(|line| line["kind"] == "superseded_by_whole_lane")
                {
                    return Err("retired after a payload chain it did not close".into());
                }
                return Ok(match (keyed, released && !released_before, superseded) {
                    (_, true, _) => Ending::Released,
                    (_, false, true) => Ending::Superseded,
                    (true, false, false) => Ending::KeyChanged,
                    _ => Ending::Retired,
                });
            }
            let done = read(&f.dir.join(SWEEP_SIDECAR)).ok();
            let open = f.dir.join(INTENT).exists();
            // #160 E11a §22.2-3, §23.3: once a payload attempt may have
            // removed part of the payload (a partial apply, a child whose end
            // is unconfirmed, an attempt released unverified), no payload
            // attempt follows it (one more payload pass makes none), and the
            // Task's closeout (the whole-lane passes from here on) supersedes
            // the chain.
            if PAYLOAD.with(Cell::get)
                && (history
                    .last()
                    .is_some_and(|last| last.contains(PAYLOAD_PARTIAL))
                    || (open
                        && done.as_ref().is_some_and(|done| {
                            done["partial_effect_possible"] == true
                                || done["released_unverified"] == true
                        })))
            {
                let calls = (f.calls("plan"), f.calls("apply"));
                let intent = fs::read(f.dir.join(INTENT)).ok();
                history.push(faulted_pass(f, n, false, &mut pending, &mut fired)?);
                watch.check()?;
                // No child ran, and no new attempt is open (a pending
                // release may archive the open one).
                let now = fs::read(f.dir.join(INTENT)).ok();
                if (f.calls("plan"), f.calls("apply")) != calls || (now.is_some() && now != intent)
                {
                    return Err("a payload attempt after a partial payload".into());
                }
                PAYLOAD.with(|payload| payload.set(false));
                superseded = true;
                continue;
            }
            let retry = done
                .as_ref()
                .filter(|_| open)
                .map(|done| done["retry"].clone());
            let exhausted = history
                .last()
                .is_some_and(|last| last.contains("task_lane_retire_attempts_exhausted"));
            if retry == Some(json!("none")) && !keyed {
                change_keys(f, done.as_ref().unwrap());
                keyed = true;
            } else if (retry == Some(json!("operator")) || exhausted) && !released {
                let output = release(f, "fault-injection test release");
                history.push(format!(
                    "release:{}",
                    String::from_utf8_lossy(&output.stdout).trim()
                ));
                released = true;
            }
        }
        Err("not settled".to_owned())
    })();
    inject::QUEUE.with(|queue| queue.borrow_mut().clear());
    let fired_list = fired
        .iter()
        .map(|fired| {
            format!(
                "{}:{}:{:?}@{}{}",
                fired.fault.point,
                if fired.fault.after { "after" } else { "before" },
                fired.fault.mode,
                fired.pass,
                if fired.separate { "/separate" } else { "" }
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    LAST_FIRED.with(|last| *last.borrow_mut() = fired);
    inject::CHILD_HELD.with(|held| *held.borrow_mut() = None);
    // A child still waiting when the passes ended: the outcome was reached
    // beside it (a failure), and it is let go so that it ends.
    let left = held && child_alive(f);
    if left {
        fs::write(f.source.join("release"), "").unwrap();
        wait_children_gone(f);
    }
    let result = match result {
        Ok(_) if left => Err("settled beside a running child".to_owned()),
        // §28.2: a fault that never fired never counts as run. A fault that
        // persists over passes (`times` > 1) fires at every pass that
        // reaches its point once it first fired; repeats left over only
        // say that no later pass reached it, and are recorded as such.
        Ok(_) if unfired(&case.faults, &pending) => Err(format!("{UNFIRED}: {pending:?}")),
        other => other,
    };
    history.push(format!("fired:[{fired_list}]"));
    if let Some(left) = pending.front() {
        history.push(format!("repeats_unreached:{}:{}", left.point, left.times));
    }
    let repeats = pending.front().map_or(0, |left| left.times);
    if std::env::var_os("KAGIROI_FAULT_TRACE").is_some() {
        eprintln!("{:?} -> {result:?}: {}", case.faults, history.join(" | "));
    }
    let ending = result.map_err(|why| format!("{why}; passes: {}", history.join(" | ")))?;
    if ending == Ending::Released && operator_allowed(case).is_none() {
        return Err(format!(
            "retry: operator is not allowed here; passes: {}",
            history.join(" | ")
        ));
    }
    // §27.1 (review 16, M1): a combination from the base whose first apply
    // removes the payload whole ends superseded only if the records show the
    // superseded attempt may have removed part of it: its apply child
    // launched and its archived completion says `partial_effect_possible`.
    // Where a test injected its faults does not decide (an attempt that
    // removed nothing is no partial payload, §24.6).
    if ending == Ending::Superseded && case.fixture.starts_with("payload-once") {
        if let Err(why) = superseded_by_records(&f.dir) {
            return Err(format!(
                "superseded without a partial payload in its records ({why}); passes: {}",
                history.join(" | ")
            ));
        }
    }
    // §29.1 (M1): the repeats of a persisting fault left unreached are let
    // through only for a combination that settled at an outcome of the
    // table (every failure above returned first), and are pinned by the plan.
    LAST_REPEATS.with(|left| left.set(repeats));
    Ok(ending)
}

/// Whether a fixture child of this Task (plan or apply) is running.
fn child_alive(f: &Fixture) -> bool {
    ["plan", "apply"].iter().any(|phase| {
        fs::read_to_string(f.source.join(format!("{phase}-pids")))
            .ok()
            .and_then(|pids| pids.split_whitespace().next()?.parse::<i32>().ok())
            .is_some_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
    })
}
/// Waits until no supervisor of a fixture child of this Task is running.
fn wait_supervisors_gone(f: &Fixture) {
    for phase in ["plan", "apply"] {
        let Some(pid) = fs::read_to_string(f.source.join(format!("{phase}-pids")))
            .ok()
            .and_then(|pids| pids.split_whitespace().nth(1)?.parse::<i32>().ok())
        else {
            continue;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}
/// Waits until no fixture child of this Task is running (an orphan left by
/// a killed supervisor ends once released).
fn wait_children_gone(f: &Fixture) {
    for phase in ["plan", "apply"] {
        let Some(pid) = fs::read_to_string(f.source.join(format!("{phase}-pids")))
            .ok()
            .and_then(|pids| pids.split_whitespace().next()?.parse::<i32>().ok())
        else {
            continue;
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// §27.1 (M1): whether the payload chain the Task's closeout superseded may
/// have lost part of its payload, by its records (not by where a test
/// injected a fault): the attempt the closing line names launched its apply
/// child (`apply-launch.json` and `apply-spawned.json`), and its archived
/// completion says `partial_effect_possible: true`. The fault matrix
/// accepts a superseded payload-once combination only then.
fn superseded_by_records(dir: &Path) -> Result<(), String> {
    let chain = fs::read_to_string(dir.join(ARCHIVE_CHAIN))
        .map_err(|error| format!("no archive chain: {error}"))?;
    let mut closing = None;
    for line in chain.lines() {
        let line: Value =
            serde_json::from_str(line).map_err(|error| format!("archive chain line: {error}"))?;
        if line["kind"] == SUPERSEDED {
            closing = Some(line);
        }
    }
    let closing = closing.ok_or("no closing line")?;
    let attempt = closing["superseded_attempt"]
        .as_str()
        .ok_or("the closing line names no attempt")?;
    for record in ["apply-launch.json", "apply-spawned.json"] {
        if !dir.join(file_name(attempt, record)).is_file() {
            return Err(format!(
                "{attempt}: its apply child never launched (no {record})"
            ));
        }
    }
    let archived = fs::read(dir.join(file_name(attempt, "completed-result.json")))
        .map_err(|error| format!("{attempt}: no archived completion: {error}"))?;
    let done: Value = serde_json::from_slice(&archived)
        .map_err(|error| format!("{attempt}: archived completion: {error}"))?;
    if done["partial_effect_possible"] != true {
        return Err(format!("{attempt}: its archive says nothing was removed"));
    }
    Ok(())
}

/// The points one fault-free retirement passes, in order: two attempts (the
/// first removes part of the lane, the second archives it and retires it).
fn discover(case: &Case) -> Vec<(String, bool)> {
    inject::SEEN.with(|seen| seen.borrow_mut().clear());
    let result = converge(case);
    SEEN_AFTER_FIRST.with(|after| after.set(false));
    let ending = result.unwrap_or_else(|why| panic!("discovery: {why}"));
    LAST_ENDING.with(|last| last.set(Some(ending)));
    inject::SEEN.with(|seen| seen.borrow_mut().drain(..).collect())
}
fn discover_after(case: &Case) -> Vec<(String, bool)> {
    SEEN_AFTER_FIRST.with(|after| after.set(true));
    discover(case)
}

fn modes(point: &str) -> &'static [Mode] {
    if point.starts_with("spawn:") {
        &[
            Mode::Stop,
            Mode::Deadline,
            Mode::Crash,
            Mode::SpawnFailure,
            Mode::Kill,
        ]
    } else if point.starts_with("child:") {
        &[
            Mode::Stop,
            Mode::Deadline,
            Mode::Crash,
            Mode::Kill,
            Mode::KillAll,
        ]
    } else if point.starts_with("ended:") {
        &[Mode::Stop, Mode::Deadline, Mode::Crash, Mode::Kill]
    } else {
        &[
            Mode::Stop,
            Mode::Deadline,
            Mode::Crash,
            Mode::Eexist,
            Mode::Enospc,
            Mode::Kill,
        ]
    }
}

pub(super) fn fault(point: &str, after: bool, mode: Mode) -> Fault {
    Fault {
        point: point.into(),
        after,
        mode,
        times: 1,
    }
}

/// Where a running child is met: at its start, and for an apply also after
/// it removed something (fixture `hold('effect')`).
fn holds(point: &str) -> Vec<Option<String>> {
    match point.strip_prefix("child:") {
        Some("plan") => vec![Some("plan-start".into())],
        Some(phase) => vec![
            Some(format!("{phase}-start")),
            Some(format!("{phase}-effect")),
        ],
        None => vec![None],
    }
}

/// Every combination of `points` with `wanted` modes after the faults of
/// `base`, each once.
fn matrix(base: &Case, points: &[(String, bool)], wanted: &[Mode]) -> Vec<String> {
    parallel(matrix_cases(base, points, wanted, 1), |case| {
        check_matrix_case(&case)
    })
}

/// The same, each fault `times` in a row.
fn matrix_cases(base: &Case, points: &[(String, bool)], wanted: &[Mode], times: u32) -> Vec<Case> {
    let mut cases = Vec::new();
    for (point, after) in points {
        for hold in holds(point) {
            for mode in modes(point).iter().filter(|mode| wanted.contains(mode)) {
                let mut case = base.clone();
                case.faults.push(Fault {
                    times,
                    ..fault(point, *after, *mode)
                });
                if hold.is_some() {
                    case.hold = hold.clone();
                }
                case.separate |= matches!(mode, Mode::Kill | Mode::KillAll);
                cases.push(case);
            }
        }
    }
    cases
}

fn check_matrix_case(case: &Case) -> Option<String> {
    converge(case)
        .err()
        .map(|why| format!("{:?} hold {:?}: {why}", case.faults, case.hold))
}

fn report(failures: Vec<String>) {
    if let Some(path) = std::env::var_os("KAGIROI_FAULT_FAILURES") {
        use std::io::Write;
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        for failure in &failures {
            writeln!(file, "{failure}").unwrap();
        }
    }
    assert!(
        failures.is_empty(),
        "{} combinations failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn base() -> Case {
    Case {
        fixture: "progress-once",
        ..Case::default()
    }
}
/// What a combination starts from: the whole lane, or the payload kind
/// (#160 E11a review 11) whose first apply removes the payload part way
/// (the chain then waits for the whole lane's retirement, §22) or whole
/// (§23.4: `payload_retired` is published and validated).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    WholeLane,
    PayloadPartial,
    PayloadOnce,
}
impl Base {
    fn payload(self) -> bool {
        self != Base::WholeLane
    }
    fn fixture(self, locked: bool) -> &'static str {
        match (self, locked) {
            (Base::PayloadOnce, false) => "payload-once",
            (Base::PayloadOnce, true) => "payload-once-locked",
            (_, false) => "progress-once",
            (_, true) => "progress-once-locked",
        }
    }
}
/// The base combination of a kind of retirement (#160 E11a review 11).
fn base_kind(base: Base) -> Case {
    Case {
        payload: base.payload(),
        fixture: base.fixture(false),
        ..Case::default()
    }
}
/// One pass of this thread's kind of retirement, through its entry.
fn kind_run(f: &Fixture) -> Value {
    if PAYLOAD.with(Cell::get) {
        let _lock = crate::domain::run_lock(&f.dir).unwrap();
        retire_payload_bounded(
            &f.store,
            &f.task,
            &f.root,
            &f.lane,
            &MaintenanceBudget::default(),
        )
    } else {
        f.run()
    }
}

// Each shard runs from one executable and one fixed, fault-free fixture per
// base. Discover its points through the real lifecycle once per process;
// every injected case below still gets its own thread, files and run.
fn base_points_kind(base: Base) -> &'static [(String, bool)] {
    use std::sync::OnceLock;
    static POINTS: [OnceLock<Vec<(String, bool)>>; 3] = [const { OnceLock::new() }; 3];
    POINTS[base as usize].get_or_init(|| discover_base_points(base))
}

fn discover_base_points(base: Base) -> Vec<(String, bool)> {
    let points = discover(&base_kind(base));
    // §25.2: with no fault, the payload-once base ends `payload_retired`, the
    // payload-partial base is superseded, the whole lane retires.
    let expected = match base {
        Base::PayloadPartial => Ending::Superseded,
        _ => Ending::Retired,
    };
    assert_eq!(
        LAST_ENDING.with(Cell::get),
        Some(expected),
        "the base of {base:?}"
    );
    // A single attempt archives nothing.
    let archived = [
        "completed-intent.json",
        "completed-result.json",
        ARCHIVE_CHAIN,
        "unlink:lane-sweep.json",
        "unlink:lane-sweep-attempt.json",
    ];
    for wanted in [
        "lane-sweep-attempt.json",
        "plan-intent.json",
        "plan-launch.json",
        "spawn:plan",
        "child:plan",
        "ended:plan",
        "plan-raw.json",
        "plan-proof.json",
        "apply-launch.json",
        "journal.jsonl",
        "result.json",
        "apply-proof.json",
        "lane-sweep.json",
        "link:lane-sweep.json",
        "completed-intent.json",
        "completed-result.json",
        ARCHIVE_CHAIN,
        "unlink:lane-sweep.json",
        "unlink:lane-sweep-attempt.json",
        "remove-work",
    ] {
        if base == Base::PayloadOnce && archived.contains(&wanted) {
            continue;
        }
        assert!(
            points.iter().any(|(point, _)| point == wanted),
            "{wanted} not passed: {points:?}"
        );
    }
    points
}

/// The runtime ends (a panic) at every point.
fn every_point_stopped_by_a_runtime_crash_settles() {
    report(crashed(Base::WholeLane));
}

fn crashed(base: Base) -> Vec<String> {
    matrix(&base_kind(base), base_points_kind(base), &[Mode::Crash])
}

/// Every stage stopped every other way: a stop request, the deadline, an I/O
/// error, a failed spawn, the runtime's process killed (`SIGKILL`, in a
/// separate process: its supervisor ends the child and records it); and the
/// errors that persist over passes, with the records bounded meanwhile.
fn every_stage_stopped_every_way_settles() {
    report(stopped_at_stages(Base::WholeLane));
}

fn stopped_at_stages(base: Base) -> Vec<String> {
    let points = at_stages(base_points_kind(base));
    let once = [
        Mode::Stop,
        Mode::Deadline,
        Mode::Eexist,
        Mode::Enospc,
        Mode::SpawnFailure,
        Mode::Kill,
    ];
    let mut cases = matrix_cases(&base_kind(base), &points, &once, 1);
    cases.extend(matrix_cases(
        &base_kind(base),
        &points,
        &[Mode::Enospc, Mode::SpawnFailure],
        4,
    ));
    parallel(cases, |case| check_matrix_case(&case))
}

/// A point of each stage of an attempt: its intent, a child's start, the
/// child running, its end and its proof, the completion, the archive of the
/// attempt before, the removal of its records and of the work. The runtime
/// decides what a pass found by these; a crash is injected at every point.
const STAGES: [&str; 10] = [
    INTENT,
    "spawn:apply",
    "child:plan",
    "child:apply",
    "ended:apply",
    "apply-proof.json",
    SWEEP_SIDECAR,
    ARCHIVE_CHAIN,
    "unlink:lane-sweep-attempt.json",
    "remove-work",
];
fn at_stages(points: &[(String, bool)]) -> Vec<(String, bool)> {
    points
        .iter()
        .filter(|(point, _)| STAGES.contains(&point.as_str()))
        .cloned()
        .collect()
}

/// The runtime and the running child's supervisor killed: the child is an
/// orphan, still running at the next pass, and no supervisor record is made.
/// Every pass waits for it by its records and the process table, and the
/// attempt then completes from what it left: the plan and the apply alike
/// must reach retired (`operator_allowed` allows no orphan to stop at
/// `retry: operator`, review 7, §17 L4).
fn a_child_orphaned_by_a_killed_runtime_and_supervisor_settles() {
    report(orphaned(Base::WholeLane));
}

fn orphaned(base: Base) -> Vec<String> {
    let points = [
        ("child:plan".to_owned(), false),
        ("child:apply".to_owned(), false),
    ];
    // Review 6 (§16.2 c): the orphan lives over five passes thirty seconds
    // apart (through the waits for its supervisor's record), and the lane
    // holds a scheduler lock the fixture apply takes, as the lifecycle does.
    let orphan = Case {
        clock_step_ms: Some(30_000),
        orphan_until: Some(5),
        fixture: base.fixture(true),
        ..base_kind(base)
    };
    let mut failures = matrix(&orphan, &points, &[Mode::KillAll]);
    failures.extend(matrix(&base_kind(base), &points, &[Mode::KillAll]));
    failures
}

/// The records only a fault writes: a child that never started
/// (`not-started`) and a child the runtime lost (`interrupted`), the runtime
/// ending at each point of them in turn.
fn every_fault_record_point_settles() {
    report(fault_records(Base::WholeLane));
}

fn fault_records(base: Base) -> Vec<String> {
    let base_points = base_points_kind(base);
    let mut failures = Vec::new();
    for phase in ["plan", "apply"] {
        for first in [
            fault(&format!("spawn:{phase}"), false, Mode::SpawnFailure),
            fault(&format!("ended:{phase}"), false, Mode::Crash),
        ] {
            let mut case = base_kind(base);
            case.faults.push(first);
            let points: Vec<_> = discover(&case)
                .into_iter()
                .filter(|point| !base_points.contains(point))
                .collect();
            assert!(
                !points.is_empty(),
                "{:?} wrote no record of its own",
                case.faults
            );
            failures.extend(matrix(&case, &points, &[Mode::Crash]));
        }
    }
    failures
}

/// A second fault on the path the first one left: the runtime ending at
/// every stage of the passes after a first fault.
fn a_second_fault_after_the_first_settles() {
    report(second_fault(Base::WholeLane));
}

fn second_fault(base: Base) -> Vec<String> {
    let mut failures = Vec::new();
    for (first, hold) in [
        (
            fault("child:apply", false, Mode::Stop),
            Some("apply-effect"),
        ),
        (fault("ended:apply", false, Mode::Crash), None),
        (fault("apply-proof.json", true, Mode::Enospc), None),
    ] {
        let mut case = base_kind(base);
        case.faults.push(first);
        case.hold = hold.map(str::to_owned);
        let mut points = at_stages(&discover_after(&case));
        points.retain(|(point, _)| !point.starts_with("child:"));
        failures.extend(matrix(&case, &points, &[Mode::Crash]));
    }
    failures
}

/// The release an operator requests, carried out by the runtime, stopped at
/// each of its points: from a hold left to an operator (a child whose end
/// its supervisor did not record), released once by the scenario.
fn every_point_of_a_release_settles() {
    report(release_points(false));
}

fn release_points(payload: bool) -> Vec<String> {
    PAYLOAD.with(|kind| kind.set(payload));
    let prepare = |f: &Fixture| {
        fs::write(f.source.join("fault"), "progress-once").unwrap();
        set_hook(&LOSE_PROOF, Some("apply"));
        kind_run(f);
        set_hook(&LOSE_PROOF, None);
        unconfirm(&f.work(), "apply");
        pass(f);
        assert_eq!(
            read(&f.dir.join(SWEEP_SIDECAR)).unwrap()["retry"],
            "operator"
        );
        assert!(release(f, "checked").status.success());
    };
    let f = Fixture::new(true);
    prepare(&f);
    inject::SEEN.with(|seen| seen.borrow_mut().clear());
    let mut history = Vec::new();
    for n in 0..3 {
        history.push(pass(&f));
        // §23.3: the released payload attempt is followed by no payload
        // attempt; the Task's closeout supersedes the chain.
        if payload && n == 0 {
            PAYLOAD.with(|kind| kind.set(false));
        }
    }
    assert!(retired(&f), "{history:?}");
    PAYLOAD.with(|kind| kind.set(payload));
    let points: Vec<_> = inject::SEEN
        .with(|seen| seen.borrow_mut().drain(..).collect::<Vec<_>>())
        .into_iter()
        .filter(|(point, _)| {
            [
                "completed-intent.json",
                "completed-result.json",
                ARCHIVE_CHAIN,
                "unlink:lane-sweep.json",
                "unlink:lane-sweep-attempt.json",
            ]
            .iter()
            .any(|name| point == name || point == &format!("link:{name}"))
        })
        .collect();
    assert!(points.len() >= 5, "{points:?}");
    release_matrix(&prepare, &points, payload)
}

fn release_matrix(
    prepare: &(dyn Fn(&Fixture) + Sync),
    points: &[(String, bool)],
    payload: bool,
) -> Vec<String> {
    let mut cases = Vec::new();
    for (point, after) in points {
        for mode in [Mode::Crash, Mode::Enospc] {
            cases.push(Case {
                faults: vec![fault(point, *after, mode)],
                ..base_kind(if payload {
                    Base::PayloadPartial
                } else {
                    Base::WholeLane
                })
            });
        }
    }
    parallel(cases, |case| {
        PAYLOAD.with(|kind| kind.set(case.payload));
        let f = Fixture::new(true);
        prepare(&f);
        // §23.3: after the release of a payload attempt that may have
        // removed part of the payload, no payload attempt: the chain is
        // superseded, never `payload_retired`.
        match run_case(&f, &case, true) {
            Ok(Ending::Retired) if !case.payload => None,
            Ok(Ending::Superseded) if case.payload => None,
            other => Some(format!("{:?}: {other:?}", case.faults)),
        }
    })
}

/// Review 6 (§16.2 a): a release of a hold whose completion does not
/// validate (archived unverified), stopped at each of its points.
fn every_point_of_releasing_an_unverifiable_hold_settles() {
    let prepare = |f: &Fixture| {
        fs::write(f.source.join("fault"), "progress").unwrap();
        f.run();
        fs::write(f.source.join("fault"), "tail-stop").unwrap();
        f.run();
        let attempt = read(&f.dir.join(SWEEP_SIDECAR)).unwrap()["attempt"]
            .as_str()
            .unwrap()
            .to_owned();
        fs::remove_file(f.dir.join(SWEEP_SIDECAR)).unwrap();
        fs::write(f.dir.join(file_name(&attempt, "plan.json")), b"changed").unwrap();
        assert!(release(f, "plan record damaged").status.success());
        fs::write(f.source.join("fault"), "none").unwrap();
    };
    let f = Fixture::new(true);
    prepare(&f);
    inject::SEEN.with(|seen| seen.borrow_mut().clear());
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(pass(&f));
    }
    assert!(retired(&f), "{history:?}");
    let points: Vec<_> = inject::SEEN
        .with(|seen| seen.borrow_mut().drain(..).collect::<Vec<_>>())
        .into_iter()
        .filter(|(point, _)| {
            [
                "completed-intent.json",
                "completed-result.json",
                "released-completion.json",
                ARCHIVE_CHAIN,
                "unlink:lane-sweep-attempt.json",
            ]
            .iter()
            .any(|name| {
                point == name
                    || point == &format!("link:{name}")
                    || point == &format!("temp:{name}")
            })
        })
        .collect();
    assert!(
        points
            .iter()
            .any(|(point, _)| point == "completed-result.json"),
        "{points:?}"
    );
    report(release_matrix(&prepare, &points, false));
}

/// A lane removed between passes outside the retirement (`rm -rf`): the
/// attempt that records it gone, stopped at each of its points; the
/// operator's release closes it as retired.
fn every_point_of_recording_a_lane_gone_settles() {
    let prepare = |f: &Fixture| {
        fs::write(f.source.join("fault"), "progress").unwrap();
        f.run();
        fs::remove_dir_all(&f.lane).unwrap();
    };
    let f = Fixture::new(true);
    prepare(&f);
    inject::SEEN.with(|seen| seen.borrow_mut().clear());
    pass(&f);
    let points: Vec<_> = inject::SEEN.with(|seen| seen.borrow_mut().drain(..).collect());
    assert!(
        points
            .iter()
            .any(|(point, _)| point == "lane-sweep-attempt.json"),
        "{points:?}"
    );
    let mut cases = Vec::new();
    for (point, after) in &points {
        cases.push(Case {
            faults: vec![fault(point, *after, Mode::Crash)],
            operator_scenario: Some(
                "the lane was removed outside the retirement and no record of the \
                 retirement shows it gone: an operator confirms it",
            ),
            ..base()
        });
    }
    report(parallel(cases, |case| {
        let f = Fixture::new(true);
        prepare(&f);
        run_case(&f, &case, false)
            .err()
            .map(|why| format!("{:?}: {why}", case.faults))
    }));
}

/// The real lifecycle helper as the child, stopped inside it (`os._exit`
/// through the test wrapper) between a removal and its record, between
/// `tail_intent` and the first `tail_step`, between `tail_step`s and around
/// `done`, once, or again in the attempt that continues it.
fn the_real_helper_stopped_inside_settles() {
    let mut cases: Vec<Case> = Vec::new();
    for points in [
        &["unlink:20"][..],
        &["record:tail_step:1:before"],
        &["record:done:1:before"],
        &[
            "record:tail_intent:1:after",
            "record:tail_resume_intent:1:after",
        ],
        &["record:tail_step:2:after", "record:tail_step:1:after"],
    ] {
        cases.push(Case {
            real: Some(points.to_vec()),
            ..Case::default()
        });
    }
    // Review 6 (§16.2 d): the runtime killed, and the runtime and the
    // supervisor killed, while the real helper runs (it waits after a
    // removal, and in the tail).
    for (hold, mode) in [
        ("hold:unlink:3", Mode::KillAll),
        ("hold:tail_step:1", Mode::Kill),
        ("hold:tail_step:1", Mode::KillAll),
    ] {
        cases.push(Case {
            real: Some(vec![hold]),
            faults: vec![fault("child:apply", false, mode)],
            separate: true,
            orphan_until: Some(2),
            ..Case::default()
        });
    }
    report(parallel(cases, |case| {
        converge(&case)
            .err()
            .map(|why| format!("{:?} {:?}: {why}", case.real, case.faults))
    }));
}

/// A child stopped at its real deadline by its supervisor (`timed_out`),
/// for each phase.
fn a_child_stopped_at_its_real_deadline_settles() {
    // Review 7 (§17 L3): a budget long enough that the child starts under
    // any load (checked), cut by the supervisor's deadline while it runs;
    // the phases side by side.
    report(parallel(vec!["plan", "apply"], |phase| {
        let f = Fixture::new(true);
        fs::write(f.source.join("fault"), format!("wait-{phase}")).unwrap();
        let budget = MaintenanceBudget::new(
            MaintenanceLimits {
                max_duration: std::time::Duration::from_secs(12),
                ..Default::default()
            },
            Arc::new(AtomicBool::new(false)),
        );
        let first = {
            let _lock = crate::domain::run_lock(&f.dir).unwrap();
            retire_leftover_bounded(&f.store, &f.task, &f.root, &f.lane, &budget)
        };
        // The deadline is the evidence slice's too: what the child left is
        // recorded by the next pass.
        if first["status"] != "held" || f.calls(phase) != 1 {
            return Some(format!("{phase}: {first} (started {})", f.calls(phase)));
        }
        fs::write(f.source.join("fault"), "progress-once").unwrap();
        let mut history = vec![first.to_string()];
        for _ in 0..PASSES {
            history.push(pass(&f));
            if retired(&f) {
                return None;
            }
        }
        Some(format!("{phase}: {}", history.join(" | ")))
    }));
}

/// The real helper, with points where it exits at once (`os._exit`): the
/// wrapper takes the next line of `lifecycle-test-exit` at each apply and
/// runs the production module unchanged otherwise. Test only.
const REAL_WRAPPER: &str = r#"import json,os,sys,time,types
source=sys.argv[sys.argv.index('--source')+1]
open(source+'/'+sys.argv[1]+'-invoked','a').write('1')
point_file=source+'/lifecycle-test-exit'
spec=None
if sys.argv[1]=='apply' and os.path.exists(point_file):
 lines=open(point_file).read().split('\n')
 spec=lines[0].strip() or None
 rest='\n'.join(lines[1:])
 if rest.strip(): open(point_file,'w').write(rest)
 else: os.unlink(point_file)
module=types.ModuleType('kagiroi_storage_lifecycle')
module.__file__=source+'/scripts/production_lifecycle.py'
exec(compile(open(module.__file__).read(),module.__file__,'exec'),module.__dict__)
if spec:
 kind,_,rest=spec.partition(':')
 if kind=='unlink':
  target=int(rest); count=[0]
  def wrap(real):
   def call(*args,**kwargs):
    real(*args,**kwargs)
    if kwargs.get('dir_fd') is not None:
     count[0]+=1
     if count[0]==target: os._exit(97)
   return call
  os.unlink=wrap(os.unlink); os.rmdir=wrap(os.rmdir)
 elif kind=='hold':
  # Wait at a point (after the nth removal, or after the nth record of a
  # phase) until released, marked as running with its pids.
  def wait():
   open(source+'/apply-pids','w').write('%d %d'%(os.getpid(),os.getppid()))
   open(source+'/apply-held','w').close()
   while not os.path.exists(source+'/release'):
    # A test that ended (its directory gone) leaves no child waiting.
    if not os.path.isdir(source): os._exit(99)
    time.sleep(.01)
  what,_,nth=rest.rpartition(':'); nth=int(nth); count=[0]
  if what=='unlink':
   def hold_after(real):
    def call(*args,**kwargs):
     real(*args,**kwargs)
     if kwargs.get('dir_fd') is not None:
      count[0]+=1
      if count[0]==nth: wait()
    return call
   os.unlink=hold_after(os.unlink); os.rmdir=hold_after(os.rmdir)
  else:
   real_write=module.write_all
   def write_all(descriptor,data):
    result=real_write(descriptor,data)
    try: record=json.loads(data)
    except Exception: record={}
    if isinstance(record,dict) and record.get('phase')==what:
     count[0]+=1
     if count[0]==nth: os.fsync(descriptor); wait()
    return result
   module.write_all=write_all
 elif kind=='record':
  phase,nth,when=rest.split(':'); nth=int(nth); seen=[0]
  real_write=module.write_all
  def write_all(descriptor,data):
   try: record=json.loads(data)
   except Exception: record={}
   if isinstance(record,dict) and record.get('phase')==phase:
    seen[0]+=1
    if seen[0]==nth:
     if when=='before': os._exit(97)
     real_write(descriptor,data); os.fsync(descriptor); os._exit(97)
   return real_write(descriptor,data)
  module.write_all=write_all
raise SystemExit(module.main())
"#;

/// The release tool, stopped (`os._exit`, through a test-only wrapper) at
/// each step of starting the chain anew, and run again: it ends with the
/// chain started anew once, and the retirement goes on (review 6, §16.2 b
/// and §16.3).
fn the_release_tool_stopped_while_starting_the_chain_anew_settles() {
    let points = [
        "link:1:after",
        "unlink:1:before",
        "unlink:1:after",
        "append:1:before",
    ];
    report(parallel(points.to_vec(), |point| {
        let f = Fixture::new(true);
        fs::write(f.source.join("fault"), "progress").unwrap();
        f.run();
        fs::write(f.source.join("fault"), "keep-owner").unwrap();
        f.run();
        let chain = f.dir.join(ARCHIVE_CHAIN);
        let bytes = fs::read(&chain).unwrap();
        fs::write(&chain, &bytes[..bytes.len() / 2]).unwrap();
        let stopped = release_wrapped(&f, Some(point));
        if stopped.status.code() != Some(97) {
            return Some(format!("{point}: not stopped: {stopped:?}"));
        }
        let again = release_wrapped(&f, None);
        if !again.status.success() {
            return Some(format!("{point}: rerun: {again:?}"));
        }
        let first = sealed(&f)[0].clone();
        if !first["restart_chain"].is_object() || sealed(&f).len() != 1 {
            return Some(format!("{point}: chain {:?}", sealed(&f)));
        }
        fs::write(f.source.join("fault"), "none").unwrap();
        let mut history = Vec::new();
        for _ in 0..4 {
            history.push(pass(&f));
            if retired(&f) {
                return None;
            }
        }
        Some(format!("{point}: {history:?}"))
    }));
}

/// Runs the release tool (`--restart-chain`) through a wrapper that exits
/// at `point` (`<call>:<nth>:<before|after>`; `append` is the tool's write
/// of a chain line). Test only.
fn release_wrapped(f: &Fixture, point: Option<&str>) -> std::process::Output {
    let script = f.source.join("release.py");
    fs::write(
        &script,
        include_str!("../../../scripts/kagiroi_task_lane_release.py"),
    )
    .unwrap();
    let wrapper = f.source.join("release-wrapper.py");
    fs::write(&wrapper, RELEASE_WRAPPER).unwrap();
    std::process::Command::new("/usr/bin/python3")
        .args(["-I", "-S"])
        .arg(&wrapper)
        .arg(&script)
        .arg(point.unwrap_or("-"))
        .args(["release", "--task-dir"])
        .arg(&f.dir)
        .args(["--reason", "chain truncated", "--restart-chain"])
        .output()
        .unwrap()
}
const RELEASE_WRAPPER: &str = r#"import os,sys,types
script,point=sys.argv[1],sys.argv[2]
module=types.ModuleType('release'); module.__file__=script
exec(compile(open(script).read(),script,'exec'),module.__dict__)
if point!='-':
 call,nth,when=point.split(':'); nth=int(nth); seen=[0]
 def wrap(real):
  def stopped(*args,**kwargs):
   seen[0]+=1
   if seen[0]==nth and when=='before': os._exit(97)
   result=real(*args,**kwargs)
   if seen[0]==nth and when=='after': os._exit(97)
   return result
  return stopped
 if call=='append': module.append=wrap(module.append)
 else: setattr(module.os,call,wrap(getattr(module.os,call)))
raise SystemExit(module.main(sys.argv[3:]))
"#;

/// Review 6 (§16.3): the tool starts the chain anew only when it does not
/// verify, and only for a held attempt; the runtime checks the old chain
/// the new one names.
fn the_chain_is_started_anew_only_when_it_does_not_verify() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    fs::write(f.source.join("fault"), "keep-owner").unwrap();
    f.run();
    let refused = release_wrapped(&f, None);
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("chain_verifies"),
        "{refused:?}"
    );
    // Not held: refused even with a chain that does not verify.
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    f.run();
    let chain = f.dir.join(ARCHIVE_CHAIN);
    let bytes = fs::read(&chain).unwrap();
    fs::write(&chain, &bytes[..bytes.len() / 2]).unwrap();
    let refused = release_wrapped(&f, None);
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("attempt_not_held"),
        "{refused:?}"
    );
    // The old chain the new one names is gone: held.
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    fs::write(f.source.join("fault"), "keep-owner").unwrap();
    f.run();
    let chain = f.dir.join(ARCHIVE_CHAIN);
    let bytes = fs::read(&chain).unwrap();
    fs::write(&chain, &bytes[..bytes.len() / 2]).unwrap();
    assert!(release_wrapped(&f, None).status.success());
    let first = sealed(&f)[0].clone();
    fs::remove_file(
        f.dir
            .join(first["restart_chain"]["previous_name"].as_str().unwrap()),
    )
    .unwrap();
    fs::write(f.source.join("fault"), "none").unwrap();
    pass(&f);
    assert!(maintenance_hold(&f.dir, &f.task).is_some());
    assert!(f.lane.exists());
}

/// Review 6 (§16.1): an apply whose spawn failed (other than its spawn) is
/// recorded as never run only when no process of it is left: while one
/// names its work directory, the attempt waits.
fn a_child_is_recorded_as_never_run_only_when_none_of_it_is_left() {
    let f = Fixture::new(true);
    inject::QUEUE.with(|queue| {
        *queue.borrow_mut() = VecDeque::from([fault("spawn:apply", false, Mode::Eexist)])
    });
    f.run();
    let work = f.work();
    // A process of this user that names the work directory.
    let mut running = decoy(&work.join("apply"));
    let attempt = read(&f.dir.join(INTENT)).unwrap()["attempt"]
        .as_str()
        .unwrap()
        .to_owned();
    pass(&f);
    pass(&f);
    assert!(
        !f.dir
            .join(file_name(&attempt, "apply-interrupted.json"))
            .exists()
    );
    running.kill().unwrap();
    running.wait().unwrap();
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(pass(&f));
        if retired(&f) {
            break;
        }
    }
    assert!(retired(&f), "{history:?}");
    let record = read(&f.dir.join(file_name(&attempt, "apply-interrupted.json"))).unwrap();
    assert_eq!(record["never_ran"], true, "{record}");
}

/// Review 6 (§16.4 L2): a lane gone after a release is not recorded retired
/// when the lanes root is not the one recorded (another directory there).
fn a_lane_gone_under_another_lanes_root_is_not_retired() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    f.run();
    fs::remove_dir_all(&f.lane).unwrap();
    pass(&f);
    assert!(release(&f, "lane removed by hand").status.success());
    let moved = f.root.with_extension("moved");
    fs::rename(&f.root, &moved).unwrap();
    fs::create_dir(&f.root).unwrap();
    pass(&f);
    let done = read(&f.dir.join(SWEEP_SIDECAR)).unwrap();
    assert_ne!(done["status"], "retired", "{done}");
}

/// Review 7 (§17 L2): even when a new attempt starts beside an orphan apply
/// (its end misjudged here, test only, as an operator's release could), the
/// lane's scheduler lock the orphan holds keeps the new apply from removing
/// anything until the orphan ends.
fn the_lane_lock_keeps_a_new_apply_off_while_an_orphan_runs() {
    let f = real_fixture(&["hold:unlink:3"]);
    let case = Case {
        faults: vec![fault("child:apply", false, Mode::KillAll)],
        ..Case::default()
    };
    inject::CHILD_HELD.with(|held| *held.borrow_mut() = Some(f.source.clone()));
    let first = separate_pass(&f, &case.faults);
    inject::CHILD_HELD.with(|held| *held.borrow_mut() = None);
    assert!(first.contains("killed"), "{first}");
    wait_supervisors_gone(&f);
    assert!(child_alive(&f));
    let before = count_entries(&f.lane);
    inject::FORCE_GONE.with(|gone| gone.set(true));
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(pass(&f));
    }
    inject::FORCE_GONE.with(|gone| gone.set(false));
    assert!(f.calls("apply") >= 2, "no new apply ran: {history:?}");
    assert_eq!(count_entries(&f.lane), before, "{history:?}");
    // Released, the orphan goes on and removes the lane itself. Its attempt
    // was closed by the misjudgment, so nothing of this runtime confirms
    // the removal: the passes hold it for the operator (fail closed), and
    // the operator's release closes it as retired.
    let pids = fs::read_to_string(f.source.join("apply-pids")).unwrap_or_default();
    fs::write(f.source.join("release"), "").unwrap();
    wait_children_gone(&f);
    assert!(
        !child_alive(&f),
        "the orphan did not end once released: {pids} {:?}",
        fs::read_dir(&f.source)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect::<Vec<_>>()
    );
    let mut released = false;
    for _ in 0..PASSES {
        let last = pass(&f);
        history.push(last.clone());
        if retired(&f) {
            return;
        }
        let sidecar = read(&f.dir.join(SWEEP_SIDECAR)).unwrap_or(Value::Null);
        if !released && sidecar["retry"] == "operator" {
            assert_eq!(
                sidecar["reason"], "task_lane_absent_unconfirmed",
                "{history:?}"
            );
            assert!(fs::symlink_metadata(&f.lane).is_err(), "{history:?}");
            assert!(release(&f, "orphan finished the lane").status.success());
            released = true;
        }
    }
    panic!("not retired: {history:?}");
}

/// Review 7 (§17 M2): what an orphan child left is saved with the next
/// attempt (`orphan_records`) before its work goes: the runtime ending at
/// each stage of that pass and at each write of those records, they are
/// never lost.
fn every_point_of_taking_in_an_orphan_keeps_its_records() {
    let prepare = |f: &Fixture| {
        fs::write(f.source.join("fault"), "progress").unwrap();
        set_hook(&LOSE_PROOF, Some("apply"));
        f.run();
        set_hook(&LOSE_PROOF, None);
        unconfirm(&f.work(), "apply");
        pass(f);
        assert_eq!(
            read(&f.dir.join(SWEEP_SIDECAR)).unwrap()["retry"],
            "operator"
        );
        assert!(release(f, "checked").status.success());
        fs::write(f.source.join("fault"), "none").unwrap();
    };
    let taken_in = |f: &Fixture| {
        fs::read_dir(&f.dir).unwrap().any(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            (name == INTENT || name.ends_with("-completed-intent.json"))
                && read(&f.dir.join(&name)).unwrap()["orphan_records"]["apply"]["journal"]
                    .is_object()
        })
    };
    let f = Fixture::new(true);
    prepare(&f);
    inject::SEEN.with(|seen| seen.borrow_mut().clear());
    let mut history = Vec::new();
    for _ in 0..3 {
        history.push(pass(&f));
    }
    assert!(retired(&f) && taken_in(&f), "{history:?}");
    let points: Vec<_> = inject::SEEN.with(|seen| seen.borrow_mut().drain(..).collect());
    let mut cases = Vec::new();
    for (point, after) in points {
        let child = point.starts_with("child:") || point.starts_with("ended:");
        if point.contains("orphan") || STAGES.contains(&point.as_str()) && !child {
            cases.push(Case {
                faults: vec![fault(&point, after, Mode::Crash)],
                ..base()
            });
        }
    }
    assert!(
        cases
            .iter()
            .any(|case| case.faults[0].point.contains("orphan")),
        "{cases:?}"
    );
    report(parallel(cases, |case| {
        let f = Fixture::new(true);
        prepare(&f);
        match run_case(&f, &case, true) {
            Ok(Ending::Retired) if taken_in(&f) => None,
            other => Some(format!(
                "{:?}: {other:?} taken in: {}",
                case.faults,
                taken_in(&f)
            )),
        }
    }));
}

/// Review 8 (found by the orphan matrix under load): after the release of an
/// attempt whose child was not known to have ended, a pass that makes no
/// new attempt (too little time left) leaves that attempt's work to the
/// next one, which takes in what the child left.
fn an_orphans_work_outlives_a_pass_that_makes_no_attempt() {
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), "progress").unwrap();
    set_hook(&LOSE_PROOF, Some("apply"));
    f.run();
    set_hook(&LOSE_PROOF, None);
    let old_work = f.work();
    unconfirm(&old_work, "apply");
    pass(&f);
    assert!(release(&f, "checked").status.success());
    fs::write(f.source.join("fault"), "none").unwrap();
    let budget = MaintenanceBudget::new(
        MaintenanceLimits {
            max_duration: std::time::Duration::from_secs(5),
            ..Default::default()
        },
        Arc::new(AtomicBool::new(false)),
    );
    let store = FileTaskStore::open(f.store.root()).unwrap();
    BACKOFF_NOW.with(|now| now.set(Some(next_clock())));
    let short = summary(crate::runner::reclaim_leftovers_bounded(
        &store,
        &f.config(),
        &budget,
        None,
    ));
    BACKOFF_NOW.with(|now| now.set(None));
    assert!(!f.dir.join(INTENT).exists(), "{short}");
    assert!(old_work.join("apply/journal.jsonl").exists(), "{short}");
    let mut history = vec![short];
    for _ in 0..PASSES {
        history.push(pass(&f));
        if retired(&f) {
            break;
        }
    }
    assert!(retired(&f), "{history:?}");
    assert!(
        fs::read_dir(&f.dir).unwrap().any(|entry| {
            let name = entry.unwrap().file_name().into_string().unwrap();
            (name == INTENT || name.ends_with("-completed-intent.json"))
                && read(&f.dir.join(&name)).unwrap()["orphan_records"]["apply"]["journal"]
                    .is_object()
        }),
        "{history:?}"
    );
}

/// §28.2 (P1): a fault at a point no pass reaches is never counted as run:
/// the combination fails, whatever its mode.
fn a_fault_at_a_point_never_reached_fails() {
    for mode in [Mode::Stop, Mode::Kill] {
        let case = Case {
            faults: vec![fault("no-such-point", false, mode)],
            separate: mode == Mode::Kill,
            ..base()
        };
        let ending = converge(&case);
        assert!(
            ending.as_ref().is_err_and(|why| why.starts_with(UNFIRED)),
            "{mode:?}: {ending:?}"
        );
    }
}
/// Whether a fault of `faults` never fired: `pending` is what is left of
/// them, in order (only the first of it may have fired already, its
/// repeats short of `times`).
fn unfired(faults: &[Fault], pending: &VecDeque<Fault>) -> bool {
    match pending.front() {
        None => false,
        Some(first) => {
            pending.len() > 1 || faults[faults.len() - pending.len()].times == first.times
        }
    }
}
/// The failure of a combination with a fault left unfired (§28.2).
const UNFIRED: &str = "a fault never fired";

/// §30 (found by the single-threaded payload-once gate, round 19): after a
/// payload chain stopped part way, the closeout's whole-lane pass starts its
/// apply child and the runtime crashes before it saves that child's spawn
/// record. The child removes the lane meanwhile. Only its durable root
/// step permits automatic retirement. Exercise both sides of that write.
fn a_whole_lane_child_that_removed_the_lane_before_the_runtime_crashed_settles() {
    crash_at_root_step("after-root-step", Ending::Superseded);
    crash_at_root_step("before-root-step", Ending::Released);
}

fn crash_at_root_step(barrier: &str, expected: Ending) {
    let case = Case {
        faults: vec![
            fault("child:apply", false, Mode::Stop),
            fault("temp:apply-spawned.json", false, Mode::Crash),
        ],
        hold: Some("apply-effect".into()),
        operator_scenario: (expected == Ending::Released)
            .then_some("the child exited after removing the root without recording its step"),
        ..base_kind(Base::PayloadOnce)
    };
    let f = Fixture::new(true);
    fs::write(f.source.join("fault"), case.fixture).unwrap();
    let pending = f.source.join(barrier);
    fs::write(&pending, "").unwrap();
    inject::CRASH_AFTER_GONE.with(|gone| *gone.borrow_mut() = Some(pending.clone()));
    let result = run_case(&f, &case, false);
    inject::CRASH_AFTER_GONE.with(|gone| *gone.borrow_mut() = None);
    assert!(!pending.try_exists().unwrap(), "child missed {barrier}");
    assert!(!f.lane.try_exists().unwrap());
    let mut records = Vec::new();
    for entry in fs::read_dir(&f.dir).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        if name.starts_with("lane-sweep") {
            records.push(name);
        }
    }
    records.sort();
    let contents: Vec<String> = records
        .iter()
        .filter(|name| {
            name.contains("interrupted")
                || name.ends_with("completed-result.json")
                || name.ends_with("journal.jsonl")
        })
        .map(|name| {
            format!(
                "{name}: {}",
                fs::read_to_string(f.dir.join(name)).unwrap_or_default()
            )
        })
        .collect();
    let mut work = Vec::new();
    if let Ok(entries) = fs::read_dir(f.dir.join("out")) {
        for entry in entries {
            let path = entry.unwrap().path();
            for file in [
                "apply/journal.jsonl",
                "apply/result.json",
                "apply.supervisor.json",
            ] {
                if let Ok(text) = fs::read_to_string(path.join(file)) {
                    work.push(format!("{}/{file}: {text}", path.display()));
                }
            }
        }
    }
    let fired = LAST_FIRED.with(|last| last.borrow().clone());
    assert!(
        fired
            .iter()
            .any(|fired| fired.fault.point == "temp:apply-spawned.json"),
        "{fired:?}"
    );
    assert_eq!(
        result,
        Ok(expected),
        "{barrier}: records: {records:?}\ncontents: {contents:#?}\nwork: {work:#?}"
    );
    let held = records
        .iter()
        .filter(|name| name.ends_with("completed-result.json"))
        .map(|name| read(&f.dir.join(name)).unwrap())
        .any(|row| row["reason"] == "task_lane_absent_unconfirmed" && row["retry"] == "operator");
    assert_eq!(
        held,
        expected == Ending::Released,
        "{barrier}: {contents:#?}"
    );
}

/// #160 E11a review 14 (DESIGN.md §24.8): the whole lane's tests, each run
/// by one of two dedicated gates (`fault::whole::a::`, `fault::whole::b::`)
/// of about the same time; the tests themselves are the functions above,
/// their combinations' identities unchanged.
mod whole {
    /// A test of this module for each named function of the matrix.
    macro_rules! whole_tests {
        ($($name:ident),* $(,)?) => {
            $(
                #[test]
                fn $name() {
                    super::super::$name()
                }
            )*
        };
    }

    /// The second fault, the fault records, a lane gone, the real helper,
    /// the release tool and the chain.
    mod a {
        whole_tests!(
            a_second_fault_after_the_first_settles,
            every_fault_record_point_settles,
            every_point_of_recording_a_lane_gone_settles,
            the_real_helper_stopped_inside_settles,
            a_child_stopped_at_its_real_deadline_settles,
            the_release_tool_stopped_while_starting_the_chain_anew_settles,
            separate_process_pass,
            the_chain_is_started_anew_only_when_it_does_not_verify,
            a_child_is_recorded_as_never_run_only_when_none_of_it_is_left,
            a_fault_at_a_point_never_reached_fails,
        );
    }

    /// Each point crashed, each stage stopped every way, the orphans and
    /// the releases.
    mod b {
        whole_tests!(
            every_point_of_taking_in_an_orphan_keeps_its_records,
            every_point_stopped_by_a_runtime_crash_settles,
            every_stage_stopped_every_way_settles,
            every_point_of_a_release_settles,
            every_point_of_releasing_an_unverifiable_hold_settles,
            a_child_orphaned_by_a_killed_runtime_and_supervisor_settles,
            a_lane_gone_under_another_lanes_root_is_not_retired,
            the_lane_lock_keeps_a_new_apply_off_while_an_orphan_runs,
            an_orphans_work_outlives_a_pass_that_makes_no_attempt,
        );
    }
}

/// #160 E11a review 11 (DESIGN.md §21.3 and its addendum): the payload
/// kind's combinations, stopped the same ways as the whole lane's. Review
/// 13 (§23.4, §23.4a): from two bases, each run by its own dedicated gate:
/// `fault::payload::partial::` (the first apply removes the payload part way,
/// the chain is superseded by the whole lane's retirement) and
/// `fault::payload::once::` (the first apply removes it whole:
/// `payload_retired` is published and validated). The whole-lane gate skips
/// `fault::payload::`. Their identities are those of the combinations they
/// run.
mod payload {
    use super::*;

    /// The payload matrices of one base, each a test of its module.
    macro_rules! payload_matrices {
        ($base:expr) => {
            #[test]
            fn every_payload_point_stopped_by_a_runtime_crash_settles() {
                report(crashed($base));
            }

            #[test]
            fn every_payload_stage_stopped_every_way_settles() {
                report(stopped_at_stages($base));
            }

            #[test]
            fn a_payload_child_orphaned_by_a_killed_runtime_and_supervisor_settles() {
                report(orphaned($base));
            }

            #[test]
            fn every_payload_fault_record_point_settles() {
                report(fault_records($base));
            }

            #[test]
            fn a_second_payload_fault_after_the_first_settles() {
                report(second_fault($base));
            }
        };
    }

    /// The first apply removes the payload part way.
    mod partial {
        use super::*;
        payload_matrices!(Base::PayloadPartial);

        /// The release of a hold (a payload attempt whose child's end is
        /// unconfirmed, which removed part of the payload).
        #[test]
        fn every_payload_point_of_a_release_settles() {
            report(release_points(true));
        }
    }

    /// The first apply removes the payload whole.
    mod once {
        use super::*;
        payload_matrices!(Base::PayloadOnce);

        #[test]
        fn a_whole_lane_child_that_removed_the_lane_before_the_runtime_crashed_settles() {
            super::super::a_whole_lane_child_that_removed_the_lane_before_the_runtime_crashed_settles();
        }
    }
}

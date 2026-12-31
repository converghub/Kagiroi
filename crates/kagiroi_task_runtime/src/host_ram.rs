//! The Task runtime's side of the host RAM ledger (#195).
//!
//! The ledger itself is `kagiroi_host_admission`: its place
//! (`$HOME/.kagiroi/host-ram`), contract (`kagiroi.host_ram.ledger.v2`),
//! policy, lock, tickets, queue and the rules that hold and release entries
//! are decided there, the same for every caller, and that crate links no Task
//! runtime. This module maps a Task's heavy stages and records onto it:
//!
//! - A stage's request is made by the runner that holds the Task's run lock,
//!   from the Task's record as it is now (what its children's ends say,
//!   [`RunEnd`] by the termination predicate of #159,
//!   `closeout::retirement_hold`).
//! - The owner of another Task's entry or waiter is settled here, from its
//!   Task's run lock (`O_CLOEXEC`, so no child keeps it held) and record: a
//!   run lock held means its owner (or a reader for a moment) may still act;
//!   when it is free, a run whose children are all known to have ended
//!   releases the entry and a run with a child whose end is unknown keeps
//!   it, with the reason. A waiter whose process is gone, or whose run lock
//!   is free, waits no more; one whose store or record cannot be probed is
//!   kept and not live.
//! - What an entry holds becomes the observed-memory stop of the stage's
//!   process tree (at most the lane budget). The cycle's isolated gates get a
//!   grant only from a verified entry of their lane's current
//!   `development_cycle` stage ([`verify_stage_grant`]), less the
//!   controller's headroom. A cycle whose compiled headroom or per-job
//!   estimate differs from the ledger's gives its gates no grant
//!   (`stage_grant_policy_mismatch`).
//!
//! Limits of what this accounts, stated rather than hidden:
//! - Not connected to the ledger (the host dispatcher caps how many of these
//!   it runs side by side, [`RunLimits`]): the canonical lane's creation and its
//!   broker install (`lane-broker` builds the broker with Cargo), the Task's
//!   source and dependency preparation, the agent's run (the Codex or Claude
//!   CLI and whatever it starts), the lane's release and retirement, the
//!   generic verification profile's Cargo children, other Task profiles,
//!   cycles and gates started outside a Task (interactive sessions, an
//!   agent's own `dev --changed` in its checkout, host gates), and every
//!   process of the host that is not a runner's. Those keep the lane budget
//!   or their own stop, accounted by nothing here.
//! - The stops are the tree supervisor's: it samples the summed resident
//!   memory of the process tree about every 20 ms and stops the tree above
//!   the stop. That is not an OS limit: no allocation is refused, a peak
//!   between two samples is not seen, memory outside resident pages
//!   (compressed, swapped, file cache, kernel) and processes the supervisor
//!   cannot observe (a set-uid descendant) are not counted, and a sampled
//!   maximum is a lower bound of the true peak, never an upper one.
//! - Admission is between cooperating runners that use this ledger; a
//!   stage's use is never measured against its entry. A gate's jobs bound
//!   Cargo's compile parallelism only, not the threads its test binaries run.
use crate::cargo_domain::{
    CONTROLLER_HEADROOM_BYTES, GATE_MEMORY_STOP_MAX_BYTES, LANE_MEMORY_STOP_BYTES,
    PER_JOB_MEMORY_BYTES, RamGrant, TreeLimits,
};
use crate::closeout;
use crate::domain;
#[cfg(test)]
use crate::domain::rejected;
use crate::{FileTaskStore, TaskError, TaskSnapshotV1, TaskState};
use kagiroi_host_admission::{
    self as admission, AdmissionError, RunEnd, Stored, TaskOwner, Verdict, Waiter, WaiterVerdict,
};
pub use kagiroi_host_admission::{
    DiagnosticChild, DiagnosticEnd, HostRamConfig, Stage, StageLease,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::MetadataExt;
#[cfg(test)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

/// How many heavy runs one host dispatcher holds side by side. The ledger
/// admits each heavy stage on its own; these bounds keep the dispatcher from
/// starting more than it admits, and cap the runs it does not account (see
/// the limits above), whose only bound is their own observed-memory stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunLimits {
    /// Every heavy run together.
    pub total: usize,
    /// Of those, the ones whose processes hold no ledger entry.
    pub outside_ledger: usize,
}

/// One run at a time: a caller that did not size itself to its host.
impl Default for RunLimits {
    fn default() -> Self {
        Self {
            total: 1,
            outside_ledger: 1,
        }
    }
}

impl RunLimits {
    /// What a host of `memory_bytes` holds under `config`: as many runs as
    /// the ledger has roots and budget for at its larger stage, and outside
    /// it as many generic trees at their stop as fit in half of the memory
    /// the ledger leaves (the other half stays with the OS and the person's
    /// own programs). At least one of each; one when the size is unknown.
    pub fn of(config: &HostRamConfig, memory_bytes: Option<u64>) -> Self {
        let Some(memory) = memory_bytes else {
            return Self::default();
        };
        let fit =
            |bytes: u64, each: u64| usize::try_from(bytes / each.max(1)).unwrap_or(usize::MAX);
        let budget = admission::budget_bytes(memory, config.budget_permille);
        let stage = config
            .development_cycle_bytes
            .max(config.xtask_producer_build_bytes);
        let total = fit(budget, stage)
            .min(config.policy().heavy_root_limit())
            .max(1);
        let generic = TreeLimits::default().memory_stop_bytes;
        Self {
            total,
            outside_ledger: fit(memory.saturating_sub(budget) / 2, generic).clamp(1, total),
        }
    }

    /// The same host held to at most `total` runs.
    pub fn at_most(self, total: usize) -> Self {
        let total = self.total.min(total).max(1);
        Self {
            total,
            outside_ledger: self.outside_ledger.min(total),
        }
    }
}

pub const HANDOFF_SCHEMA: &str = "kagiroi.host_ram.stage_grant_handoff.v1";
pub const CHECK_SCHEMA: &str = "kagiroi.host_ram.stage_grant_check.v1";
/// Where the runner names the lane's `development_cycle` entry for the cycle
/// it starts there, relative to the lane (ignored output, never source).
pub const HANDOFF_PATH: &str = "out/task-host-ram/stage-grant.v1.json";
#[cfg(test)]
const HANDOFF_DIR: &str = "out/task-host-ram";
const MAX_HANDOFF_BYTES: u64 = 64 << 10;

// The ledger validates its entries against the lane and gate budgets and
// records the headroom and per-job estimate this runtime's cycles are built
// with; they are one set of numbers.
const _: () = assert!(
    admission::MAX_STAGE_BYTES == LANE_MEMORY_STOP_BYTES
        && admission::MAX_DIAGNOSTIC_BYTES == GATE_MEMORY_STOP_MAX_BYTES
        && admission::CONTROLLER_HEADROOM_BYTES == CONTROLLER_HEADROOM_BYTES
        && admission::PER_JOB_MEMORY_BYTES == PER_JOB_MEMORY_BYTES
);

impl From<AdmissionError> for TaskError {
    fn from(error: AdmissionError) -> Self {
        match error {
            AdmissionError::Rejected(reason) => Self::Rejected(reason),
            AdmissionError::Corrupt(message) => Self::Corrupt(message),
            AdmissionError::Busy => Self::Busy,
            AdmissionError::NotFound => Self::NotFound,
            AdmissionError::Io(message) => Self::Io(message),
            AdmissionError::UnsafePath(message) => Self::UnsafePath(message),
            AdmissionError::BudgetExceeded(message) => Self::BudgetExceeded(message),
        }
    }
}

/// A runner that stops waiting leaves its place with the reason it stopped.
impl admission::Inactive for TaskError {
    fn withdrawal_reason(&self) -> String {
        match self {
            Self::Rejected(reason) => format!("inactive:{reason}"),
            other => format!("inactive:{}", other.code()),
        }
    }
}

#[cfg(test)]
thread_local! {
    static TEST_MEMSIZE: std::cell::RefCell<Option<Option<u64>>> = const { std::cell::RefCell::new(None) };
}

/// Makes this thread read `forced` as `hw.memsize` (`None`: the system's).
#[cfg(test)]
pub(crate) fn force_host_memory(forced: Option<Option<u64>>) {
    TEST_MEMSIZE.with(|memory| *memory.borrow_mut() = forced);
}

/// The host's physical memory, `None` where the system does not say.
pub fn host_memory_bytes() -> Option<u64> {
    #[cfg(test)]
    if let Some(forced) = TEST_MEMSIZE.with(|memory| *memory.borrow()) {
        return forced;
    }
    admission::host_memory_bytes()
}

/// What the Task runtime tells the ledger: the host as this runtime reads it
/// (the boot session is the storage reservation ledger's), and whether the
/// owner of another Task's entry or waiter is gone.
pub(crate) struct TaskHost;

impl admission::Host for TaskHost {
    fn memory_bytes(&self) -> Option<u64> {
        host_memory_bytes()
    }

    fn boot_session(&self) -> Option<String> {
        crate::reservation::boot_session()
    }

    fn settle_task_owner(&self, owner: &TaskOwner) -> Verdict {
        settle_task_owner(owner)
    }

    fn probe_waiter_owner(&self, waiter: &Waiter) -> WaiterVerdict {
        probe_waiter_owner(waiter)
    }
}

/// What a Task's record says about the processes its run started: the
/// termination predicate of #159. A run that never started, or whose
/// children are all known to have ended, has no process left that could use
/// the memory; an unknown end keeps an entry.
fn run_end(record: &TaskSnapshotV1) -> RunEnd {
    if record.state == TaskState::Submitted {
        return RunEnd::NotStarted;
    }
    match closeout::retirement_hold(record) {
        Some(reason) => RunEnd::Unknown(reason),
        None => RunEnd::Ended,
    }
}

/// A waiter that is not the caller's. Its owner waits only while it holds
/// its Task's run lock, in its own process: a process that is gone, or a
/// run lock that nobody holds, proves that nobody waits there. A held run
/// lock (its owner, or a reader for a moment) keeps it live. Where the run
/// lock cannot be probed, it is kept and not live. The probes never wait.
fn probe_waiter_owner(waiter: &Waiter) -> WaiterVerdict {
    if admission::process_gone(waiter.owner_pid) {
        return WaiterVerdict::Remove("waiter_owner_exited".into());
    }
    let owner = &waiter.task;
    let root = Path::new(&owner.store_root);
    match admission::dir_identity(root) {
        Ok(found) if found == owner.store_identity => {}
        Ok(_) | Err(AdmissionError::UnsafePath(_)) => {
            return WaiterVerdict::Hold("waiter_owner_store_replaced".into());
        }
        Err(_) if !root.exists() => {
            return WaiterVerdict::Hold("waiter_owner_store_missing".into());
        }
        Err(_) => return WaiterVerdict::Hold("waiter_owner_store_unreadable".into()),
    }
    let Ok(store) = FileTaskStore::open(root) else {
        return WaiterVerdict::Hold("waiter_owner_store_unreadable".into());
    };
    match store.task_dir(&owner.task_id) {
        Err(TaskError::NotFound) => WaiterVerdict::Hold("waiter_owner_record_missing".into()),
        Err(_) => WaiterVerdict::Hold("waiter_owner_record_unreadable".into()),
        Ok(dir) => match domain::run_lock(&dir) {
            Err(TaskError::Busy) => WaiterVerdict::Live,
            Err(_) => WaiterVerdict::Hold("waiter_owner_run_lock_unreadable".into()),
            Ok(_probe) => WaiterVerdict::Remove("waiter_owner_lost".into()),
        },
    }
}

/// An owner that is not the caller. The probes never wait: a run lock that
/// is held means its owner (or a reader for a moment) may still act.
fn settle_task_owner(owner: &TaskOwner) -> Verdict {
    let root = Path::new(&owner.store_root);
    match admission::dir_identity(root) {
        Ok(found) if found == owner.store_identity => {}
        Ok(_) | Err(AdmissionError::UnsafePath(_)) => {
            return Verdict::Hold("owner_store_replaced".into());
        }
        Err(_) if !root.exists() => return Verdict::Hold("owner_store_missing".into()),
        Err(_) => return Verdict::Keep,
    }
    let Ok(store) = FileTaskStore::open(root) else {
        return Verdict::Hold("owner_store_unreadable".into());
    };
    match store.task_dir(&owner.task_id) {
        Err(TaskError::NotFound) => Verdict::Hold("owner_record_missing".into()),
        Err(_) => Verdict::Keep,
        Ok(dir) => match domain::run_lock(&dir) {
            Err(_) => Verdict::Keep,
            Ok(_held) => match store.load(&owner.task_id) {
                Err(_) => Verdict::Hold("owner_record_unreadable".into()),
                Ok(task) => run_end(&task).verdict("owner_lost_children_ended"),
            },
        },
    }
}

/// What a runner asks for: one heavy stage of its Task, under the Task's run
/// lock, at its dispatch generation.
#[cfg(test)]
pub(crate) struct StageRequest<'a> {
    pub store: &'a FileTaskStore,
    /// The Task's record as it is now (read under the run lock).
    pub task: &'a TaskSnapshotV1,
    pub generation: u64,
    pub stage: Stage,
    /// The lane checkout the stage runs in.
    pub lane: &'a Path,
}

#[cfg(test)]
impl StageRequest<'_> {
    /// The request as the ledger takes it.
    fn ledger_request(&self) -> admission::StageRequest<'_> {
        admission::StageRequest {
            store_root: self.store.root(),
            task_id: &self.task.task_id,
            generation: self.generation,
            stage: self.stage,
            lane: self.lane,
            run: run_end(self.task),
        }
    }
}

/// Ends whatever entries a run of `generation` still holds, from its record,
/// and takes whatever places it still has out of the queue, when the run is
/// over. The caller holds the Task's run lock. A ledger that was never
/// created is not created here.
pub(crate) fn finish_task(
    config: &HostRamConfig,
    store: &FileTaskStore,
    generation: u64,
    task: &TaskSnapshotV1,
) -> Result<Value, TaskError> {
    Ok(admission::finish_task(
        config,
        store.root(),
        &task.task_id,
        generation,
        closeout::retirement_hold(task),
    )?)
}

/// Settles the entries and waiters of owners that are gone (after a crash or
/// a restart), with this runtime's Task owners. Safe to call at any time and
/// any number of times. A runner whose policy is not the ledger's is refused
/// (`host_ram_policy_mismatch`).
pub fn reconcile(config: &HostRamConfig) -> Result<Value, TaskError> {
    Ok(admission::reconcile(config, &TaskHost)?)
}

/// What a runner writes into the lane for the cycle it starts there.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Handoff {
    schema: String,
    grant_id: String,
    stage: Stage,
    store_root: String,
    store_identity: (u64, u64),
    task_id: String,
    dispatch_generation: u64,
    lane: String,
    bytes: u64,
}

#[cfg(test)]
fn owned_dir(path: &Path, create: bool) -> Result<(), TaskError> {
    if create {
        match fs::create_dir(path) {
            Ok(()) => fs::set_permissions(path, fs::Permissions::from_mode(0o700))?,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(rejected(format!("host_ram_handoff_unwritable:{error}"))),
        }
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } {
        return Err(rejected("host_ram_handoff_identity_invalid"));
    }
    Ok(())
}

/// Names the lane's `development_cycle` entry for the cycle about to start
/// there, at [`HANDOFF_PATH`]. The file is only a pointer: the cycle trusts
/// nothing in it that the ledger does not confirm (`verify_stage_grant`).
#[cfg(test)]
pub(crate) fn write_handoff(lease: &StageLease) -> Result<(), TaskError> {
    if lease.stage != Stage::DevelopmentCycle {
        return Err(rejected("host_ram_handoff_not_development_cycle"));
    }
    let lane = Path::new(&lease.lane);
    owned_dir(&lane.join("out"), true)?;
    owned_dir(&lane.join(HANDOFF_DIR), true)?;
    let bytes = serde_json::to_vec_pretty(&Handoff {
        schema: HANDOFF_SCHEMA.into(),
        grant_id: lease.grant_id.clone(),
        stage: lease.stage,
        store_root: lease.store_root().to_string(),
        store_identity: lease.store_identity(),
        task_id: lease.task_id.clone(),
        dispatch_generation: lease.generation,
        lane: lease.lane.clone(),
        bytes: lease.bytes,
    })
    .map_err(|_| rejected("host_ram_handoff_unwritable"))?;
    remove_handoff(lane);
    domain::write_new(&lane.join(HANDOFF_PATH), &bytes)
}

/// Removes the lane's handoff once its stage is over (absent: nothing to do).
#[cfg(test)]
pub(crate) fn remove_handoff(lane: &Path) {
    let _ = fs::remove_file(lane.join(HANDOFF_PATH));
}

/// Whether a cycle's isolated gates get host RAM, and why (or why not).
#[derive(Clone, Debug)]
pub struct StageGrantCheck {
    grant: Option<RamGrant>,
    pub record: Value,
}

impl StageGrantCheck {
    /// The verified gate grant; `None` means the generic, unmanaged budget.
    pub fn grant(&self) -> Option<&RamGrant> {
        self.grant.as_ref()
    }
}

/// The grant of the isolated gates of a cycle running in `checkout_root`:
/// only a ledger entry of this lane's current `development_cycle` stage,
/// named by the runner's handoff, less [`CONTROLLER_HEADROOM_BYTES`]. A
/// missing, forged or stale handoff, or any mismatch with the ledger, gives
/// no grant (the gates keep the generic budget), with the reason.
pub fn verify_stage_grant(checkout_root: &Path) -> StageGrantCheck {
    match admission::default_dir() {
        Ok(dir) => verify_stage_grant_in(&dir, checkout_root),
        Err(error) => unverified(
            "host_ram_ledger_unavailable",
            json!({"error": TaskError::from(error).code()}),
        ),
    }
}

fn unverified(reason: &str, extra: Value) -> StageGrantCheck {
    let mut record = json!({
        "schema": CHECK_SCHEMA, "verified": false, "reason": reason, "arbiter": admission::ARBITER,
        "handoff": HANDOFF_PATH, "budget": "unmanaged",
        "acceptance_eligible": false, "release_proof": false,
    });
    if let (Some(record), Some(extra)) = (record.as_object_mut(), extra.as_object()) {
        record.extend(extra.clone());
    }
    StageGrantCheck {
        grant: None,
        record,
    }
}

pub(crate) fn verify_stage_grant_in(dir: &Path, checkout_root: &Path) -> StageGrantCheck {
    match check_stage_grant(dir, checkout_root) {
        Ok(check) => check,
        Err((reason, extra)) => unverified(&reason, extra),
    }
}

fn check_stage_grant(dir: &Path, checkout_root: &Path) -> Result<StageGrantCheck, (String, Value)> {
    let fail = |reason: &str| (reason.to_string(), json!({}));
    let checkout = fs::canonicalize(checkout_root)
        .ok()
        .and_then(|path| admission::path_text(&path).ok())
        .ok_or_else(|| fail("checkout_unresolved"))?;
    let path = Path::new(&checkout).join(HANDOFF_PATH);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(fail("stage_grant_handoff_absent"));
        }
        Err(_) => return Err(fail("stage_grant_handoff_unreadable")),
    };
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
    {
        return Err(fail("stage_grant_handoff_identity_invalid"));
    }
    let handoff: Handoff = domain::regular(&path, MAX_HANDOFF_BYTES)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| fail("stage_grant_handoff_unreadable"))?;
    if handoff.schema != HANDOFF_SCHEMA {
        return Err(fail("stage_grant_handoff_unreadable"));
    }
    let named = json!({
        "grant_id": handoff.grant_id, "task_id": handoff.task_id,
        "dispatch_generation": handoff.dispatch_generation,
    });
    let fail = |reason: &str| (reason.to_string(), named.clone());
    if handoff.stage != Stage::DevelopmentCycle {
        return Err(fail("stage_grant_not_development_cycle"));
    }
    if handoff.lane != checkout {
        return Err(fail("stage_grant_lane_mismatch"));
    }
    let ledger = match admission::read_stored(dir)
        .map_err(|_| fail("host_ram_ledger_unavailable"))?
    {
        Stored::Absent => return Err(fail("stage_grant_entry_absent")),
        Stored::OtherContract(found) => {
            return Err((
                "stage_grant_contract_mismatch".into(),
                json!({"grant_id": handoff.grant_id, "mismatch": admission::contract_mismatch(found).detail}),
            ));
        }
        Stored::Ledger(ledger) => ledger,
    };
    // This cycle derives its gates' grant and jobs from the headroom and the
    // per-job estimate it was built with; a ledger admitting under others is
    // another policy, not one to grant from.
    if ledger.policy.controller_headroom_bytes != CONTROLLER_HEADROOM_BYTES
        || ledger.policy.per_job_memory_bytes != PER_JOB_MEMORY_BYTES
    {
        return Err((
            "stage_grant_policy_mismatch".into(),
            json!({
                "grant_id": handoff.grant_id, "ledger_policy": ledger.policy,
                "cycle": {"controller_headroom_bytes": CONTROLLER_HEADROOM_BYTES, "per_job_memory_bytes": PER_JOB_MEMORY_BYTES},
            }),
        ));
    }
    let entry = ledger
        .entries
        .iter()
        .find(|entry| entry.grant_id == handoff.grant_id)
        .ok_or_else(|| fail("stage_grant_entry_absent"))?;
    let owner = entry
        .task
        .as_ref()
        .ok_or_else(|| fail("stage_grant_entry_mismatch"))?;
    if entry.stage != Stage::DevelopmentCycle
        || entry.bytes != handoff.bytes
        || owner.lane != checkout
        || owner.task_id != handoff.task_id
        || owner.dispatch_generation != handoff.dispatch_generation
        || owner.store_root != handoff.store_root
        || owner.store_identity != handoff.store_identity
    {
        return Err(fail("stage_grant_entry_mismatch"));
    }
    if ledger
        .entries
        .iter()
        .filter_map(|other| other.task.as_ref())
        .any(|other| {
            other.store_identity == owner.store_identity
                && other.task_id == owner.task_id
                && other.dispatch_generation > owner.dispatch_generation
        })
    {
        return Err(fail("stage_grant_generation_stale"));
    }
    if let Some(reason) = &entry.hold {
        return Err((
            "stage_grant_entry_held".into(),
            json!({"grant_id": handoff.grant_id, "hold": reason}),
        ));
    }
    if entry.restarted(&TaskHost) {
        return Err(fail("stage_grant_boot_session_changed"));
    }
    if entry.bytes <= CONTROLLER_HEADROOM_BYTES {
        return Err(fail("stage_grant_below_controller_headroom"));
    }
    let gate_bytes = (entry.bytes - CONTROLLER_HEADROOM_BYTES).min(GATE_MEMORY_STOP_MAX_BYTES);
    let record = json!({
        "schema": CHECK_SCHEMA, "verified": true, "reason": null, "arbiter": admission::ARBITER,
        "scope": "host", "handoff": HANDOFF_PATH, "grant_id": entry.grant_id,
        "stage": entry.stage, "task_id": owner.task_id,
        "dispatch_generation": owner.dispatch_generation, "lane": owner.lane,
        "stage_bytes": entry.bytes, "controller_headroom_bytes": CONTROLLER_HEADROOM_BYTES,
        "gate_bytes": gate_bytes, "ledger_revision": ledger.revision,
        "ledger_policy": ledger.policy,
        "task_admission": "connected", "budget": "granted",
        "acceptance_eligible": false, "release_proof": false,
    });
    Ok(StageGrantCheck {
        grant: Some(RamGrant {
            bytes: gate_bytes,
            record: record.clone(),
        }),
        record,
    })
}

#[cfg(test)]
#[path = "host_ram_tests.rs"]
mod tests;

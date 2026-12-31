//! Runs of external resident operations (#447). An accepted `execute` is
//! started by the host's dispatcher, never by its request: under the Task's
//! run lease it is checked again against the record (the conditions it was
//! accepted under, its deadline, the Task's), started with an allowance of
//! wall time, run on a private materialization of the candidate (the base
//! commit, then the manifest), and finished with its outputs. `cargo test
//! --offline --locked` runs in the existing Rust/Cargo Seatbelt domain (no
//! network) under the process-tree supervisor; no other command and no host
//! shell is ever run for a resident.
//!
//! While it runs, the runner reads the Task's record between supervisor
//! polls: a cancel of the operation, the end of its subject's participation,
//! a change of the writer, the Task's cancellation or expiry and the server's
//! shutdown each stop it. The stop's request and its confirmation are
//! recorded apart; a tree not confirmed gone is `stop_unconfirmed` and the
//! operation's outcome unknown.

use super::candidate::{self, CandidateManifestV1, FileChangeV1, FileModeV1};
use super::*;
use crate::domain::{regular, rejected};
use crate::runner::{DispatchOutcome, NotStarted, RunnerConfig};
use std::cell::Cell;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[path = "resident_boot_check.rs"]
pub(crate) mod boot_check;

pub const RECEIPT_SCHEMA: &str = "kagiroi.resident.execute_receipt.v1";
pub const VERIFICATION_SCHEMA: &str = "kagiroi.resident.verification.v1";
pub const HANDOFF_RECORD_SCHEMA: &str = "kagiroi.resident.handoff_record.v1";
/// The largest evidence file a verification or a handoff publishes.
const MAX_EVIDENCE_BYTES: u64 = 16 * 1024 * 1024;
const GIT_DOMAIN: &str = "host-trusted-git-diagnostic";
/// The largest receipt read back by recovery.
const MAX_RECEIPT_BYTES: u64 = 1 << 20;

/// The run ID of an operation's run: also the name of its private directory
/// in the Task's candidate area and the stem of its artifacts.
pub(crate) fn run_id(operation_id: &str) -> String {
    format!("rx-{}", operation_id.get(4..20).unwrap_or_default())
}

fn corrupt(reason: &str) -> TaskError {
    TaskError::Corrupt(format!("resident_run_{reason}"))
}

/// A fixed code from a run's own outcome, or `other`.
fn code(value: &str) -> String {
    if event_kind_name(value) {
        value.into()
    } else {
        "other".into()
    }
}

// ---- Test hooks.

#[cfg(test)]
pub(crate) type SyntheticCommand =
    Box<dyn FnOnce(&Path, &Path, Instant) -> Result<(Command, &'static str), TaskError>>;

#[cfg(test)]
thread_local! {
    /// The command a run on this thread runs instead of `cargo test`: given
    /// the run directory, the materialized workspace and the deadline, a
    /// command and its (tree-supervised) execution domain.
    static SYNTHETIC: std::cell::RefCell<Option<SyntheticCommand>> =
        const { std::cell::RefCell::new(None) };
    /// Where a run on this thread stops as if its process ended: right after
    /// `resident_operation_started` (`after_start`) or once its outputs and
    /// receipt are saved (`after_receipt`), recording nothing more.
    static CRASH_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// Where the record answers `Busy` once on this thread, as a record lock
    /// another holder keeps: the start's append (`start`) or the end's
    /// (`end`).
    static BUSY_AT: Cell<Option<&'static str>> = const { Cell::new(None) };
    /// The server's stop arrives once on this thread after the run's
    /// storage is reserved, before its start is recorded (#446).
    static STOP_BEFORE_START: Cell<bool> = const { Cell::new(false) };
    /// The confirmation of the next run's end never arrives on this thread
    /// (A12): its receipt does not confirm the tree gone, whatever became of
    /// it.
    static END_NEVER_CONFIRMED: Cell<bool> = const { Cell::new(false) };
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn end_never_confirmed() {
    END_NEVER_CONFIRMED.with(|slot| slot.set(true));
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn busy_at(point: &'static str) {
    BUSY_AT.with(|slot| slot.set(Some(point)));
}

#[cfg(test)]
fn busy_here(point: &'static str) {
    let hit = BUSY_AT.with(|slot| {
        let hit = slot.get() == Some(point);
        if hit {
            slot.set(None);
        }
        hit
    });
    if hit {
        crate::store::install_test_boundary("record_lock_opened", || Err(TaskError::Busy));
    }
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn run_synthetic(
    command: impl FnOnce(&Path, &Path, Instant) -> Result<(Command, &'static str), TaskError> + 'static,
) {
    SYNTHETIC.with(|slot| *slot.borrow_mut() = Some(Box::new(command)));
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn crash_at(point: &'static str) {
    CRASH_AT.with(|slot| slot.set(Some(point)));
}

#[cfg(test)]
fn crashes_at(point: &'static str) -> bool {
    CRASH_AT.with(|slot| {
        let hit = slot.get() == Some(point);
        if hit {
            slot.set(None);
        }
        hit
    })
}

// ---- Before the start.

/// Why an accepted run may not start now by the clock: its own deadline, the
/// Task's, its subject's grant, or the Task's wall time.
pub(super) fn clock_hold(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
    accepted: &ResidentOperationAcceptedV1,
    now_unix_ms: u64,
) -> Option<&'static str> {
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = &task.request.work
    else {
        return Some("task_not_ready_before_start");
    };
    if now_unix_ms >= *expires_at_unix_ms {
        return Some("task_expired_before_start");
    }
    if now_unix_ms >= accepted.deadline_unix_ms {
        return Some("deadline_passed_before_start");
    }
    let grant_ended = state
        .residents
        .iter()
        .find(|resident| resident.subject_id == entry.subject_id)
        .is_none_or(|resident| now_unix_ms >= resident.expires_at_unix_ms);
    if grant_ended {
        return Some("grant_expired_before_start");
    }
    if state
        .usage
        .remaining_ms(task.request.budget.max_wall_time_ms)
        == 0
    {
        return Some("budget_exhausted_before_start");
    }
    None
}

/// When `subject_id`'s grant expires (now when it takes no part).
fn grant_expires_at(state: &ExternalResidentStateV1, subject_id: &str) -> u64 {
    state
        .residents
        .iter()
        .find(|resident| {
            resident.subject_id == subject_id && resident.state == ResidentStateV1::Active
        })
        .map_or(0, |resident| resident.expires_at_unix_ms)
}

/// Closes an accepted operation that will not start, with `reason`.
pub(super) fn close_unstarted(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
    reason: &str,
) -> Result<TaskSnapshotV1, TaskError> {
    for _ in 0..ATTEMPTS {
        let task = store.load(task_id)?;
        let Some(entry) = task
            .external
            .as_ref()
            .and_then(|state| state.operation(operation_id))
        else {
            return Ok(task);
        };
        if entry.state != OperationStateV1::Accepted {
            return Ok(task);
        }
        let event = finished(
            entry,
            OperationOutcomeV1::Cancelled,
            OperationEffectV1::None,
            ReclaimV1::Done,
            closed(reason),
        );
        match store.append(task_id, task.sequence, event) {
            Ok(done) => return Ok(done),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(TaskError::Busy)
}

/// The storage the run's areas take, reserved in the store's ledger like any
/// run's: the Task's directory (its materialized copy and build output) and
/// the shared dependency areas root.
fn reserve_storage(
    store: &FileTaskStore,
    dir: &Path,
    task: &TaskSnapshotV1,
    config: &RunnerConfig,
    lifetime_ms: u64,
) -> (Value, Option<crate::reservation::Lease>) {
    let mut roots: Vec<(&'static str, PathBuf)> = vec![("task_state", store.root().to_path_buf())];
    if let Ok(areas) = crate::deps::host_shared_root() {
        roots.push(("dependency_areas", crate::deps::existing_ancestor(&areas)));
    }
    let roots: Vec<(&'static str, &Path)> = roots
        .iter()
        .map(|(name, path)| (*name, path.as_path()))
        .collect();
    let request = crate::reservation::Request {
        task_id: &task.task_id,
        roots: &roots,
        resources: &[("task_state", dir)],
        budget: &config.storage,
        lifetime_ms,
    };
    match crate::reservation::reserve(store, &request) {
        Ok(found) => found,
        Err(error) => (
            json!({"admitted": false, "reason": "storage_ledger_unavailable", "error": error.code()}),
            None,
        ),
    }
}

/// The dispatcher's entry for an accepted operation (`rop:<operation_id>`),
/// under the Task's run lease (`runner::dispatch_resident_operation_with_stop`
/// holds it). Only `execute` runs in this build. Not starting is
/// `NotStarted` only when nothing was recorded (the lease, the record, the
/// storage or the server's shutdown); an operation whose conditions no longer
/// hold is closed `cancelled` with a fixed reason and never started.
pub(crate) fn dispatch(
    store: &FileTaskStore,
    dir: PathBuf,
    initial: TaskSnapshotV1,
    operation_id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    let task = initial;
    let Some(state) = task.external.as_ref() else {
        return Ok(DispatchOutcome::Finished(task));
    };
    let Some(entry) = state.operation(operation_id) else {
        return Ok(DispatchOutcome::Finished(task));
    };
    match (entry.operation, entry.state) {
        (OperationKindV1::Consult | OperationKindV1::ConsultCodex, OperationStateV1::Accepted) => {
            return consult::dispatch(store, &dir, &task, entry, config, stop);
        }
        (OperationKindV1::Execute, OperationStateV1::Accepted) => {}
        (OperationKindV1::Validate, OperationStateV1::Accepted) => {
            return validate(store, &dir, task.clone(), operation_id, config, stop);
        }
        (OperationKindV1::Validate, OperationStateV1::Started)
            if stopped_by_generation_end(state, entry) =>
        {
            return validate(store, &dir, task.clone(), operation_id, config, stop);
        }
        _ => return Ok(DispatchOutcome::Finished(task)),
    }
    let accepted = accepted_event(&task, entry)
        .cloned()
        .ok_or_else(|| corrupt("acceptance_missing"))?;
    let OperationInputV1::Execute(_) = accepted_input(&task, entry)? else {
        return Err(corrupt("execute_input"));
    };
    let now = now_unix_ms();
    if let Some(reason) = start_hold(&task, state, entry, &accepted)
        .or_else(|| clock_hold(&task, state, entry, &accepted, now))
    {
        return close_unstarted(store, &task.task_id, operation_id, reason)
            .map(DispatchOutcome::Finished);
    }
    let Some((allowance, ends_with)) = execute_allowance(&task, operation_id, now) else {
        return Ok(DispatchOutcome::Finished(task));
    };
    // It and the margin must fit what is left of this generation (#446):
    // otherwise nothing is recorded and a later generation starts it.
    if generation_hold(config, allowance, now) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::GenerationLifetime));
    }
    if stop.load(Ordering::SeqCst) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
    }
    // The reservation lasts the run and the reclaim of its directory.
    let lifetime_ms = allowance.saturating_add(60_000);
    let (admitted, lease) = reserve_storage(store, &dir, &task, config, lifetime_ms);
    let Some(lease) = lease else {
        return Ok(DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(
            task,
        )));
    };
    let reserved_bytes = admitted["reservation"]["reserved_bytes"]
        .as_u64()
        .unwrap_or(0);
    let outcome = Runner {
        store,
        dir: &dir,
        operation_id,
        accepted: &accepted,
        config,
        stop,
        lease: &lease,
        ends_with,
    }
    .start_and_run(&task, allowance, reserved_bytes);
    // The reservation ends from the record as it is now: an unknown end
    // keeps it, with the reason (A27).
    if let Ok(current) = store.load(&task.task_id) {
        let _ = crate::reservation::finish(store, &lease, &current);
    }
    outcome
}

/// What a run of the accepted `execute` `operation_id` may use if it started
/// at `now`: its own limit, within what is left of the Task's wall budget,
/// its deadline, the Task's expiry and its subject's grant; and the expiry
/// its time ends with (`task_expired`, `grant_expired`), if any. `None`
/// for any other operation.
pub fn execute_allowance(
    task: &TaskSnapshotV1,
    operation_id: &str,
    now: u64,
) -> Option<(u64, Option<&'static str>)> {
    let state = task.external.as_ref()?;
    let entry = state.operation(operation_id)?;
    if entry.operation != OperationKindV1::Execute {
        return None;
    }
    let accepted = accepted_event(task, entry)?;
    let Ok(OperationInputV1::Execute(execute)) = accepted_input(task, entry) else {
        return None;
    };
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = &task.request.work
    else {
        return None;
    };
    let until_expiry = expires_at_unix_ms.saturating_sub(now);
    let until_grant_expiry = grant_expires_at(state, &entry.subject_id).saturating_sub(now);
    let allowance = execute
        .max_wall_time_ms
        .min(
            state
                .usage
                .remaining_ms(task.request.budget.max_wall_time_ms),
        )
        .min(accepted.deadline_unix_ms.saturating_sub(now))
        .min(until_expiry)
        .min(until_grant_expiry);
    // A run whose time ends with the Task's, or with its subject's grant, is
    // stopped by that expiry.
    let ends_with = if allowance == until_expiry {
        Some("task_expired")
    } else if allowance == until_grant_expiry {
        Some("grant_expired")
    } else {
        None
    };
    Some((allowance, ends_with))
}

/// What a `validate` that starts at `now` may use: its profile's bound,
/// within what is left of the Task's wall budget, its deadline and the
/// Task's expiry (its subject's grant does not end it, 6.1.2).
fn validate_allowance(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    accepted: &ResidentOperationAcceptedV1,
    now: u64,
) -> u64 {
    let TaskWorkV1::ExternalResident {
        profile,
        expires_at_unix_ms,
        ..
    } = &task.request.work
    else {
        return 0;
    };
    validate_budget_ms(*profile)
        .min(
            state
                .usage
                .remaining_ms(task.request.budget.max_wall_time_ms),
        )
        .min(accepted.deadline_unix_ms.saturating_sub(now))
        .min(expires_at_unix_ms.saturating_sub(now))
}

/// What the accepted run `operation_id` may use if it started at `now`;
/// `None` for an operation that is not a run waiting for its start. The
/// dispatcher, the runs and the owner's view of what waits all read it here.
pub fn run_allowance(task: &TaskSnapshotV1, operation_id: &str, now: u64) -> Option<u64> {
    let state = task.external.as_ref()?;
    let entry = state.operation(operation_id)?;
    if entry.state != OperationStateV1::Accepted {
        return None;
    }
    let accepted = accepted_event(task, entry)?;
    match entry.operation {
        OperationKindV1::Execute => {
            execute_allowance(task, operation_id, now).map(|(allowance, _)| allowance)
        }
        OperationKindV1::Validate => Some(validate_allowance(task, state, accepted, now)),
        OperationKindV1::Consult | OperationKindV1::ConsultCodex => {
            Some(consult::ends_at(task, state, entry, accepted, now).saturating_sub(now))
        }
        _ => None,
    }
}

/// Whether a run of `allowance_ms` and the generation margin do not fit
/// what is left of the server generation `config` names (#446).
pub fn generation_hold(config: &RunnerConfig, allowance_ms: u64, now: u64) -> bool {
    config.generation_ends_at_unix_ms.is_some_and(|ends_at| {
        allowance_ms.saturating_add(GENERATION_MARGIN_MS) > ends_at.saturating_sub(now)
    })
}

struct Runner<'a> {
    store: &'a FileTaskStore,
    dir: &'a Path,
    operation_id: &'a str,
    accepted: &'a ResidentOperationAcceptedV1,
    config: &'a RunnerConfig,
    stop: &'a Arc<AtomicBool>,
    lease: &'a crate::reservation::Lease,
    /// The expiry the run's allowance ends with, if any (`task_expired`,
    /// `grant_expired`).
    ends_with: Option<&'static str>,
}

/// How one run ended, before it is recorded.
struct Ended {
    outcome: OperationOutcomeV1,
    effect: OperationEffectV1,
    run_outcome: String,
    exit_code: Option<i32>,
    child_reaped: bool,
    wall_time_ms: u64,
    stop: Option<StopV1>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    command: Value,
    /// The fixed code of the error under `run_outcome`, when there was one.
    cause: Option<String>,
}

/// The most of each output stream a run keeps as an artifact.
const MAX_OUTPUT_ARTIFACT: usize = 8 * 1024 * 1024;

impl Runner<'_> {
    /// `resident_operation_started` on the record the conditions were
    /// checked on (a newer record decides again), then the run, its outputs
    /// and receipt, the reclaim of its directory and its end.
    fn start_and_run(
        &self,
        task: &TaskSnapshotV1,
        allowance_ms: u64,
        reserved_bytes: u64,
    ) -> Result<DispatchOutcome, TaskError> {
        let task_id = task.task_id.as_str();
        let run_id = run_id(self.operation_id);
        let mut current = task.clone();
        let mut started = None;
        #[cfg(test)]
        if STOP_BEFORE_START.with(|slot| slot.replace(false)) {
            self.stop.store(true, Ordering::SeqCst);
        }
        for _ in 0..ATTEMPTS {
            // The server's end before the start is recorded (#446): nothing
            // was recorded, so the next generation starts it once.
            if self.stop.load(Ordering::SeqCst) {
                return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
            }
            let Some(state) = current.external.as_ref() else {
                return Ok(DispatchOutcome::Finished(current));
            };
            let Some(entry) = state.operation(self.operation_id) else {
                return Ok(DispatchOutcome::Finished(current));
            };
            if entry.state != OperationStateV1::Accepted {
                return Ok(DispatchOutcome::Finished(current));
            }
            // Right before the start: the record's conditions and the
            // clock's (the grant, the Task, the operation's own deadline).
            if let Some(reason) = start_hold(&current, state, entry, self.accepted)
                .or_else(|| clock_hold(&current, state, entry, self.accepted, now_unix_ms()))
            {
                return close_unstarted(self.store, task_id, self.operation_id, reason)
                    .map(DispatchOutcome::Finished);
            }
            let event = TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
                operation_id: self.operation_id.into(),
                run_id: run_id.clone(),
                reservation: Some(OperationReservationV1 {
                    storage_bytes: reserved_bytes,
                    host_ram_bytes: 0,
                    wall_time_ms: allowance_ms,
                }),
            });
            #[cfg(test)]
            busy_here("start");
            match self.store.append(task_id, current.sequence, event) {
                Ok(next) => {
                    started = Some(next);
                    break;
                }
                Err(TaskError::SequenceConflict { .. }) => match self.store.load(task_id) {
                    Ok(newer) => current = newer,
                    Err(TaskError::Busy) => break,
                    Err(error) => return Err(error),
                },
                // Nothing was appended: the dispatcher tries again later.
                Err(TaskError::Busy) => break,
                // No room left for a start beside the Task's own end, or a
                // start the record refuses: closed, never started.
                Err(TaskError::BudgetExceeded(_)) => {
                    return close_unstarted(
                        self.store,
                        task_id,
                        self.operation_id,
                        "budget_exhausted_before_start",
                    )
                    .map(DispatchOutcome::Finished);
                }
                Err(TaskError::InvalidTransition(_)) => {
                    return close_unstarted(
                        self.store,
                        task_id,
                        self.operation_id,
                        "start_refused",
                    )
                    .map(DispatchOutcome::Finished);
                }
                Err(error) => return Err(error),
            }
        }
        // Contention throughout: nothing was recorded, so it is not started
        // and the dispatcher tries again.
        let Some(started) = started else {
            return Ok(DispatchOutcome::NotStarted(NotStarted::RecordLockBusy));
        };
        #[cfg(test)]
        if crashes_at("after_start") {
            return Err(rejected("test_stop_after_start"));
        }
        let state = started
            .external
            .as_ref()
            .ok_or_else(|| corrupt("state_missing"))?;
        let revision = state.workspace_revision;
        let started_at = Instant::now();
        let deadline = started_at + Duration::from_millis(allowance_ms);
        let observer = StopObserver::new(
            self.store,
            task_id,
            self.operation_id,
            self.accepted,
            self.stop,
        );
        let ended = self.run(&started, &run_id, deadline, &observer, started_at);
        let (refs, result) = self.record(task_id, &run_id, revision, &ended);
        #[cfg(test)]
        if crashes_at("after_receipt") {
            return Err(rejected("test_stop_after_receipt"));
        }
        let reclaim = if ended.child_reaped {
            reclaim_run_dir(self.dir, &run_id)
        } else {
            ReclaimV1::Pending
        };
        let event = TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
            operation_id: self.operation_id.into(),
            outcome: ended.outcome,
            effect: ended.effect,
            reclaim,
            result,
            result_refs: refs,
        });
        self.record_end(task_id, event)
    }

    /// Records a run's end: a run that ended is always recorded. The end is
    /// appended at the record's current sequence, again after any contention;
    /// only when the record cannot be written, or refuses the end while the
    /// operation is still started, is the Task quarantined with a fixed code,
    /// its receipt and outputs kept for the owner.
    fn record_end(&self, task_id: &str, event: TaskEventV1) -> Result<DispatchOutcome, TaskError> {
        let open = |task: &TaskSnapshotV1| {
            task.external
                .as_ref()
                .and_then(|state| state.operation(self.operation_id))
                .is_some_and(|entry| entry.state == OperationStateV1::Started)
        };
        loop {
            #[cfg(test)]
            busy_here("end");
            match self.store.append_current(task_id, event.clone()) {
                Ok(done) => return Ok(DispatchOutcome::Finished(done)),
                Err(TaskError::Busy | TaskError::SequenceConflict { .. }) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                // Ended otherwise meanwhile (recovery, the owner's settling).
                Err(TaskError::InvalidTransition(_))
                    if self.store.load(task_id).is_ok_and(|task| !open(&task)) =>
                {
                    return self.store.load(task_id).map(DispatchOutcome::Finished);
                }
                Err(error) => {
                    let reason = match error {
                        TaskError::InvalidTransition(_) => "resident_run_end_refused",
                        _ => "resident_run_end_unrecorded",
                    };
                    let _ = self.store.append_current(
                        task_id,
                        TaskEventV1::TaskQuarantined {
                            reason: reason.into(),
                        },
                    );
                    return Err(error);
                }
            }
        }
    }

    /// The run itself: the materialized candidate, the command, its
    /// execution with the stop observer polled between supervisor polls.
    fn run(
        &self,
        task: &TaskSnapshotV1,
        run_id: &str,
        deadline: Instant,
        observer: &StopObserver<'_>,
        started_at: Instant,
    ) -> Ended {
        let not_run = |run_outcome: &str, cause: Option<String>| Ended {
            outcome: OperationOutcomeV1::Failed,
            effect: OperationEffectV1::None,
            run_outcome: code(run_outcome),
            exit_code: None,
            child_reaped: true,
            wall_time_ms: started_at.elapsed().as_millis() as u64,
            stop: None,
            stdout: Vec::new(),
            stderr: Vec::new(),
            command: Value::Null,
            cause,
        };
        let area = self.dir.join(CANDIDATE_AREA);
        let run_dir = area.join(run_id);
        let area_is_dir = std::fs::symlink_metadata(&area).is_ok_and(|meta| meta.is_dir());
        if !area_is_dir || private_dir(&run_dir).is_err() {
            return not_run("run_directory_unavailable", None);
        }
        let workspace = run_dir.join("workspace");
        let prepared = (|| {
            let leaves = materialize_base(task, &run_dir, &workspace, deadline, observer)?;
            let pins = (
                pin_file(&workspace, &leaves, "rust-toolchain"),
                pin_file(&workspace, &leaves, "rust-toolchain.toml"),
            );
            let manifest = candidate::load_manifest(self.store, task, task_state(task)?)
                .map_err(failed_with("candidate_unreadable"))?;
            apply_manifest(self.store, task, &manifest, &workspace, &leaves)?;
            self.command(&run_dir, &workspace, deadline, observer, pins)
        })();
        let (command, domain) = match prepared {
            Ok(prepared) => prepared,
            Err(Prepare::Stopped) => return stopped_before_run(task, observer, started_at),
            Err(Prepare::Failed(reason)) => return not_run(reason, None),
            Err(Prepare::FailedWith(reason, cause)) => return not_run(reason, Some(cause)),
        };
        let cap = task
            .request
            .budget
            .max_output_bytes
            .min(MAX_OUTPUT_ARTIFACT as u64);
        let executed = crate::domain::execute_with_live(
            command,
            deadline,
            cap,
            || observer.check(),
            domain,
            None,
        );
        #[cfg(test)]
        let executed = executed.map(|mut receipt| {
            if END_NEVER_CONFIRMED.with(|slot| slot.replace(false)) {
                receipt.child_reaped = false;
            }
            receipt
        });
        match executed {
            Ok(receipt) => ended_from(
                task,
                receipt,
                observer,
                (deadline, self.ends_with),
                started_at,
            ),
            // A spawn, wait or supervisor error says nothing of the child's
            // end: it is not made a stop.
            Err(error) => Ended {
                outcome: OperationOutcomeV1::Unknown,
                effect: OperationEffectV1::Unknown,
                run_outcome: "supervisor_error".into(),
                exit_code: None,
                child_reaped: false,
                wall_time_ms: started_at.elapsed().as_millis() as u64,
                stop: observer.requested().map(|(by, _)| StopV1 {
                    requested_by: by.into(),
                    confirmation: StopConfirmationV1::StopUnconfirmed,
                    stop_ms: None,
                }),
                stdout: Vec::new(),
                stderr: Vec::new(),
                command: json!({"error": error.code()}),
                cause: Some(cause_of(&error)),
            },
        }
    }

    /// `cargo test --offline --locked` in the Rust/Cargo Seatbelt domain:
    /// the toolchain the base commit pins, the shared dependency area of the
    /// candidate's `Cargo.lock` (prepared offline from the host's registry
    /// cache, reserved under this run's lease), a private Cargo area.
    fn command(
        &self,
        run_dir: &Path,
        workspace: &Path,
        deadline: Instant,
        observer: &StopObserver<'_>,
        pins: (Option<Vec<u8>>, Option<Vec<u8>>),
    ) -> Result<(Command, &'static str), Prepare> {
        #[cfg(test)]
        if let Some(synthetic) = SYNTHETIC.with(|slot| slot.borrow_mut().take()) {
            return synthetic(run_dir, workspace, deadline)
                .map_err(|_| Prepare::Failed("command_unavailable"));
        }
        // A host's stand-in for `cargo test` (#446): the same supervisor.
        if let Some(stand_in) = &self.config.resident_execute_stand_in {
            let command = crate::cargo_domain::tree_supervised_command(
                vec!["/bin/sh".into(), "-c".into(), stand_in.script.clone()],
                workspace,
                Vec::new(),
                &run_dir.join("stand-in.supervisor.json"),
                deadline,
                crate::cargo_domain::TreeLimits::default(),
            )
            .map_err(|_| Prepare::Failed("command_unavailable"))?;
            return Ok((command, crate::cargo_domain::TREE_DOMAIN));
        }
        let channel = crate::cargo_domain::pinned_channel(pins.0.as_deref(), pins.1.as_deref())
            .map_err(failed_with("toolchain_unavailable"))?;
        let toolchain = crate::cargo_domain::rust_toolchain_for(&channel)
            .map_err(failed_with("toolchain_unavailable"))?;
        let private = |name: &str| -> Result<PathBuf, TaskError> {
            let path = run_dir.join(name);
            private_dir(&path)?;
            Ok(path)
        };
        let cargo = crate::deps::CargoArea::create(&crate::deps::VERIFY_CARGO, &private)
            .map_err(failed_with("cargo_area_unavailable"))?;
        let lock_path = workspace.join("Cargo.lock");
        let lock = match std::fs::symlink_metadata(&lock_path) {
            Ok(meta) if meta.is_file() => Some(
                regular(&lock_path, crate::deps::MAX_LOCK_BYTES)
                    .map_err(|_| Prepare::Failed("cargo_lock_unreadable"))?,
            ),
            Ok(_) => return Err(Prepare::Failed("cargo_lock_unreadable")),
            Err(_) => None,
        };
        let host_cargo_home =
            crate::deps::host_cargo_home().map_err(failed_with("dependencies_unavailable"))?;
        let shared_root =
            crate::deps::host_shared_root().map_err(failed_with("dependencies_unavailable"))?;
        let check_active = || -> Result<(), TaskError> {
            if observer.check() {
                Err(rejected("resident_run_stop_requested"))
            } else if Instant::now() >= deadline {
                Err(rejected("task_deadline_exceeded"))
            } else {
                Ok(())
            }
        };
        let admit = |area: &Path, projection: &crate::deps::Projection| {
            crate::runner::reserve_area_build(
                self.store,
                self.lease,
                &self.config.storage,
                area,
                projection,
            )
        };
        let (_, prepared) = crate::deps::prepare_for_consumer(
            lock.as_deref(),
            &host_cargo_home,
            &shared_root,
            &[cargo.cargo_home.as_path()],
            &check_active,
            &admit,
            crate::dependency_references::Consumer::Reserved {
                store: self.store,
                lease: self.lease,
            },
        );
        // The step and the error under it are both kept: the step alone
        // says nothing of why the areas could not be used.
        let prepared = prepared.map_err(|error| {
            if observer.requested().is_some() {
                Prepare::Stopped
            } else {
                failed_with("dependencies_unavailable")(error)
            }
        })?;
        let sandbox = crate::cargo_domain::CargoSandbox {
            workspace: workspace.to_path_buf(),
            target_dir: cargo.target,
            tmp_dir: cargo.tmp,
            cargo_home: cargo.cargo_home,
            toolchain,
            read_only: vec![prepared.vendor],
        };
        let command = crate::cargo_domain::cargo_command(
            &sandbox,
            &["test", "--offline", "--locked"],
            crate::cargo_domain::Artifacts::AsConfigured,
            &crate::cargo_domain::Resources::generic(),
            &run_dir.join("execute.sb"),
            &run_dir.join("execute.supervisor.json"),
            deadline,
        )
        .map_err(failed_with("sandbox_unavailable"))?;
        Ok((command, crate::cargo_domain::CARGO_DOMAIN))
    }

    /// The run's outputs and receipt as artifacts, and its typed result. An
    /// output that cannot be saved is left out; the end is still recorded.
    fn record(
        &self,
        task_id: &str,
        run_id: &str,
        revision: u64,
        ended: &Ended,
    ) -> (Vec<ArtifactRefV1>, OperationResultV1) {
        let keep = |bytes: &[u8]| bytes[..bytes.len().min(MAX_OUTPUT_ARTIFACT)].to_vec();
        let stdout =
            crate::runner::save(self.dir, &format!("{run_id}.stdout"), &keep(&ended.stdout));
        let stderr =
            crate::runner::save(self.dir, &format!("{run_id}.stderr"), &keep(&ended.stderr));
        let result = OperationResultV1::Executed {
            workspace_revision: revision,
            run_outcome: ended.run_outcome.clone(),
            exit_code: ended.exit_code,
            wall_time_ms: ended.wall_time_ms,
            stop: ended.stop.clone(),
            cause: ended.cause.clone(),
        };
        let mut refs: Vec<ArtifactRefV1> = [&stdout, &stderr]
            .into_iter()
            .filter_map(|saved| saved.as_ref().ok().cloned())
            .collect();
        let receipt = json!({
            "schema": RECEIPT_SCHEMA, "task_id": task_id, "operation_id": self.operation_id,
            "run_id": run_id, "workspace_revision": revision,
            "outcome": ended.outcome, "effect": ended.effect, "child_reaped": ended.child_reaped,
            "result": result, "outputs": refs, "command": ended.command,
            "location": LOCATION, "scope": SCOPE,
            "acceptance_eligible": false, "release_proof": false,
        });
        if let Ok(bytes) = serde_json::to_vec(&receipt)
            && let Ok(item) = crate::runner::save(self.dir, &format!("{run_id}.json"), &bytes)
        {
            refs.push(item);
        }
        (refs, result)
    }
}

fn task_state(task: &TaskSnapshotV1) -> Result<&ExternalResidentStateV1, Prepare> {
    task.external
        .as_ref()
        .ok_or(Prepare::Failed("candidate_unreadable"))
}

/// Why a run's preparation stopped short of its command.
enum Prepare {
    /// A stop was requested meanwhile.
    Stopped,
    /// A fixed code.
    Failed(&'static str),
    /// A step's fixed code, and the fixed code of the error under it.
    FailedWith(&'static str, String),
}

/// The fixed code of an error for a run's record: a rejection's own code,
/// else its kind's (`task_store_io`, ...); never its text, which can name a
/// private path.
fn cause_of(error: &TaskError) -> String {
    match error {
        TaskError::Rejected(reason) => code(reason.split(':').next().unwrap_or_default()),
        other => code(other.code()),
    }
}

/// `step` failed with an error: the step and the error's fixed code.
fn failed_with(step: &'static str) -> impl FnOnce(TaskError) -> Prepare {
    move |error| Prepare::FailedWith(step, cause_of(&error))
}

/// A private directory, created here (never one that exists).
fn private_dir(path: &Path) -> Result<(), TaskError> {
    std::fs::create_dir(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

fn reclaim_run_dir(dir: &Path, run_id: &str) -> ReclaimV1 {
    match std::fs::remove_dir_all(dir.join(CANDIDATE_AREA).join(run_id)) {
        Ok(()) => ReclaimV1::Done,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ReclaimV1::Done,
        Err(_) => ReclaimV1::Failed,
    }
}

/// The base commit's tree written into `workspace` (created here) through a
/// private bare repository that reads the source's objects (the listing
/// admits regular files only: no link, submodule or unsafe name), the way
/// the agent path materializes its copies.
fn materialize_base(
    task: &TaskSnapshotV1,
    run_dir: &Path,
    workspace: &Path,
    deadline: Instant,
    observer: &StopObserver<'_>,
) -> Result<crate::runner::AdmittedLeaves, Prepare> {
    let failed = |_| Prepare::Failed("materialize_failed");
    let git = |cwd: &Path, args: &[&str], env: &[(&str, &str)], cap: u64| {
        let mut command = crate::domain::git_command(cwd, args);
        for (key, value) in env {
            command.env(key, value);
        }
        let receipt =
            crate::domain::execute(command, deadline, cap, || observer.check(), GIT_DOMAIN)
                .map_err(|_| Prepare::Failed("materialize_failed"))?;
        match receipt.outcome.as_str() {
            "cancelled" => Err(Prepare::Stopped),
            "exited" if receipt.exit_code == Some(0) => Ok(receipt.stdout),
            _ => Err(Prepare::Failed("materialize_failed")),
        }
    };
    let text = |path: &Path| {
        path.to_str()
            .filter(|text| !text.contains(['\n', '\r']))
            .map(str::to_string)
            .ok_or(Prepare::Failed("materialize_path_non_utf8"))
    };
    let source = Path::new(&task.request.source.repository);
    let objects = git(
        source,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "objects",
        ],
        &[],
        1 << 16,
    )?;
    let objects = std::str::from_utf8(&objects)
        .ok()
        .and_then(|text| text.strip_suffix('\n'))
        .filter(|path| path.starts_with('/') && !path.contains(['\n', '\r']))
        .and_then(|path| std::fs::canonicalize(path).ok())
        .filter(|path| path.is_dir())
        .ok_or(Prepare::Failed("source_objects_unresolved"))?;
    let format = match git(source, &["rev-parse", "--show-object-format"], &[], 64)?.as_slice() {
        b"sha1\n" => "sha1",
        b"sha256\n" => "sha256",
        _ => return Err(Prepare::Failed("source_object_format_unsupported")),
    };
    let archive = run_dir.join("archive.git");
    let archive_text = text(&archive)?;
    git(
        run_dir,
        &[
            "init",
            "--bare",
            "--quiet",
            &format!("--object-format={format}"),
            &archive_text,
        ],
        &[],
        1 << 16,
    )?;
    std::fs::create_dir_all(archive.join("objects/info")).map_err(failed)?;
    crate::domain::write_new(
        &archive.join("objects/info/alternates"),
        format!("{}\n", text(&objects)?).as_bytes(),
    )
    .map_err(|_| Prepare::Failed("materialize_failed"))?;
    crate::runner::write_raw_attributes(&archive)
        .map_err(|_| Prepare::Failed("materialize_failed"))?;
    let tree = format!("{}^{{tree}}", task.request.source.commit);
    let listing = git(
        run_dir,
        &[
            "--git-dir",
            &archive_text,
            "ls-tree",
            "-r",
            "-z",
            "--format=%(objectmode) %(objectsize) %(path)",
            "--full-tree",
            &tree,
        ],
        &[],
        64 << 20,
    )?;
    let leaves = crate::runner::admit_source_listing(&listing)
        .map_err(|_| Prepare::Failed("base_tree_unsupported"))?;
    private_dir(workspace).map_err(|_| Prepare::Failed("materialize_failed"))?;
    let index = text(&run_dir.join("materialize.index"))?;
    git(
        run_dir,
        &[
            "--git-dir",
            &archive_text,
            "--work-tree",
            &text(workspace)?,
            "read-tree",
            "--reset",
            "-u",
            &tree,
        ],
        &[("GIT_INDEX_FILE", &index)],
        1 << 20,
    )?;
    Ok(leaves)
}

/// A toolchain pin file of the base commit, read from the materialized base
/// before the candidate's changes are applied: the candidate never picks the
/// toolchain.
fn pin_file(
    workspace: &Path,
    leaves: &crate::runner::AdmittedLeaves,
    name: &str,
) -> Option<Vec<u8>> {
    leaves
        .names
        .contains(name)
        .then(|| regular(&workspace.join(name), 64 * 1024).ok())
        .flatten()
}

/// The manifest's changes written over the materialized base: each put as a
/// new regular file of its mode (any file there before is removed first,
/// never followed), each delete removed. Directories on the way are created
/// only where nothing is; a link or a file on the way, or two names that
/// differ only in case, stop the run.
fn apply_manifest(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    workspace: &Path,
    leaves: &crate::runner::AdmittedLeaves,
) -> Result<(), Prepare> {
    let mut names: std::collections::BTreeSet<&str> =
        leaves.names.iter().map(String::as_str).collect();
    for file in &manifest.files {
        match file.change {
            FileChangeV1::Put => names.insert(&file.path),
            FileChangeV1::Delete => names.remove(file.path.as_str()),
        };
    }
    let mut aliases = crate::patch::CaseAliasGuard::default();
    if !names.iter().all(|name| aliases.admit(name)) {
        return Err(Prepare::Failed("candidate_case_alias"));
    }
    write_manifest_files(store, task, manifest, workspace)
}

/// The manifest's files written over a materialized base (see
/// [`apply_manifest`]; the verification checks names against the base itself).
fn write_manifest_files(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    workspace: &Path,
) -> Result<(), Prepare> {
    let conflict = Prepare::Failed("candidate_path_conflict");
    for file in &manifest.files {
        let target = workspace.join(&file.path);
        match file.change {
            FileChangeV1::Delete => match std::fs::symlink_metadata(&target) {
                Ok(meta) if meta.is_file() => {
                    std::fs::remove_file(&target).map_err(|_| conflict_of())?
                }
                Ok(_) => return Err(conflict),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return Err(conflict),
            },
            FileChangeV1::Put => {
                let blob = file
                    .blob_ref()
                    .ok_or(Prepare::Failed("candidate_unreadable"))?;
                let bytes = crate::runner::read_artifact_for_snapshot(store, task, &blob.name)
                    .map_err(|_| Prepare::Failed("candidate_unreadable"))?;
                let mut directory = workspace.to_path_buf();
                let components: Vec<&str> = file.path.split('/').collect();
                for component in &components[..components.len() - 1] {
                    directory.push(component);
                    match std::fs::symlink_metadata(&directory) {
                        Ok(meta) if meta.is_dir() => {}
                        Ok(_) => return Err(conflict),
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                            std::fs::create_dir(&directory).map_err(|_| conflict_of())?;
                        }
                        Err(_) => return Err(conflict),
                    }
                }
                match std::fs::symlink_metadata(&target) {
                    Ok(meta) if meta.is_file() => {
                        std::fs::remove_file(&target).map_err(|_| conflict_of())?
                    }
                    Ok(_) => return Err(conflict),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(_) => return Err(conflict),
                }
                let mode = match file.mode {
                    Some(FileModeV1::Executable) => 0o755,
                    _ => 0o644,
                };
                let mut out = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(mode)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                    .open(&target)
                    .map_err(|_| conflict_of())?;
                std::io::Write::write_all(&mut out, &bytes).map_err(|_| conflict_of())?;
                std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))
                    .map_err(|_| conflict_of())?;
            }
        }
    }
    Ok(())
}

fn conflict_of() -> Prepare {
    Prepare::Failed("candidate_path_conflict")
}

/// A stop requested while the run was being prepared: nothing was started
/// beyond git's own children, each waited for.
fn stopped_before_run(
    task: &TaskSnapshotV1,
    observer: &StopObserver<'_>,
    started_at: Instant,
) -> Ended {
    let (requested_by, at) = observer
        .cause()
        .unwrap_or(("stop_requested", Instant::now()));
    Ended {
        outcome: stop_outcome(task, requested_by),
        effect: OperationEffectV1::None,
        run_outcome: "stopped_before_run".into(),
        exit_code: None,
        child_reaped: true,
        wall_time_ms: started_at.elapsed().as_millis() as u64,
        stop: Some(confirmed_stop(requested_by, at)),
        stdout: Vec::new(),
        stderr: Vec::new(),
        command: Value::Null,
        cause: None,
    }
}

/// `expired` for a stop by a deadline or an expiry (the Task's, the
/// subject's grant's), `cancelled` for any other.
fn stop_outcome(task: &TaskSnapshotV1, requested_by: &str) -> OperationOutcomeV1 {
    let expired = matches!(requested_by, "task_expired" | "grant_expired" | "deadline")
        || task.external.as_ref().is_some_and(|state| state.expired);
    if expired {
        OperationOutcomeV1::Expired
    } else {
        OperationOutcomeV1::Cancelled
    }
}

/// The confirmation of a stop whose tree is known gone now: `stopped` within
/// the bound, `stop_unconfirmed` past it.
fn confirmed_stop(requested_by: &str, requested_at: Instant) -> StopV1 {
    let stop_ms = requested_at.elapsed().as_millis() as u64;
    StopV1 {
        requested_by: requested_by.into(),
        confirmation: if stop_ms <= STOP_CONFIRM_BOUND_MS {
            StopConfirmationV1::Stopped
        } else {
            StopConfirmationV1::StopUnconfirmed
        },
        stop_ms: Some(stop_ms),
    }
}

/// How a run ended, from the receipt of its supervised command.
fn ended_from(
    task: &TaskSnapshotV1,
    receipt: crate::domain::CommandReceipt,
    observer: &StopObserver<'_>,
    (deadline, ends_with): (Instant, Option<&'static str>),
    started_at: Instant,
) -> Ended {
    let command = serde_json::to_value(&receipt).unwrap_or(Value::Null);
    let wall_time_ms = started_at.elapsed().as_millis() as u64;
    let requested = observer.cause();
    let mut ended = Ended {
        outcome: OperationOutcomeV1::Failed,
        effect: OperationEffectV1::None,
        run_outcome: code(&receipt.outcome),
        exit_code: receipt.exit_code,
        child_reaped: receipt.child_reaped,
        wall_time_ms,
        stop: None,
        stdout: receipt.stdout,
        stderr: receipt.stderr,
        command,
        cause: None,
    };
    if !receipt.child_reaped {
        // The tree's end is not confirmed: never a stop, never a result.
        ended.outcome = OperationOutcomeV1::Unknown;
        ended.effect = OperationEffectV1::Unknown;
        ended.exit_code = None;
        ended.stop = requested.map(|(by, _)| StopV1 {
            requested_by: by.into(),
            confirmation: StopConfirmationV1::StopUnconfirmed,
            stop_ms: None,
        });
        return ended;
    }
    if let Some((requested_by, at)) = requested {
        ended.outcome = stop_outcome(task, requested_by);
        ended.stop = Some(confirmed_stop(requested_by, at));
    } else if receipt.outcome == "timed_out" {
        let requested_by = ends_with.unwrap_or("deadline");
        ended.outcome = OperationOutcomeV1::Expired;
        let stop_ms = deadline.elapsed().as_millis() as u64;
        ended.stop = Some(StopV1 {
            requested_by: requested_by.into(),
            confirmation: if stop_ms <= STOP_CONFIRM_BOUND_MS {
                StopConfirmationV1::Stopped
            } else {
                StopConfirmationV1::StopUnconfirmed
            },
            stop_ms: Some(stop_ms),
        });
    } else if receipt.outcome == "exited" {
        // The run ran to its end: a failing test is a result, not an error.
        ended.outcome = OperationOutcomeV1::Succeeded;
    }
    ended
}

/// What stops a run, read from the Task's record between supervisor polls
/// (the record is replayed only when its files changed): the server's
/// shutdown, the Task's expiry or cancellation, a cancel of this operation,
/// the end of its subject's participation or grant, a change of the writer.
/// The first request seen is kept, with when it was seen.
pub(crate) struct StopObserver<'a> {
    store: &'a FileTaskStore,
    task_id: &'a str,
    operation_id: &'a str,
    subject_id: &'a str,
    connection_id: &'a str,
    writer_epoch: Option<u64>,
    shutdown: &'a AtomicBool,
    seen: Cell<Option<(crate::store::TaskFileStamp, Seen)>>,
    requested: Cell<Option<(&'static str, Instant)>>,
}

/// What one read of the record says for a run: a stop the record asks for,
/// and when the subject's grant and the Task expire. The clock is compared
/// with those on every poll; the record is read again only when it changed.
#[derive(Clone, Copy)]
struct Seen {
    reason: Option<&'static str>,
    grant_until: u64,
    task_until: u64,
}

impl<'a> StopObserver<'a> {
    fn new(
        store: &'a FileTaskStore,
        task_id: &'a str,
        operation_id: &'a str,
        accepted: &'a ResidentOperationAcceptedV1,
        shutdown: &'a AtomicBool,
    ) -> Self {
        Self {
            store,
            task_id,
            operation_id,
            subject_id: &accepted.subject_id,
            connection_id: &accepted.connection_id,
            writer_epoch: accepted.writer_epoch,
            shutdown,
            seen: Cell::new(None),
            requested: Cell::new(None),
        }
    }

    /// Whether the run must stop now.
    fn check(&self) -> bool {
        if self.requested.get().is_some() {
            return true;
        }
        match self.reason() {
            Some(reason) => {
                self.requested.set(Some((reason, Instant::now())));
                true
            }
            None => false,
        }
    }

    fn requested(&self) -> Option<(&'static str, Instant)> {
        self.requested.get()
    }

    fn reason(&self) -> Option<&'static str> {
        if self.shutdown.load(Ordering::SeqCst) {
            return Some("server_shutdown");
        }
        let stamp = self.store.task_stamp(self.task_id).ok();
        let cached = self.seen.get();
        let seen = match (stamp, cached) {
            (Some(stamp), Some((at, seen))) if stamp == at => seen,
            _ => match self.store.load(self.task_id) {
                Ok(task) => {
                    let seen = self.seen_in(&task);
                    if let Some(stamp) = stamp {
                        self.seen.set(Some((stamp, seen)));
                    }
                    seen
                }
                // Contention: the last read still says when things expire.
                Err(TaskError::Busy) => match cached {
                    Some((_, seen)) => seen,
                    None => return None,
                },
                Err(_) => return Some("task_record_unreadable"),
            },
        };
        if seen.reason.is_some() {
            return seen.reason;
        }
        // What the clock decides is decided on every poll.
        let now = now_unix_ms();
        if now >= seen.task_until {
            Some("task_expired")
        } else if now >= seen.grant_until {
            Some("grant_expired")
        } else {
            None
        }
    }

    fn seen_in(&self, task: &TaskSnapshotV1) -> Seen {
        let task_until = match &task.request.work {
            TaskWorkV1::ExternalResident {
                expires_at_unix_ms, ..
            } => *expires_at_unix_ms,
            _ => 0,
        };
        let grant_until = task
            .external
            .as_ref()
            .and_then(|state| {
                state.residents.iter().find(|resident| {
                    resident.subject_id == self.subject_id
                        && resident.connection_id == self.connection_id
                        && resident.state == ResidentStateV1::Active
                })
            })
            .map_or(0, |resident| resident.expires_at_unix_ms);
        Seen {
            reason: self.reason_in(task),
            grant_until,
            task_until,
        }
    }

    /// The stop the record itself asks for (the clock aside).
    fn reason_in(&self, task: &TaskSnapshotV1) -> Option<&'static str> {
        let Some(state) = task.external.as_ref() else {
            return Some("task_record_unreadable");
        };
        if state.expired {
            return Some("task_expired");
        }
        if task.cancel_requested || task.state.is_terminal() {
            return Some("task_cancelled");
        }
        if cancel_requested_for(task, state, self.operation_id) {
            return Some("cancel_requested");
        }
        let resident = state
            .residents
            .iter()
            .find(|resident| resident.subject_id == self.subject_id);
        match resident.map(|resident| (resident.state, resident)) {
            Some((ResidentStateV1::Active, resident))
                if resident.connection_id == self.connection_id => {}
            Some((ResidentStateV1::Left, _)) => return Some(LEAVE_REASON),
            Some((ResidentStateV1::Revoked, _)) => return Some("grant_revoked"),
            _ => return Some("grant_expired"),
        }
        // From its handoff's `closing` on, the old writer's runs stop
        // (contract 11).
        if handing_off(state, self.subject_id) {
            return Some("handoff_closing");
        }
        let writer = state.writer.as_deref() == Some(self.subject_id)
            && Some(state.writer_epoch) == self.writer_epoch;
        if !writer {
            // A leave, and a grant's expiry, release the writer role before
            // they end the grant.
            return Some(if has_open_leave(state, self.subject_id) {
                LEAVE_REASON
            } else if resident.is_some_and(|resident| now_unix_ms() >= resident.expires_at_unix_ms)
            {
                "grant_expired"
            } else {
                "writer_changed"
            });
        }
        None
    }

    /// The stop's request as the record shows it once the run has ended: a
    /// change seen half recorded (the writer released before the grant
    /// ended) is named by its whole. The first request seen otherwise.
    fn cause(&self) -> Option<(&'static str, Instant)> {
        let (first, at) = self.requested.get()?;
        let latest = match self.store.load(self.task_id) {
            Ok(task) if !self.shutdown.load(Ordering::SeqCst) => self.reason_in(&task),
            _ => None,
        };
        Some((latest.unwrap_or(first), at))
    }
}

/// Whether a cancel of `operation_id` was accepted.
pub(super) fn cancel_requested_for(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    operation_id: &str,
) -> bool {
    state
        .operations
        .iter()
        .filter(|entry| entry.operation == OperationKindV1::Cancel)
        .any(|entry| {
            matches!(accepted_input(task, entry),
                Ok(OperationInputV1::Cancel(cancel)) if cancel.operation_id == operation_id)
        })
}

// ---- Restart recovery.

/// A run recorded as started without an end, after a restart: its receipt
/// decides. A receipt saved whole, for this run, with its tree confirmed
/// gone and its outputs present, is its end; anything else is unknown and
/// blocks the candidate (A10, A15). No run is started again.
pub(crate) fn recover_started(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    entry: &OperationEntryV1,
) -> Result<TaskEventV1, TaskError> {
    let dir = store.task_dir(&task.task_id)?;
    let run_id = run_id(&entry.operation_id);
    let unknown = finished(
        entry,
        OperationOutcomeV1::Unknown,
        OperationEffectV1::Unknown,
        ReclaimV1::Pending,
        closed("started_without_finish"),
    );
    let Ok(bytes) = regular(&dir.join(format!("{run_id}.json")), MAX_RECEIPT_BYTES) else {
        return Ok(unknown);
    };
    let Ok(receipt) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(unknown);
    };
    let field = |key: &str| receipt.get(key).cloned().unwrap_or(Value::Null);
    let parsed = (|| {
        let outcome: OperationOutcomeV1 = serde_json::from_value(field("outcome")).ok()?;
        let effect: OperationEffectV1 = serde_json::from_value(field("effect")).ok()?;
        let result: OperationResultV1 = serde_json::from_value(field("result")).ok()?;
        let outputs: Vec<ArtifactRefV1> = serde_json::from_value(field("outputs")).ok()?;
        Some((outcome, effect, result, outputs))
    })();
    let whole = receipt["schema"] == RECEIPT_SCHEMA
        && receipt["task_id"] == task.task_id.as_str()
        && receipt["operation_id"] == entry.operation_id.as_str()
        && receipt["run_id"] == run_id.as_str()
        && receipt["child_reaped"] == true;
    let Some((outcome, effect, result, mut outputs)) = parsed.filter(|_| whole) else {
        return Ok(unknown);
    };
    let present = outputs.iter().all(|item| {
        regular(&dir.join(&item.name), 16 * 1024 * 1024)
            .is_ok_and(|found| found.len() as u64 == item.bytes && sha256(&found) == item.sha256)
    });
    if !present || outcome == OperationOutcomeV1::Unknown {
        return Ok(unknown);
    }
    outputs.push(ArtifactRefV1 {
        name: format!("{run_id}.json"),
        sha256: sha256(&bytes),
        bytes: bytes.len() as u64,
    });
    Ok(TaskEventV1::ResidentOperationFinished(
        ResidentOperationFinishedV1 {
            operation_id: entry.operation_id.clone(),
            outcome,
            effect,
            reclaim: reclaim_run_dir(&dir, &run_id),
            result,
            result_refs: outputs,
        },
    ))
}

// ---- Validate (#452).

/// What stops a verification: the server's shutdown, the Task's end or
/// expiry, and what the record asks of this run (a cancel of its operation,
/// the owner's stop of a boot check). A change of the writer, a leave or a
/// handoff does not: the verification is the Task's (contract 11). The record
/// is read again only when it changed.
struct VerifyStop<'a> {
    store: &'a FileTaskStore,
    task_id: &'a str,
    asked: &'a dyn Fn(&TaskSnapshotV1, &ExternalResidentStateV1) -> bool,
    expires_at_unix_ms: u64,
    shutdown: &'a AtomicBool,
    seen: Cell<Option<(crate::store::TaskFileStamp, bool)>>,
    requested: Cell<bool>,
}

impl VerifyStop<'_> {
    fn stopped(&self) -> bool {
        let stop = self.shutdown.load(Ordering::SeqCst)
            || now_unix_ms() >= self.expires_at_unix_ms
            || self.record_asks();
        if stop {
            self.requested.set(true);
        }
        stop
    }

    fn record_asks(&self) -> bool {
        let stamp = self.store.task_stamp(self.task_id).ok();
        if let (Some(stamp), Some((at, answer))) = (stamp, self.seen.get())
            && stamp == at
        {
            return answer;
        }
        let answer = match self.store.load(self.task_id) {
            Ok(task) => match task.external.as_ref() {
                Some(state) => {
                    task.state.is_terminal()
                        || task.cancel_requested
                        || state.expired
                        || (self.asked)(&task, state)
                }
                None => true,
            },
            Err(TaskError::Busy) => return false,
            Err(_) => true,
        };
        if let Some(stamp) = stamp {
            self.seen.set(Some((stamp, answer)));
        }
        answer
    }
}

/// The fix and verification IDs of a validate, from its operation ID.
pub(crate) fn fix_ids(operation_id: &str) -> (String, String) {
    let hex = operation_id.get(4..36).unwrap_or_default();
    (format!("fix-{hex}"), format!("ver-{hex}"))
}

/// The fixed candidate written over the base copy a verification made.
fn apply_fixed(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    manifest: &CandidateManifestV1,
    workspace: &Path,
) -> Result<(), TaskError> {
    write_manifest_files(store, task, manifest, workspace).map_err(|prepared| match prepared {
        Prepare::Stopped => rejected("resident_run_stop_requested"),
        Prepare::Failed(reason) => rejected(reason),
        Prepare::FailedWith(_, cause) => rejected(cause),
    })
}

/// The verifier of a profile (A25): outside the candidate.
fn verifier_of(task: &TaskSnapshotV1, profile: VerificationProfileV1) -> String {
    match profile {
        VerificationProfileV1::RustCargoTest => RUST_CARGO_TEST_VERIFIER.into(),
        VerificationProfileV1::KagiroiDevelopmentCycle => {
            format!("base_xtask.{}", task.request.source.commit)
        }
    }
}

/// The verifier of the owner's run: the lane's own xtask, which the cycle
/// builds from the base commit with the change applied, as it does for a
/// person's change. Never the base's, unlike the isolated verification's.
fn lane_verifier_of(task: &TaskSnapshotV1, fixed: &FixedCandidateV1) -> String {
    format!(
        "lane_xtask.{}+{}",
        task.request.source.commit,
        fixed.diff_sha256.get(..16).unwrap_or_default()
    )
}

/// A `validate`'s run (#452): its candidate fixed and verified once by the
/// agent path's verification (`runner::verify_resident_candidate`) in a
/// private run directory. Nothing is recorded until its proposal diff exists:
/// then its start and its fix (`resident_candidate_fixed`), the revision it
/// was accepted at; a write or a change of authority before then closes it
/// unstarted. Its time is reserved at the start and settled at the end like
/// an execute's. A verification that does not pass is a result: the Task
/// stays Ready (A31).
fn validate(
    store: &FileTaskStore,
    dir: &Path,
    task: TaskSnapshotV1,
    operation_id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    let state = task
        .external
        .clone()
        .ok_or_else(|| corrupt("state_missing"))?;
    let entry = state
        .operation(operation_id)
        .cloned()
        .ok_or_else(|| corrupt("operation_missing"))?;
    let accepted = accepted_event(&task, &entry)
        .cloned()
        .ok_or_else(|| corrupt("acceptance_missing"))?;
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms,
        profile,
        ..
    } = &task.request.work
    else {
        return Ok(DispatchOutcome::Finished(task));
    };
    let now = now_unix_ms();
    // Run again after a generation end (contract 10): the same fix, within
    // what its start reserved and the earlier run did not use; nothing is
    // started or fixed again.
    let again = (entry.state == OperationStateV1::Started)
        .then(|| again_after_generation_end(store, &task, &state, &entry))
        .transpose()?
        .flatten();
    if entry.state == OperationStateV1::Started && again.is_none() {
        return Ok(DispatchOutcome::Finished(task));
    }
    if again.is_none()
        && let Some(reason) = start_hold(&task, &state, &entry, &accepted)
            .or_else(|| clock_hold(&task, &state, &entry, &accepted, now))
    {
        return close_unstarted(store, &task.task_id, operation_id, reason)
            .map(DispatchOutcome::Finished);
    }
    let allowance = match &again {
        Some(again) => again.left_ms.min(expires_at_unix_ms.saturating_sub(now)),
        None => validate_allowance(&task, &state, &accepted, now),
    };
    // Its first start waits, like an execute's, for a generation it fits in.
    if again.is_none() && generation_hold(config, allowance, now) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::GenerationLifetime));
    }
    if stop.load(Ordering::SeqCst) {
        return Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown));
    }
    let (_, lease) = reserve_storage(store, dir, &task, config, allowance.saturating_add(60_000));
    let Some(lease) = lease else {
        return Ok(DispatchOutcome::NotStarted(NotStarted::StorageNotAdmitted(
            task,
        )));
    };
    let outcome = verify(
        store,
        dir,
        &task,
        (&entry, &accepted),
        (*profile, *expires_at_unix_ms, allowance),
        config,
        stop,
        &lease,
        again.as_ref(),
    );
    if let Ok(current) = store.load(&task.task_id) {
        let _ = crate::reservation::finish(store, &lease, &current);
    }
    outcome
}

#[allow(clippy::too_many_arguments)]
fn verify(
    store: &FileTaskStore,
    dir: &Path,
    task: &TaskSnapshotV1,
    (entry, accepted): (&OperationEntryV1, &ResidentOperationAcceptedV1),
    (profile, expires_at_unix_ms, allowance): (VerificationProfileV1, u64, u64),
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
    lease: &crate::reservation::Lease,
    again: Option<&Again>,
) -> Result<DispatchOutcome, TaskError> {
    let task_id = task.task_id.as_str();
    let operation_id = entry.operation_id.as_str();
    let state = task
        .external
        .as_ref()
        .ok_or_else(|| corrupt("state_missing"))?;
    let run_id = run_id(operation_id);
    let area = dir.join(CANDIDATE_AREA);
    let run_dir = area.join(&run_id);
    // What a stop before anything was recorded left is this operation's own:
    // no record names it.
    let _ = std::fs::remove_dir_all(&run_dir);
    let area_is_dir = std::fs::symlink_metadata(&area).is_ok_and(|meta| meta.is_dir());
    if !area_is_dir || private_dir(&run_dir).is_err() {
        return close_unstarted(store, task_id, operation_id, "run_directory_unavailable")
            .map(DispatchOutcome::Finished);
    }
    let manifest = match again {
        // The fixed candidate, whatever the candidate is now.
        Some(again) => candidate::load_fixed_manifest(
            store,
            task,
            again.fixed.workspace_revision,
            &again.fixed.manifest_sha256,
        ),
        None => candidate::load_manifest(store, task, state),
    };
    let manifest = match manifest {
        Ok(manifest) => manifest,
        Err(_) if again.is_none() => {
            let _ = std::fs::remove_dir_all(&run_dir);
            return close_unstarted(store, task_id, operation_id, "candidate_unreadable")
                .map(DispatchOutcome::Finished);
        }
        Err(error) => return Err(error),
    };
    let manifest_sha256 = match again {
        Some(again) => again.fixed.manifest_sha256.clone(),
        None => state.candidate_head.clone().unwrap_or_default(),
    };
    let (fix_id, verification_id) = fix_ids(operation_id);
    let verifier = verifier_of(task, profile);
    let started_at = Instant::now();
    let deadline = started_at + Duration::from_millis(allowance);
    let cancelled = |task: &TaskSnapshotV1, state: &ExternalResidentStateV1| {
        cancel_requested_for(task, state, operation_id)
    };
    let watch = VerifyStop {
        store,
        task_id,
        asked: &cancelled,
        expires_at_unix_ms,
        shutdown: stop,
        seen: Cell::new(None),
        requested: Cell::new(false),
    };
    let apply = |workspace: &Path| apply_fixed(store, task, &manifest, workspace);
    let hold: std::cell::RefCell<Option<&'static str>> = std::cell::RefCell::new(None);
    let fixed = TaskEventV1::ResidentCandidateFixed(ResidentCandidateFixedV1 {
        fix_id: fix_id.clone(),
        workspace_revision: accepted.workspace_revision.unwrap_or_default(),
        manifest_sha256: manifest_sha256.clone(),
        diff_sha256: String::new(),
        profile,
        verifier: verifier.clone(),
        verification_id: verification_id.clone(),
    });
    let on_change: Box<dyn FnOnce(&str) -> Result<(), TaskError> + '_> =
        Box::new(|diff_sha256: &str| -> Result<(), TaskError> {
            // Run again: the same candidate makes the same diff, nothing new
            // is recorded.
            if let Some(again) = again {
                return if again.fixed.diff_sha256 == diff_sha256 {
                    Ok(())
                } else {
                    Err(rejected("fixed_candidate_diff_changed"))
                };
            }
            let mut fixed = fixed;
            if let TaskEventV1::ResidentCandidateFixed(event) = &mut fixed {
                event.diff_sha256 = diff_sha256.into();
            }
            start_and_fix(store, task_id, operation_id, &run_id, allowance, fixed).inspect_err(
                |error| {
                    if let TaskError::Rejected(reason) = error
                        && let Some(code) = reason.strip_prefix("validate_hold:")
                    {
                        *hold.borrow_mut() =
                            HOLD_CODES.iter().copied().find(|known| *known == code);
                    }
                },
            )
        });
    // The canonical profile's run has a lane of its own, retired in its home
    // in the Task's directory (#452).
    let lane_run = (profile == VerificationProfileV1::KagiroiDevelopmentCycle).then(|| {
        crate::runner::LaneRun {
            operation_id: operation_id.into(),
            verification_id: verification_id.clone(),
            run: again.map_or(1, |again| again.attempt),
            task_dir: dir.to_path_buf(),
            request: task.request.clone(),
            stop: stop.clone(),
            outside_isolation: false,
        }
    });
    let (result, journal, lane) = match &config.resident_execute_stand_in {
        // A host's stand-in (#446): fixed like a real run, then the stand-in
        // child decides the verdict under the same supervisor and stop.
        Some(stand_in) => {
            let diff = again.map_or(manifest_sha256.clone(), |again| {
                again.fixed.diff_sha256.clone()
            });
            match on_change(&diff) {
                Ok(()) => (
                    stand_in_verdict(&run_dir, &stand_in.script, deadline, &watch),
                    Vec::new(),
                    None,
                ),
                Err(error) => (Err(error), Vec::new(), None),
            }
        }
        None => {
            let ended = crate::runner::verify_resident_candidate(
                store,
                task,
                run_dir.clone(),
                deadline,
                config,
                lease.clone(),
                &apply,
                &|| watch.stopped(),
                on_change,
                lane_run,
            );
            (ended.result, ended.journal, ended.lane)
        }
    };
    let wall_time_ms = (started_at.elapsed().as_millis() as u64)
        .min(allowance)
        .saturating_add(again.map_or(0, |again| again.earlier_ms));
    let current = load_until_read(store, task_id)?;
    let current_state = current
        .external
        .as_ref()
        .ok_or_else(|| corrupt("state_missing"))?;
    let started = current_state
        .operation(operation_id)
        .is_some_and(|entry| entry.state == OperationStateV1::Started);
    if !started {
        // Nothing was recorded: the conditions failed before the fix, or the
        // run stopped or failed before it.
        let _ = std::fs::remove_dir_all(&run_dir);
        let reason = match (*hold.borrow(), &result) {
            (Some(hold), _) => hold.to_string(),
            _ if watch.requested.get() => "stopped_before_start".into(),
            // What stopped the preparation, as its fixed code.
            (None, Err(error)) => fixed_code(error),
            (None, Ok(_)) => "verification_not_started".into(),
        };
        return close_unstarted(store, task_id, operation_id, &reason)
            .map(DispatchOutcome::Finished);
    }
    let is_fixed = current_state.fixed.iter().any(|fixed| {
        fixed.fix_id == fix_id
            && fixed.verification.is_none_or(|result| {
                again.is_some() && result.outcome == VerificationOutcomeV1::CancelledGenerationEnd
            })
    });
    // The server's end, not the record's: the generation ended while it ran.
    let generation_end = result.is_err()
        && stop.load(Ordering::SeqCst)
        && !watch.record_asks()
        && !matches!(&result, Err(TaskError::Rejected(reason)) if reason == "supervisor_cleanup_unknown");
    let (passed, outcome, facts, error) = match &result {
        Ok(end) => (end.passed, end.outcome, end.record.clone(), None),
        Err(error) => {
            let unknown = matches!(error, TaskError::Rejected(reason) if reason == "supervisor_cleanup_unknown");
            let outcome = if unknown {
                VerificationOutcomeV1::Unknown
            } else if generation_end {
                VerificationOutcomeV1::CancelledGenerationEnd
            } else if watch.requested.get() {
                VerificationOutcomeV1::Cancelled
            } else {
                VerificationOutcomeV1::Failed
            };
            (false, outcome, Value::Null, Some(fixed_code(error)))
        }
    };
    // The run's evidence, under names of its own: one Task keeps every
    // verification it ran.
    // Each run of a fix keeps its own evidence names.
    let stem = match again {
        Some(again) => format!(
            "vr-{}-a{}",
            operation_id.get(4..20).unwrap_or_default(),
            again.attempt
        ),
        None => format!("vr-{}", operation_id.get(4..20).unwrap_or_default()),
    };
    let evidence = publish_run(
        dir,
        &stem,
        &run_dir,
        profile == VerificationProfileV1::KagiroiDevelopmentCycle,
        &journal,
        facts,
        lane,
    );
    let mut refs = evidence.refs;
    let record = json!({
        "schema": VERIFICATION_SCHEMA, "task_id": task_id, "operation_id": operation_id,
        "fix_id": fix_id, "verification_id": verification_id, "verifier": verifier,
        "profile": profile, "workspace_revision": accepted.workspace_revision,
        "manifest_sha256": manifest_sha256, "passed": passed, "outcome": outcome,
        "wall_time_ms": wall_time_ms, "attempt": again.map_or(1, |again| again.attempt),
        "facts": evidence.facts, "error": error, "evidence": refs, "lane": evidence.lane,
        "evidence_unpublished": evidence.unpublished, "journal": journal,
        "location": LOCATION, "scope": SCOPE,
        "acceptance_eligible": false, "release_proof": false,
    });
    if let Ok(bytes) = serde_json::to_vec(&record)
        && let Ok(item) = crate::runner::save(dir, &format!("{stem}-verification.json"), &bytes)
    {
        refs.push(item);
    }
    // A generation end leaves the validate started, its fix not verified;
    // the next generation runs it again once (contract 10).
    if outcome == VerificationOutcomeV1::CancelledGenerationEnd && is_fixed {
        let _ = reclaim_run_dir(dir, &run_id);
        return append_until_recorded(
            store,
            task_id,
            TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
                verification_id: verification_id.clone(),
                fix_id: fix_id.clone(),
                passed: false,
                outcome,
                evidence_refs: refs,
            }),
        )
        .map(DispatchOutcome::Finished);
    }
    let unknown = outcome == VerificationOutcomeV1::Unknown;
    let reclaim = if unknown {
        ReclaimV1::Pending
    } else {
        reclaim_run_dir(dir, &run_id)
    };
    let entry = current_state
        .operation(operation_id)
        .cloned()
        .ok_or_else(|| corrupt("operation_missing"))?;
    if !is_fixed {
        // Started, but the fix was refused (the Task ended meanwhile): no
        // verification ran.
        return append_until_recorded(
            store,
            task_id,
            finished(
                &entry,
                OperationOutcomeV1::Cancelled,
                OperationEffectV1::None,
                reclaim,
                closed("candidate_not_fixed"),
            ),
        )
        .map(DispatchOutcome::Finished);
    }
    append_until_recorded(
        store,
        task_id,
        TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
            verification_id: verification_id.clone(),
            fix_id: fix_id.clone(),
            passed,
            outcome,
            evidence_refs: refs.clone(),
        }),
    )?;
    if unknown {
        return append_until_recorded(
            store,
            task_id,
            finished(
                &entry,
                OperationOutcomeV1::Unknown,
                OperationEffectV1::Unknown,
                ReclaimV1::Pending,
                closed("started_without_finish"),
            ),
        )
        .map(DispatchOutcome::Finished);
    }
    let (op_outcome, effect) = (OperationOutcomeV1::Succeeded, OperationEffectV1::None);
    append_until_recorded(
        store,
        task_id,
        TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
            operation_id: operation_id.into(),
            outcome: op_outcome,
            effect,
            reclaim,
            result: OperationResultV1::Validated {
                fix_id,
                verification_id,
                workspace_revision: accepted.workspace_revision.unwrap_or_default(),
                passed,
                outcome,
                wall_time_ms,
            },
            result_refs: refs,
        }),
    )
    .map(DispatchOutcome::Finished)
}

/// An error's fixed code for the record (a rejection's leading code, else
/// the error's class).
fn fixed_code(error: &TaskError) -> String {
    match error {
        TaskError::Rejected(reason) => reason
            .split(':')
            .next()
            .filter(|code| event_kind_name(code))
            .unwrap_or("verification_not_started")
            .to_string(),
        other => code(other.code()),
    }
}

/// A verification run's evidence in the Task's directory, with the facts and
/// the lane's record that name it there.
struct RunEvidence {
    refs: Vec<ArtifactRefV1>,
    unpublished: Vec<Value>,
    facts: Value,
    lane: Option<Value>,
}

/// Publishes a verification run's own files under its stem: its diffs and
/// outputs, then the canonical cycle's record, its timing report and its
/// gates' verdicts, the gate lane's record and the lane's frozen record
/// (#452): the run's directory is reclaimed afterwards, and what the facts
/// and the owner's review name must stay readable.
fn publish_run(
    dir: &Path,
    stem: &str,
    run_dir: &Path,
    canonical: bool,
    journal: &[Value],
    mut facts: Value,
    lane: Option<Value>,
) -> RunEvidence {
    let mut refs = Vec::new();
    for name in [
        "proposal.diff",
        "review.diff",
        "verify.stdout",
        "verify.stderr",
    ] {
        if let Ok(bytes) = regular(&run_dir.join(name), MAX_EVIDENCE_BYTES)
            && let Ok(item) = crate::runner::save(dir, &format!("{stem}-{name}"), &bytes)
        {
            refs.push(item);
        }
    }
    // Room is left for the verification record after them.
    let room = MAX_RESULT_REFS.saturating_sub(refs.len() + 1);
    let published = if canonical {
        publish_cycle_evidence(dir, stem, run_dir, journal, lane.as_ref(), room)
    } else {
        Published::default()
    };
    renamed(&mut facts, &published.renamed);
    let lane = lane.map(|mut lane| {
        renamed(&mut lane, &published.renamed);
        lane
    });
    refs.extend(published.refs);
    RunEvidence {
        refs,
        unpublished: published.unpublished,
        facts,
        lane,
    }
}

/// What a canonical verification published of its run (#452).
#[derive(Default)]
pub(super) struct Published {
    /// Its Task artifacts, in the order they were saved.
    pub(super) refs: Vec<ArtifactRefV1>,
    /// Each published file: its reference in the run, then its own.
    pub(super) renamed: Vec<(ArtifactRefV1, ArtifactRefV1)>,
    /// What could not be published, with why.
    pub(super) unpublished: Vec<Value>,
}

/// The steps whose files a verification's facts and the owner's review
/// name: the cycle's record (with its timing report and its gates'
/// verdicts) and the gate lane's record of what it bound.
const PUBLISHED_STEPS: [&str; 2] = ["cycle-record", "verify-dependencies"];

/// Publishes, under the verification's own names (`<stem>-<name>`, the
/// lane's frozen record as `<stem>-lane.json`), the files the cycle's steps
/// registered in the run's journal and the lane's frozen record, each read
/// back bounded and checked against the reference that registered it.
/// Within `room` (the references one result records, less what is already
/// there and the verification record to come); whatever cannot be
/// published is said, with why.
pub(super) fn publish_cycle_evidence(
    dir: &Path,
    stem: &str,
    run_dir: &Path,
    journal: &[Value],
    lane: Option<&Value>,
    room: usize,
) -> Published {
    let mut published = Published {
        refs: Vec::new(),
        renamed: Vec::new(),
        unpublished: Vec::new(),
    };
    let mut files: Vec<(ArtifactRefV1, PathBuf, String)> = Vec::new();
    for entry in journal {
        let Ok(TaskEventV1::ToolCompleted { step, receipt }) =
            serde_json::from_value::<TaskEventV1>(entry.clone())
        else {
            continue;
        };
        if !PUBLISHED_STEPS.contains(&step.as_str()) {
            continue;
        }
        let items: Vec<ArtifactRefV1> =
            serde_json::from_value(receipt["artifacts"].clone()).unwrap_or_default();
        for item in items {
            let name = format!("{stem}-{}", item.name);
            files.push((item.clone(), run_dir.join(&item.name), name));
        }
    }
    if let Some(lane) = lane
        && let (Some(home), Ok(record)) = (
            lane["home"].as_str(),
            serde_json::from_value::<ArtifactRefV1>(lane["record"].clone()),
        )
    {
        let path = Path::new(home).join(&record.name);
        files.push((record, path, format!("{stem}-lane.json")));
    }
    for (item, path, name) in files {
        if published.renamed.iter().any(|(from, _)| *from == item) {
            continue;
        }
        if published.refs.len() >= room {
            published
                .unpublished
                .push(json!({"name": item.name, "reason": "result_reference_limit"}));
            continue;
        }
        let saved = regular(&path, MAX_EVIDENCE_BYTES).and_then(|bytes| {
            if bytes.len() as u64 != item.bytes || crate::sha256(&bytes) != item.sha256 {
                return Err(rejected("evidence_changed_since_registered"));
            }
            crate::runner::save(dir, &name, &bytes)
        });
        match saved {
            Ok(saved) => {
                published.refs.push(saved.clone());
                published.renamed.push((item, saved));
            }
            Err(error) => published
                .unpublished
                .push(json!({"name": item.name, "reason": error.to_string()})),
        }
    }
    published
}

/// Every artifact reference in `value` that names a file of the run (the
/// first of a pair) names that file's publication (the second) instead.
pub(super) fn renamed(value: &mut Value, pairs: &[(ArtifactRefV1, ArtifactRefV1)]) {
    if let Ok(item) = serde_json::from_value::<ArtifactRefV1>(value.clone())
        && let Some((_, to)) = pairs.iter().find(|(from, _)| *from == item)
    {
        *value = json!(to);
        return;
    }
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| renamed(item, pairs)),
        Value::Object(fields) => fields.values_mut().for_each(|item| renamed(item, pairs)),
        _ => {}
    }
}

/// A validate run again after a generation end: its fix, how long its
/// earlier runs took, what its start reserved is left of, and which run this
/// is.
pub(crate) struct Again {
    fixed: FixedCandidateV1,
    earlier_ms: u64,
    left_ms: u64,
    attempt: u32,
}

/// Whether a started validate's fix was last stopped by a generation end.
pub(crate) fn stopped_by_generation_end(
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> bool {
    let (fix_id, _) = fix_ids(&entry.operation_id);
    state.fixed.iter().any(|fixed| {
        fixed.fix_id == fix_id
            && fixed.verification.is_some_and(|result| {
                result.outcome == VerificationOutcomeV1::CancelledGenerationEnd
            })
    })
}

/// A started validate a generation end stopped, as its record shows it:
/// None when it is not one.
fn again_after_generation_end(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Result<Option<Again>, TaskError> {
    if !stopped_by_generation_end(state, entry)
        || task.state != TaskState::Ready
        || task.cancel_requested
        || state.expired
    {
        return Ok(None);
    }
    let (fix_id, _) = fix_ids(&entry.operation_id);
    let fixed = state
        .fixed
        .iter()
        .find(|fixed| fixed.fix_id == fix_id)
        .cloned()
        .ok_or_else(|| corrupt("fix_missing"))?;
    // Each earlier run's record says how long it took.
    let mut earlier_ms = 0u64;
    let mut runs = 0u32;
    for event in &task.events {
        let TaskEventV1::ResidentVerificationFinished(finished) = &event.payload else {
            continue;
        };
        if finished.fix_id != fix_id {
            continue;
        }
        runs = runs.saturating_add(1);
        if let Some(item) = finished
            .evidence_refs
            .iter()
            .find(|item| item.name.ends_with("-verification.json"))
            && let Ok(bytes) = crate::runner::read_artifact_for_snapshot(store, task, &item.name)
            && let Ok(record) = serde_json::from_slice::<Value>(&bytes)
        {
            earlier_ms = earlier_ms.saturating_add(record["wall_time_ms"].as_u64().unwrap_or(0));
        }
    }
    let reserved = run_allowance_ms(task, &entry.operation_id);
    Ok(Some(Again {
        fixed,
        earlier_ms,
        left_ms: reserved.saturating_sub(earlier_ms),
        attempt: runs.saturating_add(1),
    }))
}

/// The exit code with which a stand-in verdict says that every check but the
/// boot check passed.
const STAND_IN_BOOT_CHECK_REMAINS: i32 = 75;

/// A host's stand-in verdict (#446): its child under the process-tree
/// supervisor in the run's directory; exit 0 passes, exit
/// [`STAND_IN_BOOT_CHECK_REMAINS`] leaves only the boot check.
fn stand_in_verdict(
    run_dir: &Path,
    script: &str,
    deadline: Instant,
    watch: &VerifyStop<'_>,
) -> Result<crate::runner::VerifiedEnd, TaskError> {
    let command = crate::cargo_domain::tree_supervised_command(
        vec!["/bin/sh".into(), "-c".into(), script.into()],
        run_dir,
        Vec::new(),
        &run_dir.join("stand-in.supervisor.json"),
        deadline,
        crate::cargo_domain::TreeLimits::default(),
    )?;
    let receipt = crate::domain::execute_with_live(
        command,
        deadline,
        1 << 20,
        || watch.stopped(),
        crate::cargo_domain::TREE_DOMAIN,
        None,
    )?;
    if !receipt.child_reaped {
        return Err(rejected("supervisor_cleanup_unknown"));
    }
    if receipt.outcome == "cancelled" || watch.requested.get() {
        return Err(rejected("resident_run_stop_requested"));
    }
    let passed = receipt.outcome == "exited" && receipt.exit_code == Some(0);
    Ok(crate::runner::VerifiedEnd {
        passed,
        outcome: if passed {
            VerificationOutcomeV1::Completed
        } else if receipt.outcome == "exited"
            && receipt.exit_code == Some(STAND_IN_BOOT_CHECK_REMAINS)
        {
            VerificationOutcomeV1::BootCheckRemaining
        } else {
            VerificationOutcomeV1::Failed
        },
        record: json!({"stand_in": true, "exit_code": receipt.exit_code,
                       "run_outcome": receipt.outcome}),
    })
}

/// The run ID a started operation's start recorded.
fn started_run_id(task: &TaskSnapshotV1, operation_id: &str) -> Option<String> {
    task.events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ResidentOperationStarted(started)
                if started.operation_id == operation_id =>
            {
                Some(started.run_id.clone())
            }
            _ => None,
        })
}

/// Why a handoff can no longer go on: its target no longer takes part with
/// the writer role, or its old writer is no longer the writer (released,
/// revoked, left). None while both hold.
fn handoff_parties_gone(
    state: &ExternalResidentStateV1,
    from_subject: &str,
    to_subject: &str,
) -> Option<&'static str> {
    if !handoff_target(state, from_subject, to_subject) {
        Some("handoff_target_gone")
    } else if state.writer.as_deref() != Some(from_subject)
        && state.writer.as_deref() != Some(to_subject)
    {
        Some("handoff_old_writer_changed")
    } else {
        None
    }
}

/// The record, read again while another reader holds it (a run that ended
/// is always settled).
fn load_until_read(store: &FileTaskStore, task_id: &str) -> Result<TaskSnapshotV1, TaskError> {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        match store.load(task_id) {
            Err(TaskError::Busy) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

/// After a restart, a validate whose verification is recorded and whose
/// end is not: it ends from the record (its whole allowance is taken as
/// used: how long it ran is not recorded).
pub(crate) fn verification_recorded_end(
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Option<TaskEventV1> {
    let (fix_id, _) = fix_ids(&entry.operation_id);
    let fixed = state.fixed.iter().find(|fixed| fixed.fix_id == fix_id)?;
    let result = fixed.verification?;
    if matches!(
        result.outcome,
        VerificationOutcomeV1::CancelledGenerationEnd | VerificationOutcomeV1::Unknown
    ) {
        return None;
    }
    Some(TaskEventV1::ResidentOperationFinished(
        ResidentOperationFinishedV1 {
            operation_id: entry.operation_id.clone(),
            outcome: OperationOutcomeV1::Succeeded,
            effect: OperationEffectV1::None,
            reclaim: ReclaimV1::Done,
            result: OperationResultV1::Validated {
                fix_id: fixed.fix_id.clone(),
                verification_id: fixed.verification_id.clone(),
                workspace_revision: fixed.workspace_revision,
                passed: result.passed,
                outcome: result.outcome,
                wall_time_ms: run_allowance_ms(task, &entry.operation_id),
            },
            result_refs: Vec::new(),
        },
    ))
}

/// The fixed codes a validate is closed with when its start is refused.
const HOLD_CODES: [&str; 14] = [
    "write_open_before_start",
    "candidate_limit_before_start",
    "task_ended_before_start",
    "task_not_ready_before_start",
    "subject_inactive_before_start",
    "grant_changed_before_start",
    "writer_changed_before_start",
    "handoff_before_start",
    "revision_changed_before_start",
    "unknown_result_blocks_start",
    "task_expired_before_start",
    "deadline_passed_before_start",
    "grant_expired_before_start",
    "budget_exhausted_before_start",
];

/// A validate's start and its fix, on the record as it is now: the
/// conditions it was accepted under still hold (else `validate_hold:<code>`
/// and nothing is written), then `resident_operation_started` with the
/// allowance that fits, then `resident_candidate_fixed`.
fn start_and_fix(
    store: &FileTaskStore,
    task_id: &str,
    operation_id: &str,
    run_id: &str,
    allowance: u64,
    fixed: TaskEventV1,
) -> Result<(), TaskError> {
    for _ in 0..ATTEMPTS {
        let current = store.load(task_id)?;
        let state = current
            .external
            .as_ref()
            .ok_or_else(|| corrupt("state_missing"))?;
        let entry = state
            .operation(operation_id)
            .ok_or_else(|| corrupt("operation_missing"))?;
        let accepted =
            accepted_event(&current, entry).ok_or_else(|| corrupt("acceptance_missing"))?;
        if entry.state != OperationStateV1::Accepted {
            return Err(rejected("validate_hold:task_not_ready_before_start"));
        }
        if let Some(reason) = start_hold(&current, state, entry, accepted)
            .or_else(|| clock_hold(&current, state, entry, accepted, now_unix_ms()))
        {
            return Err(rejected(format!("validate_hold:{reason}")));
        }
        let wall_time_ms = allowance.min(
            state
                .usage
                .remaining_ms(current.request.budget.max_wall_time_ms),
        );
        if wall_time_ms == 0 {
            return Err(rejected("validate_hold:budget_exhausted_before_start"));
        }
        // What the fix needs, before anything is recorded: no write open,
        // the candidate still the saved one, room for one more fix.
        let TaskWorkV1::ExternalResident { max_candidates, .. } = &current.request.work else {
            return Err(corrupt("task_kind"));
        };
        if open_write(state).is_some() || fixing(state) {
            return Err(rejected("validate_hold:write_open_before_start"));
        }
        if let TaskEventV1::ResidentCandidateFixed(fix) = &fixed
            && state.candidate_head.as_deref() != Some(fix.manifest_sha256.as_str())
        {
            return Err(rejected("validate_hold:revision_changed_before_start"));
        }
        if state.fixed.len() >= usize::from(*max_candidates) {
            return Err(rejected("validate_hold:candidate_limit_before_start"));
        }
        let started = TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
            operation_id: operation_id.into(),
            run_id: run_id.into(),
            reservation: Some(OperationReservationV1 {
                storage_bytes: 0,
                host_ram_bytes: 0,
                wall_time_ms,
            }),
        });
        match store.append(task_id, current.sequence, started) {
            Ok(_) => return store.append_current(task_id, fixed).map(|_| ()),
            Err(TaskError::SequenceConflict { .. }) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(TaskError::Busy)
}

/// Appends a run's own event at the record's current sequence, again after
/// contention, so a run that ended is always recorded; only an event the
/// record cannot take quarantines the Task with a fixed code.
fn append_until_recorded(
    store: &FileTaskStore,
    task_id: &str,
    event: TaskEventV1,
) -> Result<TaskSnapshotV1, TaskError> {
    loop {
        match store.append_current(task_id, event.clone()) {
            Ok(done) => return Ok(done),
            Err(TaskError::Busy | TaskError::SequenceConflict { .. }) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => {
                let _ = store.append_current(
                    task_id,
                    TaskEventV1::TaskQuarantined {
                        reason: "resident_run_end_unrecorded".into(),
                    },
                );
                return Err(error);
            }
        }
    }
}

/// After a restart, a validate that started and never ended: its fix's
/// verification is unknown first (then the operation, by recovery).
pub(crate) fn unfinished_verification(
    _task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
) -> Option<TaskEventV1> {
    let (fix_id, verification_id) = fix_ids(&entry.operation_id);
    state
        .fixed
        .iter()
        .any(|fixed| fixed.fix_id == fix_id && fixed.verification.is_none())
        .then(|| {
            TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
                verification_id,
                fix_id,
                passed: false,
                outcome: VerificationOutcomeV1::Unknown,
                evidence_refs: Vec::new(),
            })
        })
}

// ---- Handoff (#452, contract 11).

#[cfg(test)]
thread_local! {
    /// The handoff stops (as if its server ended) right after this stage is
    /// recorded.
    static HANDOFF_STOP_AFTER: Cell<Option<HandoffStageV1>> = const { Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn handoff_stops_after(stage: HandoffStageV1) {
    HANDOFF_STOP_AFTER.with(|slot| slot.set(Some(stage)));
}

/// One step of a Task's open handoff, from its record (the dispatcher calls
/// it on every scan; restart recovery leaves a started handoff for it, so it
/// goes on from its last recorded stage). In order: the start and `closing`
/// (the old writer's new changes are refused from here, its accepted ones
/// that have not started expire, its runs stop on their own); once no run of
/// the old writer is left (a verification is the Task's and keeps running),
/// `old_writer_stopped`; the handoff record saved, `candidate_fixed`; the
/// writer role given to the target and `activated`; the handoff's end. If the
/// old writer is not confirmed stopped within the operation's budget, it
/// ends expired and stays at `closing`, never activated (A16). `None` when
/// nothing was due.
pub(crate) fn advance_handoff(
    store: &FileTaskStore,
    task_id: &str,
    now_unix_ms: u64,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    let mut changed = None;
    for _ in 0..(MAX_OPERATIONS + 8) {
        let task = store.load(task_id)?;
        let Some(state) = task.external.as_ref() else {
            return Ok(changed);
        };
        if task.state.is_terminal() || task.cancel_requested || state.expired {
            return Ok(changed);
        }
        let Some(entry) = open_handoff_operation(state).cloned() else {
            return Ok(changed);
        };
        let accepted = accepted_event(&task, &entry)
            .cloned()
            .ok_or_else(|| corrupt("acceptance_missing"))?;
        let OperationInputV1::Handoff(input) = accepted_input(&task, &entry)? else {
            return Err(corrupt("handoff_input"));
        };
        // A handoff left at `closing` is taken up by the next one of the
        // same parties; otherwise its ID derives from the operation.
        // A started handoff goes on under the ID its start recorded (one
        // that took up a handoff left at `closing` keeps that one's); an
        // accepted one takes up such a handoff, or derives its own.
        let recorded = (entry.state == OperationStateV1::Started)
            .then(|| started_run_id(&task, &entry.operation_id))
            .flatten();
        let handoff_id = match (recorded, state.open_handoff()) {
            (Some(run_id), _) => run_id,
            (None, Some(open)) => open.handoff_id.clone(),
            (None, None) => format!("hof-{}", entry.operation_id.get(4..36).unwrap_or_default()),
        };
        let progressed = |stage, record_ref| {
            TaskEventV1::ResidentHandoffProgressed(ResidentHandoffProgressedV1 {
                handoff_id: handoff_id.clone(),
                from_subject: entry.subject_id.clone(),
                to_subject: input.to_subject.clone(),
                stage,
                record_ref,
            })
        };
        let event = if entry.state == OperationStateV1::Accepted {
            if let Some(reason) = start_hold(&task, state, &entry, &accepted).or_else(|| {
                (now_unix_ms >= accepted.deadline_unix_ms).then_some("deadline_passed_before_start")
            }) {
                finished(
                    &entry,
                    OperationOutcomeV1::Cancelled,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    closed(reason),
                )
            } else {
                TaskEventV1::ResidentOperationStarted(ResidentOperationStartedV1 {
                    operation_id: entry.operation_id.clone(),
                    run_id: handoff_id.clone(),
                    reservation: None,
                })
            }
        } else {
            let stage = state
                .handoff
                .as_ref()
                .filter(|handoff| handoff.handoff_id == handoff_id)
                .map(|handoff| handoff.stage);
            let gone = handoff_parties_gone(state, &entry.subject_id, &input.to_subject);
            match stage {
                Some(
                    HandoffStageV1::Closing
                    | HandoffStageV1::OldWriterStopped
                    | HandoffStageV1::CandidateFixed,
                ) if gone.is_some() => progressed(HandoffStageV1::Aborted, None),
                None => progressed(HandoffStageV1::Closing, None),
                Some(HandoffStageV1::Closing) => {
                    if let Some(expiry) =
                        expiry_before_change(state, &entry.subject_id, true, "handoff_closing")
                    {
                        expiry
                    } else if old_writer_running(state, &entry) {
                        if now_unix_ms < accepted.deadline_unix_ms {
                            return Ok(changed);
                        }
                        finished(
                            &entry,
                            OperationOutcomeV1::Expired,
                            OperationEffectV1::None,
                            ReclaimV1::Done,
                            closed("old_writer_not_confirmed_stopped"),
                        )
                    } else {
                        progressed(HandoffStageV1::OldWriterStopped, None)
                    }
                }
                Some(HandoffStageV1::OldWriterStopped) => {
                    let record = handoff_record(store, &task, state, &entry, &input, &handoff_id)?;
                    progressed(HandoffStageV1::CandidateFixed, Some(record))
                }
                Some(HandoffStageV1::CandidateFixed)
                    if state.writer.as_deref() != Some(input.to_subject.as_str()) =>
                {
                    TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
                        subject_id: Some(input.to_subject.clone()),
                        writer_epoch: state
                            .writer_epoch
                            .checked_add(1)
                            .ok_or_else(|| TaskError::BudgetExceeded("writer epoch".into()))?,
                        presence: None,
                    })
                }
                Some(HandoffStageV1::CandidateFixed) => {
                    let record = handoff_record_ref(&task, &handoff_id);
                    progressed(HandoffStageV1::Activated, record)
                }
                Some(HandoffStageV1::Activated) => {
                    TaskEventV1::ResidentOperationFinished(ResidentOperationFinishedV1 {
                        operation_id: entry.operation_id.clone(),
                        outcome: OperationOutcomeV1::Succeeded,
                        effect: OperationEffectV1::Committed,
                        reclaim: ReclaimV1::Done,
                        result: OperationResultV1::HandedOff {
                            handoff_id: handoff_id.clone(),
                            to_subject: input.to_subject.clone(),
                            writer_epoch: state.writer_epoch,
                        },
                        result_refs: handoff_record_ref(&task, &handoff_id).into_iter().collect(),
                    })
                }
                // Aborted: the old writer stays stopped (the role is
                // released; the owner assigns a writer with presence), then
                // the handoff ends with why.
                Some(HandoffStageV1::Aborted)
                    if state.writer.as_deref() == Some(entry.subject_id.as_str()) =>
                {
                    TaskEventV1::ResidentWriterAssigned(ResidentWriterAssignedV1 {
                        subject_id: None,
                        writer_epoch: state
                            .writer_epoch
                            .checked_add(1)
                            .ok_or_else(|| TaskError::BudgetExceeded("writer epoch".into()))?,
                        presence: None,
                    })
                }
                Some(HandoffStageV1::Aborted) => finished(
                    &entry,
                    OperationOutcomeV1::Cancelled,
                    OperationEffectV1::None,
                    ReclaimV1::Done,
                    closed(match gone {
                        Some("handoff_target_gone") => "handoff_target_gone",
                        _ => "handoff_aborted",
                    }),
                ),
            }
        };
        match store.append(task_id, task.sequence, event) {
            Ok(next) => {
                #[cfg(test)]
                if let Some(stage) = next
                    .external
                    .as_ref()
                    .and_then(|state| state.handoff.as_ref().map(|handoff| handoff.stage))
                    && HANDOFF_STOP_AFTER.with(|slot| slot.get()) == Some(stage)
                {
                    HANDOFF_STOP_AFTER.with(|slot| slot.set(None));
                    return Err(rejected("handoff_stopped_for_test"));
                }
                changed = Some(next);
            }
            Err(TaskError::SequenceConflict { .. }) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(changed)
}

/// Whether a run or an accepted change of the old writer is still open,
/// beside the handoff itself and verifications (the Task's).
fn old_writer_running(state: &ExternalResidentStateV1, handoff: &OperationEntryV1) -> bool {
    // A run whose stop was not confirmed (its end unknown) has not stopped
    // either (contract 11).
    let unknown = state.operations.iter().any(|entry| {
        entry.subject_id == handoff.subject_id
            && entry.state == OperationStateV1::Unknown
            && state.blocked_by_unknown.contains(&entry.operation_id)
    });
    unknown
        || state.operations.iter().any(|entry| {
            entry.subject_id == handoff.subject_id
                && entry.operation_id != handoff.operation_id
                && entry.state.is_open()
                && entry.operation.needs_writer()
                && !(entry.operation == OperationKindV1::Validate
                    && entry.state == OperationStateV1::Started)
        })
}

fn handoff_record_name(handoff_id: &str) -> String {
    format!("handoff-{}.json", handoff_id.get(4..20).unwrap_or_default())
}

/// The handoff record's reference as the record names it (`candidate_fixed`).
fn handoff_record_ref(task: &TaskSnapshotV1, handoff_id: &str) -> Option<ArtifactRefV1> {
    task.events
        .iter()
        .rev()
        .find_map(|event| match &event.payload {
            TaskEventV1::ResidentHandoffProgressed(progressed)
                if progressed.handoff_id == handoff_id
                    && progressed.stage == HandoffStageV1::CandidateFixed =>
            {
                progressed.record_ref.clone()
            }
            _ => None,
        })
}

/// The handoff record (contract 11): what the new writer takes over, each
/// item with where it comes from, when (the record's sequence) and at which
/// revision. Descriptions a resident wrote are marked as theirs. No private
/// area, secret or token. Saved once under its name; a record saved before a
/// stop is taken as it is.
fn handoff_record(
    store: &FileTaskStore,
    task: &TaskSnapshotV1,
    state: &ExternalResidentStateV1,
    entry: &OperationEntryV1,
    input: &HandoffInputV1,
    handoff_id: &str,
) -> Result<ArtifactRefV1, TaskError> {
    let dir = store.task_dir(&task.task_id)?;
    let name = handoff_record_name(handoff_id);
    if let Ok(bytes) = regular(&dir.join(&name), MAX_EVIDENCE_BYTES) {
        return Ok(ArtifactRefV1 {
            sha256: crate::sha256(&bytes),
            bytes: bytes.len() as u64,
            name,
        });
    }
    let at = |sequence: u64| json!({"sequence": sequence, "workspace_revision": state.workspace_revision});
    let verifications: Vec<Value> = state
        .fixed
        .iter()
        .map(|fixed| {
            let evidence = super::last_evidence(task, &fixed.fix_id);
            json!({"fix_id": fixed.fix_id, "verification_id": fixed.verification_id,
                   "workspace_revision": fixed.workspace_revision,
                   "manifest_sha256": fixed.manifest_sha256, "diff_sha256": fixed.diff_sha256,
                   "scope": {"profile": task_profile(task), "revision": fixed.workspace_revision},
                   "verification": fixed.verification, "evidence": evidence,
                   "current": fixed.workspace_revision == state.workspace_revision,
                   "origin": "runtime"})
        })
        .collect();
    let failed: Vec<Value> = state
        .operations
        .iter()
        .filter(|operation| {
            matches!(
                operation.state,
                OperationStateV1::Failed | OperationStateV1::Expired | OperationStateV1::Cancelled
            )
        })
        .map(|operation| {
            json!({"operation_id": operation.operation_id, "operation": operation.operation,
                   "subject_id": operation.subject_id, "state": operation.state,
                   "origin": "runtime", "at": at(operation.finished_sequence.unwrap_or_default())})
        })
        .collect();
    let diff = state
        .fixed
        .iter()
        .rev()
        .find(|fixed| fixed.workspace_revision == state.workspace_revision)
        .and_then(|fixed| super::last_evidence(task, &fixed.fix_id))
        .and_then(|evidence| {
            evidence
                .into_iter()
                .find(|item| item.name.ends_with("-proposal.diff"))
        });
    let described = |text: &str| {
        json!({"text": text, "origin": "resident_description", "subject_id": entry.subject_id,
               "at": at(entry.accepted_sequence)})
    };
    let grants: Vec<Value> = state
        .residents
        .iter()
        .map(|resident| {
            json!({"subject_id": resident.subject_id, "role": resident.role,
                   "state": resident.state, "operations": resident.operations,
                   "expires_at_unix_ms": resident.expires_at_unix_ms, "origin": "owner"})
        })
        .collect();
    let TaskWorkV1::ExternalResident { max_candidates, .. } = &task.request.work else {
        return Err(corrupt("task_kind"));
    };
    let record = json!({
        "schema": HANDOFF_RECORD_SCHEMA, "task_id": task.task_id, "handoff_id": handoff_id,
        "from_subject": entry.subject_id, "to_subject": input.to_subject,
        "intent": {"text": task.request.intent, "origin": "owner", "at": at(0)},
        "base_commit": task.request.source.commit,
        "candidate": {"workspace_revision": state.workspace_revision,
                      "manifest_sha256": state.candidate_head, "origin": "runtime",
                      "at": at(task.sequence)},
        "diff": diff, "verifications": verifications, "failed_attempts": failed,
        "summary": described(&input.summary_utf8),
        "open_items": input.open_items.iter().map(|item| described(item)).collect::<Vec<_>>(),
        "unknown_operations": state.blocked_by_unknown,
        "remaining_budget": {
            "wall_time_ms": state.usage.remaining_ms(task.request.budget.max_wall_time_ms),
            "steps_per_run": task.request.budget.max_steps,
            "candidates_left": usize::from(*max_candidates).saturating_sub(state.fixed.len()),
            "origin": "runtime", "at": at(task.sequence)},
        "grants": grants,
        "recorded_at_unix_ms": now_unix_ms(),
        "location": LOCATION, "scope": SCOPE,
        "acceptance_eligible": false, "release_proof": false,
    });
    let bytes = serde_json::to_vec(&record).map_err(|error| rejected(error.to_string()))?;
    crate::runner::save(&dir, &name, &bytes)
}

fn task_profile(task: &TaskSnapshotV1) -> Option<VerificationProfileV1> {
    match &task.request.work {
        TaskWorkV1::ExternalResident { profile, .. } => Some(*profile),
        _ => None,
    }
}

//! The owner's boot check of a fixed candidate. A resident's canonical
//! verification runs only what its isolated lane can run; a change that also
//! needs the OS booted, or a check the isolation refuses, ends
//! `boot_check_remaining`. The owner reads the change and allows one run with
//! their presence, bound to its diff; the host's dispatcher then runs that
//! fixed candidate once more here, in a lane of its own, with the cycle a
//! person runs on their own change: the candidate is built and run on this
//! Mac, outside the isolation, and the OS is booted. No resident operation
//! reaches any of it.
//!
//! A run that reaches the cycle's verdict records the fix's result in place
//! of the one it had; one that ends without it (a stop, a time limit, the VM
//! in use) leaves the fix as it was, with why, and the owner may allow
//! another. Its time is the owner's, never charged to the Task's budget.

use super::*;

/// The most one boot check may take, its lane and every build included.
pub const LIMIT_MS: u64 = 40 * 60 * 1000;

/// A boot check the owner allowed and nothing started yet.
pub struct Waiting<'a> {
    pub fix_id: &'a str,
    pub run: u32,
    pub allowance_ms: u64,
}

/// The boot check that waits for its start at `now`, if there is one.
pub fn waiting(task: &TaskSnapshotV1, now: u64) -> Option<Waiting<'_>> {
    let state = task.external.as_ref()?;
    if task.state != TaskState::Ready || task.cancel_requested || state.expired {
        return None;
    }
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms, ..
    } = &task.request.work
    else {
        return None;
    };
    let fixed = state.open_boot_check()?;
    let check = fixed.boot_check?;
    (check.stage == BootCheckStageV1::Granted).then(|| Waiting {
        fix_id: &fixed.fix_id,
        run: check.run,
        allowance_ms: LIMIT_MS.min(expires_at_unix_ms.saturating_sub(now)),
    })
}

/// Where this run of the check stands in the record, while it is open.
fn stage(state: &ExternalResidentStateV1, fix_id: &str, run: u32) -> Option<BootCheckStageV1> {
    let check = state.open_boot_check()?;
    (check.fix_id == fix_id)
        .then_some(check.boot_check?)
        .filter(|check| check.run == run)
        .map(|check| check.stage)
}

/// Records one more step of this run, from the stage it has to be at; None
/// where the record moved on meanwhile (the owner's stop, the Task's end).
fn step(
    store: &FileTaskStore,
    task_id: &str,
    fixed: &FixedCandidateV1,
    run: u32,
    from: &[BootCheckStageV1],
    event: &TaskEventV1,
) -> Result<Option<TaskSnapshotV1>, TaskError> {
    loop {
        let task = load_until_read(store, task_id)?;
        let at = task
            .external
            .as_ref()
            .and_then(|state| stage(state, &fixed.fix_id, run));
        if !at.is_some_and(|at| from.contains(&at)) {
            return Ok(None);
        }
        match store.append(task_id, task.sequence, event.clone()) {
            Ok(done) => return Ok(Some(done)),
            Err(TaskError::Busy | TaskError::SequenceConflict { .. }) => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Runs the boot check the owner allowed for `fix_id`, under the Task's run
/// lease. `NotStarted` only when nothing was recorded: it still waits.
pub(crate) fn dispatch(
    store: &FileTaskStore,
    dir: &Path,
    task: TaskSnapshotV1,
    fix_id: &str,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
) -> Result<DispatchOutcome, TaskError> {
    let now = now_unix_ms();
    let Some((run, allowance)) = waiting(&task, now)
        .filter(|waiting| waiting.fix_id == fix_id)
        .map(|waiting| (waiting.run, waiting.allowance_ms))
    else {
        return Ok(DispatchOutcome::Finished(task));
    };
    let fixed = task
        .external
        .as_ref()
        .and_then(|state| state.fixed.iter().find(|fixed| fixed.fix_id == fix_id))
        .cloned()
        .ok_or_else(|| corrupt("fix_missing"))?;
    if generation_hold(config, allowance, now) {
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
    let started = boot_check_event(&fixed, run, BootCheckStageV1::Started, None, None);
    let outcome = match step(
        store,
        &task.task_id,
        &fixed,
        run,
        &[BootCheckStageV1::Granted],
        &started,
    ) {
        Ok(Some(started)) => run_started(
            store, dir, &started, &fixed, run, allowance, config, stop, &lease,
        )
        .inspect_err(|_| {
            // Nothing runs any more: the check is not left open for that.
            let running = [BootCheckStageV1::Started, BootCheckStageV1::StopRequested];
            let ended = Some("run_end_unrecorded");
            let event = boot_check_event(&fixed, run, BootCheckStageV1::Stopped, ended, None);
            let _ = step(store, &task.task_id, &fixed, run, &running, &event);
        }),
        Ok(None) => load_until_read(store, &task.task_id),
        Err(error) => Err(error),
    };
    if let Ok(current) = store.load(&task.task_id) {
        let _ = crate::reservation::finish(store, &lease, &current);
    }
    outcome.map(DispatchOutcome::Finished)
}

#[allow(clippy::too_many_arguments)]
fn run_started(
    store: &FileTaskStore,
    dir: &Path,
    task: &TaskSnapshotV1,
    fixed: &FixedCandidateV1,
    run: u32,
    allowance: u64,
    config: &RunnerConfig,
    stop: &Arc<AtomicBool>,
    lease: &crate::reservation::Lease,
) -> Result<TaskSnapshotV1, TaskError> {
    let task_id = task.task_id.as_str();
    let TaskWorkV1::ExternalResident {
        expires_at_unix_ms,
        profile,
        ..
    } = &task.request.work
    else {
        return Err(corrupt("work_kind"));
    };
    // The open stages a run of ours can be at when it ends.
    let running = [BootCheckStageV1::Started, BootCheckStageV1::StopRequested];
    let stopped = |reason: &str| {
        let event = boot_check_event(fixed, run, BootCheckStageV1::Stopped, Some(reason), None);
        match step(store, task_id, fixed, run, &running, &event)? {
            Some(task) => Ok(task),
            None => load_until_read(store, task_id),
        }
    };
    let hex = fixed.fix_id.strip_prefix("fix-").unwrap_or_default();
    let Some(entry) = task.external.as_ref().and_then(|state| {
        state
            .operations
            .iter()
            .find(|entry| fix_ids(&entry.operation_id).0 == fixed.fix_id)
    }) else {
        return stopped("boot_check_validate_missing");
    };
    // Every run of a fix has names of its own for its lane and its evidence:
    // its verification's runs came first, and each boot check, with a result
    // or not, takes the next number.
    let verified = task
        .events
        .iter()
        .filter(|event| {
            matches!(&event.payload, TaskEventV1::ResidentVerificationFinished(finished)
                if finished.fix_id == fixed.fix_id)
        })
        .count() as u32;
    let attempt = verified.saturating_add(run);
    let run_id = format!("boot-{hex}-{run}");
    let area = dir.join(CANDIDATE_AREA);
    let run_dir = area.join(&run_id);
    let _ = std::fs::remove_dir_all(&run_dir);
    let area_is_dir = std::fs::symlink_metadata(&area).is_ok_and(|meta| meta.is_dir());
    if !area_is_dir || private_dir(&run_dir).is_err() {
        return stopped("run_directory_unavailable");
    }
    // The fixed candidate, whatever the candidate is now.
    let Ok(manifest) = candidate::load_fixed_manifest(
        store,
        task,
        fixed.workspace_revision,
        &fixed.manifest_sha256,
    ) else {
        let _ = reclaim_run_dir(dir, &run_id);
        return stopped("candidate_unreadable");
    };
    let started_at = Instant::now();
    let deadline = started_at + Duration::from_millis(allowance);
    let asked = |_: &TaskSnapshotV1, state: &ExternalResidentStateV1| {
        stage(state, &fixed.fix_id, run) != Some(BootCheckStageV1::Started)
    };
    let watch = VerifyStop {
        store,
        task_id,
        asked: &asked,
        expires_at_unix_ms: *expires_at_unix_ms,
        shutdown: stop,
        seen: Cell::new(None),
        requested: Cell::new(false),
    };
    let apply = |workspace: &Path| apply_fixed(store, task, &manifest, workspace);
    // What the owner read is what runs: the same candidate makes that diff.
    let same_diff = |diff_sha256: &str| {
        if fixed.diff_sha256 == diff_sha256 {
            Ok(())
        } else {
            Err(rejected("fixed_candidate_diff_changed"))
        }
    };
    let (result, journal, lane) = match &config.resident_execute_stand_in {
        Some(stand_in) => (
            stand_in_verdict(&run_dir, &stand_in.script, deadline, &watch),
            Vec::new(),
            None,
        ),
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
                Box::new(same_diff),
                Some(crate::runner::LaneRun {
                    operation_id: entry.operation_id.clone(),
                    verification_id: fixed.verification_id.clone(),
                    run: attempt,
                    task_dir: dir.to_path_buf(),
                    request: task.request.clone(),
                    stop: stop.clone(),
                    outside_isolation: true,
                }),
            );
            (ended.result, ended.journal, ended.lane)
        }
    };
    let (passed, facts, error, unavailable) = match result {
        Ok(end) => (end.passed, end.record, None, false),
        Err(error) => {
            let code = fixed_code(&error);
            // Only the cycle's own answer is a result of the change.
            let unavailable = code == "boot_target_unavailable";
            if (!unavailable && code != "development_cycle_blocked") || watch.requested.get() {
                if code == "supervisor_cleanup_unknown" {
                    // What it started may still run: its directory stays.
                    return stopped(&code);
                }
                let _ = reclaim_run_dir(dir, &run_id);
                return stopped(match () {
                    () if stop.load(Ordering::SeqCst) => "server_stopped",
                    () if watch.requested.get() => stop_reason(store, task_id, fixed, run),
                    () => &code,
                });
            }
            (false, Value::Null, Some(cycle_reason(&error)), unavailable)
        }
    };
    let outcome = if passed {
        VerificationOutcomeV1::Completed
    } else if unavailable {
        VerificationOutcomeV1::BootInconclusive
    } else {
        VerificationOutcomeV1::Failed
    };
    let stem = format!(
        "vr-{}-a{attempt}",
        entry.operation_id.get(4..20).unwrap_or_default()
    );
    let evidence = publish_run(dir, &stem, &run_dir, true, &journal, facts, lane);
    let mut refs = evidence.refs;
    let record = json!({
        "schema": VERIFICATION_SCHEMA, "task_id": task_id, "operation_id": entry.operation_id,
        "fix_id": fixed.fix_id, "verification_id": fixed.verification_id,
        "verifier": lane_verifier_of(task, fixed), "profile": profile,
        "workspace_revision": fixed.workspace_revision,
        "manifest_sha256": fixed.manifest_sha256, "passed": passed, "outcome": outcome,
        "wall_time_ms": (started_at.elapsed().as_millis() as u64).min(allowance),
        "attempt": attempt,
        "boot_check": {"run": run, "allowed_by": "owner_presence", "candidate_execution": "host"},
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
    let _ = reclaim_run_dir(dir, &run_id);
    let finished = TaskEventV1::ResidentVerificationFinished(ResidentVerificationFinishedV1 {
        verification_id: fixed.verification_id.clone(),
        fix_id: fixed.fix_id.clone(),
        passed,
        outcome,
        evidence_refs: refs,
    });
    match step(store, task_id, fixed, run, &running, &finished)? {
        Some(task) => Ok(task),
        None => load_until_read(store, task_id),
    }
}

/// Why the record stopped the run: the owner's stop, or the Task's end.
fn stop_reason(
    store: &FileTaskStore,
    task_id: &str,
    fixed: &FixedCandidateV1,
    run: u32,
) -> &'static str {
    let asked = load_until_read(store, task_id).ok().and_then(|task| {
        let state = task.external.as_ref()?;
        stage(state, &fixed.fix_id, run)
    });
    if asked == Some(BootCheckStageV1::StopRequested) {
        "owner_stopped"
    } else {
        "task_ended"
    }
}

/// The cycle's own reason under `development_cycle_blocked`, for the record.
fn cycle_reason(error: &TaskError) -> String {
    match error {
        TaskError::Rejected(reason) => reason.chars().take(256).collect(),
        other => code(other.code()),
    }
}

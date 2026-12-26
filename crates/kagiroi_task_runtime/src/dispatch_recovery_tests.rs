use super::*;
use crate::UnreadableClass;

fn fixture() -> (tempfile::TempDir, FileTaskStore, TaskSnapshotV1) {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let store = FileTaskStore::open(root.join("state")).unwrap();
    let request = serde_json::from_value(json!({
        "schema": "kagiroi.task.create.v2", "request_id": "dispatch-recovery",
        "intent": "Fix arithmetic", "service": "calculator",
        "source": {"repository": root, "commit": "a".repeat(40)},
        "work": {
            "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
            "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
            "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
            "expected_failure_exit": 1,
        },
        "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
    })).unwrap();
    let task = store.submit(request).unwrap();
    (temp, store, task)
}

fn executing(store: &FileTaskStore, task: TaskSnapshotV1) -> TaskSnapshotV1 {
    let mut task = task;
    for event in [
        TaskEventV1::TaskAdmitted,
        TaskEventV1::WorkspaceCreated {
            path: store
                .root()
                .join("workspace")
                .to_string_lossy()
                .into_owned(),
        },
        TaskEventV1::StepStarted {
            step: "verify".into(),
        },
    ] {
        task = store.append(&task.task_id, task.sequence, event).unwrap();
    }
    task
}

fn reviewed(store: &FileTaskStore, task: TaskSnapshotV1) -> TaskSnapshotV1 {
    let mut task = task;
    for event in [
        TaskEventV1::ToolCompleted {
            step: "verify".into(),
            receipt: json!({}),
        },
        TaskEventV1::VerificationCompleted { passed: true },
        TaskEventV1::ApprovalRequested { review: json!({}) },
    ] {
        task = store.append(&task.task_id, task.sequence, event).unwrap();
    }
    task
}

fn approved(store: &FileTaskStore, task: TaskSnapshotV1) -> TaskSnapshotV1 {
    let task = reviewed(store, executing(store, task));
    store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::ApprovalGranted {
                approval: json!({}),
            },
        )
        .unwrap()
}

#[test]
fn initial_run_lock_contention_is_not_started_for_both_dispatches() {
    let (_temp, store, task) = fixture();
    let dir = store.task_dir(&task.task_id).unwrap();
    let lease = domain::run_lock(&dir).unwrap();
    assert!(matches!(domain::run_lock(&dir), Err(TaskError::Busy)));
    for result in [
        dispatch_task_with(&store, &task.task_id, &RunnerConfig::default()),
        dispatch_reflection(&store, &task.task_id),
    ] {
        assert!(matches!(
            result,
            Ok(DispatchOutcome::NotStarted(NotStarted::RunLockBusy))
        ));
    }
    assert_eq!(store.load(&task.task_id).unwrap().sequence, task.sequence);
    drop(lease);
    assert!(domain::run_lock(&dir).is_ok());
}

#[test]
fn busy_after_dispatch_preflight_is_never_not_started() {
    for started in [false, true] {
        let (_temp, store, task) = fixture();
        let result = dispatch_locked(&store, &task.task_id, |_, _| {
            if started {
                executing(&store, task.clone());
            }
            Err(TaskError::Busy)
        });
        assert!(matches!(result, Err(TaskError::Busy)));
        assert_eq!(
            store.load(&task.task_id).unwrap().active_step.is_some(),
            started
        );
    }
}

#[test]
fn initial_record_lock_timeout_is_not_started_for_both_dispatches() {
    for reflection in [false, true] {
        let (_temp, store, task) = fixture();
        let task = if reflection {
            approved(&store, task)
        } else {
            task
        };
        let dir = store.task_dir(&task.task_id).unwrap();
        let before = fs::read(dir.join("events.log")).unwrap();
        // What the store answers once its wait for the record lock is over,
        // while the dispatcher already owns the run lease. Neither initial
        // read is an execution boundary.
        crate::store::install_test_boundary("record_lock_opened", || Err(TaskError::Busy));
        let result = if reflection {
            dispatch_reflection(&store, &task.task_id)
        } else {
            dispatch_task_with(&store, &task.task_id, &RunnerConfig::default())
        };
        assert!(matches!(
            result,
            Ok(DispatchOutcome::NotStarted(NotStarted::RecordLockBusy))
        ));
        assert_eq!(fs::read(dir.join("events.log")).unwrap(), before);
        assert!(domain::run_lock(&dir).is_ok());
        assert!(!dir.join("workspace").exists());
        assert!(!dir.join(format!("reflect-{}.diff", task.sequence)).exists());
        assert_eq!(store.load(&task.task_id).unwrap(), task);
    }
}

#[test]
fn unreadable_initial_record_and_unknown_effect_are_never_not_started() {
    let (_temp, store, task) = fixture();
    let dir = store.task_dir(&task.task_id).unwrap();
    let result = dispatch_locked(&store, &task.task_id, |dir, _| {
        // Reflection writes its private diff before the first StepStarted.
        // Even an unchanged record does not establish that no effect occurred.
        write_new(&dir.join("private-effect"), b"effect")?;
        Err(TaskError::Busy)
    });
    assert!(matches!(result, Err(TaskError::Busy)));
    assert_eq!(store.load(&task.task_id).unwrap(), task);
    assert!(dir.join("private-effect").exists());

    fs::write(dir.join("events.log"), b"torn record").unwrap();
    for result in [
        dispatch_task_with(&store, &task.task_id, &RunnerConfig::default()),
        dispatch_reflection(&store, &task.task_id),
    ] {
        assert!(matches!(result, Err(TaskError::Corrupt(_))));
    }
}

#[test]
fn recovery_does_not_quarantine_a_new_terminal_review_or_approval() {
    for state in [
        TaskState::Cancelled,
        TaskState::AwaitingApproval,
        TaskState::Applying,
        TaskState::Completed,
    ] {
        let (_temp, store, task) = fixture();
        let started = executing(&store, task);
        let candidates = store.task_ids().unwrap();
        let mut latest = reviewed(&store, started);
        if state == TaskState::Cancelled {
            latest = store.cancel(&latest.task_id).unwrap();
        } else if matches!(state, TaskState::Applying | TaskState::Completed) {
            latest = store
                .append(
                    &latest.task_id,
                    latest.sequence,
                    TaskEventV1::ApprovalGranted {
                        approval: json!({}),
                    },
                )
                .unwrap();
            if state == TaskState::Completed {
                latest = store
                    .append(
                        &latest.task_id,
                        latest.sequence,
                        TaskEventV1::TaskCompleted {
                            reflection: json!({}),
                        },
                    )
                    .unwrap();
            }
        }
        assert_eq!(latest.state, state);
        assert!(
            recover_candidates(&store, candidates)
                .unwrap()
                .recovered
                .is_empty()
        );
        assert_eq!(
            store.load(&latest.task_id).unwrap().sequence,
            latest.sequence
        );
    }
}

#[test]
fn recovery_skips_a_live_owner_and_then_reads_its_latest_state() {
    let (_temp, store, task) = fixture();
    let started = executing(&store, task);
    let lease = domain::run_lock(&store.task_dir(&started.task_id).unwrap()).unwrap();
    assert!(recover_interrupted(&store).unwrap().is_empty());
    let reviewed = reviewed(&store, started);
    drop(lease);
    assert!(recover_interrupted(&store).unwrap().is_empty());
    assert_eq!(
        store.load(&reviewed.task_id).unwrap().sequence,
        reviewed.sequence
    );
}

#[test]
fn interrupted_reflection_is_not_converted_to_a_dispatch_retry() {
    let (_temp, store, task) = fixture();
    let task = approved(&store, task);
    let started = store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::StepStarted {
                step: "reflect-update-ref".into(),
            },
        )
        .unwrap();
    let recovered = recover_interrupted(&store).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].state, TaskState::Quarantined);
    assert!(
        recovered[0]
            .evidence
            .iter()
            .any(|receipt| receipt["outcome"] == "outcome_unknown"
                && receipt["child_reaped"] == false)
    );
    assert!(matches!(
        dispatch_reflection(&store, &task.task_id),
        Ok(DispatchOutcome::Finished(_))
    ));
    let latest = store.load(&task.task_id).unwrap();
    assert_eq!(latest.steps_started, started.steps_started);
    assert_eq!(latest.sequence, recovered[0].sequence);
}

#[test]
fn reflection_recovery_writes_only_against_the_observed_sequence() {
    for active in [false, true] {
        let (_temp, store, task) = fixture();
        let task = approved(&store, task);
        let mut stale = store
            .append(
                &task.task_id,
                task.sequence,
                TaskEventV1::StepStarted {
                    step: "reflect-update-ref".into(),
                },
            )
            .unwrap();
        if !active {
            stale = store
                .append(
                    &task.task_id,
                    stale.sequence,
                    TaskEventV1::ToolCompleted {
                        step: "reflect-update-ref".into(),
                        receipt: json!({}),
                    },
                )
                .unwrap();
        }
        let latest = store.cancel(&task.task_id).unwrap();
        // Inject the cancel between the recovery read and either its
        // interrupted-step receipt or its final quarantine append.
        assert!(matches!(reconcile_reflection(&store, &stale),
            Err(TaskError::SequenceConflict { expected, actual })
                if expected == stale.sequence && actual == latest.sequence
        ));
        assert_eq!(store.load(&task.task_id).unwrap().sequence, latest.sequence);
        let recovered = recover_interrupted(&store).unwrap();
        assert_eq!(recovered.len(), 1);
        assert!(recovered[0].cancel_requested);
        assert_eq!(recovered[0].state, TaskState::Quarantined);
    }
}

#[test]
fn shutdown_before_dispatch_stays_provably_unstarted() {
    let (_temp, store, task) = fixture();
    let stop = Arc::new(AtomicBool::new(true));
    for result in [
        dispatch_task_with_stop(&store, &task.task_id, &RunnerConfig::default(), &stop),
        dispatch_reflection_with_stop(&store, &task.task_id, &stop, false),
    ] {
        assert!(matches!(
            result,
            Ok(DispatchOutcome::NotStarted(NotStarted::Shutdown))
        ));
    }
    assert_eq!(store.load(&task.task_id).unwrap().sequence, task.sequence);
    assert!(
        !store
            .task_dir(&task.task_id)
            .unwrap()
            .join("run.lock")
            .exists()
    );
}

thread_local! {
    static STOP_MAINTENANCE_BEFORE_LOAD: std::cell::RefCell<Option<String>> = const {
        std::cell::RefCell::new(None)
    };
    static EXHAUST_MAINTENANCE_ON_ERROR: std::cell::Cell<bool> = const {
        std::cell::Cell::new(false)
    };
}

pub(super) fn maintenance_boundary(stage: &str, id: &str, budget: &MaintenanceBudget) {
    if stage == "pass_error" && EXHAUST_MAINTENANCE_ON_ERROR.with(|flag| flag.replace(false)) {
        assert!(budget.hash_bytes(u64::MAX).is_err());
    }
    let stop = STOP_MAINTENANCE_BEFORE_LOAD.with(|slot| {
        let mut slot = slot.borrow_mut();
        if stage == "before_load" && slot.as_deref() == Some(id) {
            slot.take();
            true
        } else {
            false
        }
    });
    if stop {
        budget.request_stop();
    }
}

fn maintenance_tasks() -> (tempfile::TempDir, FileTaskStore, Vec<String>) {
    let (temp, store, first) = fixture();
    let mut request = first.request.clone();
    request.request_id = "second-progress-task".into();
    let second = store.submit(request).unwrap();
    for task in [first, second] {
        store.cancel(&task.task_id).unwrap();
    }
    let ids = store.task_ids().unwrap();
    (temp, store, ids)
}

fn maintenance_test_budget(bytes: u64, tasks: u64) -> MaintenanceBudget {
    MaintenanceBudget::new(
        crate::maintenance_budget::MaintenanceLimits {
            max_hash_bytes: bytes,
            max_tasks: tasks,
            ..Default::default()
        },
        Arc::new(AtomicBool::new(false)),
    )
}

fn maintenance_scratch(store: &FileTaskStore, id: &str) -> PathBuf {
    let scratch = store.task_dir(id).unwrap().join("workspace");
    fs::create_dir(&scratch).unwrap();
    fs::write(scratch.join("payload"), b"preserve unless fully checked").unwrap();
    scratch
}

#[test]
fn maintenance_mid_replay_exhaustion_preserves_closeout_and_retries_with_fresh_quota() {
    let (_temp, store, ids) = maintenance_tasks();
    let config = RunnerConfig::default();
    // Measure actual V1 work, not a log-length estimate or elapsed-time race.
    let measured = maintenance_test_budget(1 << 30, 1);
    let initial = reclaim_leftovers_bounded(&store, &config, &measured, None).unwrap();
    assert!(initial.failure.is_none());
    assert!(initial.closed.is_empty());
    let first_cost = initial.usage["hash_bytes"].as_u64().unwrap();
    let measured = MaintenanceBudget::default();
    store.load_bounded(&ids[1], &measured).unwrap();
    let second_load = measured.record()["hash_bytes"].as_u64().unwrap();
    let quota = first_cost + second_load - 1;
    let first = maintenance_scratch(&store, &ids[0]);
    let second = maintenance_scratch(&store, &ids[1]);

    let pass = reclaim_leftovers_bounded(&store, &config, &maintenance_test_budget(quota, 8), None)
        .unwrap();
    assert!(pass.failure.is_none());
    assert_eq!(pass.usage["status"], "yielded");
    assert_eq!(pass.next_cursor.as_deref(), Some(ids[0].as_str()));
    assert_eq!(pass.closed[0].0, ids[0]);
    assert_eq!(pass.closed[0].1["status"], "reclaimed");
    assert_eq!(pass.closed[1].0, ids[1]);
    assert_eq!(pass.closed[1].1["retry"], "fresh_pass");
    assert!(!first.exists());
    assert!(second.join("payload").is_file());

    let resumed = reclaim_leftovers_bounded(
        &store,
        &config,
        &MaintenanceBudget::default(),
        pass.next_cursor.as_deref(),
    )
    .unwrap();
    assert!(resumed.failure.is_none());
    assert!(resumed.next_cursor.is_none());
    assert_eq!(resumed.closed[0].0, ids[1]);
    assert_eq!(resumed.closed[0].1["status"], "reclaimed");
    assert!(!second.exists());
}

#[test]
fn maintenance_first_oversized_task_is_deferred_without_starving_later_tasks() {
    let (_temp, store, ids) = maintenance_tasks();
    let scratch: Vec<_> = ids
        .iter()
        .map(|id| maintenance_scratch(&store, id))
        .collect();
    let config = RunnerConfig::default();
    let first =
        reclaim_leftovers_bounded(&store, &config, &maintenance_test_budget(1, 8), None).unwrap();
    assert!(first.failure.is_none());
    assert_eq!(first.next_cursor.as_deref(), Some(ids[0].as_str()));
    assert_eq!(first.closed[0].1["retry"], "next_cycle");
    let second = reclaim_leftovers_bounded(
        &store,
        &config,
        &maintenance_test_budget(1, 8),
        first.next_cursor.as_deref(),
    )
    .unwrap();
    assert!(second.failure.is_none());
    assert!(second.next_cursor.is_none());
    assert_eq!(second.closed[0].0, ids[1]);
    for path in scratch {
        assert!(path.join("payload").is_file());
    }
}

#[test]
fn maintenance_shutdown_before_next_load_keeps_progress_without_advancing_that_task() {
    let (_temp, store, ids) = maintenance_tasks();
    let first = maintenance_scratch(&store, &ids[0]);
    let second = maintenance_scratch(&store, &ids[1]);
    let original = store.load(&ids[1]).unwrap();
    STOP_MAINTENANCE_BEFORE_LOAD.with(|slot| *slot.borrow_mut() = Some(ids[1].clone()));
    let pass = reclaim_leftovers_bounded(
        &store,
        &RunnerConfig::default(),
        &MaintenanceBudget::default(),
        None,
    )
    .unwrap();
    assert!(pass.failure.is_none());
    assert_eq!(pass.usage["stop_requested"], true);
    assert_eq!(pass.next_cursor.as_deref(), Some(ids[0].as_str()));
    assert_eq!(pass.closed[0].1["status"], "reclaimed");
    assert_eq!(pass.closed[1].1["retry"], "after_restart");
    assert!(!first.exists());
    assert!(second.join("payload").is_file());
    assert_eq!(store.load(&ids[1]).unwrap(), original);
}

// #138 PR2-reader: a record this reader does not verify is held, keeps its
// scratch and record bytes, gets no sidecar, and no longer stops the pass:
// the Tasks after it are still closed out.
#[test]
fn maintenance_holds_an_unreadable_record_and_closes_the_tasks_after_it() {
    use crate::store::tests::{newer_event, publish_as_newer_writer, record_digests};
    for (case, class) in [
        ("torn", UnreadableClass::Corrupt),
        ("newer_event", UnreadableClass::Unsupported),
    ] {
        let (_temp, store, ids) = maintenance_tasks();
        let mut request = store.load(&ids[0]).unwrap().request;
        request.request_id = "third-progress-task".into();
        let third = store.submit(request).unwrap();
        store.cancel(&third.task_id).unwrap();
        let ids = store.task_ids().unwrap();
        let scratch: Vec<_> = ids
            .iter()
            .map(|id| maintenance_scratch(&store, id))
            .collect();
        let dir = store.task_dir(&ids[1]).unwrap();
        match case {
            "torn" => fs::write(dir.join("events.log"), b"torn").unwrap(),
            _ => {
                let task = store.load(&ids[1]).unwrap();
                let payload = json!({"type": "review_declined", "operation_id": "op-1"});
                let line = newer_event(&task, crate::TASK_EVENT_SCHEMA, payload);
                publish_as_newer_writer(&dir, &ids[1], &[line], crate::TASK_HEAD_SCHEMA);
            }
        }
        let record = record_digests(&dir);
        for _ in 0..2 {
            let pass = reclaim_leftovers_bounded(
                &store,
                &RunnerConfig::default(),
                &MaintenanceBudget::default(),
                None,
            )
            .unwrap();
            assert!(pass.failure.is_none(), "{case}: {:?}", pass.failure);
            assert_eq!(pass.usage["status"], "finished");
            assert!(pass.next_cursor.is_none());
            let closed: BTreeMap<_, _> = pass.closed.into_iter().collect();
            assert_eq!(closed[&ids[1]]["status"], "held", "{case}");
            assert_eq!(closed[&ids[1]]["record_class"], class.as_str());
            assert_eq!(closed[&ids[1]]["reason"], class.refusal());
            assert!(scratch[1].join("payload").is_file());
            assert!(crate::closeout::read_sidecar(&dir).is_none());
            assert_eq!(record_digests(&dir), record);
            assert!(!scratch[0].exists() && !scratch[2].exists());
        }
    }
}

// #138 PR2-reader: restart recovery and dispatch never act on a record this
// reader does not verify; a recoverable Task beside them is still recovered.
#[test]
fn recovery_and_dispatch_leave_unreadable_records_untouched() {
    use crate::store::tests::{newer_event, publish_as_newer_writer, record_digests};
    let (_temp, store, task) = fixture();
    let normal = executing(&store, task);
    let mut unreadable = Vec::new();
    for (case, class) in [
        ("newer_event", UnreadableClass::Unsupported),
        ("torn", UnreadableClass::Corrupt),
        ("head_missing", UnreadableClass::Corrupt),
        ("log_missing", UnreadableClass::Corrupt),
    ] {
        let mut request = normal.request.clone();
        request.request_id = format!("interrupted-{case}");
        let task = executing(&store, store.submit(request).unwrap());
        let dir = store.task_dir(&task.task_id).unwrap();
        match case {
            "newer_event" => {
                let payload = json!({"type": "interaction_requested", "question": "q"});
                let line = newer_event(&task, crate::TASK_EVENT_SCHEMA, payload);
                publish_as_newer_writer(&dir, &task.task_id, &[line], crate::TASK_HEAD_SCHEMA);
            }
            "torn" => {
                let log = fs::read(dir.join("events.log")).unwrap();
                fs::write(dir.join("events.log"), &log[..log.len() - 1]).unwrap();
            }
            "head_missing" => fs::remove_file(dir.join("head.json")).unwrap(),
            _ => fs::remove_file(dir.join("events.log")).unwrap(),
        }
        unreadable.push((task.task_id, dir, class));
    }
    let names = |dir: &Path| {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    };
    let observe = || -> Vec<_> {
        unreadable
            .iter()
            .map(|(_, dir, _)| (record_digests(dir), names(dir)))
            .collect()
    };
    let before = observe();
    let recovered = recover_interrupted(&store).unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].task_id, normal.task_id);
    assert_eq!(recovered[0].state, TaskState::Quarantined);
    // Not even a run lock is taken in their directories.
    assert_eq!(observe(), before);
    assert!(recover_interrupted(&store).unwrap().is_empty());
    for (id, dir, class) in &unreadable {
        for result in [
            dispatch_task_with(&store, id, &RunnerConfig::default()),
            dispatch_reflection(&store, id),
        ] {
            assert_eq!(result.unwrap_err().unreadable_class(), Some(*class));
        }
        assert!(finalize_cancelled(&store, id).is_err());
        assert!(!dir.join("workspace").exists());
    }
    let after: Vec<_> = observe().into_iter().map(|(digests, _)| digests).collect();
    let before: Vec<_> = before.into_iter().map(|(digests, _)| digests).collect();
    assert_eq!(after, before);
}

#[test]
fn maintenance_sidecar_failure_retains_actual_effect_and_explicit_failure() {
    for exhaust_after_error in [false, true] {
        let (_temp, store, task) = fixture();
        store.cancel(&task.task_id).unwrap();
        let dir = store.task_dir(&task.task_id).unwrap();
        let scratch = maintenance_scratch(&store, &task.task_id);
        // A directory cannot be removed by write_sidecar's temporary-file cleanup.
        fs::create_dir(dir.join("closeout.json.tmp")).unwrap();
        EXHAUST_MAINTENANCE_ON_ERROR.with(|flag| flag.set(exhaust_after_error));
        let pass = reclaim_leftovers_bounded(
            &store,
            &RunnerConfig::default(),
            &MaintenanceBudget::default(),
            None,
        )
        .unwrap();
        assert!(matches!(pass.failure, Some(TaskError::Io(_))));
        assert_eq!(pass.usage["status"], "failed");
        assert_eq!(pass.closed[0].1["status"], "reclaimed");
        assert_eq!(pass.closed[1].1["status"], "held");
        assert_eq!(pass.closed[1].1["error"], "task_store_io");
        assert!(!scratch.exists());
        assert!(!dir.join("closeout.json").exists());
    }
}

#[test]
fn shutdown_overrides_unchanged_cancel_stamp_before_the_next_step() {
    let (_temp, store, task) = fixture();
    let task = executing(&store, task);
    let task = store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::ToolCompleted {
                step: "verify".into(),
                receipt: json!({}),
            },
        )
        .unwrap();
    let dir = store.task_dir(&task.task_id).unwrap();
    let mut run = Run::new(
        &store,
        &task.task_id,
        dir.clone(),
        Instant::now() + Duration::from_secs(10),
        4096,
    );
    let stop = Arc::new(AtomicBool::new(false));
    run.start_stop = Some(stop.clone());
    assert!(!run.cancelled());
    let stamp = store.task_stamp(&task.task_id).unwrap();
    assert_eq!(run.cancel_seen.get(), Some((stamp, false)));

    // Shutdown must stop execution even when its durable cancel append failed
    // or has not happened yet, leaving the cached record answer unchanged.
    stop.store(true, Ordering::SeqCst);
    assert_eq!(store.task_stamp(&task.task_id).unwrap(), stamp);
    assert!(run.cancelled());
    assert!(matches!(
        run.step(
            "after-shutdown",
            Command::new("/usr/bin/true"),
            "host-trusted-git-diagnostic",
        ),
        Err(TaskError::Rejected(reason)) if reason == "task_cancel_requested"
    ));
    assert_eq!(store.load(&task.task_id).unwrap(), task);
    assert!(!dir.join("after-shutdown.stdout").exists());
    assert!(!dir.join("after-shutdown.stderr").exists());
}

fn tool_completed() -> TaskEventV1 {
    TaskEventV1::ToolCompleted {
        step: "verify".into(),
        receipt: json!({}),
    }
}

fn full_replays() -> u64 {
    crate::store::FULL_REPLAYS.with(|count| count.get())
}

#[test]
fn another_writers_cancel_right_after_own_append_is_seen() {
    let (_temp, store, task) = fixture();
    let task = executing(&store, task);
    let dir = store.task_dir(&task.task_id).unwrap();
    let run = Run::new(
        &store,
        &task.task_id,
        dir,
        Instant::now() + Duration::from_secs(10),
        4096,
    );
    run.record_event(tool_completed()).unwrap();
    assert!(matches!(run.cancel_seen.get(), Some((_, false))));
    // Another writer, after the record lock was released.
    let other = FileTaskStore::open(store.root()).unwrap();
    let cancelling = other.cancel(&task.task_id).unwrap();
    assert!(cancelling.cancel_requested);
    let before = full_replays();
    assert!(run.cancelled());
    assert_eq!(
        full_replays(),
        before + 1,
        "a changed record is read strictly"
    );
}

#[test]
fn unsafe_run_lock_is_not_a_retryable_contention() {
    let (_temp, store, task) = fixture();
    let dir = store.task_dir(&task.task_id).unwrap();
    drop(domain::run_lock(&dir).unwrap());
    fs::set_permissions(dir.join("run.lock"), fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(
        dispatch_reflection(&store, &task.task_id),
        Err(TaskError::Rejected(reason)) if reason == "run_lock_identity_invalid"
    ));
}

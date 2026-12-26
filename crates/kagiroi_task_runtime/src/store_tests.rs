use crate::model::*;
use crate::store::{FileTaskStore, TaskReadability};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, symlink};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::time::Duration;

static TEST_ID: AtomicU64 = AtomicU64::new(1);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let path = parent.join(format!(
            "kagiroi-task-store-{}-{}",
            std::process::id(),
            TEST_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn store(&self) -> FileTaskStore {
        FileTaskStore::open(self.0.join("tasks")).unwrap()
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request(id: &str) -> CreateTaskRequestV1 {
    CreateTaskRequestV1 {
        schema: TASK_CREATE_SCHEMA.into(), request_id: id.into(), intent: "境界値の不具合を修正する".into(), service: "sample".into(),
        source: SourceIdentityV1 { repository: "/source/repository".into(), commit: "a".repeat(40) },
        work: TaskWorkV1::ExplicitPatch {
            allowed_paths: vec!["src/value.py".into()],
        proposal_diff: "diff --git a/src/value.py b/src/value.py\n--- a/src/value.py\n+++ b/src/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n".into(),
        verification: CommandSpecV1 { program: "/usr/bin/python3".into(), args: vec!["test.py".into()] },
            expected_failure_exit: 1,
        },
        budget: TaskBudgetV1 { max_wall_time_ms: 1000, max_output_bytes: 4096, max_steps: 10, max_attempts: 1 },
    }
}

/// Every Task of the store, each of which must verify.
fn verified_tasks(store: &FileTaskStore) -> Vec<TaskSnapshotV1> {
    store
        .inventory()
        .unwrap()
        .into_iter()
        .map(|(id, readability)| match readability {
            TaskReadability::Verified(task) if task.task_id == id => task,
            other => panic!("{id}: {other:?}"),
        })
        .collect()
}

fn executing(store: &FileTaskStore, id: &str) -> TaskSnapshotV1 {
    let submitted = store.submit(request(id)).unwrap();
    let admitted = store
        .append(
            &submitted.task_id,
            submitted.sequence,
            TaskEventV1::TaskAdmitted,
        )
        .unwrap();
    let workspace = store
        .append(
            &submitted.task_id,
            admitted.sequence,
            TaskEventV1::WorkspaceCreated {
                path: "/owned/workspace".into(),
            },
        )
        .unwrap();
    store
        .append(
            &submitted.task_id,
            workspace.sequence,
            TaskEventV1::StepStarted {
                step: "reproduce".into(),
            },
        )
        .unwrap()
}

#[test]
fn durable_submission_reopens_with_same_identity_and_single_event() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let submitted = store.submit(request("durable")).unwrap();
    assert_eq!(submitted.state, TaskState::Submitted);
    assert_eq!(submitted.sequence, 1);
    assert!(!submitted.acceptance_eligible && !submitted.release_proof && !submitted.guest_actual);
    let reopened = FileTaskStore::open(store.root()).unwrap();
    assert_eq!(reopened.load(&submitted.task_id).unwrap(), submitted);
    assert_eq!(reopened.submit(request("durable")).unwrap(), submitted);
    assert_eq!(verified_tasks(&reopened), vec![submitted.clone()]);
    assert_eq!(
        reopened.events(&submitted.task_id, 0, 1).unwrap(),
        submitted.events
    );
    assert!(
        reopened
            .events(&submitted.task_id, 1, 1)
            .unwrap()
            .is_empty()
    );
    assert!(reopened.events(&submitted.task_id, 2, 1).is_err());
    assert!(reopened.events(&submitted.task_id, 0, 0).is_err());
}

#[test]
fn independent_instances_serialize_and_compare_expected_sequence() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let submitted = store.submit(request("race")).unwrap();
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for _ in 0..2 {
        let store = FileTaskStore::open(store.root()).unwrap();
        let barrier = barrier.clone();
        let id = submitted.task_id.clone();
        workers.push(std::thread::spawn(move || {
            barrier.wait();
            store.append(&id, 1, TaskEventV1::TaskAdmitted)
        }));
    }
    barrier.wait();
    let results: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(TaskError::SequenceConflict { .. })))
            .count(),
        1
    );
    assert_eq!(store.load(&submitted.task_id).unwrap().sequence, 2);
}

#[test]
fn appended_record_readback_rejects_a_changed_record_and_never_replays_it_whole() {
    // #239 P8c-1: the readback reuses the strict read made under the record
    // lock as its verified prefix. A log or head that no longer matches what
    // this writer published fails the publication; it is never treated as a
    // miss that a whole-log replay could still accept.
    for tamper in [
        "prefix_byte_changed",
        "appended_record_removed",
        "prefix_shortened",
        "record_after_appended",
        "head_rolled_back",
    ] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let task = store
            .submit(request(&format!("readback-{tamper}")))
            .unwrap();
        let task_dir = store.task_dir(&task.task_id).unwrap();
        let log = task_dir.join("events.log");
        let head = task_dir.join("head.json");
        let before_log = fs::read(&log).unwrap();
        let before_head = fs::read(&head).unwrap();
        let hook_log = log.clone();
        at_boundary("before_publication_readback", move || {
            let mut bytes = fs::read(&hook_log)?;
            match tamper {
                "prefix_byte_changed" => {
                    let at = bytes.iter().position(|byte| *byte == b'a').unwrap();
                    bytes[at] = b'b';
                }
                "appended_record_removed" => bytes = before_log.clone(),
                "prefix_shortened" => bytes.truncate(before_log.len() - 2),
                "record_after_appended" => {
                    let last = bytes[..bytes.len() - 1]
                        .iter()
                        .rposition(|byte| *byte == b'\n')
                        .unwrap();
                    let line = bytes[last + 1..].to_vec();
                    bytes.extend_from_slice(&line);
                }
                "head_rolled_back" => {
                    fs::write(&head, &before_head)?;
                    return Ok(());
                }
                _ => unreachable!(),
            }
            fs::write(&hook_log, &bytes)?;
            Ok(())
        });
        let full = super::FULL_REPLAYS.with(|count| count.get());
        let result = store.cancel(&task.task_id);
        assert!(
            matches!(result, Err(TaskError::Corrupt(_))),
            "{tamper}: {result:?}"
        );
        assert_eq!(
            super::FULL_REPLAYS.with(|count| count.get()) - full,
            1,
            "{tamper}: only the strict read under the record lock replays the whole log"
        );
        if matches!(
            tamper,
            "prefix_byte_changed" | "appended_record_removed" | "prefix_shortened"
        ) {
            assert!(
                matches!(&result, Err(TaskError::Corrupt(reason)) if reason == "publication readback mismatch"),
                "{tamper}: {result:?}"
            );
        }
        if tamper == "appended_record_removed" {
            // Head names the appended record, the log does not: a strict
            // read refuses the record as well.
            assert!(store.load(&task.task_id).is_err());
        }
    }
}

fn at_boundary(stage: &'static str, hook: impl FnOnce() -> Result<(), TaskError> + 'static) {
    super::TEST_BOUNDARY.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "a previous store hook was not consumed"
        );
        *slot.borrow_mut() = Some((stage, Box::new(hook)));
    });
}

#[test]
fn initial_publication_serializes_duplicate_submissions_without_blocking_other_tasks() {
    for conflicting in [false, true] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let other = store
            .submit(request("cancel-during-initial-publication"))
            .unwrap();
        let original = request("initial-publication");
        let mut duplicate = original.clone();
        if conflicting {
            duplicate.intent.push_str(" changed");
        }
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let first_store = store.clone();
        let first = std::thread::spawn(move || {
            at_boundary("submission_reserved", move || {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            });
            first_store.submit(original)
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (opened_tx, opened_rx) = mpsc::channel();
        let (duplicate_tx, duplicate_rx) = mpsc::channel();
        let duplicate_store = store.clone();
        let second = std::thread::spawn(move || {
            at_boundary("record_lock_opened", move || {
                opened_tx.send(()).unwrap();
                Ok(())
            });
            duplicate_tx
                .send(duplicate_store.submit(duplicate))
                .unwrap();
        });
        opened_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let duplicate_waited = matches!(duplicate_rx.try_recv(), Err(mpsc::TryRecvError::Empty));
        let (cancel_tx, cancel_rx) = mpsc::channel();
        let root = store.root().to_path_buf();
        let cancelling = std::thread::spawn(move || {
            let result = (|| {
                FileTaskStore::open(&root)?.cancel(&other.task_id)?;
                FileTaskStore::open(&root)?.load(&other.task_id)
            })();
            cancel_tx.send(result).unwrap();
        });
        let while_paused = cancel_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).unwrap();
        let first = first.join().unwrap().unwrap();
        second.join().unwrap();
        cancelling.join().unwrap();
        assert!(
            duplicate_waited,
            "duplicate submit did not wait for initial publication"
        );
        assert_eq!(while_paused.unwrap().unwrap().state, TaskState::Cancelled);
        let duplicate = duplicate_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        if conflicting {
            assert_eq!(duplicate.unwrap_err(), TaskError::Conflict);
        } else {
            assert_eq!(duplicate.unwrap(), first);
        }
        assert_eq!(first.sequence, 1);
        assert_eq!(store.load(&first.task_id).unwrap(), first);
    }
}

#[test]
fn incomplete_initial_publication_is_never_reinitialized_on_reopen() {
    for stage in ["submission_reserved", "before_initial_head"] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let request = request("partial-initial-publication");
        let id = task_id_for_request(&request.request_id);
        at_boundary(stage, || {
            Err(TaskError::Rejected("injected_initial_failure".into()))
        });
        assert!(store.submit(request.clone()).is_err());
        let task_dir = store.task_dir(&id).unwrap();
        let before = fs::read(task_dir.join("events.log")).ok();
        assert_eq!(before.is_some(), stage == "before_initial_head");
        assert!(!task_dir.join("head.json").exists());
        let reopened = FileTaskStore::open(store.root()).unwrap();
        assert!(reopened.load(&id).is_err());
        assert!(reopened.cancel(&id).is_err());
        assert!(reopened.submit(request).is_err());
        assert_eq!(fs::read(task_dir.join("events.log")).ok(), before);
        assert!(!task_dir.join("head.json").exists());
        assert!(
            reopened
                .submit(self::request("unrelated-after-partial"))
                .is_ok()
        );
    }
}

#[test]
fn record_lock_replacement_before_or_after_acquisition_prevents_publication() {
    for stage in ["record_lock_opened", "before_record_replay"] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let task = store.submit(request("replaced-record-lock")).unwrap();
        let task_dir = store.task_dir(&task.task_id).unwrap();
        let before = fs::read(task_dir.join("events.log")).unwrap();
        let lock = task_dir.join(super::RECORD_LOCK);
        at_boundary(stage, move || {
            fs::rename(&lock, lock.with_extension("old"))?;
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&lock)?;
            Ok(())
        });
        assert!(matches!(
            store.cancel(&task.task_id),
            Err(TaskError::UnsafePath(_))
        ));
        assert_eq!(fs::read(task_dir.join("events.log")).unwrap(), before);
        assert_eq!(store.load(&task.task_id).unwrap(), task);
    }
}

/// The host's owner presence and resident entrance directories sit beside
/// the Tasks (#445, #448): each is one exact reserved name, a private
/// directory of the store's owner, never a link or a file.
#[test]
fn host_entrance_directories_are_reserved_and_not_tasks() {
    use crate::store::{OWNER_PRESENCE_DIR, RESIDENT_DIR};
    use std::os::unix::fs::DirBuilderExt;
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = store.submit(request("beside-entrances")).unwrap();
    for name in [OWNER_PRESENCE_DIR, RESIDENT_DIR] {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(store.root().join(name))
            .unwrap();
        fs::write(store.root().join(name).join("state.json"), b"{}").unwrap();
    }
    assert_eq!(store.task_ids().unwrap(), vec![task.task_id.clone()]);
    assert_eq!(verified_tasks(&store), vec![task]);
    for kind in ["symlink", "file"] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let target = store.root().join(RESIDENT_DIR);
        match kind {
            "symlink" => symlink(&directory.0, &target).unwrap(),
            _ => fs::write(&target, b"not a directory").unwrap(),
        }
        assert!(store.task_ids().is_err(), "{kind}");
    }
    let directory = TestDirectory::new();
    let store = directory.store();
    fs::create_dir(store.root().join("residents")).unwrap();
    assert!(store.task_ids().is_err());
}

#[test]
fn maintenance_directory_rejects_aliases_files_and_external_writers() {
    use std::os::unix::fs::PermissionsExt;
    for kind in ["symlink", "file", "permissions"] {
        let directory = TestDirectory::new();
        let store = directory.store();
        let target = store.root().join(".maintenance");
        match kind {
            "symlink" => symlink(&directory.0, &target).unwrap(),
            "file" => fs::write(&target, b"not a directory").unwrap(),
            "permissions" => {
                fs::create_dir(&target).unwrap();
                fs::set_permissions(&target, fs::Permissions::from_mode(0o777)).unwrap();
            }
            _ => unreachable!(),
        }
        assert!(matches!(
            store.maintenance_dir(),
            Err(TaskError::UnsafePath(_))
        ));
        assert!(matches!(store.task_ids(), Err(TaskError::UnsafePath(_))));
    }
}

fn bounded_replay_budget(
    bytes: u64,
    stop: Arc<std::sync::atomic::AtomicBool>,
) -> crate::maintenance_budget::MaintenanceBudget {
    use crate::maintenance_budget::{MaintenanceBudget, MaintenanceLimits};
    MaintenanceBudget::new(
        MaintenanceLimits {
            max_tasks: 1,
            max_hash_bytes: bytes,
            max_entries: 100,
            max_duration: Duration::from_secs(10),
        },
        stop,
    )
}

#[test]
fn bounded_load_busy_and_initial_stop_do_not_read_or_hash_records() {
    use std::sync::atomic::AtomicBool;
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = store.submit(request("bounded-busy")).unwrap();
    let task_dir = store.task_directory(&task.task_id).unwrap();
    let held = store.record_lock(&task_dir).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let budget = bounded_replay_budget(16 << 20, stop.clone());
    let started = std::time::Instant::now();
    assert_eq!(
        store.load_bounded(&task.task_id, &budget),
        Err(TaskError::Busy)
    );
    assert!(started.elapsed() < Duration::from_secs(1));
    assert_eq!(budget.record()["hash_bytes"], 0);
    drop(held);
    stop.store(true, Ordering::SeqCst);
    let stopped = bounded_replay_budget(16 << 20, stop);
    assert!(matches!(
        store.load_bounded(&task.task_id, &stopped),
        Err(TaskError::Rejected(_))
    ));
    assert_eq!(stopped.record()["hash_bytes"], 0);
    assert_eq!(stopped.record()["entries"], 0);
}

#[test]
fn cancellation_ack_is_not_effect_termination_and_prevents_new_effects() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let running = executing(&store, "cancel-running");
    let requested = store.cancel(&running.task_id).unwrap();
    assert!(requested.cancel_requested);
    assert_eq!(requested.state, TaskState::Executing);
    assert_eq!(store.cancel(&running.task_id).unwrap(), requested);
    assert!(
        store
            .append(
                &running.task_id,
                requested.sequence,
                TaskEventV1::TaskCancelled
            )
            .is_err()
    );
    assert!(
        store
            .append(
                &running.task_id,
                requested.sequence,
                TaskEventV1::StepStarted { step: "new".into() }
            )
            .is_err()
    );
    let observed = store
        .append(
            &running.task_id,
            requested.sequence,
            TaskEventV1::ToolCompleted {
                step: "reproduce".into(),
                receipt: json!({"termination_observed": true, "exit_code": 143}),
            },
        )
        .unwrap();
    let cancelled = store
        .append(
            &running.task_id,
            observed.sequence,
            TaskEventV1::TaskCancelled,
        )
        .unwrap();
    assert_eq!(cancelled.state, TaskState::Cancelled);
    assert_eq!(store.cancel(&running.task_id).unwrap(), cancelled);
    assert!(
        store
            .append(
                &running.task_id,
                cancelled.sequence,
                TaskEventV1::TaskAdmitted
            )
            .is_err()
    );
}

#[test]
fn interrupted_effect_reopens_without_retry_and_can_only_be_explicitly_quarantined() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let running = executing(&store, "interrupted");
    let reopened = FileTaskStore::open(store.root()).unwrap();
    let same = reopened.load(&running.task_id).unwrap();
    assert_eq!(same, running);
    assert!(
        reopened
            .append(
                &same.task_id,
                same.sequence,
                TaskEventV1::StepStarted {
                    step: "reproduce".into()
                }
            )
            .is_err()
    );
    let quarantine = reopened
        .append(
            &same.task_id,
            same.sequence,
            TaskEventV1::TaskQuarantined {
                reason: "effect_outcome_unknown_after_restart".into(),
            },
        )
        .unwrap();
    assert_eq!(quarantine.state, TaskState::Quarantined);
    assert!(
        reopened
            .append(
                &same.task_id,
                quarantine.sequence,
                TaskEventV1::TaskAdmitted
            )
            .is_err()
    );
}

fn finish_measurement(
    store: &FileTaskStore,
    mut snapshot: TaskSnapshotV1,
    bytes: &[u8],
) -> TaskSnapshotV1 {
    let dir = store.task_dir(&snapshot.task_id).unwrap();
    write_private(&dir.join("verify.stdout"), bytes);
    for payload in [
        TaskEventV1::ToolCompleted {
            step: "reproduce".into(),
            receipt: json!({"exit_code":1}),
        },
        TaskEventV1::StepStarted {
            step: "verify".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "verify".into(),
            receipt: json!({"artifacts":[{"name":"verify.stdout","sha256":sha256(bytes),"bytes":bytes.len()}]}),
        },
        TaskEventV1::VerificationCompleted { passed: true },
        TaskEventV1::ApprovalRequested { review: json!({}) },
    ] {
        snapshot = store
            .append(&snapshot.task_id, snapshot.sequence, payload)
            .unwrap();
    }
    snapshot
}

fn supersede(source: &str, id: &str, sequence: u64, digest: &str) -> TaskEventV1 {
    TaskEventV1::VerificationSuperseded {
        original_sha256: source.into(),
        replacement_task: id.into(),
        replacement_sequence: sequence,
        replacement_sha256: digest.into(),
    }
}

fn correction_pair(store: &FileTaskStore) -> (TaskSnapshotV1, TaskSnapshotV1, TaskEventV1) {
    let old = finish_measurement(store, executing(store, "old"), b"old");
    let next = finish_measurement(store, executing(store, "new"), b"new");
    let event = supersede(
        &sha256(b"old"),
        &next.task_id,
        next.sequence,
        &sha256(b"new"),
    );
    (old, next, event)
}

#[test]
fn supersession_refuses_withdrawal_between_measurement_and_append() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let (old, next, event) = correction_pair(&store);
    let other = directory.store();
    let id = next.task_id.clone();
    // The caller already verified both measurements. Withdraw the replacement
    // in another open store as the original's append begins its strict read.
    at_boundary("before_record_replay", move || {
        assert_eq!(other.cancel(&id)?.state, TaskState::Cancelled);
        Ok(())
    });
    let result = store.append(&old.task_id, old.sequence, event);
    let reopened = directory.store();
    let cancelled = reopened.load(&next.task_id).unwrap();
    assert_eq!(cancelled.state, TaskState::Cancelled);
    assert!(matches!(result, Err(TaskError::Rejected(_))));
    // Even targeting the exact new sequence cannot reactivate a withdrawal.
    let inactive = supersede(
        &sha256(b"old"),
        &next.task_id,
        cancelled.sequence,
        &sha256(b"new"),
    );
    assert!(
        reopened
            .append(&old.task_id, old.sequence, inactive)
            .is_err()
    );
    assert_eq!(reopened.load(&old.task_id).unwrap(), old);
}

#[test]
fn supersession_requires_both_outputs_but_plain_withdrawal_does_not() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let (old, next, event) = correction_pair(&store);
    let attempt = || store.append(&old.task_id, old.sequence, event.clone());
    for task in [&old, &next] {
        let file = store.task_dir(&task.task_id).unwrap().join("verify.stdout");
        let original = fs::read(&file).unwrap();
        write_private(&file, b"bad");
        assert!(attempt().is_err());
        fs::remove_file(&file).unwrap();
        assert!(attempt().is_err());
        assert_eq!(directory.store().load(&old.task_id).unwrap(), old);
        write_private(&file, &original);
    }
    let dir = store.task_dir(&old.task_id).unwrap();
    fs::remove_file(dir.join("verify.stdout")).unwrap();
    assert_eq!(
        store.cancel(&old.task_id).unwrap().state,
        TaskState::Cancelled
    );
}

#[test]
fn supersession_replays_as_a_withdrawal_and_binds_both_verification_digests() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let snapshot = executing(&store, "old-index");
    let source = sha256(b"previous result");
    let replacement = sha256(b"corrected result");
    let next = finish_measurement(&store, executing(&store, "new-index"), b"corrected result");
    let other = &next.task_id;
    let seq = next.sequence;
    let valid = supersede(&source, other, seq, &replacement);
    assert!(
        store
            .append(&snapshot.task_id, snapshot.sequence, valid.clone())
            .is_err()
    );
    let snapshot = finish_measurement(&store, snapshot, b"previous result");
    let id = &snapshot.task_id;
    for bad in [
        supersede(&sha256(b"wrong source"), other, seq, &replacement),
        supersede(&source, id, seq, &replacement),
        supersede(&source, "unknown", seq, &replacement),
        supersede(&source, other, 0, &replacement),
        supersede(&source, other, seq, "bad"),
        supersede(&source, other, seq, &source),
        supersede(&source, &task_id_for_request("absent"), seq, &replacement),
        supersede(&source, other, seq - 1, &replacement),
        supersede(&source, other, seq, &sha256(b"wrong replacement")),
    ] {
        assert!(store.append(id, snapshot.sequence, bad).is_err());
    }
    let full = super::FULL_REPLAYS.with(|count| count.get());
    let readbacks = super::APPENDED_READBACKS.with(|count| count.get());
    let corrected = store.append(id, snapshot.sequence, valid.clone()).unwrap();
    assert_eq!(super::FULL_REPLAYS.with(|count| count.get()) - full, 2);
    assert_eq!(
        super::APPENDED_READBACKS.with(|count| count.get()) - readbacks,
        1
    );
    assert!(corrected.cancel_requested && corrected.state == TaskState::Cancelled);
    assert_eq!(corrected.evidence.last(), Some(&json!(valid)));
    let reopened = directory.store();
    assert_eq!(reopened.load(id).unwrap(), corrected);
    assert!(reopened.append(id, corrected.sequence, valid).is_err());
    let log = store.root().join(id).join("events.log");
    let text = fs::read_to_string(&log).unwrap();
    fs::write(log, text.replace(&replacement, &sha256(b"other result"))).unwrap();
    assert!(reopened.load(id).is_err());
}

#[test]
fn review_ready_replays_from_actual_events_and_never_self_approves() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let mut snapshot = executing(&store, "review");
    for event in [
        TaskEventV1::ToolCompleted {
            step: "reproduce".into(),
            receipt: json!({"exit_code": 1}),
        },
        TaskEventV1::FileMutationPrepared {
            patch_sha256: sha256(snapshot.request.proposal_diff().unwrap().as_bytes()),
        },
        TaskEventV1::StepStarted {
            step: "apply".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "apply".into(),
            receipt: json!({"exit_code": 0}),
        },
        TaskEventV1::StepStarted {
            step: "verify".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "verify".into(),
            receipt: json!({"exit_code": 0}),
        },
        TaskEventV1::VerificationCompleted { passed: true },
        TaskEventV1::ApprovalRequested {
            review: json!({"diff_sha256": "a".repeat(64), "remaining_issues": []}),
        },
    ] {
        snapshot = store
            .append(&snapshot.task_id, snapshot.sequence, event)
            .unwrap();
    }
    assert_eq!(snapshot.state, TaskState::AwaitingApproval);
    assert!(
        store
            .append(
                &snapshot.task_id,
                snapshot.sequence,
                TaskEventV1::TaskCompleted {
                    reflection: json!({"branch": "kagiroi/unapproved"}),
                }
            )
            .is_err(),
        "review-ready without a granted approval must not complete"
    );
    assert_eq!(
        FileTaskStore::open(store.root())
            .unwrap()
            .load(&snapshot.task_id)
            .unwrap(),
        snapshot
    );
    assert_eq!(
        store.cancel(&snapshot.task_id).unwrap().state,
        TaskState::Cancelled
    );
}

#[test]
fn task_ids_roots_and_store_files_reject_path_escape_symlink_and_hardlink() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let submitted = store.submit(request("paths")).unwrap();
    assert!(matches!(
        store.load("../outside"),
        Err(TaskError::UnsafePath(_))
    ));
    let path = store
        .task_dir(&submitted.task_id)
        .unwrap()
        .join("events.log");
    let linked = directory.0.join("hardlinked-events");
    fs::hard_link(&path, &linked).unwrap();
    assert!(matches!(
        store.load(&submitted.task_id),
        Err(TaskError::UnsafePath(_))
    ));
    fs::remove_file(linked).unwrap();
    let moved = path.with_file_name("original.log");
    fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    assert!(matches!(
        store.load(&submitted.task_id),
        Err(TaskError::UnsafePath(_))
    ));
    let root_link = directory.0.join("root-link");
    symlink(store.root(), &root_link).unwrap();
    assert!(matches!(
        FileTaskStore::open(root_link),
        Err(TaskError::UnsafePath(_))
    ));
}

#[test]
fn held_store_rejects_replaced_root_path() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let submitted = store.submit(request("replace-root")).unwrap();
    let moved = directory.0.join("old-tasks");
    fs::rename(store.root(), &moved).unwrap();
    fs::create_dir(store.root()).unwrap();
    assert!(matches!(
        store.load(&submitted.task_id),
        Err(TaskError::UnsafePath(_))
    ));
    assert!(matches!(
        store.submit(request("new")),
        Err(TaskError::UnsafePath(_))
    ));
}

#[test]
fn invalid_scope_and_unbounded_budget_are_rejected_before_task_creation() {
    let directory = TestDirectory::new();
    let store = directory.store();
    for bad in [
        "../other",
        "/absolute",
        ".git/config",
        "src/../other",
        "src//other",
        "./src",
        "src\\other",
    ] {
        let mut request = request("bad-scope");
        *explicit(&mut request).0 = vec![bad.into()];
        assert!(matches!(
            store.submit(request),
            Err(TaskError::InvalidRequest(_))
        ));
    }
    let mut unlimited = request("unlimited");
    unlimited.budget.max_output_bytes = u64::MAX;
    assert!(matches!(
        store.submit(unlimited),
        Err(TaskError::InvalidRequest(_))
    ));
    let mut retries = request("retries");
    retries.budget.max_attempts = 2;
    assert!(matches!(
        store.submit(retries),
        Err(TaskError::InvalidRequest(_))
    ));
    assert!(verified_tasks(&store).is_empty());
}

fn explicit(request: &mut CreateTaskRequestV1) -> (&mut Vec<String>, &mut String) {
    match &mut request.work {
        TaskWorkV1::ExplicitPatch {
            allowed_paths,
            proposal_diff,
            ..
        } => (allowed_paths, proposal_diff),
        TaskWorkV1::Agent { .. }
        | TaskWorkV1::GuestBuild { .. }
        | TaskWorkV1::ExternalResident { .. } => unreachable!("explicit-patch fixture"),
    }
}

#[test]
fn new_store_waits_for_legacy_publication_and_rejects_fence_replacement() {
    use std::os::fd::AsRawFd;
    let directory = TestDirectory::new();
    let store = directory.store();
    let root = store.root().to_path_buf();
    drop(store);
    let path = root.join(".task-store.lock");
    let legacy = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    assert_eq!(
        unsafe { libc::flock(legacy.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
        0
    );
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        done_tx.send(FileTaskStore::open(root)).unwrap();
    });
    started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    drop(legacy);
    let store = done_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap()
        .unwrap();
    handle.join().unwrap();
    let task = store.submit(request("fence-inode")).unwrap();
    fs::rename(&path, path.with_extension("old")).unwrap();
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    assert!(matches!(
        store.cancel(&task.task_id),
        Err(TaskError::UnsafePath(_))
    ));
}

// ---- #138 PR2-reader: records a newer writer makes, and this reader's verdicts.

fn write_private(path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write as _;
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .unwrap();
    file.write_all(bytes).unwrap();
    file.sync_all().unwrap();
}

/// One event as a newer writer appends it after `task`: an envelope chained
/// to the current record, whose next state only that writer's reducer knows.
pub(crate) fn newer_event(task: &TaskSnapshotV1, schema: &str, payload: Value) -> Value {
    let (id, sequence) = (&task.task_id, task.sequence + 1);
    json!({
        "schema": schema, "event_id": format!("{id}:{sequence}"), "task_id": id,
        "sequence": sequence, "correlation_id": task.request.request_id,
        "causation_id": format!("{id}:command:{sequence}"),
        "source_service": "kagiroi_task_runtime",
        "prior_state_digest": state_digest(Some(task)).unwrap(),
        "next_state_digest": sha256(format!("newer writer state {sequence}").as_bytes()),
        "evidence_refs": [], "payload": payload,
    })
}

/// Appends `lines` to a Task's log and publishes a `head_schema` head bound
/// to the new log, the way that writer's store publishes.
pub(crate) fn publish_as_newer_writer(
    dir: &std::path::Path,
    id: &str,
    lines: &[Value],
    head_schema: &str,
) {
    let log_path = dir.join("events.log");
    let mut log = fs::read(&log_path).unwrap_or_default();
    for line in lines {
        log.extend(serde_json::to_vec(line).unwrap());
        log.push(b'\n');
    }
    let state = lines.last().unwrap()["next_state_digest"]
        .as_str()
        .map_or_else(|| sha256(b"newer writer head"), str::to_string);
    let head = json!({
        "schema": head_schema, "task_id": id,
        "sequence": log.iter().filter(|byte| **byte == b'\n').count(),
        "state_digest": state, "log_sha256": sha256(&log), "log_bytes": log.len(),
    });
    if !dir.join(".record.lock").exists() {
        write_private(&dir.join(".record.lock"), b"");
    }
    write_private(&log_path, &log);
    write_private(&dir.join("head.json"), &serde_json::to_vec(&head).unwrap());
}

/// A request of a create schema this reader does not know, with fields a
/// newer writer might add. The schema is the reserved one, never assigned to
/// a format (#441 A18): create v4 is a known format now.
pub(crate) fn newer_request(request_id: &str, repository: &str) -> Value {
    json!({
        "schema": RESERVED_UNKNOWN_CREATE_SCHEMA, "request_id": request_id,
        "intent": "newer request intent that is never listed", "service": "sample",
        "source": {"repository": repository, "commit": "b".repeat(40)},
        "work": {"kind": "agent", "adapter": "codex_cli", "profile": "rust_cargo_test",
                 "path_scope": ["src"], "mode": "plan_only"},
        "follows": {"task_id": format!("task-{}", "c".repeat(64)), "review_sequence": 9},
        "budget": {"max_wall_time_ms": 1000, "max_output_bytes": 4096, "max_steps": 10, "max_attempts": 1},
    })
}

/// Creates a Task the way a newer writer submits one: its directory and a
/// first record of `request`.
pub(crate) fn submit_as_newer_writer(store: &FileTaskStore, request: Value) -> String {
    use std::os::unix::fs::PermissionsExt;
    let request_id = request["request_id"].as_str().unwrap().to_string();
    let id = task_id_for_request(&request_id);
    let dir = store.root().join(&id);
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    let first = json!({
        "schema": TASK_EVENT_SCHEMA, "event_id": format!("{id}:1"), "task_id": id,
        "sequence": 1, "correlation_id": request_id, "causation_id": format!("{id}:command:1"),
        "source_service": "kagiroi_task_runtime",
        "prior_state_digest": state_digest(None).unwrap(),
        "next_state_digest": sha256(b"newer writer state 1"),
        "evidence_refs": [], "payload": {"type": "task_submitted", "request": request},
    });
    publish_as_newer_writer(&dir, &id, &[first], TASK_HEAD_SCHEMA);
    id
}

/// The digests of a record's two files.
pub(crate) fn record_digests(dir: &std::path::Path) -> [String; 2] {
    ["events.log", "head.json"].map(|name| sha256(&fs::read(dir.join(name)).unwrap_or_default()))
}

#[test]
fn newer_writer_records_are_unsupported_kept_and_refused() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let normal = store.submit(request("still-verified")).unwrap();
    let dir = |id: &str| store.task_dir(id).unwrap();
    // A new event kind after a verified prefix.
    let kind = executing(&store, "newer-kind");
    let declined = json!({"type": "review_declined", "operation_id": "op-1"});
    let line = newer_event(&kind, TASK_EVENT_SCHEMA, declined);
    publish_as_newer_writer(
        &dir(&kind.task_id),
        &kind.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    // A newer envelope, whose shape this reader cannot know.
    let envelope = store.submit(request("newer-envelope")).unwrap();
    let line = json!({"schema": "kagiroi.task.event.v2", "task": envelope.task_id, "body": [1]});
    publish_as_newer_writer(
        &dir(&envelope.task_id),
        &envelope.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    // A newer create request as the first record.
    let created = submit_as_newer_writer(&store, newer_request("newer-request", "/elsewhere"));
    // A newer head over a v1 log.
    let head = store.submit(request("newer-head")).unwrap();
    let path = dir(&head.task_id).join("head.json");
    let mut newer: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    newer["schema"] = json!("kagiroi.task.head.v2");
    newer["checkpoint"] = json!({"generation": 2});
    write_private(&path, &serde_json::to_vec(&newer).unwrap());

    let expected: [(&str, &'static str, Option<u64>); 4] = [
        (&kind.task_id, "event_kind_unsupported", Some(kind.sequence)),
        (&envelope.task_id, "event_schema_unsupported", Some(1)),
        (&created, "request_schema_unsupported", None),
        (&head.task_id, "head_schema_unsupported", Some(1)),
    ];
    let before: Vec<_> = expected
        .iter()
        .map(|(id, ..)| record_digests(&dir(id)))
        .collect();
    let inventory: std::collections::BTreeMap<_, _> =
        store.inventory().unwrap().into_iter().collect();
    assert_eq!(inventory.len(), 5);
    assert_eq!(
        inventory[&normal.task_id],
        TaskReadability::Verified(normal.clone())
    );
    for (id, reason, readable_sequence) in expected {
        let verdict = TaskReadability::Unsupported {
            reason,
            readable_sequence,
        };
        assert_eq!(inventory[id], verdict, "{id}");
        assert_eq!(verdict.class(), Some(UnreadableClass::Unsupported));
        let refused = TaskError::Unsupported {
            reason,
            readable_sequence,
        };
        assert_eq!(refused.code(), "task_record_unsupported");
        assert_eq!(store.load(id), Err(refused.clone()), "{id}");
        assert_eq!(store.cancel(id), Err(refused.clone()), "{id}");
        assert_eq!(
            store.append(id, 1, TaskEventV1::TaskCancelled),
            Err(refused.clone())
        );
        assert_eq!(store.events(id, 0, 1), Err(refused.clone()));
    }
    // The same request again reaches no Task and writes nothing.
    assert!(matches!(
        store.submit(request("newer-head")),
        Err(TaskError::Unsupported { .. })
    ));
    let after: Vec<_> = expected
        .iter()
        .map(|(id, ..)| record_digests(&dir(id)))
        .collect();
    assert_eq!(before, after);
    // Every other Task keeps working.
    assert_eq!(
        store.cancel(&normal.task_id).unwrap().state,
        TaskState::Cancelled
    );
}

#[test]
fn unknown_fields_under_a_known_schema_are_corrupt_never_unsupported() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let dir = |id: &str| store.task_dir(id).unwrap();
    let mut cases = Vec::new();
    // Added fields under known kinds: a fieldless one and one with fields.
    for (name, payload) in [
        (
            "fieldless",
            json!({"type": "task_cancelled", "follow_up": "op-1"}),
        ),
        (
            "with-fields",
            json!({"type": "task_failed", "reason": "x", "follow_up": "op-1"}),
        ),
    ] {
        let task = store.submit(request(name)).unwrap();
        let line = newer_event(&task, TASK_EVENT_SCHEMA, payload);
        publish_as_newer_writer(
            &dir(&task.task_id),
            &task.task_id,
            &[line],
            TASK_HEAD_SCHEMA,
        );
        cases.push((task.task_id, "event_decode_failed"));
    }
    // Added request fields under the known create schema.
    for field in ["follows", "work"] {
        let mut added = serde_json::to_value(request(&format!("request-{field}"))).unwrap();
        if field == "work" {
            added["work"]["mode"] = json!("plan_only");
        } else {
            added["follows"] = json!({"task_id": "task-x"});
        }
        cases.push((submit_as_newer_writer(&store, added), "event_decode_failed"));
    }
    // An added envelope field around a kind this reader does not know.
    let task = store.submit(request("envelope-field")).unwrap();
    let mut line = newer_event(&task, TASK_EVENT_SCHEMA, json!({"type": "review_declined"}));
    line["operation_id"] = json!("op-1");
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    cases.push((task.task_id, "event_decode_failed"));
    // An added field in a known head.
    let task = store.submit(request("head-field")).unwrap();
    let path = dir(&task.task_id).join("head.json");
    let mut head: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    head["checkpoint"] = json!(1);
    write_private(&path, &serde_json::to_vec(&head).unwrap());
    cases.push((task.task_id, "head_decode_failed"));

    for (id, reason) in cases {
        let before = record_digests(&dir(&id));
        let verdict = store.readability(&id).unwrap();
        assert_eq!(verdict, TaskReadability::Corrupt { reason }, "{id}");
        assert_eq!(verdict.class(), Some(UnreadableClass::Corrupt));
        assert_eq!(store.load(&id), Err(TaskError::Corrupt(reason.into())));
        assert!(store.cancel(&id).is_err());
        assert_eq!(record_digests(&dir(&id)), before, "{id}");
    }
}

#[test]
fn torn_tampered_or_unbound_records_are_corrupt() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let dir = |id: &str| store.task_dir(id).unwrap();
    let mut cases: Vec<(String, &'static str)> = Vec::new();
    // Truncated: the last record has no line end.
    let task = store.submit(request("truncated")).unwrap();
    let log = dir(&task.task_id).join("events.log");
    let bytes = fs::read(&log).unwrap();
    write_private(&log, &bytes[..bytes.len() - 1]);
    cases.push((task.task_id, "event_log_truncated"));
    // A changed request: its recorded digests no longer follow.
    let task = store.submit(request("tampered")).unwrap();
    let log = dir(&task.task_id).join("events.log");
    let mut event: Value = serde_json::from_slice(&fs::read(&log).unwrap()).unwrap();
    event["payload"]["request"]["intent"] = json!("replaced");
    let mut changed = serde_json::to_vec(&event).unwrap();
    changed.push(b'\n');
    write_private(&log, &changed);
    cases.push((task.task_id, "event_identity_mismatch"));
    // A newer event whose bytes changed after its head was published.
    let task = store.submit(request("unbound-log")).unwrap();
    let line = newer_event(
        &task,
        TASK_EVENT_SCHEMA,
        json!({"type": "review_declined", "n": 1}),
    );
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    let log = dir(&task.task_id).join("events.log");
    let bytes = fs::read(&log).unwrap();
    let at = bytes.windows(5).rposition(|w| w == b"\"n\":1").unwrap();
    let mut changed = bytes.clone();
    changed[at + 4] = b'2';
    write_private(&log, &changed);
    cases.push((task.task_id, "head_log_mismatch"));
    // A newer event whose head names another sequence.
    let task = store.submit(request("unbound-head")).unwrap();
    let line = newer_event(&task, TASK_EVENT_SCHEMA, json!({"type": "review_declined"}));
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    let path = dir(&task.task_id).join("head.json");
    let mut head: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    head["sequence"] = json!(9);
    write_private(&path, &serde_json::to_vec(&head).unwrap());
    cases.push((task.task_id, "head_log_mismatch"));
    // A newer event that does not continue this Task's digest chain.
    let task = store.submit(request("unchained")).unwrap();
    let mut line = newer_event(&task, TASK_EVENT_SCHEMA, json!({"type": "review_declined"}));
    line["prior_state_digest"] = json!(sha256(b"another state"));
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    cases.push((task.task_id, "event_identity_mismatch"));
    // A line that is not JSON after a newer event.
    let task = store.submit(request("garbage-after")).unwrap();
    let line = newer_event(&task, TASK_EVENT_SCHEMA, json!({"type": "review_declined"}));
    let garbage = json!("placeholder");
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line, garbage],
        TASK_HEAD_SCHEMA,
    );
    let log = dir(&task.task_id).join("events.log");
    let mut bytes = fs::read(&log).unwrap();
    let end = bytes.len() - "\"placeholder\"\n".len();
    bytes.truncate(end);
    bytes.extend_from_slice(b"{not json\n");
    publish_bound_head(&dir(&task.task_id), &task.task_id, &bytes);
    cases.push((task.task_id, "event_not_json"));
    // A schema of no family this reader knows.
    let task = store.submit(request("other-family")).unwrap();
    let line = newer_event(&task, "kagiroi.other.event.v1", json!({"type": "x"}));
    publish_as_newer_writer(
        &dir(&task.task_id),
        &task.task_id,
        &[line],
        TASK_HEAD_SCHEMA,
    );
    cases.push((task.task_id, "event_schema_unrecognized"));
    // A head that is gone after the log was published.
    let task = store.submit(request("headless")).unwrap();
    fs::remove_file(dir(&task.task_id).join("head.json")).unwrap();
    cases.push((task.task_id, "head_missing"));

    for (id, reason) in &cases {
        let before = record_digests(&dir(id));
        assert_eq!(
            store.readability(id).unwrap(),
            TaskReadability::Corrupt { reason },
            "{id}"
        );
        assert!(store.cancel(id).is_err());
        assert_eq!(record_digests(&dir(id)), before, "{id}");
    }
    // A directory left without any record: a submission never published.
    let orphan = task_id_for_request("orphan");
    fs::create_dir(store.root().join(&orphan)).unwrap();
    fs::set_permissions(
        store.root().join(&orphan),
        std::os::unix::fs::PermissionsExt::from_mode(0o700),
    )
    .unwrap();
    let inventory: std::collections::BTreeMap<_, _> =
        store.inventory().unwrap().into_iter().collect();
    assert_eq!(inventory.len(), cases.len() + 1);
    assert_eq!(
        inventory[&orphan],
        TaskReadability::Corrupt {
            reason: "missing_submission"
        }
    );
    for (id, reason) in &cases {
        assert_eq!(inventory[id], TaskReadability::Corrupt { reason }, "{id}");
    }
}

/// Rewrites a head bound to `log` as written, with an arbitrary state.
fn publish_bound_head(dir: &std::path::Path, id: &str, log: &[u8]) {
    write_private(&dir.join("events.log"), log);
    let head = json!({
        "schema": TASK_HEAD_SCHEMA, "task_id": id,
        "sequence": log.iter().filter(|byte| **byte == b'\n').count(),
        "state_digest": sha256(b"any"), "log_sha256": sha256(log), "log_bytes": log.len(),
    });
    write_private(&dir.join("head.json"), &serde_json::to_vec(&head).unwrap());
}

/// #138 PR2-reader review: a record file missing inside an existing Task is a
/// missing record on every read path, waiting or not, and a fresh index lists
/// it; only the Task directory itself being gone is `NotFound`. A creator that
/// is really publishing its first record is `Busy`, never corrupt.
#[test]
fn a_missing_record_file_is_corrupt_on_every_read_path_and_a_live_creator_is_busy() {
    use crate::index::{RecordIntegrity, TaskIndex};
    use crate::maintenance_budget::MaintenanceBudget;
    let directory = TestDirectory::new();
    let store = directory.store();
    let dir = |id: &str| store.task_dir(id).unwrap();
    let normal = store.submit(request("missing-normal")).unwrap();
    let mut cases = Vec::new();
    for (name, files, reason) in [
        ("missing-log", &["events.log"][..], "event_log_missing"),
        ("missing-head", &["head.json"][..], "head_missing"),
        (
            "missing-both",
            &["events.log", "head.json"][..],
            "missing_submission",
        ),
    ] {
        let task = store.submit(request(name)).unwrap();
        for file in files {
            fs::remove_file(dir(&task.task_id).join(file)).unwrap();
        }
        cases.push((task.task_id, reason));
    }
    // An orphan: the first publication stopped after its log, before its head.
    let orphan = request("missing-orphan");
    let orphan_id = task_id_for_request(&orphan.request_id);
    at_boundary("before_initial_head", || {
        Err(TaskError::Rejected("injected_initial_failure".into()))
    });
    assert!(store.submit(orphan).is_err());
    cases.push((orphan_id, "head_missing"));

    let budget = MaintenanceBudget::default();
    for (id, reason) in &cases {
        let before = record_digests(&dir(id));
        let corrupt = TaskError::Corrupt(reason.to_string());
        assert_eq!(
            store.readability(id).unwrap(),
            TaskReadability::Corrupt { reason },
            "{id}"
        );
        assert_eq!(store.load(id), Err(corrupt.clone()), "{id}");
        assert_eq!(
            store.load_bounded(id, &budget),
            Err(corrupt.clone()),
            "{id}"
        );
        assert_eq!(store.read_task_after(id, None).err(), Some(corrupt.clone()));
        assert_eq!(store.cancel(id), Err(corrupt.clone()), "{id}");
        assert!(store.task_stamp(id).is_ok(), "{id}");
        assert_eq!(record_digests(&dir(id)), before, "{id}");
    }
    assert_eq!(
        store.load(&task_id_for_request("never-submitted")),
        Err(TaskError::NotFound)
    );
    assert!(matches!(
        store.task_stamp(&task_id_for_request("never-submitted")),
        Err(TaskError::NotFound)
    ));
    assert_eq!(store.inventory().unwrap().len(), cases.len() + 1);
    // A fresh index lists each of them, once.
    let mut index = TaskIndex::new(store.clone());
    index.refresh().unwrap();
    assert_eq!(
        index.get(&normal.task_id).unwrap().integrity,
        RecordIntegrity::Verified
    );
    for (id, reason) in &cases {
        let entry = index.get(id).expect("listed");
        assert!(entry.snapshot.is_none(), "{id}");
        assert_eq!(entry.integrity.class(), Some(UnreadableClass::Corrupt));
        assert_eq!(entry.integrity.to_json()["reason"], *reason, "{id}");
    }
    let generation = index.generation();
    assert!(!index.refresh().unwrap());
    assert_eq!(index.generation(), generation);

    // A creator before its record lock (it holds the reservation) and one
    // writing its first record (it holds the record lock).
    for stage in ["submission_directory_created", "before_initial_head"] {
        let name = format!("live-creator-{stage}");
        let id = task_id_for_request(&name);
        let (paused_tx, paused_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let creator_store = store.clone();
        let creator_name = name.clone();
        let creator = std::thread::spawn(move || {
            at_boundary(stage, move || {
                paused_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                Ok(())
            });
            creator_store.submit(request(&creator_name))
        });
        paused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let started = std::time::Instant::now();
        assert_eq!(
            store.load_bounded(&id, &budget),
            Err(TaskError::Busy),
            "{stage}"
        );
        assert!(
            matches!(store.read_task_after(&id, None), Err(TaskError::Busy)),
            "{stage}"
        );
        index.refresh().unwrap();
        assert!(index.get(&id).is_none(), "{stage}");
        assert!(started.elapsed() < Duration::from_secs(2), "{stage}");
        release_tx.send(()).unwrap();
        let task = creator.join().unwrap().unwrap();
        assert_eq!(store.load(&id).unwrap(), task);
        index.refresh().unwrap();
        assert_eq!(index.get(&id).unwrap().integrity, RecordIntegrity::Verified);
    }
}

// #239: a store file replaced between its open and the check of its
// descriptor (link count 0) is opened again, not refused as unsafe.

/// A private Task directory with a published `head.json`.
fn head_directory(directory: &TestDirectory) -> (Arc<fs::File>, super::HeadV1) {
    use std::os::unix::fs::PermissionsExt;
    let path = directory.0.join("task");
    fs::create_dir(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    let held = Arc::new(fs::File::open(&path).unwrap());
    let head: super::HeadV1 = serde_json::from_value(json!({
        "schema": "x", "task_id": "t", "sequence": 0,
        "state_digest": "", "log_sha256": "", "log_bytes": 0
    }))
    .unwrap();
    super::atomic_head(&held, &head, false).unwrap();
    (held, head)
}

/// Replaces `name` in `directory` with a new private file holding `bytes`.
fn replace_named(directory: &std::path::Path, name: &str, bytes: &[u8]) {
    use std::io::Write as _;
    let temporary = directory.join(format!(".replace-{name}"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .unwrap();
    file.write_all(bytes).unwrap();
    fs::rename(&temporary, directory.join(name)).unwrap();
}

/// A name replaced once after its open is opened again, and the new file is
/// the one returned, after every check. A name replaced after every open is
/// refused with the fixed reason after the bound, not retried forever and
/// not read as safe, absent or unsafe.
#[test]
fn a_replaced_store_file_is_opened_again_up_to_a_bound() {
    use std::io::Read as _;
    let directory = TestDirectory::new();
    let (held, _) = head_directory(&directory);
    let path = directory.0.join("task");
    let opens = std::rc::Rc::new(std::cell::Cell::new(0usize));
    let replace_first = {
        let (path, opens) = (path.clone(), opens.clone());
        move |name: &str| {
            if name == "head.json" {
                opens.set(opens.get() + 1);
                if opens.get() == 1 {
                    replace_named(&path, name, b"replacement");
                }
            }
        }
    };
    super::set_after_store_open(Some(Box::new(replace_first)));
    let opened = super::open_file_at(&held, "head.json", libc::O_RDONLY);
    super::set_after_store_open(None);
    let mut text = String::new();
    opened.unwrap().read_to_string(&mut text).unwrap();
    assert_eq!(text, "replacement");
    assert_eq!(opens.get(), 2);

    opens.set(0);
    let replace_always = {
        let (path, opens) = (path.clone(), opens.clone());
        move |name: &str| {
            if name == "head.json" {
                opens.set(opens.get() + 1);
                replace_named(&path, name, b"again");
            }
        }
    };
    super::set_after_store_open(Some(Box::new(replace_always)));
    let refused = super::published(&held);
    super::set_after_store_open(None);
    assert_eq!(
        refused,
        Err(TaskError::Io(super::STORE_FILE_REPLACED_DURING_OPEN.into()))
    );
    assert_eq!(opens.get(), super::REPLACED_DURING_OPEN_RETRIES + 1);

    // An open that may create is not repeated: it could create a second file.
    opens.set(0);
    let replace_lock = {
        let (path, opens) = (path.clone(), opens.clone());
        move |name: &str| {
            if name == "lock" {
                opens.set(opens.get() + 1);
                replace_named(&path, name, b"");
            }
        }
    };
    super::set_after_store_open(Some(Box::new(replace_lock)));
    let created = super::open_file_at(&held, "lock", libc::O_RDWR | libc::O_CREAT);
    super::set_after_store_open(None);
    assert_eq!(
        created.err(),
        Some(TaskError::Io(super::STORE_FILE_REPLACED_DURING_OPEN.into()))
    );
    assert_eq!(opens.get(), 1);
}

#[test]
fn tampered_event_digest_or_duplicate_sequence_is_rejected() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let submitted = store.submit(request("tamper")).unwrap();
    let path = store
        .task_dir(&submitted.task_id)
        .unwrap()
        .join("events.log");
    let original = fs::read(&path).unwrap();
    let mut event: serde_json::Value = serde_json::from_slice(&original).unwrap();
    event["payload"]["request"]["intent"] = json!("replaced");
    let mut changed = serde_json::to_vec(&event).unwrap();
    changed.push(b'\n');
    fs::write(&path, changed).unwrap();
    assert!(matches!(
        store.load(&submitted.task_id),
        Err(TaskError::Corrupt(_))
    ));
    let mut duplicate = original.clone();
    duplicate.extend_from_slice(&original);
    fs::write(&path, duplicate).unwrap();
    assert!(matches!(
        store.load(&submitted.task_id),
        Err(TaskError::Corrupt(_))
    ));
}

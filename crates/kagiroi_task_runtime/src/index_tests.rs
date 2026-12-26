use super::*;
use crate::store::FileTaskStore;
use std::fs;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static TEST_ID: AtomicU64 = AtomicU64::new(1);

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Self {
        let parent = fs::canonicalize(std::env::temp_dir()).unwrap();
        let path = parent.join(format!(
            "kagiroi-task-index-{}-{}",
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
        schema: TASK_CREATE_SCHEMA.into(),
        request_id: id.into(),
        intent: "表示用の索引を確認する".into(),
        service: "sample".into(),
        source: SourceIdentityV1 {
            repository: "/source/repository".into(),
            commit: "a".repeat(40),
        },
        work: TaskWorkV1::ExplicitPatch {
            allowed_paths: vec!["src/value.py".into()],
        proposal_diff: "diff --git a/src/value.py b/src/value.py\n--- a/src/value.py\n+++ b/src/value.py\n@@ -1 +1 @@\n-x = 0\n+x = 1\n".into(),
        verification: CommandSpecV1 {
            program: "/usr/bin/python3".into(),
            args: vec!["test.py".into()],
        },
            expected_failure_exit: 1,
        },
        budget: TaskBudgetV1 {
            max_wall_time_ms: 1000,
            max_output_bytes: 4096,
            max_steps: 10,
            max_attempts: 1,
        },
    }
}

/// A Task with a receipt-bearing step, so the digest covers nested values.
fn running(store: &FileTaskStore, id: &str) -> TaskSnapshotV1 {
    let mut task = store.submit(request(id)).unwrap();
    for event in [
        TaskEventV1::TaskAdmitted,
        TaskEventV1::WorkspaceCreated {
            path: "/owned/workspace".into(),
        },
        TaskEventV1::StepStarted {
            step: "source-head".into(),
        },
        TaskEventV1::ToolCompleted {
            step: "source-head".into(),
            receipt: serde_json::json!({"outcome": "exited", "exit_code": 0, "elapsed_ms": 3, "child_reaped": true}),
        },
    ] {
        task = store.append(&task.task_id, task.sequence, event).unwrap();
    }
    task
}

#[test]
fn an_idle_refresh_replays_nothing_and_an_append_replays_only_new_records() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let tasks: Vec<_> = (0..3)
        .map(|n| running(&store, &format!("idle-{n}")))
        .collect();
    let total: u64 = tasks.iter().map(|task| task.sequence).sum();
    let mut index = TaskIndex::new(store.clone());
    assert!(index.refresh().unwrap());
    assert_eq!(index.records_replayed(), total);
    let generation = index.generation();
    for _ in 0..5 {
        assert!(!index.refresh().unwrap());
    }
    assert_eq!(index.records_replayed(), total);
    assert_eq!(index.generation(), generation);

    let first = &tasks[0];
    let appended = store
        .append(
            &first.task_id,
            first.sequence,
            TaskEventV1::StepStarted {
                step: "source-status".into(),
            },
        )
        .unwrap();
    assert!(index.refresh().unwrap());
    assert_eq!(index.records_replayed(), total + 1);
    assert!(index.generation() > generation);
    let entry = index.get(&first.task_id).unwrap();
    assert_eq!(entry.integrity, RecordIntegrity::Verified);
    assert_eq!(entry.snapshot.as_deref(), Some(&appended));
    // The projection equals a strict replay of the same record.
    assert_eq!(
        entry.snapshot.as_deref(),
        Some(&store.load(&first.task_id).unwrap())
    );
}

#[test]
fn stale_verified_refresh_cannot_overwrite_a_newer_publication() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = running(&store, "newer-publication");
    let mut index = TaskIndex::new(store.clone());
    index.refresh().unwrap();
    let started = store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::StepStarted {
                step: "source-status".into(),
            },
        )
        .unwrap();
    let stale = index
        .prepare_task_refresh(&task.task_id)
        .unwrap()
        .verify()
        .unwrap();
    let newer = store.append(&task.task_id, started.sequence, TaskEventV1::ToolCompleted {
        step: "source-status".into(),
        receipt: serde_json::json!({"outcome":"exited", "exit_code":0, "child_reaped":true}),
    }).unwrap();
    assert!(index.refresh_task(&task.task_id).unwrap());
    let generation = index.generation();
    assert!(!index.publish_refresh(stale));
    assert_eq!(index.generation(), generation);
    assert_eq!(
        index.get(&task.task_id).unwrap().snapshot.as_deref(),
        Some(&newer)
    );
}

/// #441: a projection the refresh kept while a reader held the record is not
/// current until a refresh reads the written record, so the owner's view of
/// the Task reads it again instead of answering it.
#[test]
fn a_projection_kept_while_the_record_was_held_is_not_current() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = running(&store, "held-record-currency");
    let mut index = TaskIndex::new(store.clone());
    index.refresh().unwrap();
    assert!(index.is_current(&task.task_id));
    let written = store
        .append(
            &task.task_id,
            task.sequence,
            TaskEventV1::StepStarted {
                step: "source-status".into(),
            },
        )
        .unwrap();
    assert!(
        !index.is_current(&task.task_id),
        "behind the written record"
    );
    let reader = store.hold_record_for_test(&task.task_id);
    assert!(!index.refresh_task(&task.task_id).unwrap());
    assert!(
        !index.is_current(&task.task_id),
        "kept while a reader held the record"
    );
    drop(reader);
    assert!(index.refresh_task(&task.task_id).unwrap());
    assert!(index.is_current(&task.task_id));
    assert_eq!(
        index.get(&task.task_id).unwrap().snapshot.as_deref(),
        Some(&written)
    );
    // A Task the store does not hold is current while it is not projected.
    assert!(index.is_current(&format!("task-{}", "0".repeat(64))));
}

#[test]
fn a_rewritten_record_is_replayed_in_full_and_shown_as_last_verified() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = running(&store, "tamper");
    let mut index = TaskIndex::new(store.clone());
    index.refresh().unwrap();
    let replayed = index.records_replayed();
    let verified_bytes = index.get(&task.task_id).unwrap().bytes.clone();
    // Same length, one byte changed inside the first (already verified) record.
    let log = store.root().join(&task.task_id).join("events.log");
    let bytes = fs::read(&log).unwrap();
    let at = bytes
        .windows(4)
        .position(|w| w == &"表示".as_bytes()[..4])
        .expect("intent bytes in the first record");
    let mut file = fs::OpenOptions::new().write(true).open(&log).unwrap();
    file.seek(SeekFrom::Start(at as u64 + 3)).unwrap();
    file.write_all(&[bytes[at + 3] ^ 0x01]).unwrap();
    file.sync_all().unwrap();

    assert!(index.refresh().unwrap());
    let entry = index.get(&task.task_id).unwrap();
    assert!(Arc::ptr_eq(&entry.bytes, &verified_bytes));
    assert_eq!(
        entry.integrity,
        RecordIntegrity::Unverifiable {
            error: "task_store_corrupt",
            class: UnreadableClass::Corrupt,
            reason: "event_identity_mismatch".into(),
            last_verified_sequence: Some(task.sequence),
            readable_sequence: None,
        }
    );
    assert_eq!(
        entry.snapshot.as_ref().map(|s| s.sequence),
        Some(task.sequence)
    );
    let summary = task_summary(entry.snapshot.as_deref().unwrap(), &entry.integrity);
    assert_eq!(summary["record_integrity"]["status"], "unverifiable");
    assert_eq!(
        summary["record_integrity"]["snapshot_role"],
        "last_verified_record"
    );
    assert!(store.load(&task.task_id).is_err());
    // The broken record is not retried until its files change again.
    let after = index.records_replayed();
    assert!(after >= replayed);
    assert!(!index.refresh().unwrap());
    assert_eq!(index.records_replayed(), after);
}

#[test]
fn the_intent_may_span_lines_but_identifiers_may_not() {
    let mut multi = request("multi-line");
    multi.intent = "目的: 範囲外を丸める\n変更: src/lib.rs\r\n制約:\t依存を追加しない".into();
    assert!(validate_request(&multi).is_ok());
    for (field, value) in [
        ("intent", "bell\u{7}"),
        ("intent", " \n\t "),
        ("request_id", "a\nb"),
        ("service", "a\tb"),
    ] {
        let mut bad = request("bad");
        match field {
            "intent" => bad.intent = value.into(),
            "request_id" => bad.request_id = value.into(),
            _ => bad.service = value.into(),
        }
        assert!(validate_request(&bad).is_err(), "{field}: {value:?}");
    }
}

#[test]
fn a_verified_task_whose_record_files_vanish_stays_visible_as_unverifiable() {
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = running(&store, "files-missing");
    let mut index = TaskIndex::new(store.clone());
    index.refresh().unwrap();
    let head = store.root().join(&task.task_id).join("head.json");
    let kept = fs::read(&head).unwrap();
    fs::remove_file(&head).unwrap();
    assert!(index.refresh().unwrap());
    let entry = index.get(&task.task_id).expect("still listed");
    assert_eq!(
        entry.integrity,
        RecordIntegrity::Unverifiable {
            error: "task_store_corrupt",
            class: UnreadableClass::Corrupt,
            reason: "head_missing".into(),
            last_verified_sequence: Some(task.sequence),
            readable_sequence: None,
        }
    );
    assert_eq!(
        entry.snapshot.as_ref().map(|s| s.sequence),
        Some(task.sequence)
    );
    let generation = index.generation();
    assert!(!index.refresh().unwrap());
    assert_eq!(
        index.generation(),
        generation,
        "a missing file is not re-reported on every refresh"
    );
    // Restoring the file makes the record verifiable again.
    fs::write(&head, kept).unwrap();
    fs::set_permissions(&head, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    assert!(index.refresh().unwrap());
    assert_eq!(
        index.get(&task.task_id).unwrap().integrity,
        RecordIntegrity::Verified
    );
}

/// Reader hardening before a second agent adapter exists (#180): a record
/// that names an adapter this build does not have keeps its bytes and its
/// digests, so a store that holds one still opens under this build. A name
/// that is not a plain identifier is not a request at all.
#[test]
fn a_record_of_an_unknown_adapter_reads_back_with_its_bytes_and_digest() {
    let wire = |adapter: &str| {
        format!(
            "{{\"schema\":\"{TASK_CREATE_SCHEMA}\",\"request_id\":\"other-adapter\",\"intent\":\"change the greeting\",\"service\":\"kagiroi\",\
             \"source\":{{\"repository\":\"/repo\",\"commit\":\"{}\"}},\
             \"work\":{{\"kind\":\"agent\",\"adapter\":\"{adapter}\",\"profile\":\"rust_cargo_test\",\"path_scope\":[\"src\"],\
             \"model\":{{\"id\":\"model-a\",\"reasoning_effort\":\"high\",\"origin\":\"picked\"}}}},\
             \"budget\":{{\"max_wall_time_ms\":600000,\"max_output_bytes\":1048576,\"max_steps\":64,\"max_attempts\":1}}}}",
            "a".repeat(40)
        )
    };
    // The Codex adapter is the same value it always was.
    let codex: CreateTaskRequestV1 = serde_json::from_str(&wire("codex_cli")).unwrap();
    assert_eq!(serde_json::to_string(&codex).unwrap(), wire("codex_cli"));
    let TaskWorkV1::Agent { adapter, .. } = &codex.work else {
        panic!("agent work")
    };
    assert_eq!(*adapter, AgentAdapterV1::CodexCli);

    let other: CreateTaskRequestV1 = serde_json::from_str(&wire("claude_agent_sdk")).unwrap();
    assert_eq!(
        serde_json::to_string(&other).unwrap(),
        wire("claude_agent_sdk")
    );
    let TaskWorkV1::Agent { adapter, .. } = &other.work else {
        panic!("agent work")
    };
    assert_eq!(adapter.as_str(), "claude_agent_sdk");
    assert_ne!(*adapter, AgentAdapterV1::CodexCli);
    assert!(validate_request(&other).is_ok());

    // Stored, reloaded and replayed: the same record, the same digests.
    let directory = TestDirectory::new();
    let store = directory.store();
    let task = store.submit(other.clone()).unwrap();
    let reopened = FileTaskStore::open(directory.0.join("tasks")).unwrap();
    let loaded = reopened.load(&task.task_id).unwrap();
    assert_eq!(loaded.request, other);
    assert_eq!(
        state_digest(Some(&loaded)).unwrap(),
        state_digest(Some(&task)).unwrap()
    );
    assert_eq!(reopened.inventory().unwrap().len(), 1);
    let summary = task_summary(&loaded, &RecordIntegrity::Verified);
    assert_eq!(summary["request"]["work"]["adapter"], "claude_agent_sdk");

    // Not an identifier: not a request.
    for name in ["-x", "", "Claude", "a b", &"a".repeat(65)] {
        assert!(
            serde_json::from_str::<CreateTaskRequestV1>(&wire(name)).is_err(),
            "{name:?}"
        );
    }
}

#[test]
fn prepared_refresh_is_bound_to_its_index_instance() {
    let directory = TestDirectory::new();
    let store = directory.store();
    running(&store, "index-binding");
    let first = TaskIndex::new(store.clone());
    let prepared = first.prepare_refresh().verify().unwrap();
    let mut other = TaskIndex::new(store);
    assert!(!other.publish_refresh(prepared));
    assert_eq!(other.tasks().count(), 0);
    assert!(other.refresh().unwrap());
}

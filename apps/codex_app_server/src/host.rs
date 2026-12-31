//! Bounded, loopback-only adapter for the shared host diagnostic Task runtime.
//!
//! This is a product API for local repair review. It is neither the guest
//! transport nor an MCP Events subscription or delivery implementation.

use kagiroi_task_runtime::codex::ModelCatalog;
use kagiroi_task_runtime::index::{RecordIntegrity, TaskIndex, task_summary};
use kagiroi_task_runtime::maintenance_budget::{MaintenanceBudget, MaintenanceLimits};
// Owner presence (WebAuthn passkeys) for owner-only entrances (#445): the
// checks and the credential store; this file owns only their HTTP entrances.
#[cfg(test)]
use kagiroi_task_runtime::model::TaskEventV1;
use kagiroi_task_runtime::model::{
    AgentAdapterV1, CreateTaskRequestV1, MAX_PROPOSAL_DIFF_BYTES, MAX_REQUEST_BYTES, TaskError,
    TaskSnapshotV1, TaskState, TaskWorkV1, UnreadableClass, VerificationProfileV1,
    task_id_for_request, validate_request_at,
};
use kagiroi_task_runtime::presence;
use kagiroi_task_runtime::resident;
use kagiroi_task_runtime::runner;
use kagiroi_task_runtime::store::TaskReadability;
mod maintenance {
    //! One owned maintenance thread and one coalesced pending request. This worker
    //! never owns the HTTP index. Shutdown joins it before the server lease drops.
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};

    #[derive(Default)]
    struct State {
        pending: bool,
        running: bool,
        stopping: bool,
        started: u64,
        completed: u64,
        last: Option<Value>,
        failed: Option<String>,
        finished: bool,
        owner_initialization_failed: bool,
    }
    struct Shared {
        state: Mutex<State>,
        wake: Condvar,
        stop: Arc<AtomicBool>,
    }
    pub(super) struct MaintenanceWorker {
        shared: Arc<Shared>,
        worker: Option<JoinHandle<()>>,
    }
    impl MaintenanceWorker {
        pub(super) fn start(
            sweep: impl FnMut(Arc<AtomicBool>) -> Value + Send + 'static,
        ) -> Result<Self, String> {
            Self::start_with_factory(move || sweep)
        }
        // Only the factory crosses the thread boundary: an owner that is not
        // Send is created and retained on the worker thread itself.
        pub(super) fn start_with_factory<S>(
            factory: impl FnOnce() -> S + Send + 'static,
        ) -> Result<Self, String>
        where
            S: FnMut(Arc<AtomicBool>) -> Value + 'static,
        {
            let shared = Arc::new(Shared {
                state: Mutex::new(State::default()),
                wake: Condvar::new(),
                stop: Arc::new(AtomicBool::new(false)),
            });
            let owned = shared.clone();
            let worker = thread::Builder::new()
                .name("task-maintenance".into())
                .spawn(move || {
                    let mut sweep =
                        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(factory)) {
                            Ok(owner) => owner,
                            Err(_) => {
                                let mut state =
                                    owned.state.lock().unwrap_or_else(|e| e.into_inner());
                                state.failed =
                                    Some("maintenance_owner_initialization_panicked".into());
                                state.owner_initialization_failed = true;
                                state.stopping = true;
                                state.finished = true;
                                state.pending = false;
                                owned.stop.store(true, Ordering::SeqCst);
                                owned.wake.notify_all();
                                return;
                            }
                        };
                    loop {
                        let mut state = owned.state.lock().unwrap_or_else(|e| e.into_inner());
                        while !state.pending && !state.stopping {
                            state = owned.wake.wait(state).unwrap_or_else(|e| e.into_inner());
                        }
                        if state.stopping {
                            break;
                        }
                        state.pending = false;
                        state.running = true;
                        state.started += 1;
                        drop(state);
                        // No shared/status lock is held during filesystem work.
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            sweep(owned.stop.clone())
                        }));
                        let mut state = owned.state.lock().unwrap_or_else(|e| e.into_inner());
                        state.running = false;
                        match result {
                            Ok(result) => {
                                // A successful bounded pass owns its cursor. Keep one
                                // continuation coalesced with any explicit request;
                                // failures/unknown outcomes never schedule a retry.
                                if !matches!(
                                    result["status"].as_str(),
                                    Some("finished" | "yielded")
                                ) {
                                    // Requests queued before this outcome cannot
                                    // authorize retrying a failed/unknown pass.
                                    state.pending = false;
                                } else if !state.stopping
                                    && !owned.stop.load(Ordering::SeqCst)
                                    && result["next_cursor"].as_str().is_some()
                                {
                                    state.pending = true;
                                }
                                state.last = Some(result);
                                state.completed += 1;
                            }
                            Err(_) => {
                                // Record the loss of outcome immediately, before join.
                                // A queued request must never restart this failed owner.
                                state.failed = Some("maintenance_worker_panicked".into());
                                state.stopping = true;
                                state.pending = false;
                                owned.stop.store(true, Ordering::SeqCst);
                                state.last = Some(panicked_status());
                                owned.wake.notify_all();
                                break;
                            }
                        }
                        owned.wake.notify_all();
                    }
                    let mut state = owned.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.finished = true;
                    owned.wake.notify_all();
                })
                .map_err(|_| "maintenance_spawn_failed".to_string())?;
            Ok(Self {
                shared,
                worker: Some(worker),
            })
        }
        pub(super) fn request(&self) -> bool {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.stopping {
                return false;
            }
            state.pending = true;
            self.shared.wake.notify_one();
            true
        }
        pub(super) fn status(&self) -> Value {
            let state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            json!({"schema":"kagiroi.task.maintenance_worker.v1", "running":state.running,
            "pending":state.pending, "stopping":state.stopping, "started":state.started,
            "completed":state.completed, "last":state.last, "failed":state.failed,
            "finished":state.finished,
            "owner_initialization_failed":state.owner_initialization_failed, "max_workers":1,
            "max_pending":1, "acceptance_eligible":false, "release_proof":false})
        }
        pub(super) fn failed(&self) -> Option<String> {
            self.shared
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .failed
                .clone()
        }
        pub(super) fn is_finished(&self) -> bool {
            self.failed().is_some() || self.worker.as_ref().is_none_or(JoinHandle::is_finished)
        }
        pub(super) fn request_stop(&self) {
            let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
            state.stopping = true;
            state.pending = false;
            self.shared.stop.store(true, Ordering::SeqCst);
            self.shared.wake.notify_all();
        }
        pub(super) fn join(&mut self) -> Result<(), String> {
            self.request_stop();
            if let Some(worker) = self.worker.take() {
                if worker.join().is_err() {
                    let mut state = self.shared.state.lock().unwrap_or_else(|e| e.into_inner());
                    state.running = false;
                    state.finished = true;
                    state.failed = Some("maintenance_worker_panicked".into());
                    state.last = Some(panicked_status());
                }
            }
            self.failed().map_or(Ok(()), Err)
        }
    }
    fn panicked_status() -> Value {
        json!({"status":"failed","error":"maintenance_worker_panicked",
        "outcome":"unknown","acceptance_eligible":false,"release_proof":false})
    }
    impl Drop for MaintenanceWorker {
        fn drop(&mut self) {
            // Even an early server error cannot detach a worker past lease release.
            let _ = self.join();
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::sync::mpsc;
        use std::time::Duration;

        #[test]
        fn requests_coalesce_and_stop_drops_pending_without_detaching() {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let mut worker = MaintenanceWorker::start(move |stop| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                json!({"stopped":stop.load(Ordering::SeqCst)})
            })
            .unwrap();
            assert!(worker.request());
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            for _ in 0..100 {
                assert!(worker.request());
            }
            let status = worker.status();
            assert_eq!(status["running"], true);
            assert_eq!(status["pending"], true);
            assert_eq!(status["started"], 1);
            worker.request_stop();
            assert!(!worker.request());
            assert_eq!(worker.status()["pending"], false);
            release_tx.send(()).unwrap();
            worker.join().unwrap();
            assert_eq!(worker.status()["completed"], 1);
            assert_eq!(worker.status()["last"]["stopped"], true);
            assert!(entered_rx.try_recv().is_err());
        }

        #[test]
        fn successful_cursor_continues_without_another_request() {
            for status in ["finished", "yielded"] {
                let mut pass = 0;
                let mut worker = MaintenanceWorker::start(move |_| {
                    pass += 1;
                    json!({"status":status, "next_cursor":
                    if pass < 3 { Some(format!("cursor-{pass}")) } else { None }})
                })
                .unwrap();
                assert!(worker.request());
                let state = worker.shared.state.lock().unwrap();
                let (state, timeout) = worker
                    .shared
                    .wake
                    .wait_timeout_while(state, Duration::from_secs(5), |state| state.completed < 3)
                    .unwrap();
                assert!(!timeout.timed_out());
                assert_eq!(state.started, 3);
                assert_eq!(state.completed, 3);
                assert!(!state.running);
                assert!(!state.pending);
                assert!(state.last.as_ref().unwrap()["next_cursor"].is_null());
                drop(state);
                worker.join().unwrap();
            }
        }

        #[test]
        fn queued_requests_do_not_retry_failed_unknown_or_unsaved_passes() {
            for result in [
                json!({"status":"failed","next_cursor":"next"}),
                json!({"status":"unknown","next_cursor":"next"}),
                json!({"status":"status_save_failed","result":
                    {"status":"finished","next_cursor":"next"}}),
            ] {
                let expected = result.clone();
                let (entered_tx, entered_rx) = mpsc::channel();
                let (release_tx, release_rx) = mpsc::channel();
                let mut first = true;
                let mut worker = MaintenanceWorker::start(move |_| {
                    if first {
                        first = false;
                        entered_tx.send(()).unwrap();
                        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    result.clone()
                })
                .unwrap();
                assert!(worker.request());
                entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                assert!(worker.request());
                assert_eq!(worker.status()["pending"], true);
                release_tx.send(()).unwrap();
                let state = worker.shared.state.lock().unwrap();
                let (state, timeout) = worker
                    .shared
                    .wake
                    .wait_timeout_while(state, Duration::from_secs(5), |state| state.completed < 1)
                    .unwrap();
                assert!(!timeout.timed_out());
                assert_eq!(state.started, 1);
                assert_eq!(state.completed, 1);
                assert!(!state.pending && !state.running);
                assert!(!state.stopping, "ordinary failure must not stop the server");
                assert_eq!(state.last.as_ref(), Some(&expected));
                drop(state);
                worker.join().unwrap();
            }
        }

        #[test]
        fn panic_immediately_rejects_pending_work_before_join() {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            let mut worker = MaintenanceWorker::start(move |_| {
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                panic!("maintenance failure with pending request")
            })
            .unwrap();
            assert!(worker.request());
            entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(worker.request());
            release_tx.send(()).unwrap();
            let state = worker.shared.state.lock().unwrap();
            let (state, timeout) = worker
                .shared
                .wake
                .wait_timeout_while(state, Duration::from_secs(5), |state| {
                    state.failed.is_none()
                })
                .unwrap();
            assert!(!timeout.timed_out());
            assert!(state.stopping);
            assert!(!state.pending);
            assert!(!state.running);
            assert_eq!(state.started, 1);
            assert_eq!(state.completed, 0);
            assert_eq!(state.last.as_ref().unwrap()["outcome"], "unknown");
            drop(state);
            assert!(worker.is_finished());
            assert_eq!(
                worker.failed().as_deref(),
                Some("maintenance_worker_panicked")
            );
            assert!(!worker.request());
            assert!(worker.shared.stop.load(Ordering::SeqCst));
            assert_eq!(worker.join().unwrap_err(), "maintenance_worker_panicked");
            assert!(entered_rx.try_recv().is_err());
        }

        fn status_directory(root: &std::path::Path) -> std::path::PathBuf {
            use std::os::unix::fs::PermissionsExt;
            std::fs::create_dir_all(root).unwrap();
            std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700)).unwrap();
            let path = root.join("maintenance");
            std::fs::create_dir(&path).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            path
        }

        #[test]
        fn outside_isolation_status_writer_rejects_root_replacement_and_unsafe_modes() {
            use std::os::unix::fs::PermissionsExt;
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("root");
            let path = status_directory(&root);
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert!(
                matches!(StatusWriter::pin(&path), Err(error) if error == "maintenance_status_owner_or_mode")
            );
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
            let writer = StatusWriter::pin(&path).unwrap();
            std::fs::rename(&root, temp.path().join("moved-root")).unwrap();
            status_directory(&root);
            assert_eq!(
                writer.persist(&json!({})).unwrap_err(),
                "maintenance_status_root_changed"
            );
            assert!(!path.join("status.json").exists());
            assert!(
                !temp
                    .path()
                    .join("moved-root/maintenance/status.json")
                    .exists()
            );
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum StatusOperation {
            Write,
            FileSync,
            Rename,
            DirectorySync,
        }

        struct FailingStatusIo {
            fail: StatusOperation,
            calls: Vec<StatusOperation>,
        }

        impl FailingStatusIo {
            fn enter(&mut self, operation: StatusOperation) -> std::io::Result<()> {
                self.calls.push(operation);
                if self.fail == operation {
                    Err(std::io::Error::from_raw_os_error(libc::EIO))
                } else {
                    Ok(())
                }
            }
        }

        impl StatusIo for FailingStatusIo {
            fn write(&mut self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
                // A failed write can leave actual partial evidence, not just an
                // empty file. Production write_all must propagate this failure.
                if self.fail == StatusOperation::Write {
                    FilesystemStatusIo.write(file, &bytes[..bytes.len() / 2])?;
                }
                self.enter(StatusOperation::Write)?;
                FilesystemStatusIo.write(file, bytes)
            }

            fn sync_file(&mut self, file: &std::fs::File) -> std::io::Result<()> {
                self.enter(StatusOperation::FileSync)?;
                FilesystemStatusIo.sync_file(file)
            }

            fn rename(
                &mut self,
                directory: &std::fs::File,
                name: &std::ffi::CStr,
            ) -> std::io::Result<()> {
                self.enter(StatusOperation::Rename)?;
                FilesystemStatusIo.rename(directory, name)
            }

            fn sync_directory(&mut self, directory: &std::fs::File) -> std::io::Result<()> {
                self.enter(StatusOperation::DirectorySync)?;
                FilesystemStatusIo.sync_directory(directory)
            }
        }

        fn status_operation_failure_preserves_cursor(operation: StatusOperation, error: &str) {
            let temp = tempfile::tempdir().unwrap();
            let path = status_directory(temp.path());
            let writer = StatusWriter::pin(&path).unwrap();
            let prior = json!({"status":"finished","next_cursor":"prior-task"});
            writer.persist(&prior).unwrap();
            let prior_bytes = std::fs::read(path.join("status.json")).unwrap();
            let next = json!({"status":"finished","next_cursor":"next-task"});
            let next_bytes = serde_json::to_vec(&next).unwrap();
            let mut cursor = Some("prior-task".to_string());
            let mut io = FailingStatusIo {
                fail: operation,
                calls: Vec::new(),
            };
            let result = super::super::persist_maintenance_pass(
                &mut cursor,
                Some(Some("next-task".into())),
                next.clone(),
                |record| writer.persist_with_io(record, &mut io),
            );
            assert_eq!(result["status"], "status_save_failed");
            assert_eq!(result["error"], error);
            assert_eq!(result["result"], next);
            assert_eq!(cursor.as_deref(), Some("prior-task"));
            let operations = [
                StatusOperation::Write,
                StatusOperation::FileSync,
                StatusOperation::Rename,
                StatusOperation::DirectorySync,
            ];
            let position = operations
                .iter()
                .position(|entry| *entry == operation)
                .unwrap();
            assert_eq!(io.calls, operations[..=position]);
            let pending = path.join(format!(
                "status.pending-{}-{}-1",
                std::process::id(),
                writer.nonce
            ));
            let pending_bytes = if operation == StatusOperation::DirectorySync {
                // Rename already happened. Visible bytes do not authorize the
                // cursor commit when durability was not confirmed.
                assert_eq!(std::fs::read(path.join("status.json")).unwrap(), next_bytes);
                assert!(!pending.exists());
                None
            } else {
                assert_eq!(
                    std::fs::read(path.join("status.json")).unwrap(),
                    prior_bytes
                );
                let bytes = std::fs::read(&pending).unwrap();
                if operation == StatusOperation::Write {
                    assert_eq!(bytes, next_bytes[..next_bytes.len() / 2]);
                } else {
                    assert_eq!(bytes, next_bytes);
                }
                Some(bytes)
            };
            let retried = super::super::persist_maintenance_pass(
                &mut cursor,
                Some(Some("next-task".into())),
                next.clone(),
                |record| writer.persist(record),
            );
            assert_eq!(retried, next);
            assert_eq!(cursor.as_deref(), Some("next-task"));
            assert_eq!(std::fs::read(path.join("status.json")).unwrap(), next_bytes);
            if let Some(bytes) = pending_bytes {
                assert_eq!(std::fs::read(pending).unwrap(), bytes);
            }
        }

        #[test]
        fn outside_isolation_status_writer_write_failure_preserves_cursor_and_retries() {
            for (operation, error) in [
                (StatusOperation::Write, "maintenance_status_write"),
                (StatusOperation::FileSync, "maintenance_status_sync"),
                (StatusOperation::Rename, "maintenance_status_publish"),
                (
                    StatusOperation::DirectorySync,
                    "maintenance_status_directory_sync",
                ),
            ] {
                status_operation_failure_preserves_cursor(operation, error);
            }
        }

        #[test]
        fn outside_isolation_status_writer_never_follows_target_symlink_and_keeps_failed_temporary()
        {
            let temp = tempfile::tempdir().unwrap();
            let path = status_directory(temp.path());
            let outside = temp.path().join("outside.json");
            std::fs::write(&outside, b"untouched").unwrap();
            std::os::unix::fs::symlink(&outside, path.join("status.json")).unwrap();
            let writer = StatusWriter::pin(&path).unwrap();
            assert_eq!(
                writer.persist(&json!({"status":"held"})).unwrap_err(),
                "maintenance_status_target_invalid"
            );
            let pending = path.join(format!(
                "status.pending-{}-{}-0",
                std::process::id(),
                writer.nonce
            ));
            let held: Value = serde_json::from_slice(&std::fs::read(&pending).unwrap()).unwrap();
            assert_eq!(held["status"], "held");
            assert_eq!(std::fs::read(outside).unwrap(), b"untouched");
            assert!(
                std::fs::symlink_metadata(path.join("status.json"))
                    .unwrap()
                    .is_symlink()
            );
            std::fs::remove_file(path.join("status.json")).unwrap();
            writer.persist(&json!({"status":"recovered"})).unwrap();
            assert!(pending.exists());
        }

        #[test]
        fn outside_isolation_status_handoff_is_bound_to_the_existing_store_before_first_publish() {
            use kagiroi_task_runtime::FileTaskStore;
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let state = root.join("state");
            let other_state = root.join("other-state");
            let store = FileTaskStore::open(&state).unwrap();
            let path = store.maintenance_dir().unwrap();
            let original = json!({"owner":"original-store","status":"preserved"});
            StatusWriter::open(&store, &path)
                .unwrap()
                .persist(&original)
                .unwrap();
            let other = FileTaskStore::open(&other_state).unwrap();
            let other_path = other.maintenance_dir().unwrap();
            let existing = json!({"owner":"different-store","status":"must-not-overwrite"});
            StatusWriter::open(&other, &other_path)
                .unwrap()
                .persist(&existing)
                .unwrap();

            // The pathname was returned by the original store, but a different
            // valid store occupies it before the status writer pins descriptors.
            // Ownership/mode and writer-internal inode checks alone would accept it.
            let moved = root.join("moved-original");
            std::fs::rename(&state, &moved).unwrap();
            std::fs::rename(&other_state, &state).unwrap();
            assert!(matches!(StatusWriter::open(&store, &path),
            Err(error) if error == "maintenance_status_store_binding:unsafe_path"));
            let actual: Value =
                serde_json::from_slice(&std::fs::read(path.join("status.json")).unwrap()).unwrap();
            assert_eq!(actual, existing);
            let old: Value = serde_json::from_slice(
                &std::fs::read(moved.join(".maintenance/status.json")).unwrap(),
            )
            .unwrap();
            assert_eq!(old, original);
            assert_eq!(std::fs::read_dir(&path).unwrap().count(), 1);
        }

        #[test]
        fn outside_isolation_status_handoff_rejects_a_valid_directory_from_a_different_store() {
            use kagiroi_task_runtime::FileTaskStore;
            let temp = tempfile::tempdir().unwrap();
            let root = std::fs::canonicalize(temp.path()).unwrap();
            let store = FileTaskStore::open(root.join("state")).unwrap();
            let other = FileTaskStore::open(root.join("other-state")).unwrap();
            let other_path = other.maintenance_dir().unwrap();
            assert!(matches!(StatusWriter::open(&store, &other_path),
            Err(error) if error == "maintenance_status_store_path_mismatch"));
            assert_eq!(std::fs::read_dir(&other_path).unwrap().count(), 0);
        }
    }

    /// A persistent descriptor-bound diagnostics destination. Root/directory
    /// replacement is an error, never a request to follow the replacement.
    /// Pre-rename failures retain their unique temporary evidence and prior status.
    /// A post-rename sync failure may expose the new status without durable success.
    pub(super) struct StatusWriter {
        path: std::path::PathBuf,
        parent: std::fs::File,
        directory: std::fs::File,
        name: std::ffi::CString,
        nonce: String,
        sequence: std::sync::atomic::AtomicU64,
        publish: Mutex<()>,
    }

    // Instance-local operation boundary: production always uses real IO.
    // Tests replace one operation without changing path or publication checks.
    trait StatusIo {
        fn write(&mut self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()>;
        fn sync_file(&mut self, file: &std::fs::File) -> std::io::Result<()>;
        fn rename(
            &mut self,
            directory: &std::fs::File,
            name: &std::ffi::CStr,
        ) -> std::io::Result<()>;
        fn sync_directory(&mut self, directory: &std::fs::File) -> std::io::Result<()>;
    }

    struct FilesystemStatusIo;

    impl StatusIo for FilesystemStatusIo {
        fn write(&mut self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
            use std::io::Write;
            file.write_all(bytes)
        }

        fn sync_file(&mut self, file: &std::fs::File) -> std::io::Result<()> {
            file.sync_all()
        }

        fn rename(
            &mut self,
            directory: &std::fs::File,
            name: &std::ffi::CStr,
        ) -> std::io::Result<()> {
            use std::os::fd::AsRawFd;
            if unsafe {
                libc::renameat(
                    directory.as_raw_fd(),
                    name.as_ptr(),
                    directory.as_raw_fd(),
                    c"status.json".as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        }

        fn sync_directory(&mut self, directory: &std::fs::File) -> std::io::Result<()> {
            directory.sync_all()
        }
    }

    impl StatusWriter {
        pub(super) fn open(
            store: &kagiroi_task_runtime::FileTaskStore,
            path: &std::path::Path,
        ) -> Result<Self, String> {
            let writer = Self::pin(path)?;
            writer.validate_store(store)?;
            Ok(writer)
        }

        fn validate_store(
            &self,
            store: &kagiroi_task_runtime::FileTaskStore,
        ) -> Result<(), String> {
            if self.path != store.root().join(".maintenance") {
                return Err("maintenance_status_store_path_mismatch".into());
            }
            // A pathname-only handoff could adopt a replacement as the initial
            // identity, even if the original path is temporarily restored for a
            // separate store check. Bind the two held root descriptors directly.
            store
                .validate_root_descriptor(&self.parent)
                .map_err(|error| format!("maintenance_status_store_binding:{}", error.code()))?;
            self.validate()
        }

        fn pin(path: &std::path::Path) -> Result<Self, String> {
            use std::io::Read;
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
            if !path.is_absolute() {
                return Err("maintenance_status_absolute_path_required".into());
            }
            let parent_path = path.parent().ok_or("maintenance_status_parent_missing")?;
            let name = std::ffi::CString::new(
                path.file_name()
                    .ok_or("maintenance_status_name_missing")?
                    .as_bytes(),
            )
            .map_err(|_| "maintenance_status_name_invalid")?;
            let parent = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(parent_path)
                .map_err(|_| "maintenance_status_parent_open")?;
            // SAFETY: name is NUL terminated; successful openat transfers one fd.
            let fd = unsafe {
                libc::openat(
                    parent.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            };
            if fd < 0 {
                return Err("maintenance_status_directory_open".into());
            }
            let directory = unsafe { std::fs::File::from_raw_fd(fd) };
            let mut nonce = [0u8; 16];
            std::fs::File::open("/dev/urandom")
                .and_then(|mut f| f.read_exact(&mut nonce))
                .map_err(|_| "maintenance_status_nonce_unavailable")?;
            let writer = Self {
                path: path.to_path_buf(),
                parent,
                directory,
                name,
                nonce: nonce.iter().map(|byte| format!("{byte:02x}")).collect(),
                sequence: std::sync::atomic::AtomicU64::new(0),
                publish: Mutex::new(()),
            };
            writer.validate()?;
            Ok(writer)
        }

        fn validate(&self) -> Result<(), String> {
            use std::os::fd::AsRawFd;
            use std::os::unix::fs::MetadataExt;
            fn owned_private(metadata: &std::fs::Metadata) -> bool {
                metadata.is_dir()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.mode() & 0o7777 == 0o700
            }
            fn owned_root(metadata: &std::fs::Metadata) -> bool {
                // Match FileTaskStore's root contract: owner-controlled, with no
                // group/other writes. The diagnostics directory itself is private.
                metadata.is_dir()
                    && metadata.uid() == unsafe { libc::geteuid() }
                    && metadata.mode() & 0o022 == 0
            }
            fn same(left: &std::fs::Metadata, right: &std::fs::Metadata) -> bool {
                left.dev() == right.dev() && left.ino() == right.ino()
            }
            let parent = self
                .parent
                .metadata()
                .map_err(|_| "maintenance_status_parent_metadata")?;
            let directory = self
                .directory
                .metadata()
                .map_err(|_| "maintenance_status_directory_metadata")?;
            if !owned_root(&parent) || !owned_private(&directory) {
                return Err("maintenance_status_owner_or_mode".into());
            }
            let parent_path = std::fs::symlink_metadata(self.path.parent().unwrap())
                .map_err(|_| "maintenance_status_root_changed")?;
            let path = std::fs::symlink_metadata(&self.path)
                .map_err(|_| "maintenance_status_directory_changed")?;
            if !owned_root(&parent_path) || !same(&parent, &parent_path) {
                return Err("maintenance_status_root_changed".into());
            }
            if !owned_private(&path) || !same(&directory, &path) {
                return Err("maintenance_status_directory_changed".into());
            }
            let named = status_stat_at(self.parent.as_raw_fd(), &self.name)?
                .ok_or("maintenance_status_directory_changed")?;
            if named.st_dev as u64 != directory.dev()
                || named.st_ino as u64 != directory.ino()
                || named.st_mode & libc::S_IFMT != libc::S_IFDIR
            {
                return Err("maintenance_status_directory_changed".into());
            }
            Ok(())
        }

        pub(super) fn persist(&self, value: &Value) -> Result<(), String> {
            self.persist_with_io(value, &mut FilesystemStatusIo)
        }

        fn persist_with_io(&self, value: &Value, io: &mut impl StatusIo) -> Result<(), String> {
            use std::os::fd::{AsRawFd, FromRawFd};
            use std::os::unix::fs::MetadataExt;
            let _guard = self
                .publish
                .lock()
                .map_err(|_| "maintenance_status_writer_poisoned")?;
            self.validate()?;
            let bytes = serde_json::to_vec(value).map_err(|_| "maintenance_status_encode")?;
            if bytes.len() > 4 << 20 {
                return Err("maintenance_status_too_large".into());
            }
            let sequence = self
                .sequence
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| "maintenance_status_sequence_exhausted")?;
            let name = std::ffi::CString::new(format!(
                "status.pending-{}-{}-{sequence}",
                std::process::id(),
                self.nonce
            ))
            .unwrap();
            let fd = unsafe {
                libc::openat(
                    self.directory.as_raw_fd(),
                    name.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd < 0 {
                return Err("maintenance_status_open".into());
            }
            let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
            io.write(&mut file, &bytes)
                .map_err(|_| "maintenance_status_write")?;
            io.sync_file(&file).map_err(|_| "maintenance_status_sync")?;
            self.validate()?;
            let metadata = file
                .metadata()
                .map_err(|_| "maintenance_status_file_metadata")?;
            let named = status_stat_at(self.directory.as_raw_fd(), &name)?
                .ok_or("maintenance_status_temporary_changed")?;
            if !metadata.is_file()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o7777 != 0o600
                || metadata.nlink() != 1
                || named.st_dev as u64 != metadata.dev()
                || named.st_ino as u64 != metadata.ino()
                || named.st_mode & libc::S_IFMT != libc::S_IFREG
            {
                return Err("maintenance_status_temporary_changed".into());
            }
            if let Some(target) = status_stat_at(self.directory.as_raw_fd(), c"status.json")? {
                if target.st_mode & libc::S_IFMT != libc::S_IFREG
                    || target.st_uid != unsafe { libc::geteuid() }
                    || target.st_mode & 0o7777 != 0o600
                    || target.st_nlink != 1
                {
                    return Err("maintenance_status_target_invalid".into());
                }
            }
            io.rename(&self.directory, &name)
                .map_err(|_| "maintenance_status_publish")?;
            io.sync_directory(&self.directory)
                .map_err(|_| "maintenance_status_directory_sync")?;
            let published = status_stat_at(self.directory.as_raw_fd(), c"status.json")?
                .ok_or("maintenance_status_published_changed")?;
            if published.st_dev as u64 != metadata.dev()
                || published.st_ino as u64 != metadata.ino()
                || published.st_mode & libc::S_IFMT != libc::S_IFREG
                || published.st_nlink != 1
            {
                return Err("maintenance_status_published_changed".into());
            }
            self.validate()
        }
    }

    fn status_stat_at(parent: i32, name: &std::ffi::CStr) -> Result<Option<libc::stat>, String> {
        let mut value = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: successful fstatat initializes value; the leaf is never followed.
        if unsafe {
            libc::fstatat(
                parent,
                name.as_ptr(),
                value.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            let error = std::io::Error::last_os_error();
            return if error.kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err("maintenance_status_stat".into())
            };
        }
        Ok(Some(unsafe { value.assume_init() }))
    }
}

use kagiroi_task_runtime::host_ram::{self, RunLimits};
use kagiroi_task_runtime::integration::{self, shell_word};
use kagiroi_task_runtime::storage::StorageBudget;
use kagiroi_task_runtime::store::FileTaskStore;
use maintenance::MaintenanceWorker;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{IsTerminal, Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Whether a person reads this process's standard error: it is a terminal.
fn person_reads_stderr() -> bool {
    static TERMINAL: OnceLock<bool> = OnceLock::new();
    *TERMINAL.get_or_init(|| std::io::stderr().is_terminal())
}

/// One JSON record of this process. Standard error, unless a person reads
/// it: then standard output, and the terminal shows sentences instead.
pub fn record(value: &Value) {
    if person_reads_stderr() {
        println!("{value}");
    } else {
        eprintln!("{value}");
    }
}

/// A line for the person at the terminal that started this process; nothing
/// when there is none.
fn say(line: &str) {
    if person_reads_stderr() {
        eprintln!("{line}");
    }
}

/// Asked to end by a signal of [`end_on_signals`]: `serve` stops accepting
/// and ends in order, as at the end of its time.
static ENDING: AtomicBool = AtomicBool::new(false);

extern "C" fn note_ending(_signal: libc::c_int) {
    ENDING.store(true, Ordering::SeqCst);
}

/// The server binary's: an interrupt (Ctrl+C) or a termination ends the
/// server in order. Children start with the default disposition again.
pub fn end_on_signals() {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // SAFETY: the handler only stores into an atomic, which is
        // async-signal-safe; `sigaction` is plain old data.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = note_ending as extern "C" fn(libc::c_int) as usize;
            libc::sigemptyset(&mut action.sa_mask);
            action.sa_flags = libc::SA_RESTART;
            libc::sigaction(signal, &action, std::ptr::null_mut());
        }
    }
}

/// A failed start or a failed run, as the server binary reports it: its JSON
/// record, and one sentence with this server's own code for the person at
/// the terminal.
pub fn report_failure(error: &str, listen: Option<SocketAddr>, resident: Option<SocketAddr>) {
    record(
        &json!({"ok": false, "error": error, "acceptance_eligible": false, "release_proof": false}),
    );
    say(&failure_sentence(error, listen, resident));
}

fn failure_sentence(
    error: &str,
    listen: Option<SocketAddr>,
    resident: Option<SocketAddr>,
) -> String {
    let port = |address: Option<SocketAddr>| {
        address.map_or_else(
            || "その番号".into(),
            |address| format!("{}番", address.port()),
        )
    };
    match error {
        "listen_failed" => format!("{}は別のプロセスが使っています（{error}）", port(listen)),
        "resident_listen_failed" => {
            format!("{}は別のプロセスが使っています（{error}）", port(resident))
        }
        IPV6_HELD_ELSEWHERE => format!(
            "[::1] の{}を別のプロセスが使っているため、起動しません（{error}）",
            port(listen)
        ),
        LOCALHOST_UNHELD => {
            format!("localhost がこのサーバーの持たない住所も指すため、起動しません（{error}）")
        }
        LOCALHOST_UNRESOLVED => {
            format!("localhost の住所を調べられないため、起動しません（{error}）")
        }
        "task_server_already_running" => {
            format!("同じ状態ディレクトリの作業サーバーが、もう動いています（{error}）")
        }
        "state_directory_repository_scope_mismatch" => {
            format!("この状態ディレクトリには、別のリポジトリの作業があります（{error}）")
        }
        // Only a fixed code is shown, never a text that may name a path.
        code if code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-')) =>
        {
            format!("作業サーバーを続けられません（{code}）")
        }
        _ => "作業サーバーを続けられません（理由は記録にあります）".into(),
    }
}

/// The line `scripts/kagiroi_workbench.py` would start this server with, from
/// this process's own configuration; a secret only as the path of its file.
fn start_hint(config: &HostServerConfig, placement: Option<&Path>, cwd: Option<&Path>) -> Value {
    const SCRIPT: &str = "scripts/kagiroi_workbench.py";
    let mut words: Vec<String> = ["/usr/bin/python3", "-I", "-S", SCRIPT]
        .map(String::from)
        .to_vec();
    let mut option = |name: &str, value: String| {
        words.push(name.into());
        words.push(value);
    };
    let path = |path: &Path| path.to_string_lossy().into_owned();
    option("--repository", path(&config.repository));
    option("--state-dir", path(&config.state_dir));
    if let Some(lanes) = &config.task_lanes_root {
        option("--task-lanes-root", path(lanes));
    }
    if let Some(placement) = placement {
        option("--placement", path(placement));
    }
    option("--port", config.listen.port().to_string());
    // Started without an entrance, the line opens one on the next port.
    let resident = config.resident_listen.map_or_else(
        || config.listen.port().wrapping_add(1),
        |address| address.port(),
    );
    option("--resident-port", resident.to_string());
    option(
        "--minutes",
        config.max_wall_time_ms.div_ceil(60_000).max(1).to_string(),
    );
    if let Some(runs) = config.max_parallel_runs {
        option("--max-parallel-runs", runs.to_string());
    }
    if let Some(url) = &config.resident_public_url {
        option("--public-url", url.clone());
    }
    if let Some(file) = &config.resident_relay_secret_file {
        option("--relay-secret-file", path(file));
    }
    if let Some(file) = &config.claude_api_key_file {
        option("--claude-api-key-file", path(file));
    }
    let line: Vec<String> = words.iter().map(|word| shell_word(word)).collect();
    let checkout = cwd.filter(|cwd| cwd.join(SCRIPT).is_file());
    let command = match checkout {
        Some(checkout) => format!("cd {} && {}", shell_word(&path(checkout)), line.join(" ")),
        None => line.join(" "),
    };
    json!({"command": command, "cwd": checkout.map(path)})
}

/// What the person at the terminal sees of a server that started (T0): where
/// the page is, how far the entrance reaches, how long it lives, and the
/// first passkey's code when one was issued.
fn start_lines(config: &HostServerConfig, entrance: &Value, code: Option<&str>) -> Vec<String> {
    let mut lines = vec![
        "Kagiroi 作業サーバー（このMacだけ）".to_string(),
        format!(
            "作業画面      http://localhost:{}/#/ai",
            config.listen.port()
        ),
        match config.resident_listen {
            None => "外部AIの入口  なし（この起動では開いていません）".to_string(),
            Some(_) if entrance["reach"] == "declared_public" => format!(
                "外部AIの入口  {} を名乗って待ち受け",
                entrance["public_url"].as_str().unwrap_or_default()
            ),
            Some(address) => format!("外部AIの入口  このMacの中だけ（{address}）"),
        },
    ];
    if config.resident_relay_secret_file.is_some() {
        lines.push("中継の秘密    ファイルを受け取りました（中身は表示しません）".to_string());
    }
    if config.claude_api_key_file.is_some() {
        lines.push(
            "Claude        指定のAPIキーで使います（料金はそのキーの持ち主に請求されます）"
                .to_string(),
        );
    }
    lines.push(format!(
        "残り時間      {}分（自動では起動し直しません）",
        config.max_wall_time_ms.div_ceil(60_000).max(1)
    ));
    if let Some(code) = code {
        lines.push(format!(
            "登録コード    {}-{}（はじめてのパスキー用。この端末にだけ出ます）",
            &code[..4],
            &code[4..]
        ));
    }
    lines
}

/// One request contract: an HTTP body is bounded by the Task request limit that
/// the store enforces, so every request the runtime accepts can arrive over HTTP.
pub const MAX_BODY_BYTES: usize = MAX_REQUEST_BYTES;
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_CONNECTION_TIME: Duration = Duration::from_secs(5);
const HANDLER_THREADS: usize = 4;
/// Why a server stops (presence in use) or closes passkey registration:
/// another process holds `[::1]:<port>`, where browsers look first for
/// `localhost` (#445 review).
const IPV6_HELD_ELSEWHERE: &str = "loopback_ipv6_port_held_by_another_process";
/// The same, because `localhost` resolves to an address this server does not
/// hold, or does not resolve (#445 review).
pub const LOCALHOST_UNHELD: &str = "localhost_resolves_to_an_address_this_server_does_not_hold";
pub const LOCALHOST_UNRESOLVED: &str = "localhost_unresolved";

/// The addresses `localhost` resolves to (the system resolver, as a browser
/// may use it) that this server does not hold (#445 review): anything but its
/// listen address and ::1 (held by it, or absent on this host), e.g. another
/// 127/8 address, a link-local `fe80::1%lo0` of a legacy hosts entry, or a
/// non-loopback address. Another process could serve the passkey origin
/// `http://localhost:<port>` at any of them.
pub fn unheld_localhost_addresses(
    listen: IpAddr,
    ipv6: &str,
    resolved: &[SocketAddr],
) -> Vec<String> {
    let held = |address: &SocketAddr| match address.ip() {
        ip if ip == listen => true,
        IpAddr::V6(v6) if v6 == Ipv6Addr::LOCALHOST => ipv6 != IPV6_HELD_ELSEWHERE,
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4) == Some(listen),
        IpAddr::V4(_) => false,
    };
    let mut unheld: Vec<String> = resolved
        .iter()
        .filter(|address| !held(address))
        .map(|address| match address {
            SocketAddr::V6(v6) if v6.scope_id() != 0 => format!("{}%{}", v6.ip(), v6.scope_id()),
            other => other.ip().to_string(),
        })
        .collect();
    unheld.sort();
    unheld.dedup();
    unheld
}

/// What a server does about the addresses a browser may use for its passkey
/// origin `http://localhost:<port>` (#445 review): `Ok(None)` serve as is;
/// `Ok(Some(reason))` serve with passkey registration closed (no passkey is
/// in use); `Err(reason)` do not start (a passkey is registered or required).
pub fn localhost_origin_decision(
    ipv6: &str,
    unheld: Option<&[String]>,
    presence_in_use: bool,
) -> Result<Option<&'static str>, &'static str> {
    let reason = if ipv6 == IPV6_HELD_ELSEWHERE {
        Some(IPV6_HELD_ELSEWHERE)
    } else {
        match unheld {
            None => Some(LOCALHOST_UNRESOLVED),
            Some(unheld) if !unheld.is_empty() => Some(LOCALHOST_UNHELD),
            Some(_) => None,
        }
    };
    match reason {
        Some(reason) if presence_in_use => Err(reason),
        other => Ok(other),
    }
}
const CONNECTION_QUEUE: usize = 32;

/// The workbench is compiled into the binary; no request reads web files from disk.
#[path = "web_assets.rs"]
mod web_assets;
use web_assets::{TASK_API_JS, TASK_VIEW_JS, WORKBENCH_CSS, WORKBENCH_HTML, WORKBENCH_JS};

/// The residents' entrance (#448) on its own loopback listener, and the
/// owner's entrances for it on this API.
#[path = "resident_http.rs"]
pub mod resident_http;

/// The document may load only its own compiled script and stylesheet and talk
/// only to this origin. Inline script/style, eval, frames and forms stay denied.
pub const DOCUMENT_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
/// API and asset responses are never documents with active content.
pub const NON_DOCUMENT_CSP: &str =
    "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

#[derive(Clone, Debug)]
pub struct HostServerConfig {
    pub state_dir: PathBuf,
    pub repository: PathBuf,
    pub listen: SocketAddr,
    pub max_requests: usize,
    pub max_wall_time_ms: u64,
    /// Where canonical-profile Tasks create their lanes; unset disables it.
    pub task_lanes_root: Option<PathBuf>,
    /// The storage budget each run is admitted against (#148).
    pub storage: StorageBudget,
    /// Every approval, of any Task, needs a verified owner presence assertion
    /// (#445). Off, an approval without one works as before and one that
    /// carries an assertion still has it verified. A configuration that lets
    /// an external AI start work on this Mac must turn it on (contract §8).
    pub require_presence_for_all_approvals: bool,
    /// The residents' own loopback IPv4 listener (#448): invitations,
    /// admission applications, credentials and typed resident operations,
    /// never the workbench, the owner's entrances or `/tasks`. Unset, there
    /// is none.
    pub resident_listen: Option<SocketAddr>,
    /// The residents' entrance as the outside reaches it (#448 part 2): the
    /// OAuth issuer and the base of the MCP resource, `https://host[:port]`
    /// (a relay or tunnel in front of the loopback listener). Unset, it is
    /// the loopback listener's own `http://127.0.0.1:<port>`.
    pub resident_public_url: Option<String>,
    /// The relay's backend secret, the private file `relay_client.py` also
    /// reads (#448 review): a relay's `Kagiroi-Relay-Source` counts only
    /// with the proof the Mac-side relay client makes with it. Unset, every
    /// request on the residents' listener is the loopback's own.
    pub resident_relay_secret_file: Option<PathBuf>,
    /// The private file with the user's own Claude API key. Unset, Claude is
    /// off: no Task and no resident starts it. The server checks the file's
    /// owner and mode and never reads the key.
    pub claude_api_key_file: Option<PathBuf>,
    /// The most heavy runs held side by side, 1 up to what this Mac's RAM
    /// ledger admits. Unset, that is the limit. The runs the ledger does not
    /// account keep their own smaller cap either way ([`RunLimits`]).
    pub max_parallel_runs: Option<usize>,
}

/// What this Mac holds side by side, whatever the start line asks for.
fn host_run_limits() -> RunLimits {
    RunLimits::of(&Default::default(), host_ram::host_memory_bytes())
}

impl HostServerConfig {
    fn runner(&self) -> runner::RunnerConfig {
        runner::RunnerConfig {
            task_lanes_root: self.task_lanes_root.clone(),
            consult_storage_root: std::env::var_os("KAGIROI_FIXED_TASK_STORAGE").map(PathBuf::from),
            storage: self.storage,
            failed_retention: Default::default(),
            claude: match &self.claude_api_key_file {
                Some(file) => kagiroi_task_runtime::claude::InstallSource::Pinned {
                    api_key_file: file.clone(),
                },
                None => kagiroi_task_runtime::claude::InstallSource::Disabled,
            },
            // The host server runs with the account's HOME: its lane commands
            // find the account's Rustup proxies under it (#195).
            lane_cargo_bin: None,
            host_ram: Default::default(),
            run_limits: self
                .max_parallel_runs
                .map_or_else(host_run_limits, |runs| host_run_limits().at_most(runs)),
            // The host server never requests verification reuse (#195): a
            // Task it dispatches verifies in full.
            gate_reuse: None,
            // The host server never opts a dispatch into the gate target seed
            // (#239 P4): its lanes build their gate targets from cold.
            gate_target_seed: None,
            // A resident execute runs `cargo test`; only `serve_with` (host
            // tests) replaces it.
            resident_execute_stand_in: None,
            // Set with the generation (`with_resident_generation`).
            generation_ends_at_unix_ms: None,
        }
    }
}

impl HostServerConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !self.listen.ip().is_loopback() || !self.listen.is_ipv4() {
            return Err("loopback_ipv4_required".into());
        }
        if self.listen.port() == 0 {
            return Err("explicit_nonzero_port_required".into());
        }
        if self.resident_listen.is_some_and(|resident| {
            !resident.ip().is_loopback()
                || !resident.is_ipv4()
                || resident.port() == 0
                || resident.port() == self.listen.port()
        }) {
            return Err("resident_listen_invalid".into());
        }
        // An entrance through which external AIs can make this Mac run work
        // (execute, validate) opens only while every approval, v2 included,
        // needs the owner's presence (#445, contract §8). The runbook's rule,
        // enforced here instead of trusted to the start line.
        if self.resident_listen.is_some() && !self.require_presence_for_all_approvals {
            return Err("resident_listen_requires_presence_for_all_approvals".into());
        }
        if let Some(url) = &self.resident_public_url
            && (self.resident_listen.is_none() || !resident_http::public_url_valid(url))
        {
            return Err("resident_public_url_invalid".into());
        }
        if let Some(path) = &self.resident_relay_secret_file {
            if self.resident_listen.is_none() {
                return Err("resident_relay_secret_invalid".into());
            }
            resident_http::read_relay_secret(path)?;
        }
        if let Some(path) = &self.claude_api_key_file {
            kagiroi_task_runtime::claude::check_api_key_file(path)
                .map_err(|error| error.to_string())?;
        }
        if !(1..=100_000).contains(&self.max_requests)
            || !(1..=3_600_000).contains(&self.max_wall_time_ms)
        {
            return Err("server_budget_invalid".into());
        }
        if self
            .max_parallel_runs
            .is_some_and(|runs| !(1..=host_run_limits().total).contains(&runs))
        {
            return Err("invalid_parallel_runs".into());
        }
        self.storage.validate()?;
        canonical_directory(&self.repository)?;
        if self.task_lanes_root.is_some()
            && runner::canonical_profile(&self.runner())["available"] != true
        {
            return Err("task_lanes_root_invalid".into());
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct HttpRequest {
    pub method: String,
    pub target: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Debug)]
pub struct HttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub content_security_policy: &'static str,
    pub body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, payload: Value) -> Self {
        Self {
            status,
            content_type: "application/json; charset=utf-8",
            content_security_policy: NON_DOCUMENT_CSP,
            body: serde_json::to_vec(&payload).expect("JSON value serialization"),
        }
    }

    fn asset(
        content_type: &'static str,
        content_security_policy: &'static str,
        body: &str,
    ) -> Self {
        Self {
            status: 200,
            content_type,
            content_security_policy,
            body: body.as_bytes().to_vec(),
        }
    }

    fn error(status: u16, code: &str) -> Self {
        Self::json(
            status,
            json!({"ok": false, "error": code, "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
        )
    }
}

/// Reads come from a verified projection of the one store ([`TaskIndex`]);
/// submission, cancellation, approval, reflection and evidence export use the
/// store itself, strictly. No UI-local task state exists.
pub struct HostApi {
    store: Arc<FileTaskStore>,
    index: Mutex<TaskIndex>,
    repository: PathBuf,
    authority: String,
    /// Distinguishes generation cursors of different server processes.
    epoch: String,
    /// Set when a request may have made a Task runnable.
    dispatch_hint: AtomicBool,
    /// The agent adapter as resolved at start (CLI and toolchain present).
    agent: Value,
    /// Host configuration handed to each run.
    runner: runner::RunnerConfig,
    /// Where the models an agent request may pin come from.
    models: ModelSource,
    /// The last answer of the CLI's model list and when it was taken.
    models_seen: Mutex<Option<(Instant, Result<ModelCatalog, String>)>>,
    /// The Claude adapter (#180): its status as resolved when its model
    /// source was configured, where its models come from and the last answer.
    claude: Value,
    claude_models: ModelSource,
    claude_models_seen: Mutex<Option<(Instant, Result<ModelCatalog, String>)>>,
    /// The Claude answer before the one being asked for, for requests that
    /// arrive while the sidecar is asked.
    claude_models_last: Mutex<Option<Result<ModelCatalog, String>>>,
    /// Why the next submitted Task is not starting, when it is waiting for
    /// storage (#148); null while nothing waits.
    admission: Mutex<Value>,
    /// The owner's registered passkeys and this server's one-time challenges
    /// (#445).
    presence: presence::OwnerPresence,
    /// The resident entrance (#448): this installation and generation, and
    /// what its listener keeps beside the Task record.
    resident: resident_http::ResidentEntrance,
    /// The owner's candidate views last computed, by Task and candidate head
    /// (a saved manifest's digest decides the view; the base never changes).
    candidate_views: Mutex<Vec<(String, String, Value)>>,
    /// Whether the accepted branches fit HEAD and one another, last checked.
    integration: integration::IntegrationViews,
    /// How this server was started, as a line to start the next one with;
    /// null where `serve` did not start it.
    start_hint: Value,
}

/// How many candidate views the owner's API keeps (#449 review).
const CANDIDATE_VIEWS_KEPT: usize = 8;

/// Where the models an agent request may pin come from. The server binary
/// asks the installed CLI; a host without that answer offers no model, and an
/// agent request then cannot be accepted.
#[derive(Clone, Debug)]
pub enum ModelSource {
    NotConfigured,
    /// The installed CLI's own model list for its signed-in account.
    CodexCli,
    /// The fixed Claude sidecar's answer for the installed login (#180).
    ClaudeSidecar,
    /// A fixed answer, for clients and tests that run without the CLI.
    Fixed(Result<ModelCatalog, String>),
}

/// How long an answer of the CLI's model list is reused: an offer stays the
/// same while a request is composed; a failure is asked again soon.
const MODELS_FRESH: Duration = Duration::from_secs(600);
const MODELS_RETRY: Duration = Duration::from_secs(30);

/// The status of a refused submission. A 4xx says the request was not
/// accepted; a store that could not be read or written may already hold the
/// Task (a record published before a failed read-back), so its answer is a
/// 5xx and the client keeps the request to resend it unchanged.
/// A refused create request. For an external resident Task (create v4) the
/// runtime's fixed English reason comes with it (#449): the owner's form
/// shows which rule the request broke. It names no request content.
fn create_refusal(request: &CreateTaskRequestV1, err: &TaskError) -> HttpResponse {
    let detail = match err {
        TaskError::InvalidRequest(reason)
            if matches!(request.work, TaskWorkV1::ExternalResident { .. }) =>
        {
            Some(reason.as_str())
        }
        _ => None,
    };
    match detail {
        Some(detail) => HttpResponse::json(
            submit_error_status(err),
            json!({"ok": false, "error": err.code(), "detail": detail,
                   "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
        ),
        None => HttpResponse::error(submit_error_status(err), err.code()),
    }
}

pub fn submit_error_status(err: &TaskError) -> u16 {
    match err {
        TaskError::Io(_) | TaskError::Corrupt(_) => 500,
        TaskError::Busy => 503,
        _ => 409,
    }
}

/// The typed refusal of any effect on a Task whose record this reader does
/// not verify (#138 PR2-reader): nothing was changed.
fn unreadable_refusal(integrity: &RecordIntegrity) -> HttpResponse {
    let class = integrity.class().unwrap_or(UnreadableClass::Corrupt);
    HttpResponse::json(
        409,
        json!({"ok": false, "error": class.refusal(),
               "record_integrity": integrity.to_json(),
               "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
    )
}

/// A refused owner presence step (#445): its code and a reason code, never
/// request content. Nothing was approved, registered or changed.
/// The fixed code a runtime error carries, when it is one (lower-case
/// letters, digits and `_`); never free text or a path.
fn fixed_reason(error: &TaskError) -> Option<&str> {
    let reason = match error {
        TaskError::Rejected(reason) | TaskError::Corrupt(reason) => reason.as_str(),
        _ => return None,
    };
    (!reason.is_empty()
        && reason.len() <= 96
        && reason
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'))
    .then_some(reason)
}

fn presence_refusal(error: presence::PresenceError) -> HttpResponse {
    HttpResponse::json(
        error.status,
        json!({"ok": false, "error": error.code, "detail": error.reason,
               "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
    )
}

/// A strict read's failure: a record this reader does not verify is refused
/// by its class, any other failure by its code.
fn read_refusal(error: &TaskError) -> HttpResponse {
    HttpResponse::error(
        409,
        error
            .unreadable_class()
            .map_or(error.code(), UnreadableClass::refusal),
    )
}

impl HostApi {
    pub fn new(
        store: Arc<FileTaskStore>,
        repository: &Path,
        listen: SocketAddr,
    ) -> Result<Self, String> {
        if !listen.ip().is_loopback() || !listen.is_ipv4() || listen.port() == 0 {
            return Err("loopback_ipv4_required".into());
        }
        // Restoring the projection verifies every record once, up front.
        let mut index = TaskIndex::new((*store).clone());
        index.refresh().map_err(|err| err.code().to_string())?;
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or(0);
        // The owner's passkeys are kept beside the Tasks in the state directory.
        let owner_presence = presence::OwnerPresence::new(store.root(), listen.port());
        let resident = resident_http::ResidentEntrance::open(store.root())?;
        Ok(Self {
            store,
            index: Mutex::new(index),
            repository: canonical_directory(repository)?,
            authority: listen.to_string(),
            epoch: format!("{:x}{:x}", started, std::process::id()),
            dispatch_hint: AtomicBool::new(true),
            agent: kagiroi_task_runtime::codex::status(),
            runner: runner::RunnerConfig::default(),
            models: ModelSource::NotConfigured,
            models_seen: Mutex::new(None),
            claude: json!({
                "adapter": kagiroi_task_runtime::claude::ADAPTER, "profile": "rust_cargo_test",
                "available": false, "reason": "adapter_not_configured",
            }),
            claude_models: ModelSource::NotConfigured,
            claude_models_seen: Mutex::new(None),
            claude_models_last: Mutex::new(None),
            admission: Mutex::new(Value::Null),
            presence: owner_presence,
            resident,
            integration: Default::default(),
            candidate_views: Mutex::new(Vec::new()),
            start_hint: Value::Null,
        })
    }

    /// The start line `GET /context` shows; `serve` makes it from its own
    /// configuration.
    fn with_start_hint(mut self, hint: Value) -> Self {
        self.start_hint = hint;
        self
    }

    /// Every approval needs a verified owner presence assertion (#445).
    pub fn with_owner_presence_required(mut self, required: bool) -> Self {
        self.presence = self.presence.with_required_for_all_approvals(required);
        self
    }

    /// A shorter owner presence challenge lifetime than the contract's 120 s
    /// (tests); a longer one is not accepted.
    pub fn with_presence_challenge_lifetime(mut self, lifetime: Duration) -> Self {
        self.presence = self.presence.with_challenge_lifetime(lifetime);
        self
    }

    /// The first passkey's one-time code of this API (#445 review), the one
    /// `serve` shows at start on its standard error when that is a terminal.
    /// Issued once, and only while no passkey is registered and registration
    /// is open.
    pub fn issue_owner_presence_bootstrap_code(&self) -> Result<Option<String>, String> {
        self.presence
            .issue_bootstrap_code()
            .map_err(|error| error.reason.to_string())
    }

    /// Why an approved Task's reflection is held (#445 review), or None. It
    /// is held while this server requires the owner's passkey for every
    /// approval and the approval was granted without one (before that was
    /// required) and has not been confirmed with one since.
    fn reflection_hold(&self, task: &TaskSnapshotV1) -> Option<Value> {
        if !self.presence.required_for_all_approvals() || !runner::reflection_ready(task) {
            return None;
        }
        // A Task directory that cannot be named confirms nothing.
        let held = match self.store.task_dir(&task.task_id) {
            Ok(dir) => presence::reflection_held(task, &dir, self.store.root()),
            Err(_) => presence::approval_record(task).is_none(),
        };
        // The recorded values the owner would confirm, as recorded.
        let approval = presence::granted_approval_binding(task)
            .map(|binding| binding.request()["binding"].clone())
            .unwrap_or(Value::Null);
        held.then(|| {
            json!({
                "reason": "approval_without_owner_presence",
                "approval": approval,
                "detail": "this server requires the owner's passkey for every approval and this approval was granted without one; cancel the Task, or confirm the recorded approval with a passkey (POST /tasks/{task_id}/approve with the same four values and owner_presence)",
                "actions": ["cancel", "confirm_with_owner_presence"],
            })
        })
    }

    /// A warning for the owner (#445 review): a server that required the
    /// owner's passkey for every approval held this Task's reflection (its
    /// approval was granted without one), and this server does not require
    /// it. The hold does not continue across such a restart: the reflection
    /// runs, or ran, without a confirmation. Nothing else changes.
    fn presence_warning(&self, task: &TaskSnapshotV1) -> Option<Value> {
        if self.presence.required_for_all_approvals()
            || !matches!(task.state, TaskState::Applying | TaskState::Completed)
            || presence::approval_record(task).is_some()
        {
            return None;
        }
        let dir = self.store.task_dir(&task.task_id).ok()?;
        (presence::was_held(task, &dir)
            && presence::confirmation(task, &dir, self.store.root()).is_none())
        .then(|| {
            json!({
                "reason": "held_approval_reflected_without_requirement",
                "reflected": task.state == TaskState::Completed,
                "detail": "a server that required the owner's passkey for every approval held this Task's reflection because its approval was granted without one; this server does not require it, so the hold does not continue and the reflection runs without a confirmation. Start the server without --allow-approvals-without-presence to keep such approvals held",
            })
        })
    }

    /// The host configuration runs receive (the canonical profile's lanes).
    pub fn with_runner(mut self, config: runner::RunnerConfig) -> Self {
        self.runner = config;
        self
    }

    /// Where the models an agent request may pin come from.
    pub fn with_models(mut self, source: ModelSource) -> Self {
        self.models = source;
        self
    }

    /// Offers the Claude adapter (#180): its installation is the one the
    /// runner is configured with (call after `with_runner`), and its models
    /// come from `source`. Without this call the adapter is reported as not
    /// configured and a request for it is refused.
    pub fn with_claude_models(mut self, source: ModelSource) -> Self {
        if !matches!(source, ModelSource::NotConfigured) {
            self.claude = kagiroi_task_runtime::claude::status(&self.runner.claude);
        }
        self.claude_models = source;
        self
    }

    /// The models an adapter offers now: its provider is asked again once an
    /// answer is stale, and a failed answer is a typed reason, never an empty
    /// offer. An adapter that is not available is not asked.
    fn models(&self, adapter: AgentAdapterV1) -> Result<ModelCatalog, String> {
        let (source, seen) = match adapter {
            AgentAdapterV1::CodexCli => (&self.models, &self.models_seen),
            AgentAdapterV1::ClaudeAgentSdk => (&self.claude_models, &self.claude_models_seen),
            AgentAdapterV1::Unknown(_) => return Err("agent_adapter_unknown".into()),
        };
        match source {
            ModelSource::NotConfigured => Err("model_source_not_configured".into()),
            ModelSource::Fixed(answer) => answer.clone(),
            ModelSource::CodexCli | ModelSource::ClaudeSidecar => {
                if adapter == AgentAdapterV1::ClaudeAgentSdk && self.claude["available"] != true {
                    return Err(self.claude["reason"]
                        .as_str()
                        .unwrap_or("agent_adapter_unavailable")
                        .to_string());
                }
                // Asking the Claude sidecar can take seconds (#180): a request
                // that arrives meanwhile gets the answer before it, or a
                // reason, instead of waiting behind it. The Codex list keeps
                // its behaviour: its callers wait for the one answer.
                let mut seen = if adapter == AgentAdapterV1::ClaudeAgentSdk {
                    match seen.try_lock() {
                        Ok(seen) => seen,
                        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
                        Err(std::sync::TryLockError::WouldBlock) => {
                            return self
                                .claude_models_last
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .clone()
                                .unwrap_or_else(|| Err("agent_models_refreshing".into()));
                        }
                    }
                } else {
                    seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
                };
                if let Some((at, answer)) = seen.as_ref() {
                    let fresh = if answer.is_ok() {
                        MODELS_FRESH
                    } else {
                        MODELS_RETRY
                    };
                    if at.elapsed() < fresh {
                        return answer.clone();
                    }
                }
                let answer = match adapter {
                    AgentAdapterV1::CodexCli => kagiroi_task_runtime::codex::model_catalog(),
                    AgentAdapterV1::ClaudeAgentSdk => {
                        kagiroi_task_runtime::claude::model_catalog(&self.runner.claude)
                    }
                    // Answered above: an adapter this build does not have offers nothing.
                    AgentAdapterV1::Unknown(_) => {
                        Err(TaskError::Rejected("agent_adapter_unknown".into()))
                    }
                }
                .map_err(|error| error.to_string());
                if adapter == AgentAdapterV1::ClaudeAgentSdk {
                    *self
                        .claude_models_last
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(answer.clone());
                }
                *seen = Some((Instant::now(), answer.clone()));
                answer
            }
        }
    }

    /// The admission the dispatcher last found for the next submitted Task,
    /// shown while that Task waits for storage.
    fn waiting(&self) -> Value {
        self.admission
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn refresh_index(&self) -> Result<(), TaskError> {
        let prepared = { self.index().prepare_refresh() };
        let verified = prepared.verify()?;
        self.index().publish_refresh(verified);
        Ok(())
    }

    fn set_waiting(&self, admission: Value) {
        *self
            .admission
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = admission;
    }

    fn models_capability(&self, adapter: AgentAdapterV1) -> Value {
        match (self.models(adapter), adapter) {
            (Ok(catalog), AgentAdapterV1::CodexCli) => catalog.to_json(),
            (Ok(catalog), AgentAdapterV1::ClaudeAgentSdk) => {
                kagiroi_task_runtime::claude::catalog_json(&catalog)
            }
            (Ok(_), AgentAdapterV1::Unknown(_)) => {
                json!({"available": false, "reason": "agent_adapter_unknown"})
            }
            (Err(reason), _) => json!({"available": false, "reason": reason}),
        }
    }

    fn index(&self) -> MutexGuard<'_, TaskIndex> {
        // A panicked reader cannot leave the projection half-updated: entries
        // are replaced whole. Keep serving instead of propagating the poison.
        self.index
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Refreshes one Task's projection. The refresh never waits for the record
    /// lock, so a Task whose record another holder has (its runner publishing
    /// an event, or a reader: `FileTaskStore::load` takes the lock
    /// exclusively) keeps its last projection. A Task that was just accepted
    /// has none yet: while its first events are written it would be absent
    /// from the projection although the store holds it. Such a Task is tried
    /// again for a bounded time and is then `Busy`; only a Task the store does
    /// not hold stays absent.
    ///
    /// A view of the Task (`current`) also holds every write the server
    /// answered before it (#441: right after an operation was answered 202, a
    /// reader held the record and the owner's view did not list it). Its
    /// projection is one this call read, or one whose record files have not
    /// changed since it was read. Otherwise it is tried again as long as a
    /// run's own read of its record waits for such a reader, and is then
    /// `Busy`: never answered as the Task.
    fn refresh_index_task(&self, id: &str, current: bool) -> Result<(), TaskError> {
        // A Task just accepted: its creator is writing its first events.
        const FIRST_PROJECTION_WAIT: Duration = Duration::from_millis(250);
        // As the runner's own read of its record (`OWN_RECORD_WAIT`).
        const BEHIND_RECORD_WAIT: Duration = Duration::from_secs(2);
        let started = Instant::now();
        loop {
            // Verified without the projection lock (D3): readers of other
            // Tasks are not held while this record is read.
            let prepared = { self.index().prepare_task_refresh(id)? };
            let verified = prepared.verify()?;
            let projected = {
                let mut index = self.index();
                let read = index.publish_refresh(verified);
                let projected = index.get(id).is_some();
                if projected && (!current || read || index.is_current(id)) {
                    return Ok(());
                }
                projected
            };
            if !projected {
                match self.store.task_dir(id) {
                    Ok(_) => {}
                    Err(TaskError::NotFound) => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
            let bound = if projected {
                BEHIND_RECORD_WAIT
            } else {
                FIRST_PROJECTION_WAIT
            };
            if started.elapsed() >= bound {
                return Err(TaskError::Busy);
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn generation_token(&self, generation: u64) -> String {
        format!("{}-{generation}", self.epoch)
    }

    pub fn handle(&self, request: &HttpRequest) -> HttpResponse {
        if let Err(code) = validate_request_origin(request, &self.authority) {
            return HttpResponse::error(403, code);
        }
        if request.body.len() > MAX_BODY_BYTES {
            return HttpResponse::error(413, "request_too_large");
        }
        if request.method == "GET" && !request.body.is_empty() {
            return HttpResponse::error(400, "get_body_forbidden");
        }
        if request.method == "POST"
            && request.headers.get("content-type").map(String::as_str) != Some("application/json")
        {
            return HttpResponse::error(415, "json_content_type_required");
        }
        // Static assets and the context never touch the store.
        if request.method == "GET" {
            match request.target.as_str() {
                "/" => {
                    return HttpResponse::asset(
                        "text/html; charset=utf-8",
                        DOCUMENT_CSP,
                        WORKBENCH_HTML,
                    );
                }
                "/assets/workbench.css" => {
                    return HttpResponse::asset(
                        "text/css; charset=utf-8",
                        NON_DOCUMENT_CSP,
                        WORKBENCH_CSS,
                    );
                }
                "/assets/workbench.js" => {
                    return HttpResponse::asset(
                        "text/javascript; charset=utf-8",
                        NON_DOCUMENT_CSP,
                        WORKBENCH_JS,
                    );
                }
                "/assets/task_api.js" => {
                    return HttpResponse::asset(
                        "text/javascript; charset=utf-8",
                        NON_DOCUMENT_CSP,
                        TASK_API_JS,
                    );
                }
                "/assets/task_view.js" => {
                    return HttpResponse::asset(
                        "text/javascript; charset=utf-8",
                        NON_DOCUMENT_CSP,
                        TASK_VIEW_JS,
                    );
                }
                _ => {}
            }
        }
        if request.target.starts_with("/assets/") {
            return HttpResponse::error(404, "asset_not_found");
        }
        if request.method == "GET" && request.target == "/context" {
            let mut caps = capabilities();
            // `agent_adapter` and `agent_models` stay the Codex adapter's
            // answer, as clients written before #180 read them; `agent_adapters`
            // lists every adapter with its own status and models.
            let codex_models = self.models_capability(AgentAdapterV1::CodexCli);
            caps["agent_adapter"] = self.agent.clone();
            caps["agent_models"] = codex_models.clone();
            caps["agent_adapters"] = json!([
                {"adapter": "codex_cli", "status": self.agent, "models": codex_models},
                {"adapter": kagiroi_task_runtime::claude::ADAPTER, "status": self.claude,
                 "models": self.models_capability(AgentAdapterV1::ClaudeAgentSdk)},
            ]);
            caps["storage_budget"] = self.runner.storage.record();
            caps["failed_run_retention"] = self.runner.failed_retention.record();
            // Whether approvals need the owner's passkey and whether one is
            // registered (#445); GET /owner/presence has the details.
            caps["owner_presence"] = self.presence.summary();
            caps["verification_scope"] = runner::verification_scope();
            caps["verification_preview"] = Value::Bool(true);
            caps["verification_profiles"] = json!([
                {"profile": "rust_cargo_test", "available": self.agent["available"] == true || self.claude["available"] == true},
                runner::canonical_profile(&self.runner),
            ]);
            let (view_read, view_run) = self.desktop_view_read();
            return HttpResponse::json(
                200,
                json!({
                    "ok": true, "repository": self.repository,
                    "verification_programs": [
                        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3",
                        "/Library/Developer/CommandLineTools/usr/bin/python3",
                    ],
                    "capabilities": caps,
                    "limits": {
                        "max_request_body_bytes": MAX_BODY_BYTES,
                        "max_proposal_diff_bytes": MAX_PROPOSAL_DIFF_BYTES,
                        "max_parallel_runs": self.runner.run_limits.total,
                        "max_parallel_runs_outside_ram_ledger":
                            self.runner.run_limits.outside_ledger,
                    },
                    // The same installation, runtime, generation and target
                    // nonce the residents' description shows (#448, A01).
                    "resident_entrance": self.resident_summary(),
                    // This server generation: its end, what is left and
                    // whether it is closing (#446).
                    "server_generation": self.server_generation(),
                    // The line the owner starts the next generation with
                    // (H9); nothing here starts one.
                    "start_hint": self.start_hint,
                    // The desktop's last read of its copy (H10) and the run
                    // it named; whether it was shown is not known.
                    "desktop_view_last_read_unix_ms": view_read,
                    "desktop_view_run": view_run,
                }),
            );
        }
        if request.method == "GET" && request.target == "/api" {
            return HttpResponse::json(200, api_description());
        }
        if request.method == "GET" && request.target == "/source" {
            return HttpResponse::json(
                200,
                json!({"ok": true, "repository": self.repository,
                       "head": runner::source_head(&self.repository)}),
            );
        }
        if request.method == "GET" && request.target == "/health" {
            return match self.refresh_index() {
                Ok(_) => {
                    let index = self.index();
                    let unverifiable = index
                        .tasks()
                        .filter(|task| task.integrity != RecordIntegrity::Verified)
                        .count();
                    HttpResponse::json(
                        200,
                        json!({"ok": true, "unverifiable_records": unverifiable,
                               "generation": self.generation_token(index.generation()),
                               "server_generation": self.server_generation(),
                               "projection": {"records_replayed": index.records_replayed()},
                               "capabilities": capabilities()}),
                    )
                }
                Err(err) => HttpResponse::error(503, err.code()),
            };
        }
        let (path, query) = request
            .target
            .split_once('?')
            .unwrap_or((&request.target, ""));
        if path == "/tasks" {
            return match request.method.as_str() {
                "POST" if query.is_empty() => self.submit(&request.body),
                "POST" => HttpResponse::error(400, "unexpected_query"),
                "GET" => self.list(query),
                _ => HttpResponse::error(405, "method_not_allowed"),
            };
        }
        if path == "/verification-preview" {
            if request.method != "POST" {
                return HttpResponse::error(405, "method_not_allowed");
            }
            if !query.is_empty() {
                return HttpResponse::error(400, "unexpected_query");
            }
            let Some(paths) = strict_json(&request.body)
                .ok()
                .and_then(|value| serde_json::from_value::<Vec<String>>(value).ok())
            else {
                return HttpResponse::error(400, "invalid_scope");
            };
            return match self
                .integration
                .verification_preview(&self.repository, &paths)
            {
                Ok(preview) => HttpResponse::json(200, json!({"ok": true, "preview": preview})),
                Err("invalid_scope") => HttpResponse::error(400, "invalid_scope"),
                Err(reason) => {
                    HttpResponse::json(200, json!({"ok": true, "preview": null, "reason": reason}))
                }
            };
        }
        if path == "/integration" {
            return match request.method.as_str() {
                "GET" if query.is_empty() => self.integration(),
                "GET" => HttpResponse::error(400, "unexpected_query"),
                _ => HttpResponse::error(405, "method_not_allowed"),
            };
        }
        if path == "/owner/presence" || path.starts_with("/owner/presence/") {
            return self.owner_presence(request, path, query);
        }
        if path.starts_with("/owner/") {
            return self.resident_owner(request, path, query);
        }
        self.task_route(request)
    }

    /// The owner's passkey entrances (#445), on this loopback API with the
    /// same Host/Origin checks. Registration is open only while no passkey is
    /// registered; every further one needs an assertion of a registered one.
    fn owner_presence(&self, request: &HttpRequest, path: &str, query: &str) -> HttpResponse {
        const ROUTES: [&str; 4] = [
            "/owner/presence",
            "/owner/presence/register/options",
            "/owner/presence/register",
            "/owner/presence/challenge",
        ];
        if !ROUTES.contains(&path) {
            return HttpResponse::error(404, "route_not_found");
        }
        if !query.is_empty() {
            return HttpResponse::error(400, "unexpected_query");
        }
        if request.body.len() > presence::MAX_REQUEST_BYTES {
            return HttpResponse::error(413, "request_too_large");
        }
        let expected = if path == "/owner/presence" {
            "GET"
        } else {
            "POST"
        };
        if request.method != expected {
            return HttpResponse::error(405, "method_not_allowed");
        }
        if path == "/owner/presence" {
            return HttpResponse::json(200, self.presence.status());
        }
        let Ok(body) = strict_json(&request.body) else {
            return HttpResponse::error(400, "invalid_or_duplicate_json");
        };
        let answer = match path {
            "/owner/presence/register/options" => self.presence.registration_options(&body),
            "/owner/presence/register" => self.presence.register(body),
            _ => self.presence.challenge(body),
        };
        match answer {
            Ok(mut answer) => {
                answer["acceptance_eligible"] = json!(false);
                answer["release_proof"] = json!(false);
                HttpResponse::json(200, answer)
            }
            Err(error) => presence_refusal(error),
        }
    }

    /// The exact approval with the owner's presence (#445). The four approval
    /// values reach the runtime as they came; an `owner_presence` assertion
    /// beside them is a separate envelope, verified here for
    /// `approve_reflection` and exactly those values with this Task's ID
    /// before the runtime is called, and its record is kept in the approval.
    fn approve(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        // The exact approval is validated against the strictly replayed
        // log and the re-verified review bytes by the runtime.
        let mut body = match strict_json(body) {
            Ok(body) => body,
            Err(()) => return HttpResponse::error(400, "invalid_or_duplicate_json"),
        };
        let assertion = body
            .as_object_mut()
            .and_then(|object| object.remove("owner_presence"));
        // A reflection held for lack of presence (#445 review): the same four
        // values with a passkey confirm the approval already recorded.
        if let Ok(task) = self.store.load(task_id) {
            if self.reflection_hold(&task).is_some() {
                return self.confirm_held_reflection(&task, &body, assertion);
            }
        }
        let record = match assertion {
            None if self.presence.required_for_all_approvals() => {
                return presence_refusal(presence::PresenceError::required(
                    "owner_presence_assertion_required",
                ));
            }
            None => None,
            Some(assertion) => {
                let binding = presence::PresenceBinding::approval(task_id, &body);
                match self.presence.verify(&assertion, binding.as_ref()) {
                    Ok(record) => Some(record.to_value()),
                    Err(error) => return presence_refusal(error),
                }
            }
        };
        let approved = match record {
            Some(record) => {
                runner::approve_with_presence(&self.store, task_id, &body, Some(record))
            }
            None => runner::approve(&self.store, task_id, &body),
        };
        match approved {
            Ok(task) => {
                self.dispatch_hint.store(true, Ordering::SeqCst);
                HttpResponse::json(
                    202,
                    json!({"ok": true, "approval_accepted": true, "task": task, "capabilities": capabilities()}),
                )
            }
            Err(err) => HttpResponse::json(
                409,
                json!({"ok": false,
                       "error": err.unreadable_class().map_or(err.code(), UnreadableClass::refusal),
                       "detail": err.to_string(),
                       "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
            ),
        }
    }

    /// `POST /tasks/{id}/review` `{fix_id}` (#452): the owner asks for review of
    /// a resident Task's fixed candidate whose verification passed at the
    /// current revision.
    fn request_review(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        let fix_id = match strict_json(body) {
            Ok(Value::Object(object)) if object.len() == 1 => object
                .get("fix_id")
                .and_then(Value::as_str)
                .map(str::to_string),
            _ => None,
        };
        let Some(fix_id) = fix_id else {
            return HttpResponse::error(400, "fix_id_required");
        };
        match resident::request_review(&self.store, task_id, &fix_id) {
            Ok(task) => HttpResponse::json(
                202,
                json!({"ok": true, "review_requested": true, "task": task,
                       "capabilities": capabilities()}),
            ),
            Err(error) => resident_refusal(&error),
        }
    }

    /// `POST /tasks/{id}/review/withdraw` `{}`: the review request is taken
    /// back and the Task is Ready again.
    fn withdraw_review(&self, task_id: &str, body: &[u8]) -> HttpResponse {
        if strict_json(body).ok() != Some(json!({})) {
            return HttpResponse::error(400, "empty_object_required");
        }
        match resident::withdraw_review(&self.store, task_id) {
            Ok(task) => HttpResponse::json(
                200,
                json!({"ok": true, "review_withdrawn": true, "task": task}),
            ),
            Err(error) => resident_refusal(&error),
        }
    }

    /// `POST /tasks/{id}/operations/{operation_id}/resolve` `{outcome, effect}`
    /// (7.3): the owner states what it found for an unknown result.
    fn resolve_operation(&self, task_id: &str, operation_id: &str, body: &[u8]) -> HttpResponse {
        let stated = match strict_json(body) {
            Ok(Value::Object(object)) if object.len() == 2 => (
                object
                    .get("outcome")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok()),
                object
                    .get("effect")
                    .cloned()
                    .and_then(|value| serde_json::from_value(value).ok()),
            ),
            _ => (None, None),
        };
        let (Some(outcome), Some(effect)) = stated else {
            return HttpResponse::error(400, "outcome_and_effect_required");
        };
        match resident::resolve_unknown(&self.store, task_id, operation_id, outcome, effect) {
            Ok(task) => {
                self.dispatch_hint.store(true, Ordering::SeqCst);
                HttpResponse::json(200, json!({"ok": true, "resolved": true, "task": task}))
            }
            Err(error) => resident_refusal(&error),
        }
    }

    /// Confirms, with the owner's passkey, an approval granted without one
    /// whose reflection is held (#445 review). The values must be the ones
    /// recorded; the verified record is kept beside the Task record, the
    /// reflection then runs and its record includes the confirmation.
    fn confirm_held_reflection(
        &self,
        task: &TaskSnapshotV1,
        body: &Value,
        assertion: Option<Value>,
    ) -> HttpResponse {
        let Some(binding) = presence::granted_approval_binding(task) else {
            return HttpResponse::error(409, "approval_record_invalid");
        };
        if presence::PresenceBinding::approval(&task.task_id, body).as_ref() != Some(&binding) {
            return HttpResponse::error(409, "held_reflection_values_mismatch");
        }
        let Some(assertion) = assertion else {
            return presence_refusal(presence::PresenceError::required(
                "owner_presence_assertion_required",
            ));
        };
        let record = match self.presence.verify(&assertion, Some(&binding)) {
            Ok(record) => record,
            Err(error) => return presence_refusal(error),
        };
        let kept = self
            .store
            .task_dir(&task.task_id)
            .map_err(|error| error.code().to_string())
            .and_then(|dir| {
                presence::write_confirmation(&dir, task, &record)
                    .map_err(|error| error.reason.to_string())
            });
        match kept {
            Ok(()) => {
                self.dispatch_hint.store(true, Ordering::SeqCst);
                HttpResponse::json(
                    202,
                    json!({"ok": true, "reflection_confirmed": true,
                           "owner_presence": record.to_value(), "task": task,
                           "capabilities": capabilities()}),
                )
            }
            Err(reason) => HttpResponse::json(
                500,
                json!({"ok": false, "error": "presence_store_unavailable", "detail": reason,
                       "acceptance_eligible": false, "release_proof": false, "direct_merge": false}),
            ),
        }
    }

    /// `GET /tasks/{task_id}/candidate` (#449): the owner's view of an
    /// external resident Task's candidate, from the runtime: its revision and
    /// base, the changed paths and a bounded unified diff against the base.
    fn candidate(&self, task: &TaskSnapshotV1) -> HttpResponse {
        let Some(state) = task.external.as_ref() else {
            return HttpResponse::error(409, "not_an_external_resident_task");
        };
        // A saved head's view is computed once (#449 review): its manifest
        // and the base decide it.
        let key = state.candidate_head.clone();
        let kept = key.as_ref().and_then(|head| {
            self.candidate_views
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .iter()
                .find(|(id, at, _)| *id == task.task_id && at == head)
                .map(|(_, _, view)| view.clone())
        });
        let computed = match kept {
            Some(view) => Ok(view),
            None => {
                resident::candidate::view::owner_view(&self.store, &task.task_id).inspect(|view| {
                    if let Some(head) = &key
                        && view["candidate_head"] == json!(head)
                    {
                        let mut views = self
                            .candidate_views
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        views.retain(|(id, _, _)| *id != task.task_id);
                        views.push((task.task_id.clone(), head.clone(), view.clone()));
                        if views.len() > CANDIDATE_VIEWS_KEPT {
                            views.remove(0);
                        }
                    }
                })
            }
        };
        match computed {
            Ok(view) => HttpResponse::json(
                200,
                json!({"ok": true, "candidate": view,
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            Err(error) => HttpResponse::json(
                409,
                json!({"ok": false,
                       "error": error.unreadable_class().map_or(error.code(), UnreadableClass::refusal),
                       "detail": fixed_reason(&error),
                       "acceptance_eligible": false, "release_proof": false}),
            ),
        }
    }

    /// `GET /integration`: how the accepted branches of this repository fit
    /// HEAD and one another, and which open Tasks may write the same place.
    /// The projection is only read to copy what the check needs: no git runs
    /// while it is locked.
    fn integration(&self) -> HttpResponse {
        if let Err(error) = self.refresh_index() {
            return HttpResponse::error(503, error.code());
        }
        let (mut accepted, mut open, mut unread) = (Vec::new(), Vec::new(), 0);
        for entry in self.index().tasks() {
            let Some(task) = entry
                .snapshot
                .as_deref()
                .filter(|_| entry.integrity == RecordIntegrity::Verified)
            else {
                unread += 1;
                continue;
            };
            if Path::new(&task.request.source.repository) == self.repository {
                accepted.extend(integration::AcceptedBranch::of(
                    task,
                    entry.changed_at_unix_ms(),
                ));
                open.extend(integration::OpenScope::of(task));
            }
        }
        let mut view = self
            .integration
            .view(&self.store, &self.repository, accepted);
        view["overlaps"] = integration::overlaps(&open);
        view["unverifiable_records"] = json!(unread);
        HttpResponse::json(200, json!({"ok": true, "integration": view}))
    }

    fn list(&self, query: &str) -> HttpResponse {
        let since = if query.is_empty() {
            None
        } else {
            match query.strip_prefix("since=") {
                Some(token) if !token.is_empty() && token.len() <= 96 => Some(token),
                _ => return HttpResponse::error(400, "invalid_generation_cursor"),
            }
        };
        // A concurrent cancel may publish the log, head and index while a list
        // is being read. Give a short publication time to finish, without
        // holding the index mutex across filesystem reads or between attempts.
        let deadline = Instant::now() + Duration::from_millis(250);
        let index = loop {
            let prepared = { self.index().prepare_refresh() };
            let verified = match prepared.verify() {
                Ok(batch) => batch,
                Err(err) => return HttpResponse::error(503, err.code()),
            };
            let mut index = self.index();
            if index.publish_current_refresh(verified) {
                break index;
            }
            drop(index);
            if Instant::now() >= deadline {
                return HttpResponse::error(409, "task_record_busy");
            }
            thread::sleep(Duration::from_millis(2));
        };
        let generation = self.generation_token(index.generation());
        if since == Some(generation.as_str()) {
            drop(index);
            return HttpResponse::json(
                200,
                json!({"ok": true, "unchanged": true, "generation": generation,
                       "admission": self.waiting(), "entrance": self.entrance_notice()}),
            );
        }
        // A record that never verified has no snapshot and so no repository:
        // it is listed by ID, class and a fixed reason only, never with its
        // request or artifact paths (#138 PR2-reader). One with a last
        // verified snapshot is a Task above, its integrity labelled.
        let entries = index.snapshot_entries();
        drop(index);
        let mut unreadable = Vec::new();
        let tasks: Vec<Value> = entries
            .iter()
            .filter_map(|(id, entry)| {
                let Some(task) = entry.snapshot.as_deref() else {
                    unreadable.push(json!({"task_id": id,
                                           "record_integrity": entry.integrity.to_json()}));
                    return None;
                };
                (Path::new(&task.request.source.repository) == self.repository).then(|| {
                    let mut summary = task_summary(task, &entry.integrity);
                    if let Some(hold) = self.reflection_hold(task) {
                        summary["reflection_hold"] = hold;
                    }
                    if let Some(warning) = self.presence_warning(task) {
                        summary["presence_warning"] = warning;
                    }
                    summary
                })
            })
            .collect();
        HttpResponse::json(
            200,
            json!({"ok": true, "generation": generation, "tasks": tasks,
                   "unreadable_tasks": unreadable,
                   "unverifiable_records_without_snapshot": unreadable.len(),
                   "admission": self.waiting(), "entrance": self.entrance_notice(),
                   "capabilities": capabilities()}),
        )
    }

    fn submit(&self, bytes: &[u8]) -> HttpResponse {
        let value = match strict_json(bytes) {
            Ok(value) => value,
            Err(()) => return HttpResponse::error(400, "invalid_or_duplicate_json"),
        };
        let request: CreateTaskRequestV1 = match serde_json::from_value(value) {
            Ok(request) => request,
            Err(_) => return HttpResponse::error(400, "task_request_invalid"),
        };
        // Exact configured namespace, without aliases or implicit cwd fallback.
        if Path::new(&request.source.repository) != self.repository
            || canonical_directory(Path::new(&request.source.repository))
                .map_or(true, |path| path != self.repository)
        {
            return HttpResponse::error(403, "repository_scope_mismatch");
        }
        // The request's own shape first, so a malformed model is an invalid
        // request rather than an unknown one.
        if let Err(err) = kagiroi_task_runtime::model::validate_request(&request) {
            return create_refusal(&request, &err);
        }
        if matches!(&request.work, TaskWorkV1::GuestBuild { .. }) {
            return HttpResponse::error(403, "guest_build_local_adapter_required");
        }
        // An external resident Task (create v4) is the owner's: this loopback
        // entry is the only way one is created (#444). Its deadline is checked
        // against the clock now, unless the store already holds this very
        // request, whose resend reaches its Task.
        if matches!(&request.work, TaskWorkV1::ExternalResident { .. })
            && !self
                .store
                .load(&task_id_for_request(&request.request_id))
                .is_ok_and(|held| held.request == request)
            && let Err(err) = validate_request_at(&request, resident::now_unix_ms())
        {
            return create_refusal(&request, &err);
        }
        if let Some(refused) = self.refuse_model(&request) {
            return refused;
        }
        match self.store.submit(request) {
            Ok(task) => {
                self.dispatch_hint.store(true, Ordering::SeqCst);
                HttpResponse::json(
                    202,
                    json!({
                        "ok": true, "task_accepted": true, "task": task,
                        "capabilities": capabilities(),
                    }),
                )
            }
            Err(err) => HttpResponse::error(submit_error_status(&err), err.code()),
        }
    }

    /// An agent request must pin a model and effort the CLI offers now. A
    /// resend of a request the store already holds reaches its Task even if
    /// the offer has changed since it was accepted.
    fn refuse_model(&self, request: &CreateTaskRequestV1) -> Option<HttpResponse> {
        let TaskWorkV1::Agent { adapter, model, .. } = &request.work else {
            return None;
        };
        let Some(choice) = model else {
            return Some(HttpResponse::error(400, "agent_model_required"));
        };
        if self
            .store
            .load(&task_id_for_request(&request.request_id))
            .is_ok_and(|held| held.request == *request)
        {
            return None;
        }
        // An adapter this build does not have: a record that names one reads
        // back and is kept, but no new request for it is accepted.
        if matches!(adapter, AgentAdapterV1::Unknown(_)) {
            return Some(HttpResponse::error(409, "agent_adapter_unknown"));
        }
        match self.models(*adapter) {
            Err(_) => Some(HttpResponse::error(409, "agent_models_unavailable")),
            Ok(catalog) => catalog
                .check(choice)
                .err()
                .map(|code| HttpResponse::error(409, code)),
        }
    }

    fn task_route(&self, request: &HttpRequest) -> HttpResponse {
        let (path, query) = request
            .target
            .split_once('?')
            .unwrap_or((&request.target, ""));
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() < 3 || !parts[0].is_empty() || !safe_segment(parts[2]) {
            return HttpResponse::error(404, "route_not_found");
        }
        let task_id = parts[2];
        if parts[1] != "events" && !query.is_empty() {
            return HttpResponse::error(400, "unexpected_query");
        }
        // Cancellation is a strict per-Task operation, never dependent on a
        // potentially expensive unrelated display-index refresh.
        if request.method == "POST"
            && parts[1] == "tasks"
            && parts.len() == 4
            && parts[3] == "cancel"
        {
            if strict_json(&request.body).ok() != Some(json!({})) {
                return HttpResponse::error(400, "empty_cancel_object_required");
            }
            let task = match self.store.load(task_id) {
                Ok(task) => task,
                Err(TaskError::NotFound) => return HttpResponse::error(404, "task_not_found"),
                Err(error) => return read_refusal(&error),
            };
            if Path::new(&task.request.source.repository) != self.repository {
                return HttpResponse::error(403, "repository_scope_mismatch");
            }
            return match self.store.cancel(task_id) {
                Ok(task) => {
                    // An external resident Task records the cancellation at once
                    // and ends when its open operations are closed and its
                    // unknown results resolved by the owner (#444, contract
                    // 7.3): here when nothing holds it, otherwise by the
                    // dispatcher.
                    let task = if task.external.is_some() && !task.state.is_terminal() {
                        runner::finalize_cancelled(&self.store, task_id)
                            .ok()
                            .flatten()
                            .unwrap_or(task)
                    } else {
                        task
                    };
                    self.dispatch_hint.store(true, Ordering::SeqCst);
                    HttpResponse::json(200, json!({"ok":true,"task":task}))
                }
                Err(error) => read_refusal(&error),
            };
        }
        // Existence and scope come from the verified projection. Every effect
        // below re-reads the store strictly; the projection authorizes nothing.
        // A view (GET) answers the projection itself, so it must hold every
        // write answered before this request.
        let (task, integrity) = {
            match self.refresh_index_task(task_id, request.method == "GET") {
                Ok(()) => {}
                // The store holds the Task and another holder keeps its
                // record: not an absent Task, and worth asking again.
                Err(TaskError::Busy) => return HttpResponse::error(409, "task_record_busy"),
                Err(err) => return HttpResponse::error(404, err.code()),
            }
            let index = self.index();
            match index.get(task_id) {
                Some(entry) => (entry.snapshot.clone(), entry.integrity.clone()),
                None => return HttpResponse::error(404, "task_not_found"),
            }
        };
        let Some(task) = task else {
            return unreadable_refusal(&integrity);
        };
        // A store can contain old tasks, but a server's scope cannot silently
        // expand to a different repository when its configuration changes.
        if Path::new(&task.request.source.repository) != self.repository {
            return HttpResponse::error(403, "repository_scope_mismatch");
        }
        let verified = integrity == RecordIntegrity::Verified;
        let unverifiable = || unreadable_refusal(&integrity);
        match (request.method.as_str(), parts[1], parts.len()) {
            // The last verified record stays readable, labelled as such.
            // The closeout of a run that ended without its review is kept
            // beside the events (#148); a reviewed run carries it in the review.
            ("GET", "tasks", 3) => HttpResponse::json(
                200,
                json!({"ok": true, "task": &*task, "record_integrity": integrity.to_json(),
                       "closeout": self.store.task_dir(&task.task_id).ok()
                           .and_then(|dir| kagiroi_task_runtime::closeout::read_sidecar(&dir)),
                       "lane_sweep": self.store.task_dir(&task.task_id).ok()
                           .and_then(|dir| runner::lane_sweep_record(&dir)),
                       // How the run ended, what it recorded and what became of
                       // its areas, derived from the records above (#160 E11).
                       "storage_outcome": kagiroi_task_runtime::outcome::outcome(
                           &self.store, &task, &self.runner),
                       // Why an approved Task is not being reflected, or that a
                       // hold did not continue (#445 review).
                       "reflection_hold": self.reflection_hold(&task),
                       "presence_warning": self.presence_warning(&task),
                       // Accepted runs that wait for a generation with
                       // enough time (#446).
                       "resident_start_holds": resident_start_holds(&task, &self.runner),
                       "boot_check_hold": boot_check_hold(&task, &self.runner),
                       // When this run accepted an operation, by event
                       // sequence; events themselves hold no time (H8).
                       "observed_at": self.observed_at(task_id),
                       "capabilities": capabilities()}),
            ),
            // The owner's view of an external resident Task's candidate (#449).
            // Owner-only: this loopback API, never the residents' listener.
            // The owner's actions on residents are 7a's /owner/tasks/... routes.
            ("GET", "tasks", 4) if parts[3] == "candidate" && !verified => unverifiable(),
            ("GET", "tasks", 4) if parts[3] == "candidate" => self.candidate(&task),
            ("POST", "tasks", 4) if parts[3] == "approve" && !verified => unverifiable(),
            // An external resident Task's approval needs the owner's presence
            // (contract 8, 9): without an assertion it is refused before any
            // challenge is consumed and nothing is written; with one, the
            // assertion is verified for exactly these values (#452).
            ("POST", "tasks", 4)
                if parts[3] == "approve"
                    && matches!(task.request.work, TaskWorkV1::ExternalResident { .. })
                    && !strict_json(&request.body).is_ok_and(|body| {
                        body.get("owner_presence")
                            .is_some_and(|value| !value.is_null())
                    }) =>
            {
                HttpResponse::error(409, "presence_required")
            }
            ("POST", "tasks", 4) if parts[3] == "approve" => self.approve(task_id, &request.body),
            // The owner's review of a resident Task's fixed candidate, and
            // its withdrawal (contract 8: no presence, nothing is granted).
            ("POST", "tasks", 4 | 5) if parts[3] == "review" && !verified => unverifiable(),
            ("POST", "tasks", 4) if parts[3] == "review" => {
                self.request_review(task_id, &request.body)
            }
            ("POST", "tasks", 5) if parts[3] == "review" && parts[4] == "withdraw" => {
                self.withdraw_review(task_id, &request.body)
            }
            // The owner aborts an open handoff (contract 11: no presence).
            ("POST", "tasks", 5) if parts[3] == "handoff" && parts[4] == "abort" => {
                if !verified {
                    return unverifiable();
                }
                if strict_json(&request.body).ok() != Some(json!({})) {
                    return HttpResponse::error(400, "empty_object_required");
                }
                match resident::abort_handoff(&self.store, task_id) {
                    Ok(task) => {
                        self.dispatch_hint.store(true, Ordering::SeqCst);
                        HttpResponse::json(
                            200,
                            json!({"ok": true, "handoff_aborted": true, "task": task}),
                        )
                    }
                    Err(error) => resident_refusal(&error),
                }
            }
            // The owner settles an unknown result after checking (7.3).
            ("POST", "tasks", 6)
                if parts[3] == "operations" && parts[5] == "resolve" && safe_segment(parts[4]) =>
            {
                if !verified {
                    return unverifiable();
                }
                self.resolve_operation(task_id, parts[4], &request.body)
            }
            // Display only: the running step's unrecorded output tail.
            ("GET", "live", 3) => HttpResponse::json(
                200,
                json!({"ok": true, "task_id": task_id, "sequence": task.sequence,
                       "live": runner::live_output(&self.store, &task, 64 * 1024),
                       "acceptance_eligible": false, "release_proof": false}),
            ),
            ("GET", "events", 3) => {
                let after = match event_cursor(query) {
                    Ok(after) => after,
                    Err(code) => return HttpResponse::error(400, code),
                };
                if after > task.sequence {
                    return HttpResponse::error(409, "cursor_ahead_of_task");
                }
                let events: Vec<_> = task
                    .events
                    .iter()
                    .filter(|event| event.sequence > after)
                    .take(128)
                    .collect();
                HttpResponse::json(
                    200,
                    json!({
                            "ok": true, "task_id": task_id, "after": after,
                            "head_sequence": task.sequence, "events": events,
                            "record_integrity": integrity.to_json(),
                            "transport": "local_task_event_page", "mcp_events_delivery": false,
                    }),
                )
            }
            ("GET", "artifacts", 3) if !verified => unverifiable(),
            ("GET", "artifacts", 3) => match runner::artifacts_for_snapshot(&self.store, &task) {
                Ok(artifacts) => HttpResponse::json(
                    200,
                    json!({"ok": true, "task_id": task_id, "artifacts": artifacts,
                           "artifact_verification": "digest_verified_on_this_request"}),
                ),
                Err(err) => HttpResponse::error(409, err.code()),
            },
            ("GET", "artifacts", 4) if !verified => unverifiable(),
            ("GET", "artifacts", 4) if safe_segment(parts[3]) => {
                match runner::read_artifact_for_snapshot(&self.store, &task, parts[3]) {
                    Ok(bytes) => HttpResponse {
                        status: 200,
                        content_type: "text/plain; charset=utf-8",
                        content_security_policy: NON_DOCUMENT_CSP,
                        body: bytes,
                    },
                    Err(err) => HttpResponse::error(409, err.code()),
                }
            }
            ("GET", "evidence", 3) => {
                // An export is a strict replay plus a full artifact check.
                let task = match self.store.load(task_id) {
                    Ok(task) => task,
                    Err(err) => return read_refusal(&err),
                };
                if task.events.len() as u64 != task.sequence {
                    return HttpResponse::error(409, "evidence_export_incomplete");
                }
                let artifacts = match runner::artifacts_for_snapshot(&self.store, &task) {
                    Ok(artifacts) => artifacts,
                    Err(err) => return HttpResponse::error(409, err.code()),
                };
                HttpResponse::json(
                    200,
                    json!({
                        "ok": true, "schema": "kagiroi.task.evidence_export.v1",
                        "events": task.events, "task": task, "capabilities": capabilities(),
                        "artifact_verification": "digest_verified", "artifacts": artifacts,
                    }),
                )
            }
            _ => HttpResponse::error(404, "route_not_found"),
        }
    }
}

/// Starts runnable Tasks one at a time: Submitted Tasks run the repair and
/// approved Tasks run the reflection. Candidates come from the projection;
/// the runner re-reads the store strictly before any effect.
// Own the channel before spawning any handler, so partial startup and unwind
// close admission and join every created handler before releasing the lease.
struct HandlerService {
    sender: Option<mpsc::SyncSender<TcpStream>>,
    handles: Vec<JoinHandle<()>>,
}
impl HandlerService {
    fn join(&mut self) -> Result<(), String> {
        self.sender.take();
        let mut failed = false;
        for handle in self.handles.drain(..) {
            failed |= handle.join().is_err();
        }
        if failed {
            Err("request_handler_panicked".into())
        } else {
            Ok(())
        }
    }
}
impl Drop for HandlerService {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

struct DispatchService {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<Result<(), String>>>,
}
impl DispatchService {
    fn is_finished(&self) -> bool {
        self.handle.as_ref().is_none_or(|h| h.is_finished())
    }
    fn request_stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    fn join(&mut self) -> Result<(), String> {
        self.request_stop();
        self.handle.take().map_or(Ok(()), |h| {
            h.join()
                .map_err(|_| "task_dispatch_panicked".to_string())
                .and_then(|r| r)
        })
    }
}
impl Drop for DispatchService {
    fn drop(&mut self) {
        let _ = self.join();
    }
}

/// Which of the dispatcher's bounds a dispatch counts toward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunKind {
    /// A submitted external resident Task's admission: its record only.
    Admission,
    /// An approved Task's branch, written into the owner's repository.
    Reflection,
    /// A run whose heavy stages each take their memory from the host RAM
    /// ledger: a resident's `kagiroi_development_cycle` verification, and a
    /// boot check the owner allowed.
    InLedger,
    /// A run with processes the ledger does not account: an agent, a
    /// consultation, `cargo test` or a proposal's own verification.
    OutsideLedger,
}

impl RunKind {
    fn of((key, task, reflection): &Candidate<'_>) -> Self {
        if *reflection {
            return Self::Reflection;
        }
        let TaskWorkV1::ExternalResident { profile, .. } = &task.request.work else {
            return Self::OutsideLedger;
        };
        if key.starts_with(BOOT_CHECK_KEY) {
            return Self::InLedger;
        }
        let Some(operation_id) = key.strip_prefix("rop:") else {
            return Self::Admission;
        };
        let validates = task
            .external
            .as_ref()
            .and_then(|state| state.operation(operation_id))
            .is_some_and(|entry| entry.operation == resident::OperationKindV1::Validate);
        if validates && *profile == VerificationProfileV1::KagiroiDevelopmentCycle {
            Self::InLedger
        } else {
            Self::OutsideLedger
        }
    }

    /// Whether one more of this kind may start beside `running`. The two that
    /// run nothing heavy go one at a time beside the runs: two reflections
    /// never write the owner's repository at once.
    fn has_room(self, running: &[Self], limits: RunLimits) -> bool {
        let count = |kind| running.iter().filter(|other| **other == kind).count();
        let outside = count(Self::OutsideLedger);
        let heavy = outside + count(Self::InLedger);
        match self {
            Self::Admission | Self::Reflection => count(self) == 0,
            Self::InLedger => heavy < limits.total,
            Self::OutsideLedger => heavy < limits.total && outside < limits.outside_ledger,
        }
    }
}

struct DispatchWorker {
    task_id: String,
    key: String,
    kind: RunKind,
    handle: JoinHandle<Result<runner::DispatchOutcome, TaskError>>,
    /// Whether the dispatched Task is an external resident one, as its
    /// snapshot said at dispatch: the end of a server never cancels it,
    /// whatever a later read of its record answers (#446 review).
    resident: bool,
}

struct Dispatcher {
    /// What runs now: at most one per Task, bounded by [`RunKind::has_room`].
    workers: Vec<DispatchWorker>,
    dispatched: HashSet<String>,
    /// Keys whose last attempt did not start (a lock held, storage not
    /// admitted). They come after the others until something else started, so
    /// one that cannot start does not keep taking the turn of the rest.
    deferred: HashSet<String>,
    last_scan: Option<Instant>,
    /// When the dispatcher's own work on an external resident Task failed.
    resident_retry: RetryPacing,
}

/// Paces the dispatcher's own work on one Task after a failure: the Task is
/// tried again only after a delay that doubles, from `FIRST` up to `MAX`, so a
/// failure that keeps happening is not retried on every scan. Success
/// forgets the Task.
#[derive(Default)]
struct RetryPacing {
    next: HashMap<String, (Instant, Duration)>,
}

impl RetryPacing {
    const FIRST: Duration = Duration::from_secs(5);
    const MAX: Duration = Duration::from_secs(600);

    fn due(&self, id: &str, now: Instant) -> bool {
        self.next.get(id).is_none_or(|(at, _)| now >= *at)
    }

    /// Records a failure; the delay before the next attempt.
    fn failed(&mut self, id: &str, now: Instant) -> Duration {
        let delay = self
            .next
            .get(id)
            .map_or(Self::FIRST, |(_, last)| (*last * 2).min(Self::MAX));
        self.next.insert(id.to_string(), (now + delay, delay));
        delay
    }

    fn succeeded(&mut self, id: &str) {
        self.next.remove(id);
    }
}

/// What the dispatcher does for an external resident Task (#444), with the
/// fixed code a failure of it is logged under.
#[derive(Clone, Copy)]
enum ResidentWork {
    /// A recorded cancellation or expiry: close open operations, then end it.
    Close,
    /// Its deadline passed: `resident_task_expired`, then the same.
    Expire,
    /// A resident's grant expiry passed: its grant ends in the record.
    ExpireGrants,
    /// An open handoff goes on from its last recorded stage (contract 11).
    Handoff,
    /// Record-only operations and writes left open past their deadline.
    CloseOverdue,
}

impl ResidentWork {
    fn hold(self) -> &'static str {
        match self {
            Self::Close => "resident_close_failed",
            Self::Expire => "resident_expiry_failed",
            Self::ExpireGrants => "resident_grant_expiry_failed",
            Self::Handoff => "resident_handoff_failed",
            Self::CloseOverdue => "resident_overdue_close_failed",
        }
    }

    /// The work a Task needs now, if any.
    fn of(task: &TaskSnapshotV1, now_unix_ms: u64) -> Option<Self> {
        let state = task.external.as_ref()?;
        let TaskWorkV1::ExternalResident {
            expires_at_unix_ms, ..
        } = &task.request.work
        else {
            return None;
        };
        if task.state.is_terminal() {
            None
        } else if task.cancel_requested {
            Some(Self::Close)
        } else if *expires_at_unix_ms <= now_unix_ms {
            Some(Self::Expire)
        } else if state.residents.iter().any(|resident| {
            resident.state == resident::ResidentStateV1::Active
                && resident.expires_at_unix_ms <= now_unix_ms
        }) {
            Some(Self::ExpireGrants)
        } else if state.operations.iter().any(|entry| {
            entry.operation == resident::OperationKindV1::Handoff && entry.state.is_open()
        }) {
            Some(Self::Handoff)
        } else if state.operations.iter().any(|entry| {
            entry.state.is_open()
                && (entry.operation.record_only()
                    || entry.operation == resident::OperationKindV1::Write)
        }) {
            Some(Self::CloseOverdue)
        } else {
            None
        }
    }
}

impl Dispatcher {
    const SCAN_INTERVAL: Duration = Duration::from_millis(250);
    /// Failed runs kept for diagnosis are reclaimed once their time is up.
    const SWEEP_INTERVAL: Duration = Duration::from_secs(600);

    fn new() -> Self {
        Self {
            workers: Vec::new(),
            dispatched: HashSet::new(),
            deferred: HashSet::new(),
            last_scan: None,
            resident_retry: RetryPacing::default(),
        }
    }

    #[cfg(test)]
    fn poll(&mut self, api: &HostApi) -> Result<(), String> {
        self.poll_with_stop(api, &Arc::new(AtomicBool::new(false)))
    }

    fn poll_with_stop(&mut self, api: &HostApi, stop: &Arc<AtomicBool>) -> Result<(), String> {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let (finished, running) = std::mem::take(&mut self.workers)
            .into_iter()
            .partition(|worker| worker.handle.is_finished());
        self.workers = running;
        let mut panicked = false;
        for worker in finished {
            match worker.handle.join() {
                // Only an explicit pre-execution outcome permits another attempt.
                // Preserve the actual key, including reflect:{id}; errors after
                // entry and unknown effects never become retries based on state.
                Ok(Ok(runner::DispatchOutcome::NotStarted(_))) => {
                    self.dispatched.remove(&worker.key);
                    self.deferred.insert(worker.key);
                    // Contention retries use the regular scan cadence, rather than
                    // spinning new threads while another owner holds the lease.
                }
                Ok(_) => api.dispatch_hint.store(true, Ordering::SeqCst),
                Err(_) => panicked = true,
            }
        }
        if panicked {
            return Err("task_worker_panicked".into());
        }
        let hinted = api.dispatch_hint.swap(false, Ordering::SeqCst);
        if !hinted
            && self
                .last_scan
                .is_some_and(|at| at.elapsed() < Self::SCAN_INTERVAL)
        {
            return Ok(());
        }
        self.last_scan = Some(Instant::now());
        // External resident Tasks' ending work runs on every scan, also while
        // workers run: it is never queued behind a long run (#447 review).
        self.resident_work(api)?;
        // A cancellation that arrived while no step ran and no runner owned the
        // Task (an approved Task waiting for its reflection) is ended here; one
        // a worker owns is left to it (its run lock is held).
        // External resident Tasks are handled by `resident_work`.
        let stranded: Vec<String> = {
            api.refresh_index().map_err(|err| err.code().to_string())?;
            let index = api.index();
            index
                .tasks()
                .filter(|entry| entry.integrity == RecordIntegrity::Verified)
                .filter_map(|entry| entry.snapshot.as_deref())
                .filter(|task| {
                    Path::new(&task.request.source.repository) == api.repository
                        && task.external.is_none()
                        && task.cancel_requested
                        && !task.state.is_terminal()
                        && task.active_step.is_none()
                })
                .map(|task| task.task_id.clone())
                .collect()
        };
        for id in stranded {
            let _ = runner::finalize_cancelled(&api.store, &id);
        }
        api.refresh_index().map_err(|err| err.code().to_string())?;
        while !stop.load(Ordering::SeqCst) {
            let (next, waiting) = self.next(api);
            if let Some(waiting) = waiting {
                api.set_waiting(waiting);
            }
            let Some(next) = next else {
                break;
            };
            self.start(api, next, stop);
        }
        Ok(())
    }

    /// What starts next beside the workers there are, and what the list says
    /// is waiting ([`pick_next`]): the oldest work of a Task none of them
    /// runs, by when its record says it was accepted (a run) or last changed
    /// (a submission, an approval).
    fn next(&self, api: &HostApi) -> (Option<Dispatch>, Option<Value>) {
        let running: Vec<RunKind> = self.workers.iter().map(|worker| worker.kind).collect();
        let index = api.index();
        let mut candidates: Vec<_> = index
            .tasks()
            .filter_map(|entry| {
                let task = entry.snapshot.as_deref()?;
                if entry.integrity != RecordIntegrity::Verified
                    || Path::new(&task.request.source.repository) != api.repository
                    || self
                        .workers
                        .iter()
                        .any(|worker| worker.task_id == task.task_id)
                {
                    return None;
                }
                let mut since = entry.changed_at_unix_ms();
                let approved =
                    runner::reflection_ready(task) && api.reflection_hold(task).is_none();
                let key = if task.state == TaskState::Submitted {
                    task.task_id.clone()
                } else if approved {
                    format!("reflect:{}", task.task_id)
                } else if let Some(operation_id) = resident_run(task, &api.runner) {
                    // An accepted resident run (#447), started here, never
                    // by its request.
                    since = resident::run_accepted_at_unix_ms(task, operation_id).unwrap_or(since);
                    format!("rop:{operation_id}")
                } else if let Some(key) = boot_check_key(task, &api.runner) {
                    key
                } else {
                    return None;
                };
                (!self.dispatched.contains(&key)).then_some((since, (key, task, approved)))
            })
            .collect();
        candidates.sort_by(|(since, a), (other, b)| {
            (self.deferred.contains(&a.0), since, &a.1.task_id).cmp(&(
                self.deferred.contains(&b.0),
                other,
                &b.1.task_id,
            ))
        });
        let (next, waiting) = pick_next(
            candidates.into_iter().map(|(_, candidate)| candidate),
            |candidate| RunKind::of(candidate).has_room(&running, api.runner.run_limits),
            |task| runner::admission(&api.store, task, &api.runner),
        );
        let next = next.map(|candidate| Dispatch {
            kind: RunKind::of(&candidate),
            resident: matches!(
                candidate.1.request.work,
                TaskWorkV1::ExternalResident { .. }
            ),
            task_id: candidate.1.task_id.clone(),
            key: candidate.0,
        });
        (next, waiting)
    }

    /// Starts `next` in a worker of its own.
    fn start(&mut self, api: &HostApi, next: Dispatch, stop: &Arc<AtomicBool>) {
        let stop = stop.clone();
        self.dispatched.insert(next.key.clone());
        self.deferred.clear();
        let store = api.store.clone();
        let worker_id = next.task_id.clone();
        let config = api.runner.clone();
        let worker_key = next.key.clone();
        let kind = next.kind;
        // The runtime checks the hold again under the run lock.
        let presence_required = api.presence.required_for_all_approvals();
        let handle = thread::spawn(move || {
            let result = if kind == RunKind::Reflection {
                runner::dispatch_reflection_with_stop(&store, &worker_id, &stop, presence_required)
            } else if let Some(operation_id) = worker_key.strip_prefix("rop:") {
                runner::dispatch_resident_operation_with_stop(
                    &store,
                    &worker_id,
                    operation_id,
                    &config,
                    &stop,
                )
            } else if let Some((fix_id, _run)) = worker_key
                .strip_prefix(BOOT_CHECK_KEY)
                .and_then(|check| check.rsplit_once(':'))
            {
                runner::dispatch_boot_check_with_stop(&store, &worker_id, fix_id, &config, &stop)
            } else {
                runner::dispatch_task_with_stop(&store, &worker_id, &config, &stop)
            };
            if let Err(err) = &result {
                // Never include request, patch, logs or secrets in errors.
                record(&json!({"task_id": worker_id, "error": err.code(), "release_proof": false}));
            }
            result
        });
        self.workers.push(DispatchWorker {
            task_id: next.task_id,
            key: next.key,
            kind,
            handle,
            resident: next.resident,
        });
    }

    /// External resident Tasks (#444, #447): a recorded cancellation or
    /// expiry closes open operations and ends the Task once no result is
    /// unknown (the owner resolves those, contract 7.3); one past its deadline
    /// expires, never extended by a server generation (contract 10); a grant
    /// past its expiry ends in the record; a record-only operation or a write
    /// left open past its deadline is settled. None of it runs anything: a
    /// started run is stopped by its own runner, which reads the record. A
    /// failure is logged with a fixed code and paced.
    fn resident_work(&mut self, api: &HostApi) -> Result<(), String> {
        let now = resident::now_unix_ms();
        let residents: Vec<(String, ResidentWork)> = {
            api.refresh_index().map_err(|err| err.code().to_string())?;
            let index = api.index();
            index
                .tasks()
                .filter(|entry| entry.integrity == RecordIntegrity::Verified)
                .filter_map(|entry| entry.snapshot.as_deref())
                .filter(|task| Path::new(&task.request.source.repository) == api.repository)
                .filter_map(|task| Some((task.task_id.clone(), ResidentWork::of(task, now)?)))
                .collect()
        };
        for (id, work) in residents {
            if !self.resident_retry.due(&id, Instant::now()) {
                continue;
            }
            let result = match work {
                ResidentWork::Close => runner::finalize_cancelled(&api.store, &id)
                    .map(|_| ())
                    .map_err(|error| error.code()),
                ResidentWork::Expire => resident::expire_task_if_due(&api.store, &id, now)
                    .map(|_| ())
                    .map_err(|error| error.code.as_str()),
                ResidentWork::ExpireGrants => resident::expire_grants_if_due(&api.store, &id, now)
                    .map(|_| ())
                    .map_err(|error| error.code.as_str()),
                ResidentWork::Handoff => resident::advance_handoffs(&api.store, &id, now)
                    .map(|_| ())
                    .map_err(|error| error.code.as_str()),
                ResidentWork::CloseOverdue => resident::close_overdue(&api.store, &id, now)
                    .map(|_| ())
                    .map_err(|error| error.code.as_str()),
            };
            match result {
                Ok(()) => self.resident_retry.succeeded(&id),
                Err(code) => {
                    let delay = self.resident_retry.failed(&id, Instant::now());
                    record(&json!({"task_id": id, "hold": work.hold(), "error": code,
                                "retry_after_ms": delay.as_millis() as u64, "release_proof": false}));
                }
            }
        }
        Ok(())
    }

    /// Ends every worker: all cancellations are requested before the first
    /// one is waited for, and every worker is joined whatever another's end.
    fn shutdown(&mut self, api: &HostApi) -> Result<(), String> {
        let workers = std::mem::take(&mut self.workers);
        let cancel = |worker: &DispatchWorker| {
            // An external resident Task's dispatch is its admission, and the
            // end of a server is no cancellation of the Task (contract 10):
            // decided from the snapshot it was dispatched on, never from a
            // read now that may fail.
            // A completed Task can reject cancellation. Every other failure is
            // retained, but joining is unconditional and precedes lease release.
            if worker.resident {
                return Ok(());
            }
            match api.store.cancel(&worker.task_id) {
                Ok(_) => Ok(()),
                Err(error) => match api.store.load(&worker.task_id) {
                    Ok(task) if task.state.is_terminal() => Ok(()),
                    _ => Err(format!(
                        "task_shutdown_cancel_failed:{}:{}",
                        worker.task_id,
                        error.code()
                    )),
                },
            }
        };
        let cancellations: Vec<Result<(), String>> = workers.iter().map(cancel).collect();
        let failures: Vec<String> = workers
            .into_iter()
            .zip(cancellations)
            .filter_map(|(worker, cancellation)| {
                let joined = worker
                    .handle
                    .join()
                    .map_err(|_| "task_worker_panicked".to_string())
                    .and_then(|result| result.map(|_| ()).map_err(|error| error.to_string()));
                cancellation.and(joined).err()
            })
            .collect();
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("; "))
        }
    }
}

/// The first accepted, unstarted run of an external resident Task that may
/// start: the Task is Ready and not ending (#447).
fn resident_run<'a>(task: &'a TaskSnapshotV1, config: &runner::RunnerConfig) -> Option<&'a str> {
    let state = task.external.as_ref()?;
    if task.state != TaskState::Ready || task.cancel_requested || state.expired {
        return None;
    }
    let next = state
        .operations
        .iter()
        .find(|entry| {
            (matches!(
                entry.operation,
                resident::OperationKindV1::Execute | resident::OperationKindV1::Validate | resident::OperationKindV1::Consult | resident::OperationKindV1::ConsultCodex
            ) && entry.state == resident::OperationStateV1::Accepted)
                // A validate a generation end stopped runs again once in
                // this generation, under the same fix (contract 10).
                || (entry.operation == resident::OperationKindV1::Validate
                    && entry.state == resident::OperationStateV1::Started
                    && state.fixed.iter().any(|fixed| {
                        fixed.verification.is_some_and(|result| {
                            result.outcome
                                == resident::VerificationOutcomeV1::CancelledGenerationEnd
                        }) && entry.operation_id.get(4..36)
                            == fixed.fix_id.strip_prefix("fix-")
                    }))
        })
        .map(|entry| entry.operation_id.as_str())?;
    // The first one waits while its run and the margin do not fit what is
    // left of this generation (#446), and the ones after it wait behind it:
    // nothing is dispatched only to be refused, and the order stays.
    let now = resident::now_unix_ms();
    let held = resident::run_allowance(task, next, now)
        .is_some_and(|allowance| resident::generation_hold(config, allowance, now));
    (!held).then_some(next)
}

/// The dispatcher's key of a boot check the owner allowed: this, the fix's
/// ID, `:` and which run it is.
const BOOT_CHECK_KEY: &str = "boot:";

/// The key of a Task's boot check that may start now: the owner allowed it
/// and it fits what is left of this generation.
fn boot_check_key(task: &TaskSnapshotV1, config: &runner::RunnerConfig) -> Option<String> {
    let now = resident::now_unix_ms();
    let check = resident::waiting_boot_check(task, now)?;
    (!resident::generation_hold(config, check.allowance_ms, now))
        .then(|| format!("{BOOT_CHECK_KEY}{}:{}", check.fix_id, check.run))
}

/// Why an allowed boot check waits for the next server generation, for the
/// owner's view, or null.
fn boot_check_hold(task: &TaskSnapshotV1, config: &runner::RunnerConfig) -> Value {
    let now = resident::now_unix_ms();
    let held = resident::waiting_boot_check(task, now)
        .filter(|check| resident::generation_hold(config, check.allowance_ms, now));
    json!(held.map(|check| {
        json!({"fix_id": check.fix_id, "run": check.run,
               "reason": "generation_lifetime_insufficient",
               "allowance_ms": check.allowance_ms,
               "generation_remaining_ms": config.generation_ends_at_unix_ms
                   .map(|ends| ends.saturating_sub(now))})
    }))
}

/// The accepted runs of an external resident Task that wait for a server
/// generation with enough time (#446): each with its allowance and what is
/// left of this generation, for the owner's view.
fn resident_start_holds(task: &TaskSnapshotV1, config: &runner::RunnerConfig) -> Value {
    let Some(state) = task.external.as_ref() else {
        return json!([]);
    };
    let now = resident::now_unix_ms();
    let holds: Vec<Value> = state
        .operations
        .iter()
        .filter_map(|entry| {
            let allowance = resident::run_allowance(task, &entry.operation_id, now)?;
            resident::generation_hold(config, allowance, now).then(|| {
                json!({"operation_id": entry.operation_id,
                       "reason": "generation_lifetime_insufficient",
                       "allowance_ms": allowance,
                       "generation_remaining_ms": config.generation_ends_at_unix_ms
                           .map(|ends| ends.saturating_sub(now))})
            })
        })
        .collect();
    json!(holds)
}

/// A runtime refusal of an owner's resident request: its fixed code, with
/// the status its class has (`not_found_or_forbidden` 404, input 400,
/// everything else a conflict).
fn resident_refusal(error: &resident::ResidentError) -> HttpResponse {
    let status = match error.code {
        resident::ResidentErrorCode::NotFoundOrForbidden => 404,
        resident::ResidentErrorCode::InvalidInput => 400,
        _ => 409,
    };
    HttpResponse::error(status, error.code.as_str())
}

/// What may start: its key, its Task, and whether it is an approved Task's
/// reflection.
type Candidate<'a> = (String, &'a TaskSnapshotV1, bool);

/// What the dispatcher starts in a worker.
struct Dispatch {
    task_id: String,
    key: String,
    kind: RunKind,
    resident: bool,
}

/// What the dispatcher starts next, from candidates in their order, and what
/// the list says is waiting: the first one there is room for beside what
/// runs. A new run starts only when its storage is admitted (#148); while it
/// waits its admission is shown, it is tried again on the next scan, and it
/// holds back nothing after it. Reflections write a ref, not large areas:
/// they are not held. `None` for the waiting record leaves the shown one as
/// it is; with no run left waiting for storage nothing is shown.
fn pick_next<'a>(
    candidates: impl Iterator<Item = Candidate<'a>>,
    has_room: impl Fn(&Candidate<'a>) -> bool,
    mut admission: impl FnMut(&TaskSnapshotV1) -> Value,
) -> (Option<Candidate<'a>>, Option<Value>) {
    // What the first run in line waits for, once one was looked at.
    let mut shown: Option<Value> = None;
    for candidate in candidates {
        let room = has_room(&candidate);
        if candidate.2 {
            if room {
                return (Some(candidate), shown);
            }
            continue;
        }
        // One there is no room for is asked only to show why the first in
        // line waits.
        if !room && shown.is_some() {
            continue;
        }
        let mut admitted = admission(candidate.1);
        if admitted["admitted"] == true {
            let shown = shown.get_or_insert(Value::Null);
            if room {
                return (Some(candidate), Some(shown.take()));
            }
        } else if shown.as_ref().is_none_or(Value::is_null) {
            admitted["task_id"] = json!(candidate.1.task_id);
            shown = Some(admitted);
        }
    }
    // Nothing is waiting any more (it started, or was cancelled).
    (None, Some(shown.unwrap_or(Value::Null)))
}

/// The Task API is the boundary between the server and any client (this web
/// workbench today, a native or Rust UI later). Clients only project these
/// records; validation, approval and artifact verification stay server-side.
fn api_description() -> Value {
    let mut description = json!({
        "ok": true, "schema": "kagiroi.task.host_api.v1",
        "transport": {"origin": "loopback_only", "host": "127.0.0.1:{port} or localhost:{port}; an Origin must name the same host. The server holds both 127.0.0.1:{port} and [::1]:{port} (browsers try ::1 first for localhost); with [::1]:{port} held by another process it refuses to start while passkeys are in use and otherwise closes passkey registration", "framing": "http/1.1 single request, Connection: close", "authorization_inputs": "approval and effects re-read the store; list and detail projections authorize nothing",
                      "post_content_type": "application/json", "duplicate_json_keys": "rejected",
                      "max_request_body_bytes": MAX_BODY_BYTES, "max_proposal_diff_bytes": MAX_PROPOSAL_DIFF_BYTES,
                      "unreadable_records": "a Task record this server does not verify is kept as it is and listed by task_id, class (unsupported: a newer writer's format | corrupt) and a fixed reason; every effect on it (cancel, approve, artifacts, evidence) is 409 task_record_unsupported | task_record_corrupt and changes nothing"},
        "endpoints": [
            {"method": "GET", "path": "/context", "returns": "repository, verification_programs, capabilities (including verification_scope for request previews, agent_models: the models and efforts an agent request may pin, from the installed CLI; agent_adapters: every agent adapter (codex_cli, claude_agent_sdk) with its status and its own models; storage_budget: the free space a run is admitted against), limits (also max_parallel_runs: the heavy runs this server holds side by side, and of them max_parallel_runs_outside_ram_ledger that the host RAM ledger does not account; one run per Task, the oldest accepted first); server_generation: this server generation (generation_id, ends_at_unix_ms, remaining_ms, requests_remaining: what is left of the residents' own request budget, closing: a recorded resident operation sent now is refused); start_hint: the line scripts/kagiroi_workbench.py would be started with, from this process's own configuration (a secret only as its file's path), or null; desktop_view_last_read_unix_ms and desktop_view_run: the last read of /owner/desktop-view and the run code it named; the server itself ends at --max-wall-time-ms or after --max-requests owner requests, and the owner starts the next generation with the same start command, nothing restarts it"},
            {"method": "GET", "path": "/source", "returns": "the configured repository's HEAD commit and whether its tree is clean (re-checked by every Task)"},
            {"method": "POST", "path": "/verification-preview", "returns": "Read-only forecast per tracked file at HEAD for one to 32 scope paths (JSON array), or null and a reason. No test, admission or approval."},
            {"method": "GET", "path": "/integration", "returns": "kagiroi.task.integration_view.v1, read-only and owner-only (it names every Task): branches (at most 32, those HEAD lacks first, in completion order): each accepted Task's branch as in_head (in_head_by ancestor | no_change) | fits_head | conflicts_with_head (paths) | ref_missing | ref_moved | unchecked (reason; never counted as fitting); together: the ones that fit HEAD taken one after another, and each left_out with its paths and the Task after which it stopped fitting (collides_with); candidate: the commands that build one local branch of them by hand, as text (this server runs none), and the tree they give; overlaps: pairs of open Tasks whose scopes meet and where; status checked | incomplete (tried again after 60 s) | checking (another request is at it). Merged in a private repository with HEAD's attributes: a merge driver of your own is not run"},
            {"method": "GET", "path": "/health", "returns": "store availability, count of unverifiable records, generation (the list cursor), server_generation (as /context), capabilities"},
            {"method": "GET", "path": "/tasks?since={generation}", "returns": "kagiroi.task.summary.v1 list (state, step log, changed paths, record integrity) and a generation; {unchanged: true} when the generation matches; admission: why the oldest submitted Task that waits for storage waits, or null; entrance (in both answers): rev (rises with every change GET /owner/roster shows, this run only) and waiting {kind: stop_unconfirmed | unknown_result | application | review | reflection_hold | writer_missing | null, count}: what comes first of what waits for the owner; unreadable_tasks: each record that never verified, by task_id and record_integrity (class unsupported | corrupt, a fixed reason), without its request"},
            {"method": "POST", "path": "/tasks", "body": "kagiroi.task.create.v2 (work: explicit_patch | agent; agent work names adapter codex_cli | claude_agent_sdk and pins model {id, reasoning_effort, origin: cli_default | picked} from that adapter's models in agent_adapters) | kagiroi.task.create.v4 (work: external_resident, created by the owner here only; expires_at_unix_ms within 30 days; mac_host_only)", "returns": "202 task (idempotent by request_id); 400 agent_model_required, 409 agent_adapter_unknown (an adapter this build does not have) | agent_models_unavailable | agent_model_not_offered | agent_effort_not_offered | agent_effort_not_available_for_tasks | agent_model_default_changed"},
            {"method": "GET", "path": "/tasks/{task_id}", "returns": "reflection_hold: why an approved Task is not reflected (approval_without_owner_presence: every approval needs the owner's passkey and this one was granted without one; cancel it or confirm it with POST /tasks/{task_id}/approve), or null; presence_warning: held_approval_reflected_without_requirement when a server that required presence held this approval and this one does not, so the hold did not continue (reflected: whether it ran), or null; verified task snapshot with events and record_integrity (an unverifiable record is returned as its last verified snapshot, labelled; one that never verified is 409 task_record_unsupported | task_record_corrupt); storage_outcome: kagiroi.task.storage_outcome.v1 (execution, evidence and reclaim as separate answers, per resource with reasons, the Task's reservation; nothing is walked); resident_start_holds: an external resident Task's accepted runs that wait, unrecorded, for a server generation with enough time (operation_id, reason generation_lifetime_insufficient, allowance_ms, generation_remaining_ms); observed_at: when this run accepted an operation, by event sequence (at most 1,024 of the Task, memory only)"},
            {"method": "GET", "path": "/live/{task_id}", "returns": "tail (<=64 KiB) of the running step's unrecorded stdout; display only, not an artifact"},
            {"method": "GET", "path": "/events/{task_id}?after={sequence}", "returns": "event page (<=128) after a cursor"},
            {"method": "GET", "path": "/artifacts/{task_id}", "returns": "artifact references, each file digest-verified on this request"},
            {"method": "GET", "path": "/artifacts/{task_id}/{name}", "returns": "that artifact's bytes, digest-verified on this request (text/plain)"},
            {"method": "GET", "path": "/evidence/{task_id}", "returns": "kagiroi.task.evidence_export.v1 from a strict replay and a full artifact check"},
            {"method": "POST", "path": "/tasks/{task_id}/cancel", "body": "{}", "returns": "task; an external resident (v4) Task records the cancellation at once and ends when its open operations are closed and the owner has resolved each operation whose result is unknown (contract 7.3)"},
            {"method": "GET", "path": "/tasks/{task_id}/candidate", "returns": "an external resident (v4) Task's candidate as the owner reviews it (kagiroi.resident.candidate_view.v1): base_commit, revision, candidate_head, the changed paths (path, change put|delete, bytes, mode, in_base) and a git-style unified diff against the base computed from the base commit and the saved manifest, at most diff_max_bytes; diff_omitted names each path not diffed (binary | too_large | base_not_regular | over_total). Text only, no host path. Owner-only: never served to residents. 409 not_an_external_resident_task"},
            {"method": "POST", "path": "/tasks/{task_id}/approve",
             "body": {"approved_sequence": "u64 (current sequence in awaiting_approval)", "review_diff_sha256": "64 hex of review.diff",
                      "source_commit": "request source commit", "target_branch": "new lowercase branch name",
                      "owner_presence": "optional, beside the four values (never one of them): a WebAuthn assertion {challenge, credential_id, client_data_json, authenticator_data, signature, user_handle?, authenticator_attachment?} (base64url) answering a challenge for purpose approve_reflection and binding {task_id, approved_sequence, review_diff_sha256, source_commit, target_branch}"},
             "returns": "202 task in applying; the server then creates refs/heads/{target_branch} create-only. With a verified owner_presence the approval keeps the kagiroi.owner_presence.v1 record and authorization_mode exact_local_operator_approval_with_owner_presence. 409 presence_required: the server requires presence for every approval and none was given; 409 presence_invalid: the assertion was not verified (its challenge is consumed); nothing changes in either case. On a Task whose reflection_hold is approval_without_owner_presence, the same four values with owner_presence confirm the recorded approval: 202 reflection_confirmed, and the reflection's record keeps the confirmation. An external resident (v4) Task needs owner_presence for exactly these values: without it 409 presence_required before any challenge is consumed and nothing changes; its review names the verification's review diff and verified tree, which the reflection uses"},
            {"method": "POST", "path": "/tasks/{task_id}/review", "body": "{fix_id}",
             "returns": "202 task awaiting approval: an external resident (v4) Task's fixed candidate whose verification passed at the current revision, for review (no presence: it grants nothing); 409 stale_revision (the candidate moved on) | invalid_input (not passed) | resources_busy (an operation or a handoff is open) | unknown_result_blocks; while it waits, residents' changes are task_not_ready"},
            {"method": "POST", "path": "/tasks/{task_id}/handoff/abort", "body": "{}",
             "returns": "200 task: the open handoff of an external resident (v4) Task is aborted (no presence: it grants nothing); the old writer's role is then released and a writer is assigned again with presence; 400 invalid_input when no handoff is open"},
            {"method": "POST", "path": "/tasks/{task_id}/review/withdraw", "body": "{}",
             "returns": "200 task ready again: the review request is taken back"},
            {"method": "POST", "path": "/tasks/{task_id}/operations/{operation_id}/resolve", "body": "{outcome, effect}",
             "returns": "200 task: the owner states what it found for an external resident operation whose result is unknown (neither unknown; a write is never committed this way); recorded as resolved by the owner with the time, its run directory reclaimed, its held reservation settled; the candidate is unblocked once no other unknown remains, and a cancelled or expired Task ends after its last one is resolved (contract 7.3)"},
            {"method": "GET", "path": "/owner/presence", "returns": "kagiroi.owner_presence.status.v1: rp_id localhost, the origin http://localhost:{port} every ceremony must come from, whether every approval requires presence, registered credentials (sha256 of the ID, label, sign count; never a key or secret), whether the first registration is still open (no passkey registered and registration not closed; whether a one-time code is pending is not said), registration_closed, the store's availability"},
            {"method": "POST", "path": "/owner/presence/register/options", "body": "{bootstrap_code} while no passkey is registered: the 8 characters this server showed at start on its standard error, only when that is a terminal (never in a log, record or answer; it registers one passkey; wrong codes are rate limited to one per second and 600 per hour); {} afterwards", "returns": "a one-time registration challenge and creation options (ML-DSA-87, user_verification required, resident_key preferred, attestation none, exclude_credentials); requires_owner_presence when a credential is already registered; 409 presence_bootstrap_required | presence_bootstrap_invalid | presence_bootstrap_unavailable | presence_registration_closed; 429 presence_bootstrap_rate_limited; 503 presence_challenges_busy (separate small pools for registrations and assertions)"},
            {"method": "POST", "path": "/owner/presence/register",
             "body": {"challenge": "the registration challenge", "label": "1..64 characters", "bootstrap_code": "the first passkey only: the server's one-time code",
                      "credential": "{id, client_data_json, authenticator_data (getAuthenticatorData), public_key_spki (RFC 9881 ML-DSA-87 SPKI), public_key_algorithm (-50), authenticator_attachment?} (base64url)",
                      "owner_presence": "required once a credential is registered: an assertion of a registered credential for purpose register_presence_credential and binding {credential_id_sha256, public_key_spki_sha256} of the new credential"},
             "returns": "the registered credential's summary; 409 presence_required (a credential exists and no assertion was given) | presence_invalid | presence_registration_invalid | presence_credential_exists | presence_credential_limit"},
            {"method": "POST", "path": "/owner/presence/challenge",
             "body": {"purpose": "approve_reflection | admit_resident | assign_writer | expand_grant | run_boot_check | remember_connection | register_presence_credential",
                      "binding": "the typed values of that purpose (contract SPEC-EXTERNAL-RESIDENT-V1 section 9); unknown fields are refused"},
             "returns": "{challenge (32 bytes, base64url, valid 120 s, consumed by its first verification attempt), rp_id, allow_credentials, timeout_ms, user_verification: required, purpose, binding_sha256}; 409 presence_not_registered when no credential is registered"}
        ],
        "owner_presence": {
            "method": "webauthn", "rp_id": presence::RP_ID, "origin": "http://localhost:{port} (open the owner page there: an IP address cannot be an RP ID)",
            "binding_digest": "sha256 of {\"purpose\", \"binding\"} serialized in that order, the binding's fields in contract order",
            "record": presence::OWNER_PRESENCE_SCHEMA,
            "not_presence": "loopback reachability, Host/Origin, readable files, environment, arguments, cookies, tokens and button clicks",
        },
        "capabilities": capabilities(),
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    });
    // The owner's resident entrances (#448). The residents' own are described
    // by GET /.well-known/kagiroi-resident on their listener.
    if let Some(endpoints) = description["endpoints"].as_array_mut() {
        endpoints.extend(resident_http::owner_endpoints());
    }
    description["resident_entrance"] = json!({
        "listener": "a separate loopback IPv4 listener (--resident-listen); Bearer tokens only, Origin and cookies authorize nothing",
        "description": "GET /.well-known/kagiroi-resident on that listener",
        "scope": resident::SCOPE,
        "public_url": "--resident-public-url https://host[:port]: the OAuth issuer and the base of the MCP resource as a relay or tunnel in front of the listener exposes them; unset, http://127.0.0.1:<resident port>",
        "oauth": "an OAuth 2.1 authorization server on that listener: the owner's invitation code entered in the browser, then the owner's approval here with presence (admit_resident); PKCE S256, DCR for public clients, RFC 9207 iss, rotating refresh tokens only for offline_access",
        "cimd": "not supported: a client ID metadata document is an HTTPS URL this server would have to fetch, and it has no TLS client; clients register with DCR (POST /oauth/register)",
        "relay_source": "--resident-relay-secret-file <the relay's backend secret, mode 0600>: a relay's Kagiroi-Relay-Source counts for the per-source windows only with the Kagiroi-Relay-Proof the Mac-side relay client adds (HMAC-SHA256 under a key of that secret); unset or unproved, a request is the loopback's own",
        "mcp": "POST /mcp (Streamable HTTP, JSON answers). tools/list returns the available resident operation tools. tools/call uses the same handler as POST /resident/v1/operations.",
    });
    description
}

fn capabilities() -> Value {
    json!({
        "task_runtime_available": true, "task_store_available": true,
        "backend_transport_available": false, "product_messaging": false,
        "fresh_backend_response": false, "mcp_events_delivery": false,
        "execution_domains": [{"id":"host-sandbox","availability":"per_task_admission_required"}], "assurance_ceiling": "local_diagnostic",
        "guest_actual": false, "official_backend_self_host_claim": false,
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
        "external_write_available": false, "approval_available": true,
        "branch_reflection": "create_only_local_ref",
    })
}

fn canonical_directory(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return Err("absolute_canonical_directory_required".into());
    }
    for ancestor in path.ancestors() {
        let metadata = fs::symlink_metadata(ancestor).map_err(|_| "directory_unavailable")?;
        if metadata.file_type().is_symlink() {
            return Err("symlink_directory_forbidden".into());
        }
    }
    let canonical = fs::canonicalize(path).map_err(|_| "directory_unavailable")?;
    if canonical != path || !canonical.is_dir() {
        return Err("absolute_canonical_directory_required".into());
    }
    Ok(canonical)
}

fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn event_cursor(query: &str) -> Result<u64, &'static str> {
    if query.is_empty() {
        return Ok(0);
    }
    let value = query.strip_prefix("after=").ok_or("invalid_event_cursor")?;
    if value.is_empty()
        || value.len() > 20
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err("invalid_event_cursor");
    }
    value.parse().map_err(|_| "invalid_event_cursor")
}

/// The loopback authority `127.0.0.1:<port>`, or `localhost:<port>` for the
/// same port: WebAuthn cannot use an IP address as RP ID, so owner presence
/// pages are opened on localhost (#445). Any other name is refused (DNS
/// rebinding), and an Origin must name the same host as the Host header.
pub fn validate_request_origin(request: &HttpRequest, authority: &str) -> Result<(), &'static str> {
    let localhost = authority
        .strip_prefix("127.0.0.1:")
        .map(|port| format!("localhost:{port}"));
    let host = match request.headers.get("host") {
        Some(host) if host == authority || Some(host) == localhost.as_ref() => host,
        _ => return Err("host_mismatch"),
    };
    if let Some(origin) = request.headers.get("origin") {
        if origin != &format!("http://{host}") {
            return Err("origin_mismatch");
        }
    }
    if let Some(site) = request.headers.get("sec-fetch-site") {
        if site != "same-origin" && site != "none" {
            return Err("cross_origin_request_forbidden");
        }
    }
    if request.method != "GET" && request.method != "POST" {
        return Err("method_forbidden");
    }
    Ok(())
}

/// Parse JSON recursively while rejecting duplicate keys, including nested
/// objects. Deserializing directly to Value would silently keep the last key.
/// The one parser is the runtime's, which resident operation requests use too.
pub fn strict_json(bytes: &[u8]) -> Result<Value, ()> {
    resident::strict_json(bytes, MAX_BODY_BYTES)
}

/// What a request line may name. The owner's API keeps percent signs out of
/// the whole target; the residents' listener (#448) takes them in a query
/// only, where an OAuth authorization request carries its encoded URLs.
#[derive(Clone, Copy)]
struct TargetRule {
    max_bytes: usize,
    percent_in_query: bool,
}

const OWNER_TARGET: TargetRule = TargetRule {
    max_bytes: 512,
    percent_in_query: false,
};

impl TargetRule {
    fn allows(self, target: &str) -> bool {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let visible = |byte: u8| byte.is_ascii_graphic() && !matches!(byte, b'#' | b'\\');
        target.starts_with('/')
            && target.len() <= self.max_bytes
            && path.bytes().all(|byte| visible(byte) && byte != b'%')
            && query
                .bytes()
                .all(|byte| visible(byte) && (self.percent_in_query || byte != b'%'))
    }
}

/// Strict single-request HTTP/1.1 framing; no pipelining, chunking or upgrades.
pub fn parse_http_request(bytes: &[u8]) -> Result<HttpRequest, &'static str> {
    parse_http_request_with(bytes, OWNER_TARGET)
}

fn parse_http_request_with(bytes: &[u8], rule: TargetRule) -> Result<HttpRequest, &'static str> {
    let end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("incomplete_headers")?;
    if end > MAX_HEADER_BYTES {
        return Err("headers_too_large");
    }
    let header = std::str::from_utf8(&bytes[..end]).map_err(|_| "invalid_headers")?;
    let mut lines = header.split("\r\n");
    let first: Vec<&str> = lines
        .next()
        .ok_or("invalid_request_line")?
        .split(' ')
        .collect();
    if first.len() != 3
        || first[2] != "HTTP/1.1"
        || !matches!(first[0], "GET" | "POST")
        || !rule.allows(first[1])
    {
        return Err("invalid_request_line");
    }
    let mut headers = BTreeMap::new();
    for line in lines {
        let (key, value) = line.split_once(':').ok_or("invalid_header")?;
        if key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || value.bytes().any(|b| !(32..=126).contains(&b))
        {
            return Err("invalid_header");
        }
        let key = key.to_ascii_lowercase();
        if headers.insert(key, value.trim().to_string()).is_some() {
            return Err("duplicate_header");
        }
    }
    if headers.contains_key("transfer-encoding")
        || headers.contains_key("upgrade")
        || headers.contains_key("expect")
    {
        return Err("unsupported_http_framing");
    }
    let content_length = match headers.get("content-length") {
        Some(value)
            if !value.is_empty()
                && value.len() <= 8
                && value.bytes().all(|byte| byte.is_ascii_digit())
                && (value.len() == 1 || !value.starts_with('0')) =>
        {
            value
                .parse::<usize>()
                .map_err(|_| "invalid_content_length")?
        }
        Some(_) => return Err("invalid_content_length"),
        None if first[0] == "GET" => 0,
        None => return Err("content_length_required"),
    };
    if content_length > MAX_BODY_BYTES {
        return Err("request_too_large");
    }
    if bytes.len() != end + 4 + content_length {
        return Err("body_length_mismatch");
    }
    Ok(HttpRequest {
        method: first[0].into(),
        target: first[1].into(),
        headers,
        body: bytes[end + 4..].to_vec(),
    })
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, &'static str> {
    read_request_with(stream, OWNER_TARGET)
}

fn read_request_with(
    stream: &mut TcpStream,
    rule: TargetRule,
) -> Result<HttpRequest, &'static str> {
    let deadline = Instant::now() + MAX_CONNECTION_TIME;
    let mut bytes = Vec::new();
    loop {
        if Instant::now() >= deadline {
            return Err("request_timeout");
        }
        stream
            .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
            .map_err(|_| "connection_error")?;
        let mut buffer = [0; 4096];
        let count = stream.read(&mut buffer).map_err(|_| "request_timeout")?;
        if count == 0 {
            return Err("incomplete_request");
        }
        bytes.extend_from_slice(&buffer[..count]);
        if bytes.len() > MAX_HEADER_BYTES + MAX_BODY_BYTES + 4 {
            return Err("request_too_large");
        }
        if let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
            // Use the same strict parser for both header validation and final
            // framing; only a short body is permitted to await further bytes.
            match parse_http_request_with(&bytes, rule) {
                Ok(request) => return Ok(request),
                Err("body_length_mismatch") => {
                    let header =
                        std::str::from_utf8(&bytes[..end]).map_err(|_| "invalid_headers")?;
                    let expected = header
                        .split("\r\n")
                        .skip(1)
                        .find_map(|line| {
                            let (key, value) = line.split_once(':')?;
                            key.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .ok_or("invalid_content_length")?;
                    if bytes.len() > end + 4 + expected {
                        return Err("body_length_mismatch");
                    }
                }
                Err(error) => return Err(error),
            }
        } else if bytes.len() > MAX_HEADER_BYTES {
            return Err("headers_too_large");
        }
    }
}

fn write_response(stream: &mut TcpStream, response: HttpResponse) -> std::io::Result<()> {
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let reason = match response.status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        415 => "Unsupported Media Type",
        500 => "Internal Server Error",
        _ => "Service Unavailable",
    };
    write!(
        stream,
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nContent-Security-Policy: {}\r\n\r\n",
        response.status,
        reason,
        response.content_type,
        response.body.len(),
        response.content_security_policy
    )?;
    stream.write_all(&response.body)
}

struct ServerLease(File);
impl ServerLease {
    fn acquire(root: &Path) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.join("server.lock"))
            .map_err(|_| "server_lock_unavailable")?;
        let metadata = file.metadata().map_err(|_| "server_lock_unavailable")?;
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
            || metadata.uid() != unsafe { libc::geteuid() }
        {
            return Err("server_lock_unsafe".into());
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("task_server_already_running".into());
        }
        Ok(Self(file))
    }
}
impl Drop for ServerLease {
    fn drop(&mut self) {
        let _ = unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn maintenance_pass_record(pass: runner::MaintenancePass) -> Value {
    json!({"schema":"kagiroi.task.maintenance_pass.v1",
        "status":if pass.failure.is_some() { "failed" }
            else if pass.usage["status"] == "yielded" { "yielded" } else { "finished" },
        "error":pass.failure.as_ref().map(TaskError::code),
        "reason":pass.failure.as_ref().map(ToString::to_string),
        "closed":pass.closed,"next_cursor":pass.next_cursor,"usage":pass.usage,
        "acceptance_eligible":false,"release_proof":false})
}

/// Publish the pass before committing its in-memory continuation. A save
/// failure retains the prior cursor and the unsaved result as failed evidence.
fn persist_maintenance_pass(
    cursor: &mut Option<String>,
    next_cursor: Option<Option<String>>,
    result: Value,
    persist: impl FnOnce(&Value) -> Result<(), String>,
) -> Value {
    match persist(&result) {
        Ok(()) => {
            // D2 retains the prior cursor on failure. A durable diagnostic
            // does not turn a partial/unknown pass into completed scheduling.
            if matches!(result["status"].as_str(), Some("finished" | "yielded")) {
                if let Some(next) = next_cursor {
                    *cursor = next;
                }
            }
            result
        }
        Err(error) => json!({"schema":"kagiroi.task.maintenance_pass.v1",
            "status":"status_save_failed","error":error,"result":result,
            "acceptance_eligible":false,"release_proof":false}),
    }
}

/// One fresh bounded pass for the single maintenance owner. Startup and later
/// continuations keep the same cursor; only a saved successful pass advances it.
fn run_maintenance_pass(
    store: &FileTaskStore,
    config: &runner::RunnerConfig,
    cursor: &mut Option<String>,
    stop: Arc<AtomicBool>,
    persist: impl FnOnce(&Value) -> Result<(), String>,
) -> Value {
    let budget = MaintenanceBudget::new(MaintenanceLimits::default(), stop);
    let pass = runner::reclaim_leftovers_bounded(store, config, &budget, cursor.as_deref());
    let (result, next_cursor) = match pass {
        Ok(pass) => {
            let next = pass.next_cursor.clone();
            (maintenance_pass_record(pass), Some(next))
        }
        Err(error) => (
            json!({"schema":"kagiroi.task.maintenance_pass.v1", "status":"failed",
                    "error":error.code(),"reason":error.to_string(),"usage":budget.record(),
                    "acceptance_eligible":false,"release_proof":false}),
            None,
        ),
    };
    persist_maintenance_pass(cursor, next_cursor, result, persist)
}

/// The approvals whose reflection presence holds at this start (marked, so
/// a later server without the requirement can say so), and those a server
/// without the requirement reflects although an earlier one held them.
fn presence_holds_at_start(api: &HostApi) -> Value {
    let Ok(inventory) = api.store.inventory() else {
        return json!({"checked": false});
    };
    let (mut held, mut released) = (Vec::new(), Vec::new());
    for (id, readability) in inventory {
        let TaskReadability::Verified(task) = readability else {
            continue;
        };
        if Path::new(&task.request.source.repository) != api.repository {
            continue;
        }
        if api.reflection_hold(&task).is_some() {
            let marked = api
                .store
                .task_dir(&id)
                .ok()
                .is_some_and(|dir| presence::write_hold(&dir, &task).is_ok());
            held.push(json!({"task_id": id, "marked": marked}));
        } else if runner::reflection_ready(&task) && api.presence_warning(&task).is_some() {
            released.push(json!(id));
        }
    }
    json!({"checked": true, "held": held, "reflected_without_confirmation": released})
}

// A factory that failed must not erase the previous owner's status.
fn persist_maintenance_shutdown(
    status: &Value,
    persist: impl FnOnce(&Value) -> Result<(), String>,
) -> Result<(), String> {
    if status["owner_initialization_failed"] == true {
        return Ok(());
    }
    persist(status)
}

pub fn serve(config: HostServerConfig) -> Result<(), String> {
    start_server(config, None, |_| {})
}

/// [`serve`] with its runner configuration adjusted before the server
/// starts: host tests of server generations (#446) give a resident
/// `execute` a stand-in child this way. The server binary calls `serve`.
#[doc(hidden)]
pub fn serve_with(
    config: HostServerConfig,
    adjust: impl FnOnce(&mut runner::RunnerConfig),
) -> Result<(), String> {
    start_server(config, None, adjust)
}

/// [`serve`] on listeners the caller already holds: `listener` on
/// `config.listen`, and `listener6` on `[::1]` at the same port, or None for
/// the server to bind that itself as [`serve`] does. A port held from the
/// moment it is chosen until the server listens cannot be taken by anyone in
/// between, as one that was bound, closed and bound again later can.
pub fn serve_on(
    config: HostServerConfig,
    listener: TcpListener,
    listener6: Option<TcpListener>,
) -> Result<(), String> {
    start_server(config, Some((listener, listener6)), |_| {})
}

/// The one start path of [`serve`], [`serve_with`] and [`serve_on`].
fn start_server(
    config: HostServerConfig,
    held: Option<(TcpListener, Option<TcpListener>)>,
    adjust: impl FnOnce(&mut runner::RunnerConfig),
) -> Result<(), String> {
    config.validate()?;
    let store =
        Arc::new(FileTaskStore::open(&config.state_dir).map_err(|err| err.code().to_string())?);
    let _lease = ServerLease::acquire(store.root())?;
    let repository = canonical_directory(&config.repository)?;
    // Only a verified record names its repository. An unsupported or corrupt
    // one never stops startup and its repository is never guessed; recovery
    // and every effect leave it as it is (#138 PR2-reader).
    let inventory = store.inventory().map_err(|err| err.code().to_string())?;
    if inventory.iter().any(|(_, readability)| {
        matches!(readability, TaskReadability::Verified(task)
            if Path::new(&task.request.source.repository) != repository)
    }) {
        // Recovery must not mutate a different configured repository's tasks.
        return Err("state_directory_repository_scope_mismatch".into());
    }
    let unreadable = |class| {
        inventory
            .iter()
            .filter(|(_, readability)| readability.class() == Some(class))
            .count()
    };
    record(
        &json!({"schema": "kagiroi.task.host_inventory.v1", "tasks": inventory.len(),
                "unsupported": unreadable(UnreadableClass::Unsupported),
                "corrupt": unreadable(UnreadableClass::Corrupt),
                "acceptance_eligible": false, "release_proof": false}),
    );
    drop(inventory);
    let ipv6_address = SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, config.listen.port()));
    // Listeners handed over must be exactly the configured addresses.
    let (listener, held6) = match held {
        Some((listener, held6)) => {
            let listening = listener.local_addr().ok() == Some(config.listen)
                && held6
                    .as_ref()
                    .is_none_or(|held6| held6.local_addr().ok() == Some(ipv6_address));
            if !listening {
                return Err("listen_address_mismatch".into());
            }
            (listener, held6)
        }
        None => (
            TcpListener::bind(config.listen).map_err(|_| "listen_failed")?,
            None,
        ),
    };
    listener
        .set_nonblocking(true)
        .map_err(|_| "listen_failed")?;
    // A browser tries ::1 first for `localhost` (#445 review). This server
    // holds [::1]:<port> too, so no other process can serve the passkey
    // origin http://localhost:<port> there. Held by another process, it stops
    // a server whose approvals use passkeys and closes registration otherwise.
    let bound6 = match held6 {
        Some(held6) => Ok(held6),
        None => TcpListener::bind(ipv6_address),
    };
    let (listener6, ipv6) = match bound6 {
        Ok(listener6) => {
            listener6
                .set_nonblocking(true)
                .map_err(|_| "listen_failed")?;
            (Some(listener6), "held")
        }
        // No IPv6 loopback on this host: nothing can be served there either.
        Err(error)
            if error.kind() == std::io::ErrorKind::AddrNotAvailable
                || error.raw_os_error() == Some(libc::EAFNOSUPPORT) =>
        {
            (None, "unavailable_on_host")
        }
        Err(_) => (None, IPV6_HELD_ELSEWHERE),
    };
    let presence_in_use = config.require_presence_for_all_approvals
        || presence::OwnerPresence::new(store.root(), config.listen.port())
            .has_credentials()
            .unwrap_or(true);
    let resolved: Vec<SocketAddr> = ("localhost", config.listen.port())
        .to_socket_addrs()
        .map(Iterator::collect)
        .unwrap_or_default();
    let unheld = (!resolved.is_empty())
        .then(|| unheld_localhost_addresses(config.listen.ip(), ipv6, &resolved));
    let registration_closed = localhost_origin_decision(ipv6, unheld.as_deref(), presence_in_use)
        .map_err(String::from)?;
    // The residents' listener (#448) is bound with the owner's, served below.
    let resident_listener = config
        .resident_listen
        .map(resident_http::ResidentService::bind)
        .transpose()?;
    let recovery =
        runner::recover_interrupted_report(&store).map_err(|err| err.code().to_string())?;
    // An external resident Task whose recovery failed is held as it is and
    // never stops the server from starting (#444).
    for (task_id, code) in &recovery.held {
        record(
            &json!({"schema": "kagiroi.task.recovery_hold.v1", "task_id": task_id,
                    "hold": "resident_recovery_failed", "error": code,
                    "acceptance_eligible": false, "release_proof": false}),
        );
    }
    // The previous server's runs are over or quarantined by now: settle what
    // they had reserved from their records before anything is admitted (#160).
    let reservations = kagiroi_task_runtime::reservation::reconcile(&store)
        .unwrap_or_else(|error| json!({"reconciled": false, "reason": error.code()}));
    let mut runner_config = config.runner();
    adjust(&mut runner_config);
    let relay_secret = config
        .resident_relay_secret_file
        .as_deref()
        .map(resident_http::read_relay_secret)
        .transpose()?;
    let api = Arc::new(
        HostApi::new(store, &config.repository, config.listen)?
            .with_runner(runner_config)
            .with_models(ModelSource::CodexCli)
            .with_claude_models(ModelSource::ClaudeSidecar)
            .with_owner_presence_required(config.require_presence_for_all_approvals)
            .with_resident_listen(config.resident_listen)
            .with_resident_public_url(config.resident_public_url.clone())
            .with_resident_relay_secret(relay_secret.as_deref())
            .with_resident_generation(config.max_wall_time_ms, config.max_requests)
            .with_start_hint(start_hint(
                &config,
                std::env::current_exe()
                    .ok()
                    .filter(|binary| binary.ends_with("codex_app_server_host"))
                    .as_deref()
                    .and_then(Path::parent),
                std::env::current_dir().ok().as_deref(),
            )),
    );
    if let Some(reason) = registration_closed {
        api.presence.close_registration(reason);
    }
    // A hold lasts only while presence is required (#445 review): this
    // server marks the approvals it holds, and one that does not require
    // presence names those it reflects without a confirmation.
    let holds = presence_holds_at_start(&api);
    let status_dir = api
        .store
        .maintenance_dir()
        .map_err(|e| e.code().to_string())?;
    let status_writer = Arc::new(maintenance::StatusWriter::open(&api.store, &status_dir)?);
    let shutdown_status_writer = status_writer.clone();
    let maintenance_api = api.clone();
    let mut cursor: Option<String> = None;
    let mut maintenance = MaintenanceWorker::start(move |stop| {
        let result = run_maintenance_pass(
            &maintenance_api.store,
            &maintenance_api.runner,
            &mut cursor,
            stop,
            |record| status_writer.persist(record),
        );
        record(&result);
        result
    })?;
    // Startup and periodic cleanup share the same asynchronous, owned worker.
    maintenance.request();
    let mut last_sweep = Instant::now();
    let deadline = Instant::now() + Duration::from_millis(config.max_wall_time_ms);
    // The owner's requests only: the residents' listener has its own budget
    // and never ends this server (#448 review).
    let mut request_count = 0;
    // The first passkey's one-time code (#445 review), for the owner at the
    // terminal that started this server: issued only while standard error is
    // a terminal and shown only there, so it never reaches a log file, a
    // record, a status file or an HTTP answer.
    let first_code = if person_reads_stderr() {
        api.presence.issue_bootstrap_code()
    } else {
        Ok(None)
    };
    let summary = api.presence.summary();
    let first_code_state = match &first_code {
        Ok(Some(_)) => "shown_on_terminal".to_string(),
        Err(error) => format!("unavailable: {}", error.reason),
        Ok(None)
            if summary["registered_credentials"] == 0
                && summary["registration_closed"].is_null() =>
        {
            "not_shown_standard_error_is_not_a_terminal".to_string()
        }
        Ok(None) => "not_needed".to_string(),
    };
    record(
        &json!({"schema": "kagiroi.task.host_server.v1", "listening": config.listen.to_string(),
               "storage_budget": config.storage.record(), "storage_reservations": reservations,
               "parallel_runs": {"total": api.runner.run_limits.total,
                                 "outside_ram_ledger": api.runner.run_limits.outside_ledger},
               "listening_ipv6": ipv6, "owner_presence": summary,
               "localhost": {"resolves_to": resolved.iter().map(|address| address.ip().to_string()).collect::<Vec<_>>(),
                             "not_held": unheld},
               "first_passkey_code": first_code_state, "presence_holds": holds,
               "resident_entrance": api.resident_summary(),
               "acceptance_eligible": false, "release_proof": false}),
    );
    let code = first_code.as_ref().ok().and_then(|code| code.as_deref());
    for line in start_lines(&config, &api.resident_summary(), code) {
        say(&line);
    }
    let dispatch_stop = Arc::new(AtomicBool::new(false));
    let owned_stop = dispatch_stop.clone();
    let dispatch_api = api.clone();
    let dispatch_handle = thread::Builder::new()
        .name("task-dispatch".into())
        .spawn(move || {
            let mut dispatcher = Dispatcher::new();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                while !owned_stop.load(Ordering::SeqCst) {
                    dispatcher.poll_with_stop(&dispatch_api, &owned_stop)?;
                    thread::sleep(Duration::from_millis(10));
                }
                Ok::<(), String>(())
            }))
            .unwrap_or_else(|_| Err("task_dispatch_panicked".into()));
            let shutdown = dispatcher.shutdown(&dispatch_api);
            outcome.and(shutdown)
        })
        .map_err(|_| "task_dispatch_spawn_failed".to_string())?;
    let mut dispatch_thread = DispatchService {
        stop: dispatch_stop.clone(),
        handle: Some(dispatch_handle),
    };
    // A few handler threads: a slow client, a large artifact or a full list no
    // longer queues a cancel or a static asset behind it.
    let (sender, receiver) = mpsc::sync_channel::<TcpStream>(CONNECTION_QUEUE);
    let receiver = Arc::new(Mutex::new(receiver));
    let mut handlers = HandlerService {
        sender: Some(sender),
        handles: Vec::new(),
    };
    for _ in 0..HANDLER_THREADS {
        let api = api.clone();
        let receiver = receiver.clone();
        let handle = thread::Builder::new()
            .name("task-http".into())
            .spawn(move || {
                loop {
                    let next = receiver
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .recv();
                    let Ok(mut stream) = next else {
                        break;
                    };
                    let response = match read_request(&mut stream) {
                        Ok(request) => api.handle(&request),
                        Err(code) => HttpResponse::error(400, code),
                    };
                    // A dropped response does not undo a durable submission.
                    // Its idempotency key recovers the same Task on retry.
                    let _ = write_response(&mut stream, response);
                }
            })
            .map_err(|_| "request_handler_spawn_failed".to_string())?;
        handlers.handles.push(handle);
    }
    // The residents' listener (#448): its own acceptor and handlers.
    let mut residents = resident_listener
        .map(|listener| resident_http::ResidentService::start(api.clone(), listener))
        .transpose()?;
    let result = (|| {
        while request_count < config.max_requests
            && Instant::now() < deadline
            && !ENDING.load(Ordering::SeqCst)
        {
            if last_sweep.elapsed() >= Dispatcher::SWEEP_INTERVAL {
                maintenance.request();
                last_sweep = Instant::now();
            }
            if maintenance.is_finished() {
                return Err("maintenance_worker_stopped".to_string());
            }
            if dispatch_thread.is_finished() {
                return Err("task_dispatch_stopped".to_string());
            }
            // Both loopback families, one connection each per turn.
            let mut accepted = false;
            for listener in std::iter::once(&listener).chain(listener6.as_ref()) {
                if request_count >= config.max_requests {
                    break;
                }
                let (stream, peer) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => continue,
                    Err(_) => return Err("accept_failed".into()),
                };
                accepted = true;
                request_count += 1;
                if !peer.ip().is_loopback() {
                    continue;
                }
                // BSD accept(2) inherits O_NONBLOCK from the listener. A
                // non-blocking connection truncates a response once the send
                // buffer fills and fails a body that arrives after accept,
                // so each connection uses blocking I/O bounded by the
                // explicit read and write deadlines.
                if stream.set_nonblocking(false).is_err() {
                    continue;
                }
                match handlers
                    .sender
                    .as_ref()
                    .expect("live handler sender")
                    .try_send(stream)
                {
                    Ok(()) => {}
                    Err(mpsc::TrySendError::Full(mut stream)) => {
                        let _ =
                            write_response(&mut stream, HttpResponse::error(503, "server_busy"));
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        return Err("request_handlers_stopped".to_string());
                    }
                }
            }
            if !accepted {
                thread::sleep(Duration::from_millis(10));
            }
        }
        Ok(())
    })();
    // Stop new admissions first, then request both kinds of cancellation before
    // waiting for either worker. Maintenance is never detached past the lease.
    say("作業サーバーを終えています。");
    maintenance.request_stop();
    api.integration.stop();
    dispatch_stop.store(true, Ordering::SeqCst);
    let handler_shutdown = handlers.join();
    let resident_shutdown = residents
        .as_mut()
        .map_or(Ok(()), resident_http::ResidentService::join);
    let shutdown = dispatch_thread.join();
    let maintenance_shutdown = maintenance.join();
    let mut final_status = maintenance.status();
    final_status["server_shutdown"] = json!({
        "serve_error":result.as_ref().err(), "handler_error":handler_shutdown.as_ref().err(),
        "resident_error":resident_shutdown.as_ref().err(),
        "dispatch_error":shutdown.as_ref().err(), "maintenance_error":maintenance_shutdown.as_ref().err()
    });
    record(&final_status);
    let saved = persist_maintenance_shutdown(&final_status, |record| {
        shutdown_status_writer.persist(record)
    });
    let ended = result
        .and(handler_shutdown)
        .and(resident_shutdown)
        .and(shutdown)
        .and(maintenance_shutdown)
        .and(saved);
    if ended.is_ok() {
        say("作業サーバーを終えました。作業、許可証、鍵、記録は残っています。");
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_is_off_unless_a_private_key_file_is_named() {
        use kagiroi_task_runtime::claude::InstallSource;
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mut config = HostServerConfig {
            state_dir: root.join("state"),
            repository: root.clone(),
            listen: "127.0.0.1:12081".parse().unwrap(),
            max_requests: 1,
            max_wall_time_ms: 60_000,
            task_lanes_root: None,
            storage: StorageBudget::default(),
            require_presence_for_all_approvals: false,
            resident_listen: None,
            resident_public_url: None,
            resident_relay_secret_file: None,
            claude_api_key_file: None,
            max_parallel_runs: None,
        };
        let shown = |config: &HostServerConfig| {
            let lines = start_lines(config, &Value::Null, None).join("\n");
            format!("{lines}\n{}", start_hint(config, None, None))
        };
        assert_eq!(config.validate(), Ok(()));
        assert_eq!(config.runner().claude, InstallSource::Disabled);
        assert!(!shown(&config).to_lowercase().contains("claude"));

        const KEY: &str = "sk-made-up-for-this-server";
        let file = root.join("claude-key");
        fs::write(&file, KEY).unwrap();
        config.claude_api_key_file = Some(file.clone());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        let refusal = config.validate().unwrap_err();
        assert!(
            refusal.ends_with("claude_api_key_file_invalid"),
            "{refusal}"
        );
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(config.validate(), Ok(()));
        let api_key_file = file.clone();
        assert_eq!(
            config.runner().claude,
            InstallSource::Pinned { api_key_file }
        );
        // The start line names the file; the key is shown nowhere.
        let text = shown(&config);
        let option = format!("--claude-api-key-file {}", file.display());
        assert!(text.contains(&option), "{text}");
        assert!(!format!("{text}{config:?}").contains("sk-ant"));
    }

    #[test]
    fn the_parallel_runs_stay_within_what_this_mac_admits() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let config = |max_parallel_runs| HostServerConfig {
            state_dir: root.join("state"),
            repository: root.clone(),
            listen: "127.0.0.1:12081".parse().unwrap(),
            max_requests: 1,
            max_wall_time_ms: 60_000,
            task_lanes_root: None,
            storage: StorageBudget::default(),
            require_presence_for_all_approvals: false,
            resident_listen: None,
            resident_public_url: None,
            resident_relay_secret_file: None,
            claude_api_key_file: None,
            max_parallel_runs,
        };
        let host = host_run_limits();
        assert_eq!(config(None).validate(), Ok(()));
        assert_eq!(config(None).runner().run_limits, host);
        // The line that starts it again keeps the number it was given.
        let again = |runs| start_hint(&config(runs), None, None)["command"].to_string();
        assert!(!again(None).contains("--max-parallel-runs"));
        assert!(again(Some(1)).contains("--max-parallel-runs 1"));
        for runs in 1..=host.total {
            assert_eq!(config(Some(runs)).validate(), Ok(()));
            assert_eq!(config(Some(runs)).runner().run_limits, host.at_most(runs));
        }
        for runs in [0, host.total + 1, usize::MAX] {
            assert_eq!(
                config(Some(runs)).validate(),
                Err("invalid_parallel_runs".to_string())
            );
        }
    }

    #[test]
    fn server_lease_remains_exclusive_until_maintenance_join_finishes() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let lease = ServerLease::acquire(&root).unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let mut maintenance = MaintenanceWorker::start(move |stop| {
            entered_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            json!({"stopped":stop.load(Ordering::SeqCst)})
        })
        .unwrap();
        maintenance.request();
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let (joining_tx, joining_rx) = mpsc::channel();
        let shutdown = thread::spawn(move || {
            let _lease = lease;
            maintenance.request_stop();
            joining_tx.send(()).unwrap();
            maintenance.join().unwrap();
        });
        joining_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(ServerLease::acquire(&root), Err(error) if error == "task_server_already_running")
        );
        release_tx.send(()).unwrap();
        shutdown.join().unwrap();
        assert!(ServerLease::acquire(&root).is_ok());
    }

    pub(super) fn tasks() -> (tempfile::TempDir, Vec<TaskSnapshotV1>) {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let store = FileTaskStore::open(root.join("state")).unwrap();
        let tasks = ["first", "second"]
            .map(|id| {
                let request: CreateTaskRequestV1 = serde_json::from_value(json!({
                    "schema": "kagiroi.task.create.v2", "request_id": id,
                    "intent": "Fix arithmetic", "service": "calculator",
                    "source": {"repository": root, "commit": "a".repeat(40)},
                    "work": {
                        "kind": "explicit_patch", "allowed_paths": ["calculator.py"],
                        "proposal_diff": "--- a/calculator.py\n+++ b/calculator.py\n@@ -1 +1 @@\n-answer = 1\n+answer = 2\n",
                        "verification": {"program": "/usr/bin/python3", "args": ["-I", "-S", "-B", "verify.py"]},
                        "expected_failure_exit": 1,
                    },
                    "budget": {"max_wall_time_ms": 10000, "max_output_bytes": 65536, "max_steps": 25, "max_attempts": 1},
                }))
                .unwrap();
                store.submit(request).unwrap()
            })
            .to_vec();
        (temp, tasks)
    }

    // PR #149 review: a run waiting for storage ahead of an approved Task in
    // record order does not hold back that Task's reflection.
    #[test]
    fn outside_isolation_a_run_waiting_for_storage_does_not_hold_back_a_reflection() {
        let (_temp, tasks) = tasks();
        let (waiting, approved) = (&tasks[0], &tasks[1]);
        let refuse = |_: &TaskSnapshotV1| json!({"admitted": false, "reason": "storage_capacity_insufficient"});
        let candidates = || {
            [
                (waiting.task_id.clone(), waiting, false),
                (format!("reflect:{}", approved.task_id), approved, true),
            ]
            .into_iter()
        };
        let (next, shown) = pick_next(candidates(), |_| true, refuse);
        let (key, task, reflection) = next.expect("the reflection starts");
        assert_eq!(key, format!("reflect:{}", approved.task_id));
        assert_eq!(task.task_id, approved.task_id);
        assert!(reflection);
        let shown = shown.expect("the wait is shown");
        assert_eq!(shown["reason"], "storage_capacity_insufficient");
        assert_eq!(shown["task_id"], json!(waiting.task_id));

        // Admitted, the run starts in its turn and nothing is shown waiting.
        let (next, shown) = pick_next(candidates(), |_| true, |_| json!({"admitted": true}));
        assert_eq!(next.unwrap().0, waiting.task_id);
        assert_eq!(shown, Some(Value::Null));

        // Waiting with no reflection behind it, nothing starts.
        let alone = [(waiting.task_id.clone(), waiting, false)].into_iter();
        let (next, shown) = pick_next(alone, |_| true, refuse);
        assert!(next.is_none());
        assert_eq!(shown.unwrap()["task_id"], json!(waiting.task_id));

        // A reflection first starts without an admission; the shown wait is
        // left as it is, and with nothing left nothing is shown waiting.
        let first = [(format!("reflect:{}", approved.task_id), approved, true)].into_iter();
        let (next, shown) = pick_next(first, |_| true, |_| panic!("a reflection is not admitted"));
        assert!(next.unwrap().2);
        assert!(shown.is_none());
        let (next, shown) = pick_next(std::iter::empty(), |_| true, refuse);
        assert!(next.is_none());
        assert_eq!(shown, Some(Value::Null));
    }
}

#[cfg(test)]
mod dispatch_tests {
    //! Dispatch retries use a proven pre-execution outcome, never a state guess.
    use super::*;

    fn api_for(temp: &tempfile::TempDir) -> HostApi {
        let root = fs::canonicalize(temp.path()).unwrap();
        HostApi::new(
            Arc::new(FileTaskStore::open(root.join("state")).unwrap()),
            &root,
            "127.0.0.1:12081".parse().unwrap(),
        )
        .unwrap()
        .with_runner(runner::RunnerConfig {
            storage: StorageBudget {
                min_free_bytes: 1,
                slot_scratch_bytes: 1,
            },
            ..Default::default()
        })
    }

    fn wait_for_worker(dispatcher: &Dispatcher) {
        let deadline = Instant::now() + Duration::from_secs(15);
        assert!(!dispatcher.workers.is_empty(), "worker exists");
        while !dispatcher
            .workers
            .iter()
            .all(|worker| worker.handle.is_finished())
        {
            assert!(Instant::now() < deadline, "dispatch worker did not finish");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn outside_isolation_dispatcher_keeps_keys_after_busy_unknown_or_unclassified_completion() {
        for case in 0..3 {
            let (temp, tasks) = super::tests::tasks();
            let api = api_for(&temp);
            api.store.cancel(&tasks[1].task_id).unwrap();
            let task = tasks[0].clone();
            let id = task.task_id.clone();
            let handle = thread::spawn(move || match case {
                0 => Err(TaskError::Busy),
                1 => Err(TaskError::Io("completion_outcome_unknown".into())),
                _ => Ok(runner::DispatchOutcome::Finished(task)),
            });
            let mut dispatcher = Dispatcher::new();
            dispatcher.dispatched.insert(id.clone());
            dispatcher.workers.push(DispatchWorker {
                task_id: id.clone(),
                key: id.clone(),
                kind: RunKind::OutsideLedger,
                handle,
                resident: false,
            });
            wait_for_worker(&dispatcher);
            dispatcher.poll(&api).unwrap();
            assert!(dispatcher.dispatched.contains(&id));
            assert!(
                dispatcher.workers.is_empty(),
                "an unproven attempt must not be replayed"
            );
            assert_eq!(api.store.load(&id).unwrap().sequence, tasks[0].sequence);
        }
    }

    // Two heavy runs of one kind and one of the other: which kind still has a
    // place, and that neither light kind takes or waits for a run's.
    #[test]
    fn each_kind_of_dispatch_keeps_to_its_own_bound() {
        use RunKind::*;
        let limits = RunLimits {
            total: 3,
            outside_ledger: 2,
        };
        let room = |running: &[RunKind]| {
            [Admission, Reflection, InLedger, OutsideLedger]
                .map(|kind| kind.has_room(running, limits))
        };
        assert_eq!(room(&[]), [true; 4]);
        assert_eq!(
            room(&[OutsideLedger, OutsideLedger]),
            [true, true, true, false]
        );
        assert_eq!(room(&[InLedger, InLedger]), [true; 4]);
        assert_eq!(
            room(&[InLedger, OutsideLedger, InLedger]),
            [true, true, false, false]
        );
        assert_eq!(room(&[Reflection]), [true, false, true, true]);
        assert_eq!(room(&[Admission]), [false, true, true, true]);
    }

    // The older record goes first, whichever of the two has the lower ID.
    #[test]
    fn outside_isolation_the_oldest_submission_starts_first_whatever_its_task_id() {
        let (temp, tasks) = super::tests::tasks();
        let api = api_for(&temp);
        let now = std::time::SystemTime::now();
        for (older, newer) in [(0, 1), (1, 0)] {
            for (task, at) in [(older, now - Duration::from_secs(60)), (newer, now)] {
                let dir = api.store.task_dir(&tasks[task].task_id).unwrap();
                let log = OpenOptions::new().append(true).open(dir.join("events.log"));
                let times = fs::FileTimes::new().set_modified(at);
                log.unwrap().set_times(times).unwrap();
            }
            api.refresh_index().unwrap();
            let (next, waiting) = Dispatcher::new().next(&api);
            assert_eq!(next.unwrap().task_id, tasks[older].task_id);
            assert_eq!(waiting, Some(Value::Null));
        }
    }

    // With one place, a Task whose start is refused (its run lock is held)
    // hands the turn to the next one and gets it back after it.
    #[test]
    fn outside_isolation_a_task_that_cannot_start_does_not_keep_the_turn_of_the_others() {
        let (temp, tasks) = super::tests::tasks();
        let api = api_for(&temp);
        assert_eq!(api.runner.run_limits, RunLimits::default());
        let _held: Vec<File> = tasks
            .iter()
            .map(|task| {
                let dir = api.store.task_dir(&task.task_id).unwrap();
                let lock = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(dir.join("run.lock"))
                    .unwrap();
                // SAFETY: flock on an open descriptor has no memory effects.
                assert_eq!(unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) }, 0);
                lock
            })
            .collect();
        let mut dispatcher = Dispatcher::new();
        let turns: Vec<String> = (0..4)
            .map(|_| {
                dispatcher.last_scan = None;
                dispatcher.poll(&api).unwrap();
                wait_for_worker(&dispatcher);
                assert_eq!(dispatcher.workers.len(), 1, "one place");
                dispatcher.workers[0].task_id.clone()
            })
            .collect();
        assert_ne!(turns[0], turns[1]);
        assert_eq!(turns[..2], turns[2..]);
        dispatcher.shutdown(&api).unwrap();
    }

    // Every run is told to stop before the first one is waited for: each of
    // these ends only once both Tasks read as cancelled. A worker that failed
    // or panicked keeps none of the others from being joined.
    #[test]
    fn outside_isolation_a_shutdown_stops_every_run_before_it_waits_and_joins_them_all() {
        let (temp, tasks) = super::tests::tasks();
        let api = api_for(&temp);
        let ids: Vec<String> = tasks.iter().map(|task| task.task_id.clone()).collect();
        let joined = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut dispatcher = Dispatcher::new();
        for (index, id) in ids.iter().enumerate() {
            let (store, ids, joined) = (api.store.clone(), ids.clone(), joined.clone());
            dispatcher.workers.push(DispatchWorker {
                task_id: id.clone(),
                key: id.clone(),
                kind: RunKind::OutsideLedger,
                resident: false,
                handle: thread::spawn(move || {
                    let until = Instant::now() + Duration::from_secs(15);
                    let stopped = |id: &String| {
                        store
                            .load(id)
                            .is_ok_and(|task| task.state == TaskState::Cancelled)
                    };
                    while !ids.iter().all(stopped) {
                        assert!(Instant::now() < until, "a run was never told to stop");
                        thread::sleep(Duration::from_millis(5));
                    }
                    joined.fetch_add(1, Ordering::SeqCst);
                    if index == 0 {
                        panic!("a worker's own fault");
                    }
                    Err(TaskError::Busy)
                }),
            });
        }
        let ended = dispatcher.shutdown(&api).unwrap_err();
        assert_eq!(joined.load(Ordering::SeqCst), 2);
        assert_eq!(ended, format!("task_worker_panicked; {}", TaskError::Busy));
        assert!(dispatcher.workers.is_empty());
    }

    #[test]
    fn outside_isolation_shutdown_uses_the_task_id_not_its_reflection_dispatch_key() {
        let (temp, tasks) = super::tests::tasks();
        let api = api_for(&temp);
        let id = tasks[0].task_id.clone();
        let mut dispatcher = Dispatcher::new();
        dispatcher.workers.push(DispatchWorker {
            task_id: id.clone(),
            key: format!("reflect:{id}"),
            kind: RunKind::Reflection,
            handle: thread::spawn(|| {
                Ok(runner::DispatchOutcome::NotStarted(
                    runner::NotStarted::RunLockBusy,
                ))
            }),
            resident: false,
        });
        dispatcher.shutdown(&api).unwrap();
        assert_eq!(api.store.load(&id).unwrap().state, TaskState::Cancelled);
        assert!(dispatcher.workers.is_empty());
    }

    // #444: a submitted external resident Task is admitted by the dispatcher
    // without a run; one past its deadline expires; the end of a server is
    // never a cancellation of a resident Task.
    #[test]
    fn outside_isolation_resident_tasks_are_admitted_expired_and_never_cancelled_by_a_shutdown() {
        let temp = tempfile::tempdir().unwrap();
        let api = api_for(&temp);
        let root = fs::canonicalize(temp.path()).unwrap();
        let submit = |request_id: &str, expires_at_unix_ms: u64| {
            let request: CreateTaskRequestV1 = serde_json::from_value(json!({
                "schema": "kagiroi.task.create.v4", "request_id": request_id,
                "intent": "住人を待つ", "service": "sample",
                "source": {"repository": root, "commit": "a".repeat(40)},
                "work": {"kind": "external_resident", "profile": "rust_cargo_test",
                         "path_scope": ["src"], "read_scope": ["src"], "execute_profiles": [],
                         "base_tree_visible_to_execute": false,
                         "max_candidates": 1, "expires_at_unix_ms": expires_at_unix_ms,
                         "follows": null},
                "budget": {"max_wall_time_ms": 60000, "max_output_bytes": 65536,
                           "max_steps": 64, "max_attempts": 1},
            }))
            .unwrap();
            api.store.submit(request).unwrap().task_id
        };
        let now = resident::now_unix_ms();
        let waiting = submit("resident-waiting", now + 24 * 60 * 60 * 1000);
        let due = submit("resident-due", now - 1);
        let mut dispatcher = Dispatcher::new();
        dispatcher.poll(&api).unwrap();
        wait_for_worker(&dispatcher);
        dispatcher.poll(&api).unwrap();
        let task = api.store.load(&waiting).unwrap();
        assert_eq!(task.state, TaskState::Ready);
        assert!(
            task.events
                .iter()
                .all(|event| !matches!(event.payload, TaskEventV1::StepStarted { .. }))
        );
        let expired = api.store.load(&due).unwrap();
        assert_eq!(expired.state, TaskState::Cancelled);
        assert_eq!(
            expired.terminal_reason.as_deref(),
            Some("resident_task_expired")
        );
        // A worker still held when the server stops leaves the Task as it is.
        let finished = task.clone();
        dispatcher.workers.push(DispatchWorker {
            task_id: waiting.clone(),
            key: waiting.clone(),
            kind: RunKind::Admission,
            handle: thread::spawn(move || Ok(runner::DispatchOutcome::Finished(finished))),
            resident: true,
        });
        dispatcher.shutdown(&api).unwrap();
        assert_eq!(api.store.load(&waiting).unwrap(), task);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn outside_isolation_lock_blocked_reflection_is_reselected_and_executes_exactly_once() {
        let (temp, tasks) = super::tests::tasks();
        let root = fs::canonicalize(temp.path()).unwrap();
        let api = api_for(&temp);
        for task in &tasks {
            api.store.cancel(&task.task_id).unwrap();
        }
        // Disposable source and real review/approval, so the retry must actually
        // publish the designated ref rather than merely enter an error path.
        fs::write(root.join(".gitignore"), "state/\n").unwrap();
        fs::write(root.join("calculator.py"), "answer = 1\n").unwrap();
        fs::write(
            root.join("verify.py"),
            "import runpy\nassert runpy.run_path('calculator.py')['answer'] == 2\n",
        )
        .unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("/usr/bin/git")
                .current_dir(&root)
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .env("HOME", &root)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "Task dispatch test")
                .env("GIT_AUTHOR_EMAIL", "dispatch@example.invalid")
                .env("GIT_COMMITTER_NAME", "Task dispatch test")
                .env("GIT_COMMITTER_EMAIL", "dispatch@example.invalid")
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "git {args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().to_owned()
        };
        git(&["init", "--quiet"]);
        git(&["add", "--", ".gitignore", "calculator.py", "verify.py"]);
        git(&["commit", "--quiet", "-m", "fixture baseline"]);
        let mut request = tasks[0].request.clone();
        request.request_id = "reflection-lock-retry".into();
        request.source.commit = git(&["rev-parse", "HEAD"]);
        if let TaskWorkV1::ExplicitPatch {
            verification,
            proposal_diff,
            ..
        } = &mut request.work
        {
            *proposal_diff = format!("diff --git a/calculator.py b/calculator.py\n{proposal_diff}");
            verification.program = "/Library/Developer/CommandLineTools/usr/bin/python3".into();
        }
        let submitted = api.store.submit(request).unwrap();
        let review = runner::run_task_with(&api.store, &submitted.task_id, &api.runner).unwrap();
        assert_eq!(review.state, TaskState::AwaitingApproval, "{review:#?}");
        let artifact = runner::artifacts(&api.store, &review.task_id)
            .unwrap()
            .into_iter()
            .find(|artifact| artifact.name == "review.diff")
            .unwrap();
        let approved = runner::approve(
            &api.store,
            &review.task_id,
            &json!({
                "approved_sequence": review.sequence,
                "review_diff_sha256": artifact.sha256,
                "source_commit": review.request.source.commit,
                "target_branch": "kagiroi/dispatch-once",
            }),
        )
        .unwrap();
        let id = approved.task_id.clone();
        let key = format!("reflect:{id}");
        // This is the same OS lease used by maintenance; its lifetime is controlled
        // directly so the contention interleaving is deterministic.
        let maintenance_lease = OpenOptions::new()
            .read(true)
            .write(true)
            .open(api.store.task_dir(&id).unwrap().join("run.lock"))
            .unwrap();
        assert_eq!(
            unsafe { libc::flock(maintenance_lease.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        let mut dispatcher = Dispatcher::new();
        dispatcher.poll(&api).unwrap();
        assert_eq!(dispatcher.workers[0].key, key);
        wait_for_worker(&dispatcher);
        dispatcher.last_scan = Some(Instant::now());
        dispatcher.poll(&api).unwrap();
        assert!(
            dispatcher.workers.is_empty(),
            "contention obeys scan cadence"
        );
        assert!(!dispatcher.dispatched.contains(&key));
        assert_eq!(api.store.load(&id).unwrap().sequence, approved.sequence);
        dispatcher.last_scan = None;
        dispatcher.poll(&api).unwrap();
        wait_for_worker(&dispatcher);
        assert_eq!(api.store.load(&id).unwrap().sequence, approved.sequence);
        drop(maintenance_lease);
        dispatcher.last_scan = None;
        dispatcher.poll(&api).unwrap();
        assert_eq!(dispatcher.workers[0].key, key);
        wait_for_worker(&dispatcher);
        dispatcher.poll(&api).unwrap();
        let done = api.store.load(&id).unwrap();
        assert_eq!(done.state, TaskState::Completed, "{done:#?}");
        assert_eq!(
            done.steps_started,
            approved.steps_started + runner::REFLECTION_STEPS
        );
        assert_eq!(
            done.events
                .iter()
                .filter(|event| matches!(&event.payload,
        TaskEventV1::StepStarted { step } if step == "reflect-update-ref"))
                .count(),
            1
        );
        assert_eq!(
            done.events
                .iter()
                .filter(|event| matches!(&event.payload, TaskEventV1::TaskCompleted { .. }))
                .count(),
            1
        );
        assert!(dispatcher.dispatched.contains(&key));
        for _ in 0..3 {
            dispatcher.last_scan = None;
            dispatcher.poll(&api).unwrap();
            assert!(dispatcher.workers.is_empty());
        }
        assert_eq!(api.store.load(&id).unwrap().sequence, done.sequence);
        assert_eq!(
            git(&["rev-parse", "refs/heads/kagiroi/dispatch-once"]),
            done.evidence.last().unwrap()["commit"].as_str().unwrap()
        );
    }
}

#[cfg(test)]
mod maintenance_factory_tests {
    use super::*;
    #[test]
    fn factory_failure_is_terminal_and_does_not_overwrite_old_status() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("status.json");
        std::fs::write(&path, b"prior owner status").unwrap();
        let mut worker = maintenance::MaintenanceWorker::start_with_factory(
            || -> fn(Arc<AtomicBool>) -> Value { panic!("fixture owner initialization failure") },
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while worker.failed().is_none() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        let status = worker.status();
        assert_eq!(status["owner_initialization_failed"], true);
        assert_eq!(
            status["failed"],
            "maintenance_owner_initialization_panicked"
        );
        assert!(!worker.request());
        persist_maintenance_shutdown(&status, |_| {
            std::fs::write(&path, b"must not replace").unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(std::fs::read(path).unwrap(), b"prior owner status");
        assert!(worker.join().is_err());
    }
}

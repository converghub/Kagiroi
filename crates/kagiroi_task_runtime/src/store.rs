//! The sole durable Task event store. A malformed/torn record never becomes a successful task.
//!
//! Locking contract: every live store holds a shared legacy `.task-store.lock`.
//! Old exclusive-lock writers cannot publish while any new store is open.
//! `.task-reservation.lock` reserves task names and capacity only.
//! Each Task's `.record.lock` serializes its reads and durable publications;
//! hashing/replay/fsync never holds the store-wide reservation lock. Existing
//! record owners never acquire the reservation lock, and reservation owners
//! never wait for a record lock. The run lock is separate: cancellation must
//! not wait for the runner or maintenance to release execution ownership.
//! Readers of an unpublished Task pass the reservation barrier before opening
//! its record lock, so they cannot race mkdir and the creator's first flock.
//! Supersession alone also pins an already published replacement. It never
//! waits for the second lock or crosses the reservation barrier under a lock.
//!
//! Task V1 bytes and digests are unchanged. Opening waits for an existing legacy
//! publication before acquiring the lifetime fence. This fences store writes,
//! not an old runner's external effects between publications: operators must
//! still stop old execution owners before transferring execution authority.

use crate::maintenance_budget::MaintenanceBudget;
use crate::model::*;
use serde::de::IgnoredAny;
use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;
pub(crate) const MAX_EVENTS: u64 = 1024;
const MAX_TASKS: usize = 256;
const LEGACY_LOCK: &str = ".task-store.lock";
const RESERVATION_LOCK: &str = ".task-reservation.lock";
const RECORD_LOCK: &str = ".record.lock";
const MAINTENANCE_DIR: &str = ".maintenance";
/// The host's owner presence credentials (WebAuthn public keys, never a
/// secret) live beside the Tasks, outside the Task namespace (#445).
pub const OWNER_PRESENCE_DIR: &str = "owner-presence";
/// The host's resident entrance (#448): its installation identity and the
/// digests of the credentials it issued, beside the Tasks, outside the Task
/// namespace. The Task record stays the only record of what a resident may do.
pub const RESIDENT_DIR: &str = "resident";
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug)]
pub struct FileTaskStore {
    root: PathBuf,
    directory: Arc<File>,
    legacy_fence: Arc<StoreLock>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct HeadV1 {
    schema: String,
    task_id: String,
    sequence: u64,
    state_digest: String,
    log_sha256: String,
    log_bytes: u64,
}

/// This reader's verdict on one Task record (#138 PR2-reader). Only a
/// verified snapshot is state; the other two are reported and kept as they
/// are. Reasons are fixed codes, never record content.
#[derive(Clone, Debug, PartialEq)]
pub enum TaskReadability {
    /// Strictly replayed and bound to its head.
    Verified(TaskSnapshotV1),
    /// A newer writer's record (see the format contract in `model`). The
    /// verified prefix, if any, is never current state.
    Unsupported {
        reason: &'static str,
        readable_sequence: Option<u64>,
    },
    /// Not a well-formed record of any format this reader recognizes.
    Corrupt { reason: &'static str },
}

impl TaskReadability {
    pub fn class(&self) -> Option<UnreadableClass> {
        match self {
            Self::Verified(_) => None,
            Self::Unsupported { .. } => Some(UnreadableClass::Unsupported),
            Self::Corrupt { .. } => Some(UnreadableClass::Corrupt),
        }
    }
}

#[derive(Debug)]
struct StoreLock(File);

impl StoreLock {
    fn check(&self, directory: &File, name: &str) -> Result<(), TaskError> {
        // A descriptor opened before waiting must still be the named lock
        // after acquisition. O_NOFOLLOW alone does not detect inode replacement.
        let current = open_file_at(directory, name, libc::O_RDONLY)?;
        let current = current.metadata()?;
        let held = self.0.metadata()?;
        if held.dev() != current.dev() || held.ino() != current.ino() || held.nlink() != 1 {
            return Err(TaskError::UnsafePath("store lock identity changed".into()));
        }
        Ok(())
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        // Closing this independently opened descriptor also releases its flock.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn lock_file(directory: &File, name: &str, wait: bool) -> Result<StoreLock, TaskError> {
    lock_file_mode(directory, name, wait, libc::LOCK_EX)
}

fn lock_file_mode(
    directory: &File,
    name: &str,
    wait: bool,
    mode: i32,
) -> Result<StoreLock, TaskError> {
    let file = open_file_at(directory, name, libc::O_RDWR | libc::O_CREAT)?;
    #[cfg(test)]
    if name == RECORD_LOCK {
        test_boundary("record_lock_opened")?;
    }
    let guard = StoreLock(file);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        guard.check(directory, name)?;
        if unsafe { libc::flock(guard.0.as_raw_fd(), mode | libc::LOCK_NB) } == 0 {
            guard.check(directory, name)?;
            return Ok(guard);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock
            && error.kind() != std::io::ErrorKind::Interrupted
        {
            return Err(error.into());
        }
        if !wait || Instant::now() >= deadline {
            return Err(TaskError::Busy);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl FileTaskStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, TaskError> {
        let root = root.as_ref();
        if !root.is_absolute() {
            return Err(TaskError::UnsafePath("store root must be absolute".into()));
        }
        let directory = open_directory_tree(root)?;
        validate_owned_directory(&directory)?;
        let legacy_fence = lock_file_mode(&directory, LEGACY_LOCK, true, libc::LOCK_SH)?;
        let store = Self {
            root: root.to_path_buf(),
            directory: Arc::new(directory),
            legacy_fence: Arc::new(legacy_fence),
        };
        let _guard = store.lock()?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Read-only identity check for a caller's independently pinned root.
    /// Compare descriptors directly: separately checking the same pathname at
    /// different instants would allow a replacement/restoration ABA handoff.
    /// This grants neither a new descriptor nor access outside this store.
    pub fn validate_root_descriptor(&self, directory: &File) -> Result<(), TaskError> {
        validate_owned_directory(directory)?;
        let supplied = directory.metadata()?;
        let held = self.directory.metadata()?;
        if supplied.dev() != held.dev() || supplied.ino() != held.ino() {
            return Err(TaskError::UnsafePath(
                "store root descriptor identity changed".into(),
            ));
        }
        self.check_root_identity()
    }

    /// Host maintenance diagnostics live outside the Task namespace. The
    /// reservation lock covers only directory creation and identity checks;
    /// callers publish their bounded status after this method releases it.
    pub fn maintenance_dir(&self) -> Result<PathBuf, TaskError> {
        let reservation = self.lock()?;
        let (directory, created) = match open_at(
            &self.directory,
            MAINTENANCE_DIR,
            libc::O_RDONLY | libc::O_DIRECTORY,
        ) {
            Ok(directory) => (directory, false),
            Err(TaskError::NotFound) => {
                mkdir_at(&self.directory, MAINTENANCE_DIR)?;
                (
                    open_at(
                        &self.directory,
                        MAINTENANCE_DIR,
                        libc::O_RDONLY | libc::O_DIRECTORY,
                    )?,
                    true,
                )
            }
            Err(error) => return Err(error),
        };
        validate_owned_directory(&directory)?;
        let path = self.root.join(MAINTENANCE_DIR);
        check_directory_path(&path, &directory)?;
        drop(reservation);
        if created {
            crate::durable::sync(&self.directory)?;
        }
        self.check_root_identity()?;
        check_directory_path(&path, &directory)?;
        Ok(path)
    }

    pub fn task_dir(&self, id: &str) -> Result<PathBuf, TaskError> {
        let directory = self.task_directory(id)?;
        let path = self.root.join(id);
        check_directory_path(&path, &directory)?;
        Ok(path)
    }

    pub fn submit(&self, request: CreateTaskRequestV1) -> Result<TaskSnapshotV1, TaskError> {
        validate_request(&request)?;
        let id = task_id_for_request(&request.request_id);
        match self.task_directory(&id) {
            Ok(directory) => return self.existing_submission(&directory, &id, request),
            Err(TaskError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let reservation = self.lock()?;
        // Another submitter may have reserved this ID before we acquired the
        // name lock. Its record lock protects initial publication too.
        match self.task_directory(&id) {
            Ok(directory) => {
                drop(reservation);
                return self.existing_submission(&directory, &id, request);
            }
            Err(TaskError::NotFound) => {}
            Err(error) => return Err(error),
        }
        if self.task_names()?.len() >= MAX_TASKS {
            return Err(TaskError::BudgetExceeded("task count".into()));
        }
        mkdir_at(&self.directory, &id)?;
        #[cfg(test)]
        test_boundary("submission_directory_created")?;
        let directory = self.task_directory(&id)?;
        // Establish ownership before exposing the reservation to another
        // submitter, but never wait for another owner under the global lock.
        let record = lock_file(&directory, RECORD_LOCK, false)?;
        drop(reservation);
        self.check_record(&id, &directory, &record)?;
        crate::durable::sync(&self.directory)?;
        #[cfg(test)]
        test_boundary("submission_reserved")?;
        let event = TaskEventV1::TaskSubmitted { request };
        self.write_event(&directory, &record, &id, None, event)
    }

    fn existing_submission(
        &self,
        directory: &File,
        id: &str,
        request: CreateTaskRequestV1,
    ) -> Result<TaskSnapshotV1, TaskError> {
        let record = self.record_lock(directory)?;
        self.check_record(id, directory, &record)?;
        let (snapshot, _) = self.read_task(directory, id)?;
        self.check_record(id, directory, &record)?;
        if snapshot.request == request {
            Ok(snapshot)
        } else {
            Err(TaskError::Conflict)
        }
    }

    pub fn load(&self, id: &str) -> Result<TaskSnapshotV1, TaskError> {
        let directory = self.task_directory(id)?;
        let record = self.record_lock(&directory)?;
        self.check_record(id, &directory, &record)?;
        let (snapshot, _) = self.read_task(&directory, id)?;
        self.check_record(id, &directory, &record)?;
        Ok(snapshot)
    }

    /// Strict maintenance read with the same V1 reducer and head binding as
    /// `load`. Never waits for a record owner or an unpublished reservation.
    /// Read bytes and every actual hash input are charged independently; no
    /// snapshot or authority is returned after a stop or exhausted allowance.
    pub(crate) fn load_bounded(
        &self,
        id: &str,
        budget: &MaintenanceBudget,
    ) -> Result<TaskSnapshotV1, TaskError> {
        budget.entries(1)?;
        let directory = self.task_directory(id)?;
        budget.entries(1)?;
        if !published(&directory)? {
            budget.entries(1)?;
            self.reservation_barrier(false)?;
        }
        budget.entries(1)?;
        let record = lock_file(&directory, RECORD_LOCK, false)?;
        budget.check()?;
        self.check_record(id, &directory, &record)?;
        let (snapshot, _) = self.read_task_with_budget(&directory, id, Some(budget))?;
        budget.check()?;
        self.check_record(id, &directory, &record)?;
        budget.check()?;
        Ok(snapshot)
    }

    pub fn append(
        &self,
        id: &str,
        expected_sequence: u64,
        event: TaskEventV1,
    ) -> Result<TaskSnapshotV1, TaskError> {
        let directory = self.task_directory(id)?;
        let record = self.record_lock(&directory)?;
        self.check_record(id, &directory, &record)?;
        let read = StrictRead::replay(&directory, id, None)?;
        self.check_record(id, &directory, &record)?;
        if read.snapshot().sequence != expected_sequence {
            return Err(TaskError::SequenceConflict {
                expected: expected_sequence,
                actual: read.snapshot().sequence,
            });
        }
        self.write_event(&directory, &record, id, Some(&read), event)
    }

    /// Appends `event` at the record's current sequence (#239 P8c-1): under
    /// the record lock, one strict read of the current record, then the same
    /// durable write and readback as `append`. For the runner's own events,
    /// which carry no caller-checked sequence: it replaces "load, then append
    /// at that sequence, reread on conflict", which replayed the whole log
    /// once more per event. `append` keeps the caller-checked form (approval
    /// and other effects that must not apply to a newer state).
    pub(crate) fn append_current(
        &self,
        id: &str,
        event: TaskEventV1,
    ) -> Result<TaskSnapshotV1, TaskError> {
        self.append_current_observed(id, event)
            .map(|appended| appended.snapshot)
    }

    /// As [`Self::append_current`], with the record's file stamp when it can
    /// be bound to the verified readback (see [`Appended`]).
    pub(crate) fn append_current_observed(
        &self,
        id: &str,
        event: TaskEventV1,
    ) -> Result<Appended, TaskError> {
        let directory = self.task_directory(id)?;
        let record = self.record_lock(&directory)?;
        self.check_record(id, &directory, &record)?;
        let read = StrictRead::replay(&directory, id, None)?;
        self.check_record(id, &directory, &record)?;
        self.write_event_observed(&directory, &record, id, Some(&read), event)
    }

    pub fn cancel(&self, id: &str) -> Result<TaskSnapshotV1, TaskError> {
        let directory = self.task_directory(id)?;
        let record = self.record_lock(&directory)?;
        self.check_record(id, &directory, &record)?;
        let read = StrictRead::replay(&directory, id, None)?;
        self.check_record(id, &directory, &record)?;
        let snapshot = read.snapshot();
        if snapshot.state == TaskState::Cancelled || snapshot.cancel_requested {
            return Ok(snapshot.clone());
        }
        // No effect has started in these states: the cancellation completes
        // at once. An approved Task whose reflection has not begun (the last
        // record is the approval itself) is one of them.
        let reflection_not_started = snapshot.state == TaskState::Applying
            && snapshot.active_step.is_none()
            && matches!(
                snapshot.events.last().map(|event| &event.payload),
                Some(TaskEventV1::ApprovalGranted { .. })
            );
        let event = if matches!(snapshot.request.work, TaskWorkV1::ExternalResident { .. }) {
            // An external resident Task closes its open operations first: the
            // request is recorded at once and its end follows (#444).
            TaskEventV1::CancellationRequested
        } else if matches!(
            snapshot.state,
            TaskState::Submitted | TaskState::AwaitingApproval
        ) || reflection_not_started
        {
            TaskEventV1::TaskCancelled
        } else {
            TaskEventV1::CancellationRequested
        };
        self.write_event(&directory, &record, id, Some(&read), event)
    }

    pub fn events(
        &self,
        id: &str,
        after: u64,
        limit: usize,
    ) -> Result<Vec<EventEnvelopeV1>, TaskError> {
        if !(1..=128).contains(&limit) {
            return Err(TaskError::InvalidRequest(
                "event page limit must be 1..128".into(),
            ));
        }
        let snapshot = self.load(id)?;
        if after > snapshot.sequence {
            return Err(TaskError::InvalidRequest(
                "event cursor exceeds current sequence".into(),
            ));
        }
        Ok(snapshot
            .events
            .into_iter()
            .skip(after as usize)
            .take(limit)
            .collect())
    }

    /// Every Task's readability, in ID order: per-Task strict reads, not a
    /// store-wide atomic snapshot. One unsupported or corrupt record never
    /// fails the others. Effects still `load` strictly under their own locks.
    pub fn inventory(&self) -> Result<Vec<(String, TaskReadability)>, TaskError> {
        let mut tasks = Vec::new();
        for id in self.task_ids()? {
            match self.readability(&id) {
                Ok(readability) => tasks.push((id, readability)),
                // Gone since it was listed: no longer a Task of this store.
                Err(TaskError::NotFound) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(tasks)
    }

    /// The same strict read as `load`, as a verdict on the record. An error
    /// is a failure to read it (contention, I/O, an unsafe path), never a
    /// verdict. Nothing here writes to the record.
    pub fn readability(&self, id: &str) -> Result<TaskReadability, TaskError> {
        let directory = self.task_directory(id)?;
        let record = self.record_lock(&directory)?;
        self.check_record(id, &directory, &record)?;
        let read = read_log(&directory, None)
            .and_then(|bytes| replay_records(&directory, id, &bytes, None, None));
        let verdict = match read {
            Ok(snapshot) => TaskReadability::Verified(snapshot),
            Err(ReplayError::Unsupported {
                reason,
                readable_sequence,
            }) => TaskReadability::Unsupported {
                reason,
                readable_sequence,
            },
            Err(ReplayError::Corrupt(reason)) => TaskReadability::Corrupt { reason },
            Err(ReplayError::Failed(error)) => return Err(error),
        };
        self.check_record(id, &directory, &record)?;
        Ok(verdict)
    }

    fn lock(&self) -> Result<StoreLock, TaskError> {
        self.lock_mode(true)
    }

    fn lock_mode(&self, wait: bool) -> Result<StoreLock, TaskError> {
        self.check_root_identity()?;
        let guard = lock_file(&self.directory, RESERVATION_LOCK, wait)?;
        self.check_root_identity()?;
        Ok(guard)
    }

    /// A visible directory without a head may still be between mkdir and its
    /// creator's first flock, which happen under the reservation lock. After
    /// this barrier that creator, if any, holds the record lock; so whoever
    /// then holds the record lock knows no creator is publishing, and a record
    /// file that is missing is a record that is missing (#138 PR2-reader).
    /// `wait` waits for the creator's short reservation, never for its
    /// publication; otherwise a held reservation is `Busy`.
    fn reservation_barrier(&self, wait: bool) -> Result<(), TaskError> {
        #[cfg(test)]
        test_boundary("unpublished_record_barrier")?;
        drop(self.lock_mode(wait)?);
        Ok(())
    }

    fn check_record(
        &self,
        id: &str,
        directory: &File,
        record: &StoreLock,
    ) -> Result<(), TaskError> {
        let named = self.task_directory(id)?.metadata()?;
        let held = directory.metadata()?;
        if named.dev() != held.dev() || named.ino() != held.ino() {
            return Err(TaskError::UnsafePath(
                "task directory identity changed".into(),
            ));
        }
        record.check(directory, RECORD_LOCK)
    }

    /// Holds a Task's record lock the way a reader projecting it does.
    #[cfg(test)]
    pub(crate) fn hold_record_for_test(&self, id: &str) -> impl Drop + Send + 'static {
        let directory = self.task_directory(id).unwrap();
        self.record_lock(&directory).unwrap()
    }

    fn record_lock(&self, directory: &File) -> Result<StoreLock, TaskError> {
        self.record_lock_mode(directory, true)
    }

    /// The record lock after the reservation barrier for a record without a
    /// head. Without `wait`, a creator still publishing is `Busy`.
    fn record_lock_mode(&self, directory: &File, wait: bool) -> Result<StoreLock, TaskError> {
        if !published(directory)? {
            self.reservation_barrier(wait)?;
        }
        lock_file(directory, RECORD_LOCK, wait)
    }

    fn check_root_identity(&self) -> Result<(), TaskError> {
        self.legacy_fence.check(&self.directory, LEGACY_LOCK)?;
        // All effectful accesses use the held directory fd. This additionally rejects path replacement
        // before returning a pathname to an execution-domain adapter.
        reject_symlink_components(&self.root)?;
        let current = fs::symlink_metadata(&self.root)?;
        let held = self.directory.metadata()?;
        if !current.is_dir() || current.dev() != held.dev() || current.ino() != held.ino() {
            return Err(TaskError::UnsafePath("store root identity changed".into()));
        }
        Ok(())
    }

    fn task_names(&self) -> Result<Vec<String>, TaskError> {
        self.task_names_with_budget(None)
    }

    fn task_names_with_budget(
        &self,
        budget: Option<&crate::maintenance_budget::MaintenanceBudget>,
    ) -> Result<Vec<String>, TaskError> {
        if let Some(budget) = budget {
            budget.check()?;
        }
        let mut names = Vec::new();
        let mut entries = fs::read_dir(&self.root)?;
        loop {
            if let Some(budget) = budget {
                // Charge before asking the OS for the next entry; the final
                // end-of-directory probe is conservatively charged too.
                budget.entries(1)?;
            }
            let Some(entry) = entries.next() else {
                break;
            };
            let entry = entry?;
            if entry.file_name() == MAINTENANCE_DIR {
                let directory = open_at(
                    &self.directory,
                    MAINTENANCE_DIR,
                    libc::O_RDONLY | libc::O_DIRECTORY,
                )?;
                validate_owned_directory(&directory)?;
                check_directory_path(&entry.path(), &directory)?;
                continue;
            }
            if let Some(name) = [OWNER_PRESENCE_DIR, RESIDENT_DIR]
                .into_iter()
                .find(|name| entry.file_name() == *name)
            {
                let directory = open_at(&self.directory, name, libc::O_RDONLY | libc::O_DIRECTORY)?;
                validate_owned_directory(&directory)?;
                check_directory_path(&entry.path(), &directory)?;
                continue;
            }
            if entry.file_name() == LEGACY_LOCK
                || entry.file_name() == RESERVATION_LOCK
                || entry.file_name() == "server.lock"
            {
                let name = entry.file_name();
                let _lock = open_file_at(
                    &self.directory,
                    name.to_str()
                        .ok_or_else(|| TaskError::UnsafePath("lock name".into()))?,
                    libc::O_RDONLY,
                )?;
                continue;
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| TaskError::Corrupt("non-UTF8 task entry".into()))?;
            validate_task_id(&name)?;
            names.push(name);
            if names.len() > MAX_TASKS {
                return Err(TaskError::BudgetExceeded("task count".into()));
            }
        }
        if let Some(budget) = budget {
            budget.check()?;
        }
        self.check_root_identity()?;
        names.sort();
        Ok(names)
    }

    fn task_directory(&self, id: &str) -> Result<File, TaskError> {
        self.check_root_identity()?;
        validate_task_id(id)?;
        let directory = open_at(&self.directory, id, libc::O_RDONLY | libc::O_DIRECTORY)?;
        validate_owned_directory(&directory)?;
        Ok(directory)
    }

    /// Strict read: every record of the log is replayed and digest-checked.
    fn read_task(
        &self,
        directory: &File,
        id: &str,
    ) -> Result<(TaskSnapshotV1, Vec<u8>), TaskError> {
        self.read_task_with_budget(directory, id, None)
    }

    fn read_task_with_budget(
        &self,
        directory: &File,
        id: &str,
        budget: Option<&MaintenanceBudget>,
    ) -> Result<(TaskSnapshotV1, Vec<u8>), TaskError> {
        StrictRead::replay(directory, id, budget).map(StrictRead::into_parts)
    }

    /// Read for a display projection. The caller hands back the bytes and the
    /// snapshot it verified last time; when the current log extends exactly
    /// those bytes only the new records are replayed and checked, otherwise the
    /// whole log is. The head binding is checked over the current bytes either
    /// way, so the result equals a strict read of the same bytes. Approval and
    /// effects never use this path.
    pub(crate) fn read_task_after(
        &self,
        id: &str,
        verified: Option<(&[u8], &TaskSnapshotV1)>,
    ) -> Result<ProjectedRead, TaskError> {
        let directory = self.task_directory(id)?;
        // Display refresh never waits for an in-progress publication. In
        // particular it cannot steal an unpublished creator's record lock:
        // the barrier comes first, and a creator still publishing is `Busy`.
        let record = self.record_lock_mode(&directory, false)?;
        self.check_record(id, &directory, &record)?;
        let stamp = task_file_stamp(&directory)?;
        let bytes = read_log(&directory, None)?;
        let prefix = verified.filter(|(old, snapshot)| {
            !old.is_empty()
                && old.len() <= bytes.len()
                && bytes[..old.len()] == **old
                && snapshot.task_id == id
        });
        let reused = prefix.map_or(0, |(_, snapshot)| snapshot.sequence);
        #[cfg(test)]
        test_boundary("before_record_replay")?;
        let snapshot = replay_records(&directory, id, &bytes, prefix, None)?;
        self.check_record(id, &directory, &record)?;
        Ok(ProjectedRead {
            records_replayed: snapshot.sequence.saturating_sub(reused),
            snapshot,
            bytes,
            stamp,
        })
    }

    /// Metadata of the two files a Task's record consists of, read without the
    /// store lock. An unchanged stamp means the verified projection still holds.
    /// `NotFound` means the Task directory itself is gone.
    pub(crate) fn task_stamp(&self, id: &str) -> Result<TaskFileStamp, TaskError> {
        let directory = self.task_directory(id)?;
        task_file_stamp(&directory)
    }

    /// A touch or a byte-identical log rewrite need not stall a list reader.
    /// A committed append replaces the head. Verify the bounded log bytes
    /// between matching stamps and check the named directory again.
    pub(crate) fn same_projected_record(
        &self,
        id: &str,
        previous: TaskFileStamp,
        observed: TaskFileStamp,
        verified: &[u8],
    ) -> Result<bool, TaskError> {
        if observed.files[1] != previous.files[1]
            || observed.files[0].2 != verified.len() as u64
            || verified.len() > 64 * 1024
        {
            return Ok(false);
        }
        let directory = self.task_directory(id)?;
        if task_file_stamp(&directory)? != observed {
            return Ok(false);
        }
        // read_log's record limit is larger; bound this contention fast path
        // independently in case the writer grows the file after our stat.
        let mut bytes = Vec::new();
        let file = open_file_at(&directory, "events.log", libc::O_RDONLY | libc::O_NONBLOCK)?;
        std::io::Read::take(file, verified.len() as u64 + 1).read_to_end(&mut bytes)?;
        Ok(bytes == verified && self.task_stamp(id)? == observed)
    }

    /// Bounded, sorted directory inventory for readers that process one log
    /// at a time. Names confer no authority. Load and verify each record
    /// before use, as it may have changed or disappeared since this listing.
    pub fn task_ids(&self) -> Result<Vec<String>, TaskError> {
        self.check_root_identity()?;
        self.task_names()
    }

    pub(crate) fn task_ids_bounded(
        &self,
        budget: &crate::maintenance_budget::MaintenanceBudget,
    ) -> Result<Vec<String>, TaskError> {
        budget.check()?;
        self.check_root_identity()?;
        self.task_names_with_budget(Some(budget))
    }

    /// Pin a published measurement only for the new publication. Historical
    /// replay must remain local even if that measurement has since disappeared.
    fn lock_measurement(
        &self,
        id: &str,
        sequence: u64,
        digest: &str,
    ) -> Result<StoreLock, TaskError> {
        let directory = self.task_directory(id)?;
        if !published(&directory)? {
            return Err(TaskError::Busy);
        }
        // A correction already holds the original. Crossed corrections must not wait
        // for one another, or take the store-wide name reservation.
        let lock = lock_file(&directory, RECORD_LOCK, false)?;
        self.check_record(id, &directory, &lock)?;
        let (task, _) = self.read_task(&directory, id)?;
        if task.sequence != sequence
            || task.state != TaskState::AwaitingApproval
            || task.cancel_requested
            || task.active_step.is_some()
            || !task.verification_passed
            || !matches!(task.request.work, TaskWorkV1::ExplicitPatch { .. })
        {
            return Err(TaskError::Rejected("stale verification measurement".into()));
        }
        check_measurement(&directory, &task, digest)?;
        self.check_record(id, &directory, &lock)?;
        Ok(lock)
    }

    fn write_event(
        &self,
        directory: &File,
        record_lock: &StoreLock,
        id: &str,
        previous_read: Option<&StrictRead>,
        event: TaskEventV1,
    ) -> Result<TaskSnapshotV1, TaskError> {
        self.write_event_observed(directory, record_lock, id, previous_read, event)
            .map(|appended| appended.snapshot)
    }

    fn write_event_observed(
        &self,
        directory: &File,
        record_lock: &StoreLock,
        id: &str,
        previous_read: Option<&StrictRead>,
        event: TaskEventV1,
    ) -> Result<Appended, TaskError> {
        let previous = previous_read.map(StrictRead::snapshot);
        let previous_bytes = previous_read.map_or(&[][..], StrictRead::bytes);
        let mut next = apply_event(previous, id, &event)?;
        if next.sequence > MAX_EVENTS {
            return Err(TaskError::BudgetExceeded("event count".into()));
        }
        let envelope = EventEnvelopeV1 {
            schema: TASK_EVENT_SCHEMA.into(),
            event_id: format!("{id}:{}", next.sequence),
            task_id: id.into(),
            sequence: next.sequence,
            correlation_id: next.request.request_id.clone(),
            causation_id: format!("{id}:command:{}", next.sequence),
            source_service: "kagiroi_task_runtime".into(),
            prior_state_digest: state_digest(previous)?,
            next_state_digest: state_digest(Some(&next))?,
            evidence_refs: event_evidence_refs(&event)?,
            payload: event,
        };
        let mut record = serde_json::to_vec(&envelope)
            .map_err(|error| TaskError::Rejected(error.to_string()))?;
        if record.len() > MAX_EVENT_BYTES {
            return Err(TaskError::BudgetExceeded("event record size".into()));
        }
        record.push(b'\n');
        let mut all_bytes = previous_bytes.to_vec();
        all_bytes.extend_from_slice(&record);
        if all_bytes.len() as u64 > MAX_LOG_BYTES {
            return Err(TaskError::BudgetExceeded("event log size".into()));
        }
        let flags = if previous.is_none() {
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL
        } else {
            libc::O_WRONLY | libc::O_APPEND
        };
        let mut log = open_file_at(directory, "events.log", flags)?;
        if log.metadata()?.len() != previous_bytes.len() as u64 {
            return Err(TaskError::Corrupt("event log changed before append".into()));
        }
        // Hold both records through head publication and verified readback.
        // No change to the original log precedes these checks.
        let _replacement = if let TaskEventV1::VerificationSuperseded {
            original_sha256,
            replacement_task,
            replacement_sequence,
            replacement_sha256,
        } = &envelope.payload
        {
            let original = previous.ok_or(TaskError::Conflict)?;
            check_measurement(directory, original, original_sha256)?;
            Some(self.lock_measurement(
                replacement_task,
                *replacement_sequence,
                replacement_sha256,
            )?)
        } else {
            None
        };
        self.check_record(id, directory, record_lock)?;
        log.write_all(&record)?;
        crate::durable::sync(&log)?;
        let head = HeadV1 {
            schema: TASK_HEAD_SCHEMA.into(),
            task_id: id.into(),
            sequence: next.sequence,
            state_digest: state_digest(Some(&next))?,
            log_sha256: sha256(&all_bytes),
            log_bytes: all_bytes.len() as u64,
        };
        #[cfg(test)]
        if previous.is_none() {
            test_boundary("before_initial_head")?;
        }
        self.check_record(id, directory, record_lock)?;
        atomic_head(directory, &head, previous.is_some())?;
        next.events.push(envelope);
        // The stamp the readback below verifies: taken after the publication
        // and kept only when it is unchanged after the readback, so it names
        // exactly the verified bytes (see `Appended`).
        let published = publication_stamp(directory);
        // Under the record lock held since `previous_read`, only the appended
        // record is replayed onto that strict read; the first record is read
        // back whole (#239 P8c-1).
        let (readback, observed_bytes) = match previous_read {
            Some(read) => read.readback_appended(directory, id)?,
            None => self.read_task(directory, id)?,
        };
        if next != readback || all_bytes != observed_bytes {
            return Err(TaskError::Corrupt("publication readback mismatch".into()));
        }
        self.check_record(id, directory, record_lock)?;
        let verified = publication_stamp(directory);
        Ok(Appended {
            stamp: published.filter(|stamp| verified.as_ref() == Some(stamp)),
            snapshot: readback,
        })
    }
}

/// Bind the link to the verifier's committed output and its actual bytes.
/// Plain withdrawal never requires either the output or another record.
fn check_measurement(
    directory: &File,
    task: &TaskSnapshotV1,
    digest: &str,
) -> Result<(), TaskError> {
    let invalid = || TaskError::Rejected("unbound verification measurement".into());
    let mut steps = task.events.iter().filter(|event| {
        matches!(&event.payload, TaskEventV1::ToolCompleted { step, .. } if step == "verify")
    });
    let output = steps
        .next()
        .and_then(|event| {
            event
                .evidence_refs
                .iter()
                .find(|item| item.name == "verify.stdout")
        })
        .ok_or_else(invalid)?;
    if steps.next().is_some() || output.sha256 != digest {
        return Err(invalid());
    }
    let bytes = bounded_read_with_budget(directory, "verify.stdout", output.bytes, None)?;
    if bytes.len() as u64 != output.bytes || sha256(&bytes) != digest {
        return Err(invalid());
    }
    Ok(())
}

// Each hook runs once on its installing thread, so concurrent tests cannot
// intercept each other's stores or add a production test-control surface.
#[cfg(test)]
type TestBoundary = (&'static str, Box<dyn FnOnce() -> Result<(), TaskError>>);
#[cfg(test)]
thread_local! {
    static TEST_BOUNDARY: std::cell::RefCell<Option<TestBoundary>> = const {
        std::cell::RefCell::new(None)
    };
}
// Strict whole-log replays on this thread (#239 P8c-1), for the tests that
// count what one event append costs.
#[cfg(test)]
thread_local! {
    pub(crate) static FULL_REPLAYS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    // Publication readbacks that replayed only the appended records.
    pub(crate) static APPENDED_READBACKS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
// For tests outside this module (the runner's): installs a one-shot hook at
// `stage` on this thread, as `store_tests::at_boundary` does.
#[cfg(test)]
pub(crate) fn install_test_boundary(
    stage: &'static str,
    hook: impl FnOnce() -> Result<(), TaskError> + 'static,
) {
    TEST_BOUNDARY.with(|slot| {
        assert!(
            slot.borrow().is_none(),
            "a previous store hook was not consumed"
        );
        *slot.borrow_mut() = Some((stage, Box::new(hook)));
    });
}

#[cfg(test)]
fn test_boundary(stage: &str) -> Result<(), TaskError> {
    let hook = TEST_BOUNDARY.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|(expected, _)| *expected == stage)
        {
            slot.take()
        } else {
            None
        }
    });
    if let Some((_, hook)) = hook {
        hook()?;
    }
    Ok(())
}

use strict::StrictRead;

mod strict {
    use super::*;

    /// The bytes of one Task record and the snapshot that a strict replay of
    /// exactly those bytes produced (#239 P8c-1). The fields are private to
    /// this module and the strict replay is the only constructor, so a
    /// writer's readback reuses a prefix only from a read it made itself under
    /// its record lock: never caller bytes, a display projection
    /// (`read_task_after`), or anything kept across calls.
    pub(super) struct StrictRead {
        snapshot: TaskSnapshotV1,
        bytes: Vec<u8>,
    }

    impl StrictRead {
        /// Strict read: every record of the log is replayed and
        /// digest-checked, and the head binds the whole log.
        pub(super) fn replay(
            directory: &File,
            id: &str,
            budget: Option<&MaintenanceBudget>,
        ) -> Result<Self, TaskError> {
            let bytes = read_log(directory, budget)?;
            #[cfg(test)]
            test_boundary("before_record_replay")?;
            #[cfg(test)]
            FULL_REPLAYS.with(|count| count.set(count.get() + 1));
            let snapshot = replay_records(directory, id, &bytes, None, budget)?;
            Ok(Self { snapshot, bytes })
        }

        pub(super) fn snapshot(&self) -> &TaskSnapshotV1 {
            &self.snapshot
        }

        pub(super) fn bytes(&self) -> &[u8] {
            &self.bytes
        }

        pub(super) fn into_parts(self) -> (TaskSnapshotV1, Vec<u8>) {
            (self.snapshot, self.bytes)
        }

        /// The publication readback of a writer that appended to this record
        /// under the record lock it has held since this read. The current log
        /// must extend these bytes exactly and by at least one byte: a changed,
        /// shortened or unextended prefix is a failed publication, never a
        /// reason to replay it again. Only the records after the prefix are
        /// replayed, onto this read's snapshot with the same per-record checks,
        /// and the head is checked against the whole current log as in a
        /// strict read. Replay is a pure function of the bytes, so the result
        /// equals a strict read of the same bytes.
        pub(super) fn readback_appended(
            &self,
            directory: &File,
            id: &str,
        ) -> Result<(TaskSnapshotV1, Vec<u8>), TaskError> {
            #[cfg(test)]
            test_boundary("before_publication_readback")?;
            let bytes = read_log(directory, None)?;
            if bytes.len() <= self.bytes.len() || bytes[..self.bytes.len()] != self.bytes[..] {
                return Err(TaskError::Corrupt("publication readback mismatch".into()));
            }
            #[cfg(test)]
            APPENDED_READBACKS.with(|count| count.set(count.get() + 1));
            let verified = Some((&self.bytes[..], &self.snapshot));
            let snapshot = replay_records(directory, id, &bytes, verified, None)?;
            Ok((snapshot, bytes))
        }
    }
}

/// Replays `bytes` into a snapshot. With `verified`, the records covering the
/// verified prefix are not replayed again: they are byte-identical to records
/// that were checked before, and replay is a pure function of those bytes.
///
/// Each line is probed for its format before strict decode (#138
/// PR2-reader): a newer writer's record is unsupported, anything else that
/// fails is corrupt (see the format contract in `model`). Reasons are fixed
/// codes, never record content; effects must not be retried on either.
fn replay_records(
    directory: &File,
    id: &str,
    bytes: &[u8],
    verified: Option<(&[u8], &TaskSnapshotV1)>,
    budget: Option<&MaintenanceBudget>,
) -> Result<TaskSnapshotV1, ReplayError> {
    check_read_budget(budget)?;
    if bytes.is_empty() || bytes.last() != Some(&b'\n') {
        return Err(ReplayError::Corrupt("event_log_truncated"));
    }
    let (start, mut snapshot) = match verified {
        Some((prefix, snapshot)) => (prefix.len(), Some(snapshot.clone())),
        None => (0, None),
    };
    // Each record's prior digest is the previous record's next digest.
    let mut hash = |bytes: &[u8]| match budget {
        Some(budget) => budget.digest(bytes),
        None => Ok(sha256(bytes)),
    };
    let mut digest = state_digest_with(snapshot.as_ref(), &mut hash)?;
    let mut lines = (start < bytes.len())
        .then(|| bytes[start..bytes.len() - 1].split(|byte| *byte == b'\n'))
        .into_iter()
        .flatten();
    let mut unsupported = None;
    while let Some(line) = lines.next() {
        check_read_budget(budget)?;
        if line.is_empty() || line.len() > MAX_EVENT_BYTES {
            return Err(ReplayError::Corrupt("event_record_size"));
        }
        let format = probe_event(line)?;
        if format != LineFormat::Known {
            unsupported = Some(unsupported_suffix(
                id,
                snapshot.as_ref(),
                &digest,
                (line, format),
                &mut lines,
                budget,
            )?);
            break;
        }
        let envelope: EventEnvelopeV1 = serde_json::from_slice(line)
            .map_err(|_| ReplayError::Corrupt("event_decode_failed"))?;
        check_read_budget(budget)?;
        let next = apply_event_with_digest(snapshot.as_ref(), id, &envelope.payload, &mut hash);
        // A quota/stop error from a reducer hash is not corrupt durable
        // data. Preserve that typed failure before mapping model errors.
        check_read_budget(budget)?;
        let mut next = next.map_err(|_| ReplayError::Corrupt("event_transition_invalid"))?;
        let next_digest = state_digest_with(Some(&next), &mut hash)?;
        let evidence_refs = event_evidence_refs(&envelope.payload)
            .map_err(|_| ReplayError::Corrupt("event_evidence_invalid"))?;
        if envelope.schema != TASK_EVENT_SCHEMA
            || envelope.task_id != id
            || envelope.sequence != next.sequence
            || envelope.sequence > MAX_EVENTS
            || envelope.event_id != format!("{id}:{}", next.sequence)
            || envelope.correlation_id != next.request.request_id
            || envelope.causation_id != format!("{id}:command:{}", next.sequence)
            || envelope.source_service != "kagiroi_task_runtime"
            || envelope.prior_state_digest != digest
            || envelope.next_state_digest != next_digest
            || envelope.evidence_refs != evidence_refs
        {
            return Err(ReplayError::Corrupt("event_identity_mismatch"));
        }
        next.events.push(envelope);
        snapshot = Some(next);
        digest = next_digest;
        #[cfg(test)]
        test_boundary("replay_record_verified")?;
        check_read_budget(budget)?;
    }
    if unsupported.is_none() && snapshot.is_none() {
        return Err(ReplayError::Corrupt("missing_submission"));
    }
    check_read_budget(budget)?;
    let head = read_head(directory, budget)?;
    let readable_sequence = snapshot.as_ref().map(|snapshot| snapshot.sequence);
    let verdict = match (unsupported, head) {
        // A known head still binds the whole log, so a changed byte is never
        // mistaken for a newer writer's record.
        (Some((reason, chain)), HeadFormat::Known(head)) => {
            if head.schema != TASK_HEAD_SCHEMA
                || head.task_id != id
                || head.log_bytes != bytes.len() as u64
                || head.log_sha256 != hash(bytes)?
                || chain.is_some_and(|(sequence, state_digest)| {
                    head.sequence != sequence || head.state_digest != state_digest
                })
            {
                return Err(ReplayError::Corrupt("head_log_mismatch"));
            }
            Err(ReplayError::Unsupported {
                reason,
                readable_sequence,
            })
        }
        (Some((reason, _)), HeadFormat::NewVersion) => Err(ReplayError::Unsupported {
            reason,
            readable_sequence,
        }),
        (None, HeadFormat::NewVersion) => Err(ReplayError::Unsupported {
            reason: "head_schema_unsupported",
            readable_sequence,
        }),
        (None, HeadFormat::Known(head)) => {
            let snapshot = snapshot.ok_or(ReplayError::Corrupt("missing_submission"))?;
            if head.schema != TASK_HEAD_SCHEMA
                || head.task_id != id
                || head.sequence != snapshot.sequence
                || head.state_digest != digest
                || head.log_sha256 != hash(bytes)?
                || head.log_bytes != bytes.len() as u64
            {
                return Err(ReplayError::Corrupt("head_log_mismatch"));
            }
            Ok(snapshot)
        }
    };
    check_read_budget(budget)?;
    verdict
}

/// A replay that produced no verified snapshot.
enum ReplayError {
    /// A newer writer's record, with a fixed reason and the verified prefix.
    Unsupported {
        reason: &'static str,
        readable_sequence: Option<u64>,
    },
    /// A record no recognized writer produces, with a fixed reason.
    Corrupt(&'static str),
    /// Not a property of the record's bytes: a budget, a stop, I/O, a file
    /// that is not there.
    Failed(TaskError),
}

impl From<TaskError> for ReplayError {
    fn from(error: TaskError) -> Self {
        Self::Failed(error)
    }
}

impl From<ReplayError> for TaskError {
    fn from(error: ReplayError) -> Self {
        match error {
            ReplayError::Unsupported {
                reason,
                readable_sequence,
            } => TaskError::Unsupported {
                reason,
                readable_sequence,
            },
            ReplayError::Corrupt(reason) => TaskError::Corrupt(reason.into()),
            ReplayError::Failed(error) => error,
        }
    }
}

/// What a bounded probe of one event line finds before strict decode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineFormat {
    /// `TASK_EVENT_SCHEMA` with a kind and request version this reader decodes.
    Known,
    /// `TASK_EVENT_SCHEMA` with a payload this reader does not know.
    NewPayload(&'static str),
    /// Another version of the event envelope family.
    NewEnvelope,
}

/// Only the fields that name a version; any other field is skipped here and
/// refused later by strict decode.
#[derive(Deserialize)]
struct EventProbe {
    schema: Option<String>,
    payload: Option<PayloadProbe>,
}

/// A payload's kind, its request's schema, and how many other fields it has.
struct PayloadProbe {
    kind: Option<String>,
    request: Option<RequestProbe>,
    /// Fields besides `type`.
    fields: usize,
}

impl<'de> Deserialize<'de> for PayloadProbe {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> serde::de::Visitor<'de> for Fields {
            type Value = PayloadProbe;
            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("an event payload object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<PayloadProbe, A::Error> {
                let mut probe = PayloadProbe {
                    kind: None,
                    request: None,
                    fields: 0,
                };
                while let Some(key) = map.next_key::<String>()? {
                    if key == "type" {
                        probe.kind = Some(map.next_value()?);
                        continue;
                    }
                    probe.fields += 1;
                    if key == "request" {
                        probe.request = Some(map.next_value()?);
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                Ok(probe)
            }
        }
        deserializer.deserialize_map(Fields)
    }
}

/// Kinds whose payload is `type` alone. Serde's internally tagged unit
/// variants skip unknown fields, so the probe refuses them here.
const FIELDLESS_KINDS: [&str; 5] = [
    "task_admitted",
    "cancellation_requested",
    "task_cancelled",
    "resident_review_withdrawn",
    "resident_task_expired",
];

#[derive(Deserialize)]
struct RequestProbe {
    schema: Option<String>,
}

#[derive(Deserialize)]
struct SchemaProbe {
    schema: Option<String>,
}

fn probe_event(line: &[u8]) -> Result<LineFormat, ReplayError> {
    let probe: EventProbe = match serde_json::from_slice(line) {
        Ok(probe) => probe,
        // A newer envelope's payload need not have the shape probed above.
        Err(_) => {
            let schema = serde_json::from_slice::<SchemaProbe>(line)
                .map_err(|_| ReplayError::Corrupt("event_not_json"))?
                .schema;
            return match schema.as_deref() {
                Some(TASK_EVENT_SCHEMA) => Err(ReplayError::Corrupt("event_decode_failed")),
                Some(schema) if schema_version(schema, TASK_EVENT_SCHEMA_FAMILY).is_some() => {
                    Ok(LineFormat::NewEnvelope)
                }
                _ => Err(ReplayError::Corrupt("event_schema_unrecognized")),
            };
        }
    };
    match probe.schema.as_deref() {
        Some(TASK_EVENT_SCHEMA) => {}
        Some(schema) if schema_version(schema, TASK_EVENT_SCHEMA_FAMILY).is_some() => {
            return Ok(LineFormat::NewEnvelope);
        }
        _ => return Err(ReplayError::Corrupt("event_schema_unrecognized")),
    }
    let Some(PayloadProbe {
        kind: Some(kind),
        request,
        fields,
    }) = probe.payload
    else {
        return Err(ReplayError::Corrupt("event_decode_failed"));
    };
    if !TaskEventV1::KINDS.contains(&kind.as_str()) {
        return if event_kind_name(&kind) {
            Ok(LineFormat::NewPayload("event_kind_unsupported"))
        } else {
            Err(ReplayError::Corrupt("event_decode_failed"))
        };
    }
    if fields > 0 && FIELDLESS_KINDS.contains(&kind.as_str()) {
        return Err(ReplayError::Corrupt("event_decode_failed"));
    }
    if kind == "task_submitted"
        && let Some(schema) = request.and_then(|request| request.schema)
        && schema != TASK_CREATE_SCHEMA
        && schema != crate::guest_build::CREATE_SCHEMA
        && schema != TASK_CREATE_SCHEMA_V4
        && schema_version(&schema, TASK_CREATE_SCHEMA_FAMILY).is_some()
    {
        return Ok(LineFormat::NewPayload("request_schema_unsupported"));
    }
    Ok(LineFormat::Known)
}

/// The identity of a `TASK_EVENT_SCHEMA` envelope with its payload left
/// undecoded: what a reader can still check of an event it does not know.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvelopeFrameV1 {
    #[allow(dead_code)]
    schema: String,
    event_id: String,
    task_id: String,
    sequence: u64,
    correlation_id: String,
    causation_id: String,
    source_service: String,
    prior_state_digest: String,
    next_state_digest: String,
    #[allow(dead_code)]
    evidence_refs: Vec<ArtifactRefV1>,
    #[allow(dead_code)]
    payload: IgnoredAny,
}

/// The rest of a log from its first event this reader does not know. Its
/// meaning is unknown, so none of it becomes state. Every line must still be
/// a bounded record of a recognized family; a `TASK_EVENT_SCHEMA` line must
/// decode up to its payload (a known kind fully) and continue this Task's
/// sequence and digest chain while the chain is known. Returns the reason
/// and, when known, the chain's last sequence and next-state digest.
fn unsupported_suffix<'a>(
    id: &str,
    prefix: Option<&TaskSnapshotV1>,
    digest: &str,
    first: (&'a [u8], LineFormat),
    rest: &mut impl Iterator<Item = &'a [u8]>,
    budget: Option<&MaintenanceBudget>,
) -> Result<(&'static str, Option<(u64, String)>), ReplayError> {
    let reason = match first.1 {
        LineFormat::NewPayload(reason) => reason,
        _ => "event_schema_unsupported",
    };
    let mut count = prefix.map_or(0, |snapshot| snapshot.sequence);
    let mut chain = Some((count, digest.to_string()));
    let mut next = Some(first);
    loop {
        let (line, format) = match next.take() {
            Some(first) => first,
            None => {
                let Some(line) = rest.next() else {
                    break;
                };
                check_read_budget(budget)?;
                if line.is_empty() || line.len() > MAX_EVENT_BYTES {
                    return Err(ReplayError::Corrupt("event_record_size"));
                }
                (line, probe_event(line)?)
            }
        };
        count += 1;
        if count > MAX_EVENTS {
            return Err(ReplayError::Corrupt("event_count_limit"));
        }
        if format == LineFormat::NewEnvelope {
            chain = None;
            continue;
        }
        let frame: EnvelopeFrameV1 = serde_json::from_slice(line)
            .map_err(|_| ReplayError::Corrupt("event_decode_failed"))?;
        if format == LineFormat::Known {
            let envelope: EventEnvelopeV1 = serde_json::from_slice(line)
                .map_err(|_| ReplayError::Corrupt("event_decode_failed"))?;
            if matches!(envelope.payload, TaskEventV1::TaskSubmitted { .. }) {
                return Err(ReplayError::Corrupt("event_transition_invalid"));
            }
            let evidence_refs = event_evidence_refs(&envelope.payload)
                .map_err(|_| ReplayError::Corrupt("event_evidence_invalid"))?;
            if envelope.evidence_refs != evidence_refs {
                return Err(ReplayError::Corrupt("event_identity_mismatch"));
            }
        }
        let continues = chain.as_ref().is_none_or(|(last, prior)| {
            frame.sequence == last + 1 && frame.prior_state_digest == *prior
        });
        if !continues
            || frame.task_id != id
            || frame.sequence == 0
            || frame.sequence > MAX_EVENTS
            || frame.event_id != format!("{id}:{}", frame.sequence)
            || frame.causation_id != format!("{id}:command:{}", frame.sequence)
            || frame.source_service != "kagiroi_task_runtime"
            || prefix.is_some_and(|snapshot| frame.correlation_id != snapshot.request.request_id)
        {
            return Err(ReplayError::Corrupt("event_identity_mismatch"));
        }
        chain = Some((frame.sequence, frame.next_state_digest));
    }
    Ok((reason, chain))
}

enum HeadFormat {
    Known(HeadV1),
    /// Another version of the head family: nothing in it can be checked.
    NewVersion,
}

fn read_head(
    directory: &File,
    budget: Option<&MaintenanceBudget>,
) -> Result<HeadFormat, ReplayError> {
    let bytes = match bounded_read_with_budget(directory, "head.json", 16_384, budget) {
        Ok(bytes) => bytes,
        // Read under the record lock past the reservation barrier: no
        // creator is publishing it.
        Err(TaskError::NotFound) => return Err(ReplayError::Corrupt("head_missing")),
        Err(TaskError::Corrupt(_)) => return Err(ReplayError::Corrupt("head_unreadable")),
        Err(error) => return Err(error.into()),
    };
    let schema = serde_json::from_slice::<SchemaProbe>(&bytes)
        .map_err(|_| ReplayError::Corrupt("head_decode_failed"))?
        .schema;
    match schema.as_deref() {
        Some(TASK_HEAD_SCHEMA) => serde_json::from_slice(&bytes)
            .map(HeadFormat::Known)
            .map_err(|_| ReplayError::Corrupt("head_decode_failed")),
        Some(schema) if schema_version(schema, TASK_HEAD_SCHEMA_FAMILY).is_some() => {
            Ok(HeadFormat::NewVersion)
        }
        _ => Err(ReplayError::Corrupt("head_schema_unrecognized")),
    }
}

/// Whether a Task's first record has been published: its head exists.
fn published(directory: &File) -> Result<bool, TaskError> {
    match open_file_at(directory, "head.json", libc::O_RDONLY) {
        Ok(_) => Ok(true),
        Err(TaskError::NotFound) => Ok(false),
        Err(error) => Err(error),
    }
}

/// A Task's event log, read under its record lock past the reservation
/// barrier: a log that is missing then is a missing record, never one being
/// published. A log beyond the size limit, or one that changes while read,
/// is corrupt.
fn read_log(directory: &File, budget: Option<&MaintenanceBudget>) -> Result<Vec<u8>, ReplayError> {
    match bounded_read_with_budget(directory, "events.log", MAX_LOG_BYTES, budget) {
        Ok(bytes) => Ok(bytes),
        Err(TaskError::NotFound) => Err(ReplayError::Corrupt(match published(directory) {
            Ok(false) => "missing_submission",
            _ => "event_log_missing",
        })),
        Err(TaskError::Corrupt(_)) => Err(ReplayError::Corrupt("event_log_unreadable")),
        Err(error) => Err(ReplayError::Failed(error)),
    }
}

fn check_read_budget(budget: Option<&MaintenanceBudget>) -> Result<(), TaskError> {
    match budget {
        Some(budget) => budget.check(),
        None => Ok(()),
    }
}

/// A successful append: its strictly verified readback, and the record's file
/// stamp when that stamp is bound to the readback (#239 P8c-1). The stamp is
/// taken under the record lock after the publication and again after the
/// readback; it is kept only when both reads succeed and agree, so it names
/// the very bytes the readback verified. Otherwise it is `None`: a caller
/// then keeps its strict path, and the append itself still succeeded.
pub(crate) struct Appended {
    pub snapshot: TaskSnapshotV1,
    pub stamp: Option<TaskFileStamp>,
}

/// The record's file stamp for [`Appended`]; a failure only leaves it out.
fn publication_stamp(directory: &File) -> Option<TaskFileStamp> {
    #[cfg(test)]
    if test_boundary("publication_stamp").is_err() {
        return None;
    }
    task_file_stamp(directory).ok()
}

pub(crate) struct ProjectedRead {
    pub snapshot: TaskSnapshotV1,
    pub bytes: Vec<u8>,
    pub stamp: TaskFileStamp,
    /// Records replayed by this read; the rest were reused.
    pub records_replayed: u64,
}

/// Identity and change metadata of `events.log` and `head.json`. Appends
/// change the log's size and ctime and replace the head's inode. A file that
/// is missing has a stamp of its own (all zero), so a record whose file is
/// missing is classified once and its projection then stays unchanged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskFileStamp {
    files: [(u64, u64, u64, i64, i64, i64, i64); 2],
}

impl TaskFileStamp {
    /// The modification time of `events.log`: when its last event was added.
    pub(crate) fn log_changed_at_unix_ms(&self) -> u64 {
        let (_, _, _, seconds, nanoseconds, _, _) = self.files[0];
        u64::try_from(seconds).unwrap_or(0).saturating_mul(1000)
            + u64::try_from(nanoseconds).unwrap_or(0) / 1_000_000
    }
}

fn task_file_stamp(directory: &File) -> Result<TaskFileStamp, TaskError> {
    let mut files = [(0, 0, 0, 0, 0, 0, 0); 2];
    for (slot, name) in files.iter_mut().zip(["events.log", "head.json"]) {
        let name = cstring(name)?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                name.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ENOENT) {
                continue;
            }
            return Err(error.into());
        }
        *slot = (
            stat.st_dev as u64,
            stat.st_ino as u64,
            stat.st_size as u64,
            stat.st_mtime as i64,
            stat.st_mtime_nsec as i64,
            stat.st_ctime as i64,
            stat.st_ctime_nsec as i64,
        );
    }
    Ok(TaskFileStamp { files })
}

fn cstring(name: &str) -> Result<CString, TaskError> {
    if name.contains('/') || matches!(name, "" | "." | "..") {
        return Err(TaskError::UnsafePath("invalid directory entry".into()));
    }
    CString::new(name).map_err(|_| TaskError::UnsafePath("NUL in path".into()))
}

fn open_at(parent: &File, name: &str, flags: i32) -> Result<File, TaskError> {
    let name = cstring(name)?;
    let descriptor = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600,
        )
    };
    if descriptor < 0 {
        let error = std::io::Error::last_os_error();
        return Err(match error.raw_os_error() {
            Some(libc::ENOENT) => TaskError::NotFound,
            Some(libc::ELOOP) | Some(libc::ENOTDIR) => {
                TaskError::UnsafePath("symlink or invalid path component".into())
            }
            _ => error.into(),
        });
    }
    Ok(unsafe { File::from_raw_fd(descriptor) })
}

/// How many times `open_file_at` opens a name again after the file it opened
/// was replaced before it could be checked. A replacement is a writer's normal
/// publication (`atomic_head` renames a new `head.json` over the old one, which
/// leaves an already opened old inode at link count 0). Each retry needs one
/// more completed replacement inside the few microseconds between `openat`
/// and `fstat`, while a writer publishes at most once per durable sync, so a
/// small bound is never reached by ordinary publication; a name replaced on
/// every open is refused instead of being retried forever.
const REPLACED_DURING_OPEN_RETRIES: usize = 8;

/// The fixed reason when every attempt opened an already replaced file.
pub(crate) const STORE_FILE_REPLACED_DURING_OPEN: &str = "store_file_replaced_during_open";

/// Read-only access to one private artifact under an already open directory.
#[cfg(target_os = "macos")]
pub(crate) fn open_private_input(parent: &File, name: &str) -> Result<File, TaskError> {
    open_file_at(parent, name, libc::O_RDONLY)
}

/// Opens a store file by name and checks the descriptor it got: a regular
/// file of this user, private, with exactly one link.
///
/// Link count 0 is not read as safe, absent or unsafe: it means the opened
/// inode was replaced (or removed) after the open, so what was checked is no
/// longer the named file. The name is opened again and the new file goes
/// through every check again; after `REPLACED_DURING_OPEN_RETRIES` such
/// attempts the open fails with `STORE_FILE_REPLACED_DURING_OPEN`. An open
/// that may create (`O_CREAT`) is not repeated, because a repeat could
/// create a second file; it fails with the same reason at once. Two or more
/// links (a real hard link), a symlink, a non-regular file, another owner
/// or group/other permission bits stay `UnsafePath`.
fn open_file_at(parent: &File, name: &str, flags: i32) -> Result<File, TaskError> {
    for _ in 0..=REPLACED_DURING_OPEN_RETRIES {
        let file = open_at(parent, name, flags)?;
        #[cfg(test)]
        after_store_open(name);
        let metadata = file.metadata()?;
        if metadata.nlink() == 0 {
            if flags & libc::O_CREAT != 0 {
                break;
            }
            continue;
        }
        if !metadata.is_file()
            || metadata.nlink() != 1
            || metadata.uid() != unsafe { libc::geteuid() }
            || metadata.mode() & 0o077 != 0
        {
            return Err(TaskError::UnsafePath(
                "non-private, symlink, hardlink or non-regular store file".into(),
            ));
        }
        return Ok(file);
    }
    Err(TaskError::Io(STORE_FILE_REPLACED_DURING_OPEN.into()))
}

// A hook between a store file's open and the check of its descriptor, on the
// installing thread only (the replacement tests use it to rename a new file
// over the name at exactly that point).
#[cfg(test)]
type AfterStoreOpen = Box<dyn FnMut(&str)>;
#[cfg(test)]
thread_local! {
    static AFTER_STORE_OPEN: std::cell::RefCell<Option<AfterStoreOpen>> = const {
        std::cell::RefCell::new(None)
    };
}
#[cfg(test)]
pub(crate) fn set_after_store_open(hook: Option<AfterStoreOpen>) {
    AFTER_STORE_OPEN.with(|slot| *slot.borrow_mut() = hook);
}
#[cfg(test)]
fn after_store_open(name: &str) {
    AFTER_STORE_OPEN.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(name);
        }
    });
}

fn validate_owned_directory(directory: &File) -> Result<(), TaskError> {
    let metadata = directory.metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
    {
        return Err(TaskError::UnsafePath(
            "unowned or externally writable store directory".into(),
        ));
    }
    Ok(())
}

fn check_directory_path(path: &Path, directory: &File) -> Result<(), TaskError> {
    let metadata = fs::symlink_metadata(path)?;
    let opened = directory.metadata()?;
    if !metadata.is_dir() || metadata.dev() != opened.dev() || metadata.ino() != opened.ino() {
        return Err(TaskError::UnsafePath(
            "store directory identity changed".into(),
        ));
    }
    Ok(())
}

fn mkdir_at(parent: &File, name: &str) -> Result<(), TaskError> {
    let name = cstring(name)?;
    if unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn open_directory_tree(path: &Path) -> Result<File, TaskError> {
    let mut directory = File::open("/")?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            if matches!(component, Component::RootDir) {
                continue;
            }
            return Err(TaskError::UnsafePath("noncanonical store root".into()));
        };
        let name = name
            .to_str()
            .ok_or_else(|| TaskError::UnsafePath("non-UTF8 store root".into()))?;
        directory = match open_at(&directory, name, libc::O_RDONLY | libc::O_DIRECTORY) {
            Ok(next) => next,
            Err(TaskError::NotFound) => {
                match mkdir_at(&directory, name) {
                    Ok(()) => crate::durable::sync(&directory)?,
                    // Another opener may have created this exact directory. O_NOFOLLOW still gates it.
                    Err(TaskError::Io(_)) => {}
                    Err(error) => return Err(error),
                }
                open_at(&directory, name, libc::O_RDONLY | libc::O_DIRECTORY)?
            }
            Err(error) => return Err(error),
        };
    }
    Ok(directory)
}

fn reject_symlink_components(path: &Path) -> Result<(), TaskError> {
    let mut current = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(name) => {
                current.push(name);
                if fs::symlink_metadata(&current)?.file_type().is_symlink() {
                    return Err(TaskError::UnsafePath("symlink in store root".into()));
                }
            }
            _ => return Err(TaskError::UnsafePath("noncanonical store root".into())),
        }
    }
    Ok(())
}

fn bounded_read_with_budget(
    directory: &File,
    name: &str,
    maximum: u64,
    budget: Option<&MaintenanceBudget>,
) -> Result<Vec<u8>, TaskError> {
    if let Some(budget) = budget {
        budget.entries(1)?;
        let mut file = open_file_at(directory, name, libc::O_RDONLY)?;
        let before = file.metadata()?;
        if before.len() > maximum {
            return Err(TaskError::Corrupt("store file size limit".into()));
        }
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 65_536];
        while (bytes.len() as u64) < before.len() {
            let wanted = (before.len() - bytes.len() as u64).min(chunk.len() as u64) as usize;
            // Reserve before reading. Short reads are conservatively charged
            // at the requested size, never refunded on uncertain file changes.
            budget.hash_bytes(wanted as u64)?;
            let count = file.read(&mut chunk[..wanted])?;
            if count == 0 {
                return Err(TaskError::Corrupt("store file shrank during read".into()));
            }
            bytes.extend_from_slice(&chunk[..count]);
            #[cfg(test)]
            test_boundary("bounded_store_chunk_read")?;
            budget.check()?;
        }
        let after = file.metadata()?;
        let named = open_file_at(directory, name, libc::O_RDONLY)?.metadata()?;
        let version = |m: &fs::Metadata| {
            (
                m.dev(),
                m.ino(),
                m.len(),
                m.mtime(),
                m.mtime_nsec(),
                m.ctime(),
                m.ctime_nsec(),
            )
        };
        if version(&before) != version(&after) || version(&after) != version(&named) {
            return Err(TaskError::Corrupt("store file changed during read".into()));
        }
        budget.check()?;
        return Ok(bytes);
    }
    let file = open_file_at(directory, name, libc::O_RDONLY)?;
    if file.metadata()?.len() > maximum {
        return Err(TaskError::Corrupt("store file size limit".into()));
    }
    let mut bytes = Vec::new();
    file.take(maximum + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum {
        return Err(TaskError::Corrupt("store file grew beyond limit".into()));
    }
    Ok(bytes)
}

fn atomic_head(directory: &File, head: &HeadV1, replace: bool) -> Result<(), TaskError> {
    if replace {
        let _existing = open_file_at(directory, "head.json", libc::O_RDONLY)?;
    }
    let nonce = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temporary = format!(".head-{}-{nonce}.tmp", std::process::id());
    let mut file = open_file_at(
        directory,
        &temporary,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
    )?;
    let bytes = serde_json::to_vec(head).map_err(|error| TaskError::Corrupt(error.to_string()))?;
    file.write_all(&bytes)?;
    crate::durable::sync(&file)?;
    let temporary_name = cstring(&temporary)?;
    let destination = cstring("head.json")?;
    if !replace {
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        let exists = unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                destination.as_ptr(),
                &mut stat,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } == 0;
        if exists {
            return Err(TaskError::Corrupt(
                "head preexists initial publication".into(),
            ));
        }
    }
    if unsafe {
        libc::renameat(
            directory.as_raw_fd(),
            temporary_name.as_ptr(),
            directory.as_raw_fd(),
            destination.as_ptr(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    crate::durable::sync(&directory)?;
    Ok(())
}

#[cfg(test)]
#[path = "store_tests.rs"]
pub(crate) mod tests;

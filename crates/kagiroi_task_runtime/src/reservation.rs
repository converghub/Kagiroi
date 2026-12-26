//! Storage reservations of Task runs (#160 E10).
//!
//! `storage::admission` observes free space. Two runs that observe the same
//! free space would both start, so an observation is never called a
//! reservation here. This ledger makes admission and reservation one step:
//! under one exclusive lock it re-reads the free space of every filesystem
//! the run uses, subtracts what other runs have reserved and not yet
//! consumed, and durably records the new reservation before the run creates
//! anything large.
//!
//! One reservation belongs to one Task and one dispatch attempt (its
//! generation). Only the holder of that Task's run lock may create, update or
//! release it, so a Task has at most one reservation and a worker of an older
//! generation cannot change a newer one. The ledger is a set of entries, not a
//! counter: releasing twice removes nothing the second time, and a crash at
//! any point leaves either the entry or no entry.
//!
//! A reservation whose owner no longer holds the run lock is settled from the
//! Task's own record by `reconcile`, with the termination predicate of #159
//! (`closeout::retirement_hold`): a run that never started, or whose children
//! are all known to have ended, cannot grow any more and its reservation is
//! released; a run with an effect whose outcome is unknown keeps it, with the
//! reason, because an unconfirmed child may still write. A machine that has
//! been restarted since the reservation was made (its boot session is another
//! one) has no process of that run left, so the reservation ends; this says
//! nothing about the run's areas, which stay held or retired by their own
//! contract. A wall-clock time is never taken for a restart. A Task whose
//! record this reader does not verify (a newer writer's format, or a broken
//! record) keeps its reservation in every boot (#138 PR2-reader): a restart
//! is never taken as the end of a run this reader cannot read.
//!
//! What is counted, per filesystem:
//!
//! ```text
//! held       = sum of r.reserved over the other reservations
//! admitted  iff  available - held - requested >= min_free
//! ```
//!
//! `available` is read after the ledger has been settled, and a reservation
//! is held in full for as long as it exists. What a run has already written
//! is missing from `available` too, so its reservation and its current use
//! overlap; the overlap is deliberately not given back. A run may truncate or
//! delete inside its own areas at any moment, without the ledger knowing, and
//! may then write up to its reservation again: a use measured earlier is not
//! a lower bound of the use now, and crediting it would promise the same
//! space twice while both runs stay within their reservations. Admission is
//! therefore stricter by what the other runs hold on disk. What each area
//! held at its last walk is recorded for observation and for the run's own
//! overshoot, never as a credit. An unknown value is never replaced by zero
//! free space or by a pass.
//!
//! Shared areas (#195): a run may also use an area it does not own, such as
//! the shared dependency area of its Cargo.lock, which many runs read and
//! none reclaims. The run that builds one registers it as one of its own
//! areas (kind `dependency_area_build`) before it writes anything, with the
//! projected size, so the build is held against the reservation's share on
//! the area's filesystem (the areas root is one of the run's admission
//! roots) like any other growth. Every run that uses one records a
//! reference to it in its entry. A reference is part of the reservation: it
//! is never counted as the run's growth, and it ends exactly when the
//! reservation does, so a run whose end is unknown keeps it with the same
//! hold. [`reference_inventory`] reads them.
//!
//! This is admission and accounting between cooperating runners that share
//! one store. It is not a quota: it cannot stop a run, or anything else on
//! the machine, from writing past its reservation. Runs of a different store
//! on the same filesystem are seen only through the filesystem's free space.

use crate::closeout;
use crate::domain::{self, rejected};
use crate::storage::{self, StorageBudget, Usage};
use crate::{FileTaskStore, TaskError, TaskSnapshotV1, TaskState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "kagiroi.task.storage_ledger.v1";
pub const ADMISSION_SCHEMA: &str = "kagiroi.task.storage_reservation.v1";
const LOCK_FILE: &str = "storage-ledger.lock";
const LEDGER_FILE: &str = "storage-ledger.v1.json";
const TEMP_PREFIX: &str = "storage-ledger.v1.json.tmp.";
const MAX_LEDGER_BYTES: u64 = 1 << 20;
/// One reservation per Task; the store holds at most this many Tasks.
const MAX_RESERVATIONS: usize = 256;
/// Releases kept for diagnosis. They are history, never an input to admission.
const MAX_RELEASED: usize = 64;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Admitted; nothing large exists yet.
    Reserved,
    /// The run is creating and using its areas.
    Active,
    /// The run has ended and its areas are being reclaimed.
    Closing,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Measure {
    NotMeasured,
    Complete,
    /// The walk stopped at its bound or met an entry it could not read.
    LowerBound,
}

/// What one area held when it was last walked.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grown {
    pub measure: Measure,
    /// Bytes that were certainly this area's own at that walk (zero where the
    /// filesystem cannot tell a clone from a copy). An observation: the area
    /// may have shrunk since.
    pub owned_bytes: u64,
    pub allocated_bytes: u64,
    pub logical_bytes: u64,
    pub entries: u64,
    /// Whether `owned_bytes` leaves out extents shared with clones.
    pub clone_aware: bool,
    pub at_unix_ms: u64,
}

impl Grown {
    fn none() -> Self {
        Self {
            measure: Measure::NotMeasured,
            owned_bytes: 0,
            allocated_bytes: 0,
            logical_bytes: 0,
            entries: 0,
            clone_aware: false,
            at_unix_ms: 0,
        }
    }

    /// How much of its reservation the area is taken to fill, to notice an
    /// overshoot: its private bytes where clones can be told apart, otherwise
    /// every allocated block (which may count shared extents, and so notices
    /// early rather than late). It is not a statement of what was paid for:
    /// an extension never credits it (`record_growth`).
    fn spent_bytes(&self) -> u64 {
        if self.clone_aware {
            self.owned_bytes
        } else {
            self.allocated_bytes
        }
    }

    fn of(usage: &Usage, at_unix_ms: u64) -> Self {
        Self {
            measure: if usage.complete {
                Measure::Complete
            } else {
                Measure::LowerBound
            },
            owned_bytes: usage.owned_bytes,
            allocated_bytes: usage.allocated_bytes,
            logical_bytes: usage.logical_bytes,
            entries: usage.entries,
            clone_aware: usage.clone_aware,
            at_unix_ms,
        }
    }
}

/// The part of a reservation held against one filesystem.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Share {
    /// Admission roots of the run that are on this filesystem.
    pub roots: Vec<String>,
    /// One of those roots. Its filesystem is looked up again at every
    /// decision: a device number is not an identity across a restart.
    pub volume_path: String,
    /// The device number when the reservation was made (diagnosis only).
    pub device_when_reserved: u64,
    pub reserved_bytes: u64,
    /// Bytes added after admission because the run outgrew its reservation.
    pub extended_bytes: u64,
}

/// An area the run owns and grows, registered when it is made.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    /// `task_state` or `task_lane`.
    pub kind: String,
    pub path: String,
    /// Device and inode when it was registered: a directory put in its place
    /// later is not this run's area.
    pub identity: Option<(u64, u64)>,
    pub grown: Grown,
    /// For an area registered with its projected size before it exists
    /// (#195): an existing directory on the filesystem it will be made on
    /// (the shared dependency areas root). Its filesystem is the area's
    /// while the area itself cannot be looked up, so the projection is held
    /// against that filesystem's share; once the area exists its own path
    /// decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume_path: Option<String>,
}

/// The filesystem a resource is held against: its own path's, or, for an
/// area registered before it exists, that of the directory it will be made
/// in. None when neither can be looked up (the resource is then not held).
fn resource_device(resource: &Resource) -> Option<u64> {
    device_of(&resource.path).or_else(|| resource.volume_path.as_deref().and_then(device_of))
}

/// A shared area the run uses and does not own (#195).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// `dependency_area`.
    pub kind: String,
    /// The area's directory.
    pub path: String,
    /// Device and inode when it was referenced: another directory put under
    /// the same name later is not the area this run used.
    pub identity: Option<(u64, u64)>,
    /// What the area holds (its key, for a dependency area).
    pub key: String,
    /// The area's allocated bytes when it was referenced (an observation).
    pub allocated_bytes: u64,
    /// Whether this run built it (its bytes are then also this run's growth).
    pub built: bool,
    pub at_unix_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Reservation {
    pub task_id: String,
    /// The dispatch attempt that owns it; unique in this ledger.
    pub generation: u64,
    pub owner_pid: u32,
    pub owner_nonce: String,
    pub phase: Phase,
    pub created_unix_ms: u64,
    /// The boot session it was made in, where the system names one. Only a
    /// different session proves a restart; an absent one proves nothing.
    pub boot_session: Option<String>,
    /// After this the owner may not add to its reservation. It does not end
    /// the reservation: only the owner or `reconcile` does.
    pub expires_unix_ms: u64,
    pub shares: Vec<Share>,
    pub resources: Vec<Resource>,
    /// Shared areas the run uses (#195); absent from entries that hold none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Reference>,
    /// Why a reservation whose owner is gone is still counted.
    pub hold: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Released {
    pub task_id: String,
    pub generation: u64,
    pub reason: String,
    pub at_unix_ms: u64,
    pub reserved_bytes: u64,
    /// What the run's areas held at their last walk before the release.
    pub last_owned_bytes: u64,
    pub last_measure: Measure,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Ledger {
    schema: String,
    /// Grows with every durable change; the next generation comes from it.
    revision: u64,
    reservations: Vec<Reservation>,
    released: Vec<Released>,
}

impl Ledger {
    fn empty() -> Self {
        Self {
            schema: SCHEMA.into(),
            revision: 0,
            reservations: Vec::new(),
            released: Vec::new(),
        }
    }

    fn validate(&self) -> Result<(), TaskError> {
        let mut seen = std::collections::BTreeSet::new();
        let sound = self.schema == SCHEMA
            && self.reservations.len() <= MAX_RESERVATIONS
            && self.released.len() <= MAX_RELEASED
            && self.reservations.iter().all(|entry| {
                seen.insert(entry.task_id.as_str())
                    && entry.generation >= 1
                    && entry.generation <= self.revision
                    && !entry.shares.is_empty()
                    && entry.shares.iter().all(|share| {
                        share.reserved_bytes >= 1 && share.extended_bytes <= share.reserved_bytes
                    })
            });
        if sound {
            Ok(())
        } else {
            Err(TaskError::Corrupt("storage ledger".into()))
        }
    }
}

/// What the owner of a reservation holds. It names the entry; it is not the
/// reservation itself, which lives in the ledger until it is released.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lease {
    pub task_id: String,
    pub generation: u64,
    nonce: String,
}

/// A reference index locator, never a second reservation or execution grant.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ReferenceOwnerV1 {
    pub task_id: String,
    pub generation: u64,
    pub owner_nonce: String,
    pub ledger_revision: u64,
}

/// Validate the actual owner's lease before exporting a reference locator.
pub fn reference_owner(
    store: &FileTaskStore,
    lease: &Lease,
) -> Result<ReferenceOwnerV1, TaskError> {
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    owned(&mut ledger, lease)?;
    Ok(ReferenceOwnerV1 {
        task_id: lease.task_id.clone(),
        generation: lease.generation,
        owner_nonce: lease.nonce.clone(),
        ledger_revision: ledger.revision,
    })
}

/// One revision of the primary ledger for cross-store reference readers.
/// Missing is unknown here, unlike admission's initially empty ledger. A
/// reclaimer must not turn a lost store/ledger into proof of zero consumers.
pub fn reference_inventory(store: &FileTaskStore) -> Result<Value, TaskError> {
    let dir = store.root().join(".maintenance");
    private_file(&dir.join(LEDGER_FILE), false)?;
    let ledger = read_ledger(&dir)?;
    Ok(
        json!({ "schema": "kagiroi.task.storage_reference_inventory.v1",
            "ledger_revision": ledger.revision,
            "reservations": ledger.reservations, "released": ledger.released,
        }),
    )
}

/// Read-only storage-reference borrowing after the caller has validated its
/// typed parent capability. An ID/environment value alone is not a capability;
/// this check only binds that parent's existing reservation to this exact area.
pub fn borrow_reference(
    store: &FileTaskStore,
    parent: &ReferenceOwnerV1,
    path: &Path,
    key: &str,
    identity: (u64, u64),
    consumer_task_id: &str,
    consumer_lane: &Path,
    consumer_lane_identity: (u64, u64),
) -> Result<ReferenceOwnerV1, TaskError> {
    borrow_typed_reference(
        store,
        parent,
        "dependency_area",
        path,
        key,
        identity,
        consumer_task_id,
        consumer_lane,
        consumer_lane_identity,
    )
}

/// The same primary-owner check for an original gate's retained proof.
/// Only a verified current Task capability may call this read-only borrow.
pub fn borrow_evidence_reference(
    store: &FileTaskStore,
    parent: &ReferenceOwnerV1,
    path: &Path,
    key: &str,
    identity: (u64, u64),
    consumer_task_id: &str,
    consumer_lane: &Path,
    consumer_lane_identity: (u64, u64),
) -> Result<ReferenceOwnerV1, TaskError> {
    borrow_typed_reference(
        store,
        parent,
        "gate_reuse_evidence",
        path,
        key,
        identity,
        consumer_task_id,
        consumer_lane,
        consumer_lane_identity,
    )
}

#[allow(clippy::too_many_arguments)]
fn borrow_typed_reference(
    store: &FileTaskStore,
    parent: &ReferenceOwnerV1,
    kind: &str,
    path: &Path,
    key: &str,
    identity: (u64, u64),
    consumer_task_id: &str,
    consumer_lane: &Path,
    consumer_lane_identity: (u64, u64),
) -> Result<ReferenceOwnerV1, TaskError> {
    let locked = lock(store)?;
    let ledger = locked.read()?;
    let entry = ledger
        .reservations
        .iter()
        .find(|entry| {
            entry.task_id == parent.task_id
                && entry.generation == parent.generation
                && entry.owner_nonce == parent.owner_nonce
        })
        .ok_or_else(|| rejected("dependency_parent_reference_not_current"))?;
    if parent.task_id != consumer_task_id
        || !entry.resources.iter().any(|resource| {
            resource.kind == "task_lane"
                && Path::new(&resource.path) == consumer_lane
                && resource.identity == Some(consumer_lane_identity)
        })
        || ledger.revision < parent.ledger_revision
        || entry.hold.is_some()
        || entry.expires_unix_ms <= now_unix_ms()
        || entry.phase == Phase::Closing
        || !entry.references.iter().any(|reference| {
            reference.kind == kind
                && Path::new(&reference.path) == path
                && reference.key == key
                && reference.identity == Some(identity)
        })
    {
        return Err(rejected("dependency_parent_reference_not_current"));
    }
    Ok(ReferenceOwnerV1 {
        task_id: entry.task_id.clone(),
        generation: entry.generation,
        owner_nonce: entry.owner_nonce.clone(),
        ledger_revision: ledger.revision,
    })
}

struct Locked {
    dir: PathBuf,
    _lock: File,
}

fn now_unix_ms() -> u64 {
    closeout::now_unix_ms()
}

/// The identifier the system gives the current boot
/// (`kagiroi_host_admission::boot_session`). It does not move with the wall
/// clock (`kern.boottime` does). `None` where it cannot be read: no restart
/// is then inferred. The host RAM ledger reads the same session.
pub(crate) fn boot_session() -> Option<String> {
    #[cfg(test)]
    if let Some(forced) = TEST_BOOT.with(|boot| boot.borrow().clone()) {
        return forced;
    }
    kagiroi_host_admission::boot_session()
}

fn private_file(path: &Path, create: bool) -> Result<File, TaskError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                TaskError::NotFound
            } else {
                TaskError::Io(error.to_string())
            }
        })?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(TaskError::UnsafePath("storage ledger identity".into()));
    }
    Ok(file)
}

/// The ledger's lock. Nothing that waits for a Task's record or run lock is
/// done while it is held, except the non-blocking probe of a run lock.
fn lock(store: &FileTaskStore) -> Result<Locked, TaskError> {
    let dir = store.maintenance_dir()?;
    let file = private_file(&dir.join(LOCK_FILE), true)?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if unsafe {
            libc::flock(
                std::os::fd::AsRawFd::as_raw_fd(&file),
                libc::LOCK_EX | libc::LOCK_NB,
            )
        } == 0
        {
            // The name must still be the file that was locked.
            let named = fs::symlink_metadata(dir.join(LOCK_FILE))?;
            let held = file.metadata()?;
            if named.dev() != held.dev() || named.ino() != held.ino() {
                return Err(TaskError::UnsafePath("storage ledger lock replaced".into()));
            }
            return Ok(Locked { dir, _lock: file });
        }
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::WouldBlock
            && error.kind() != std::io::ErrorKind::Interrupted
        {
            return Err(error.into());
        }
        if Instant::now() >= deadline {
            return Err(TaskError::Busy);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An absent ledger is an empty one. A ledger that cannot be read or does not
/// hold together is an error: it is never taken for an empty one. The ledger
/// is only ever replaced by a rename, so a reader without the lock sees one
/// whole revision.
fn read_ledger(dir: &Path) -> Result<Ledger, TaskError> {
    let mut file = match private_file(&dir.join(LEDGER_FILE), false) {
        Ok(file) => file,
        Err(TaskError::NotFound) => return Ok(Ledger::empty()),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() > MAX_LEDGER_BYTES {
        return Err(TaskError::Corrupt("storage ledger size".into()));
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_LEDGER_BYTES + 1)
        .read_to_end(&mut bytes)?;
    let ledger: Ledger =
        serde_json::from_slice(&bytes).map_err(|_| TaskError::Corrupt("storage ledger".into()))?;
    ledger.validate()?;
    Ok(ledger)
}

impl Locked {
    fn read(&self) -> Result<Ledger, TaskError> {
        read_ledger(&self.dir)
    }

    /// Replaces the ledger in one rename. A crash before the rename leaves the
    /// old ledger; after it, the new one. Temporaries of a crashed writer are
    /// removed here, under the lock.
    fn write(&self, ledger: &mut Ledger) -> Result<(), TaskError> {
        ledger.revision = ledger
            .revision
            .checked_add(1)
            .ok_or_else(|| TaskError::Corrupt("storage ledger revision".into()))?;
        while ledger.released.len() > MAX_RELEASED {
            ledger.released.remove(0);
        }
        ledger.validate()?;
        let bytes = serde_json::to_vec_pretty(ledger)
            .map_err(|_| TaskError::Corrupt("storage ledger".into()))?;
        if bytes.len() as u64 > MAX_LEDGER_BYTES {
            return Err(TaskError::BudgetExceeded("storage ledger size".into()));
        }
        for entry in fs::read_dir(&self.dir)?.flatten() {
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX))
            {
                let _ = fs::remove_file(entry.path());
            }
        }
        let temp = self.dir.join(format!(
            "{TEMP_PREFIX}{}.{}",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::SeqCst)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp)?;
        let published = (|| -> Result<(), TaskError> {
            file.write_all(&bytes)?;
            crate::durable::sync(&file)?;
            test_boundary("before_publish")?;
            fs::rename(&temp, self.dir.join(LEDGER_FILE))?;
            crate::durable::sync(&File::open(&self.dir)?)?;
            Ok(())
        })();
        if published.is_err() {
            let _ = fs::remove_file(&temp);
        }
        published
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_AT: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) };
    static TEST_BOOT: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

/// Makes this thread read `forced` as the boot session (`None`: the system's).
#[cfg(test)]
pub(crate) fn force_boot_session(forced: Option<Option<String>>) {
    TEST_BOOT.with(|boot| *boot.borrow_mut() = forced);
}

/// A point at which a test stops the writer, as a crash or a full disk would.
#[cfg(test)]
fn test_boundary(name: &'static str) -> Result<(), TaskError> {
    if FAIL_AT.with(|at| *at.borrow() == Some(name)) {
        return Err(TaskError::Io(format!("test_stop:{name}")));
    }
    Ok(())
}

#[cfg(not(test))]
fn test_boundary(_: &'static str) -> Result<(), TaskError> {
    Ok(())
}

fn device_of(path: &str) -> Option<u64> {
    fs::metadata(path).ok().map(|metadata| metadata.dev())
}

/// What each filesystem must keep for this reservation, by today's device:
/// the whole of every share (see the module text for why nothing is credited).
fn held(entry: &Reservation) -> BTreeMap<u64, u64> {
    let mut held = BTreeMap::new();
    for share in &entry.shares {
        // A root that cannot be read today is held against the device it was
        // reserved on.
        let device = device_of(&share.volume_path).unwrap_or(share.device_when_reserved);
        let total = held.entry(device).or_insert(0u64);
        *total = total.saturating_add(share.reserved_bytes);
    }
    held
}

/// The whole decision: what is free now, less what other runs may still
/// write, less what is asked for, keeps the floor.
fn admits(available: u64, held_by_others: u64, requested: u64, min_free: u64) -> bool {
    available.saturating_sub(held_by_others) >= min_free.saturating_add(requested)
}

fn spent_total(entry: &Reservation) -> u64 {
    entry.resources.iter().fold(0u64, |sum, resource| {
        sum.saturating_add(resource.grown.spent_bytes())
    })
}

fn reserved_total(entry: &Reservation) -> u64 {
    entry
        .shares
        .iter()
        .fold(0u64, |sum, share| sum.saturating_add(share.reserved_bytes))
}

fn owned_total(entry: &Reservation) -> (u64, Measure) {
    let mut measure = Measure::Complete;
    let mut bytes = 0u64;
    for resource in &entry.resources {
        bytes = bytes.saturating_add(resource.grown.owned_bytes);
        measure = match (measure, resource.grown.measure) {
            (Measure::NotMeasured, _) | (_, Measure::NotMeasured) => Measure::NotMeasured,
            (Measure::LowerBound, _) | (_, Measure::LowerBound) => Measure::LowerBound,
            _ => Measure::Complete,
        };
    }
    (bytes, measure)
}

fn release_entry(ledger: &mut Ledger, index: usize, reason: &str, now: u64) -> Released {
    let entry = ledger.reservations.remove(index);
    let (last_owned_bytes, last_measure) = owned_total(&entry);
    let released = Released {
        task_id: entry.task_id.clone(),
        generation: entry.generation,
        reason: reason.into(),
        at_unix_ms: now,
        reserved_bytes: reserved_total(&entry),
        last_owned_bytes,
        last_measure,
    };
    ledger.released.push(released.clone());
    released
}

/// Settles reservations whose owner no longer holds its Task's run lock.
/// `own` is the Task whose run lock the caller holds (its entry is the
/// caller's to supersede, never to probe). Returns whether the ledger changed.
fn settle_lost_owners(
    store: &FileTaskStore,
    ledger: &mut Ledger,
    own: Option<&str>,
    now: u64,
) -> bool {
    let mut changed = false;
    let mut index = 0;
    while index < ledger.reservations.len() {
        let task_id = ledger.reservations[index].task_id.clone();
        if own == Some(task_id.as_str()) {
            index += 1;
            continue;
        }
        // The probe never waits. A lock that is held means an owner (or a
        // descriptor it left to a child that has not exec'd) may still act.
        let verdict = match store.task_dir(&task_id) {
            // The record directory is not there under its name (moved, removed,
            // a restore that did not finish). That says nothing about the run
            // that reserved: its children may still write in another lane, and
            // there is no run lock or record left to ask. Only a restart
            // proves they are gone; until then the room stays reserved.
            Err(TaskError::NotFound)
                if matches!(
                    (&ledger.reservations[index].boot_session, boot_session()),
                    (Some(made_in), Some(now_in)) if *made_in != now_in
                ) =>
            {
                Some("owner_lost_before_restart".to_string())
            }
            Err(TaskError::NotFound) => {
                hold(
                    &mut ledger.reservations[index],
                    "owner_record_missing",
                    &mut changed,
                );
                None
            }
            Err(_) => None,
            Ok(dir) => match domain::run_lock(&dir) {
                Err(_) => None,
                Ok(_held) => match store.load(&task_id) {
                    // A record this reader does not verify keeps its
                    // reservation, whichever boot this is: a restart says
                    // nothing about what a newer writer's run, or a record
                    // that cannot be read, holds (#138 PR2-reader).
                    Err(error) if error.unreadable_class().is_some() => {
                        hold(
                            &mut ledger.reservations[index],
                            unreadable_hold(&error),
                            &mut changed,
                        );
                        None
                    }
                    // No process outlives a restart, so nothing of this run
                    // can write any more, whatever its record says about its
                    // children.
                    _ if matches!(
                        (&ledger.reservations[index].boot_session, boot_session()),
                        (Some(made_in), Some(now_in)) if *made_in != now_in
                    ) =>
                    {
                        Some("owner_lost_before_restart".to_string())
                    }
                    Err(_) => {
                        hold(
                            &mut ledger.reservations[index],
                            "owner_record_unreadable",
                            &mut changed,
                        );
                        None
                    }
                    Ok(task) if task.state == TaskState::Submitted => {
                        Some("owner_lost_before_start".to_string())
                    }
                    Ok(task) => match closeout::retirement_hold(&task) {
                        Some(reason) => {
                            hold(&mut ledger.reservations[index], &reason, &mut changed);
                            None
                        }
                        None => Some("owner_lost_children_ended".to_string()),
                    },
                },
            },
        };
        match verdict {
            Some(reason) => {
                release_entry(ledger, index, &reason, now);
                changed = true;
            }
            None => index += 1,
        }
    }
    changed
}

/// Why a reservation is held for a Task whose record this reader does not
/// verify (#138 PR2-reader).
fn unreadable_hold(error: &TaskError) -> &'static str {
    match error.unreadable_class() {
        Some(crate::UnreadableClass::Unsupported) => "owner_record_unsupported",
        _ => "owner_record_corrupt",
    }
}

fn hold(entry: &mut Reservation, reason: &str, changed: &mut bool) {
    if entry.hold.as_deref() != Some(reason) {
        entry.hold = Some(reason.into());
        *changed = true;
    }
}

fn entry_record(entry: &Reservation, now: u64) -> Value {
    let (owned_bytes, measure) = owned_total(entry);
    let reserved = reserved_total(entry);
    json!({
        "task_id": entry.task_id, "generation": entry.generation, "phase": entry.phase,
        "reserved_bytes": reserved, "held_bytes": reserved,
        "observed_owned_bytes": owned_bytes, "observed_measure": measure,
        "observation": "what the areas held at their last walk; not credited against the reservation",
        "over_reservation": spent_total(entry) > reserved,
        "overdue": now > entry.expires_unix_ms, "hold": entry.hold,
        "created_unix_ms": entry.created_unix_ms, "expires_unix_ms": entry.expires_unix_ms,
        "shares": entry.shares, "resources": entry.resources, "references": entry.references,
    })
}

/// One filesystem's numbers for a decision or a projection.
fn volume_records(
    budget: &StorageBudget,
    wanted: &BTreeMap<u64, (storage::Volume, Vec<&str>)>,
    outstanding: &BTreeMap<u64, u64>,
) -> (Vec<Value>, Vec<String>) {
    let mut short = Vec::new();
    let records = wanted
        .iter()
        .map(|(device, (volume, names))| {
            let held = outstanding.get(device).copied().unwrap_or(0);
            let headroom = volume.available_bytes.saturating_sub(held);
            let required = budget
                .min_free_bytes
                .saturating_add(budget.slot_scratch_bytes);
            if !admits(
                volume.available_bytes,
                held,
                budget.slot_scratch_bytes,
                budget.min_free_bytes,
            ) {
                short.extend(names.iter().map(|name| (*name).to_string()));
            }
            json!({
                "roots": names, "available_bytes": volume.available_bytes,
                "total_bytes": volume.total_bytes,
                "reserved_by_other_runs_bytes": held,
                "headroom_bytes": headroom, "required_bytes": required,
            })
        })
        .collect();
    (records, short)
}

fn volumes_of<'a>(
    roots: &[(&'a str, &Path)],
) -> Result<BTreeMap<u64, (storage::Volume, Vec<&'a str>)>, &'a str> {
    let mut volumes: BTreeMap<u64, (storage::Volume, Vec<&str>)> = BTreeMap::new();
    for (name, root) in roots {
        match storage::volume(root) {
            Ok(seen) => volumes
                .entry(seen.device)
                .or_insert((seen, Vec::new()))
                .1
                .push(name),
            Err(_) => return Err(name),
        }
    }
    Ok(volumes)
}

fn refusal(reason: &str, budget: &StorageBudget, extra: Value) -> Value {
    let mut record = json!({
        "schema": ADMISSION_SCHEMA, "admitted": false, "reason": reason,
        "budget": budget.record(), "kind": "atomic_reservation_not_a_quota",
    });
    if let (Some(record), Some(extra)) = (record.as_object_mut(), extra.as_object()) {
        record.extend(extra.clone());
    }
    record
}

/// What a caller asks for: the run's admission roots and the areas it will
/// own. The caller holds the Task's run lock.
pub struct Request<'a> {
    pub task_id: &'a str,
    pub roots: &'a [(&'static str, &'a Path)],
    /// `(kind, path)` of areas this run owns. A path may not exist yet.
    pub resources: &'a [(&'static str, &'a Path)],
    pub budget: &'a StorageBudget,
    /// How long the run may last; after it the reservation cannot be extended.
    pub lifetime_ms: u64,
}

/// Admission and reservation in one step. `Ok((record, Some(lease)))` when
/// the reservation is durable; `Ok((record, None))` when the run must wait,
/// with the reason. An error means the ledger could not be read or written:
/// the run is not admitted and nothing was reserved.
pub fn reserve(
    store: &FileTaskStore,
    request: &Request<'_>,
) -> Result<(Value, Option<Lease>), TaskError> {
    let budget = request.budget;
    budget
        .validate()
        .map_err(|reason| TaskError::InvalidRequest(reason.into()))?;
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let now = now_unix_ms();
    let mut changed = settle_lost_owners(store, &mut ledger, Some(request.task_id), now);
    // The caller holds this Task's run lock, so an entry left for the Task is
    // an earlier attempt's whose owner is gone: this attempt supersedes it.
    if let Some(index) = ledger
        .reservations
        .iter()
        .position(|entry| entry.task_id == request.task_id)
    {
        release_entry(&mut ledger, index, "superseded_by_new_attempt", now);
        changed = true;
    }
    let mut outstanding: BTreeMap<u64, u64> = BTreeMap::new();
    for entry in &ledger.reservations {
        for (device, bytes) in held(entry) {
            let total = outstanding.entry(device).or_default();
            *total = total.saturating_add(bytes);
        }
    }
    // Free space is read last, after everything the decision subtracts from
    // it is fixed: a number taken earlier could predate writes that the
    // ledger already counts.
    let wanted = match volumes_of(request.roots) {
        Ok(wanted) => wanted,
        Err(root) => {
            if changed {
                locked.write(&mut ledger)?;
            }
            return Ok((
                refusal("storage_root_unavailable", budget, json!({"root": root})),
                None,
            ));
        }
    };
    let (volumes, short) = volume_records(budget, &wanted, &outstanding);
    let others: Vec<Value> = ledger
        .reservations
        .iter()
        .map(|entry| entry_record(entry, now))
        .collect();
    if !short.is_empty() {
        if changed {
            locked.write(&mut ledger)?;
        }
        return Ok((
            refusal(
                "storage_capacity_insufficient",
                budget,
                json!({"short_roots": short, "volumes": volumes, "other_reservations": others}),
            ),
            None,
        ));
    }
    if ledger.reservations.len() >= MAX_RESERVATIONS {
        if changed {
            locked.write(&mut ledger)?;
        }
        return Ok((
            refusal(
                "storage_reservations_full",
                budget,
                json!({"volumes": volumes}),
            ),
            None,
        ));
    }
    let nonce = format!(
        "{}-{}-{}",
        std::process::id(),
        now,
        TEMP_SEQUENCE.fetch_add(1, Ordering::SeqCst)
    );
    let generation = ledger.revision + 1;
    let entry = Reservation {
        task_id: request.task_id.into(),
        generation,
        owner_pid: std::process::id(),
        owner_nonce: nonce.clone(),
        phase: Phase::Reserved,
        created_unix_ms: now,
        boot_session: boot_session(),
        expires_unix_ms: now.saturating_add(request.lifetime_ms),
        shares: wanted
            .iter()
            .map(|(device, (_, names))| Share {
                roots: names.iter().map(|name| (*name).to_string()).collect(),
                volume_path: request
                    .roots
                    .iter()
                    .find(|(name, _)| *name == names[0])
                    .map(|(_, path)| path.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                device_when_reserved: *device,
                reserved_bytes: budget.slot_scratch_bytes,
                extended_bytes: 0,
            })
            .collect(),
        resources: request
            .resources
            .iter()
            .map(|(kind, path)| Resource {
                kind: (*kind).into(),
                path: path.to_string_lossy().into_owned(),
                identity: None,
                grown: Grown::none(),
                volume_path: None,
            })
            .collect(),
        references: Vec::new(),
        hold: None,
    };
    let record = json!({
        "schema": ADMISSION_SCHEMA, "admitted": true, "reason": null, "short_roots": [],
        "budget": budget.record(), "kind": "atomic_reservation_not_a_quota",
        "reservation": {"task_id": entry.task_id, "generation": generation,
                        "reserved_bytes": reserved_total(&entry), "expires_unix_ms": entry.expires_unix_ms},
        "volumes": volumes, "other_reservations": others, "at_unix_ms": now,
    });
    ledger.reservations.push(entry);
    locked.write(&mut ledger)?;
    Ok((
        record,
        Some(Lease {
            task_id: request.task_id.into(),
            generation,
            nonce,
        }),
    ))
}

fn owned<'a>(ledger: &'a mut Ledger, lease: &Lease) -> Result<&'a mut Reservation, TaskError> {
    ledger
        .reservations
        .iter_mut()
        .find(|entry| {
            entry.task_id == lease.task_id
                && entry.generation == lease.generation
                && entry.owner_nonce == lease.nonce
        })
        .ok_or_else(|| rejected("storage_reservation_not_owned"))
}

/// What the owner's areas hold now, and what follows from it.
#[derive(Debug)]
pub enum Growth {
    /// The run is within its reservation.
    Within(Value),
    /// The run outgrew its reservation and the difference was added to it:
    /// the larger reservation fits as a whole beside the other reservations
    /// and every filesystem's floor.
    Extended(Value),
    /// The run outgrew its reservation and the difference cannot be added
    /// (no room, or the larger reservation could not be written down). The
    /// run must stop; the record says which filesystem is short. This answer
    /// does not depend on the ledger write succeeding (`recorded: false`).
    Exceeded(Value),
}

impl Growth {
    pub fn record(&self) -> &Value {
        match self {
            Self::Within(record) | Self::Extended(record) | Self::Exceeded(record) => record,
        }
    }
}

/// Records what the owner's areas hold at a phase of its run, registering an
/// area the first time it is given. A stale or foreign lease changes nothing.
pub fn record_growth(
    store: &FileTaskStore,
    lease: &Lease,
    phase: Phase,
    areas: &[(&str, &Path, Usage)],
    budget: &StorageBudget,
) -> Result<Growth, TaskError> {
    let areas: Vec<_> = areas
        .iter()
        .map(|(kind, path, usage)| (*kind, *path, usage, None))
        .collect();
    grow(store, lease, phase, &areas, budget)
}

/// Records, before an area is made, what it will hold (#195): `target` is
/// the area as it will be named (it does not exist yet; nothing is made
/// for it here) and `volume` an existing directory it will be made in (the
/// shared dependency areas root, already verified by the builder), whose
/// filesystem the projection is held against. The answer is decided as for
/// [`record_growth`]: within the reservation, extended by what it outgrows,
/// or `Exceeded`. When `volume`'s filesystem cannot be looked up, it is
/// refused (`storage_projection_volume_unknown`) before the ledger is
/// touched: a projection is never taken as zero. The area's measured size,
/// recorded later under the same kind and path, replaces the projection.
#[allow(clippy::too_many_arguments)]
pub fn record_projected_growth(
    store: &FileTaskStore,
    lease: &Lease,
    phase: Phase,
    kind: &str,
    target: &Path,
    volume: &Path,
    projected: &Usage,
    budget: &StorageBudget,
) -> Result<Growth, TaskError> {
    if !volume.is_absolute() || device_of(&volume.to_string_lossy()).is_none() {
        return Err(rejected("storage_projection_volume_unknown"));
    }
    grow(
        store,
        lease,
        phase,
        &[(kind, target, projected, Some(volume))],
        budget,
    )
}

/// What [`record_growth`] and [`record_projected_growth`] share: each area
/// with what it holds (or will hold) and, for one that does not exist yet,
/// the directory it will be made in.
fn grow(
    store: &FileTaskStore,
    lease: &Lease,
    phase: Phase,
    areas: &[(&str, &Path, &Usage, Option<&Path>)],
    budget: &StorageBudget,
) -> Result<Growth, TaskError> {
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let now = now_unix_ms();
    let entry = owned(&mut ledger, lease)?;
    entry.phase = phase;
    for (kind, path, usage, volume) in areas {
        let text = path.to_string_lossy().into_owned();
        let identity = fs::symlink_metadata(path)
            .ok()
            .map(|metadata| (metadata.dev(), metadata.ino()));
        let volume = volume.map(|volume| volume.to_string_lossy().into_owned());
        match entry
            .resources
            .iter_mut()
            .find(|resource| resource.kind == *kind && resource.path == text)
        {
            // The same kind and path: a measurement replaces the projection
            // (or an earlier measurement); it is never added to it.
            Some(resource) => {
                resource.identity = identity.or(resource.identity);
                resource.grown = Grown::of(usage, now);
                if volume.is_some() {
                    resource.volume_path = volume;
                }
            }
            None => entry.resources.push(Resource {
                kind: (*kind).into(),
                path: text,
                identity,
                grown: Grown::of(usage, now),
                volume_path: volume,
            }),
        }
    }
    // What this run holds beyond its shares, by today's device.
    let mut consumed: BTreeMap<u64, u64> = BTreeMap::new();
    for resource in &entry.resources {
        if let Some(device) = resource_device(resource) {
            let total = consumed.entry(device).or_default();
            *total = total.saturating_add(resource.grown.spent_bytes());
        }
    }
    let mut over: BTreeMap<u64, u64> = BTreeMap::new();
    for share in &entry.shares {
        if let Some(device) = device_of(&share.volume_path) {
            let used = consumed.get(&device).copied().unwrap_or(0);
            if used > share.reserved_bytes {
                over.insert(device, used - share.reserved_bytes);
            }
        }
    }
    let expires = entry.expires_unix_ms;
    let task_id = entry.task_id.clone();
    if over.is_empty() {
        let record = entry_record(entry, now);
        locked.write(&mut ledger)?;
        return Ok(Growth::Within(record));
    }
    // A larger reservation is admitted the way a new one is: the whole of it
    // must fit beside what the other runs hold, as if none of it were written
    // yet. What was measured is not taken as paid for. Where clones cannot be
    // told apart the measured blocks may be shared and cost nothing so far
    // (each copy-on-write is still to come), and a tree can shrink between
    // its walk and the reading of what is free.
    let mut outstanding: BTreeMap<u64, u64> = BTreeMap::new();
    for other in ledger
        .reservations
        .iter()
        .filter(|other| other.task_id != task_id)
    {
        for (device, bytes) in held(other) {
            let total = outstanding.entry(device).or_default();
            *total = total.saturating_add(bytes);
        }
    }
    let mut short = Vec::new();
    for device in over.keys() {
        let entry = owned(&mut ledger, lease)?;
        let Some(share) = entry
            .shares
            .iter()
            .find(|share| device_of(&share.volume_path) == Some(*device))
        else {
            continue;
        };
        let available = storage::volume(Path::new(&share.volume_path))
            .map(|volume| volume.available_bytes)
            .unwrap_or(0);
        let held = outstanding.get(device).copied().unwrap_or(0);
        let needed = share.reserved_bytes.saturating_add(over[device]);
        if now > expires || !admits(available, held, needed, budget.min_free_bytes) {
            short.push(json!({
                "roots": share.roots, "available_bytes": available,
                "reserved_by_other_runs_bytes": held,
                "min_free_bytes": budget.min_free_bytes, "overdue": now > expires,
                "over_bytes": over[device], "needed_reservation_bytes": needed,
            }));
        }
    }
    let entry = owned(&mut ledger, lease)?;
    // From here the answer is known. A ledger that cannot be written does not
    // change it: the caller stops the run on `Exceeded` either way, and the
    // ledger keeps the reservation it last held.
    let unrecorded = |mut record: Value, reason: &str, error: TaskError| {
        record["reason"] = json!(reason);
        record["recorded"] = json!(false);
        record["record_error"] = json!(error.code());
        record
    };
    if !short.is_empty() {
        let mut record = entry_record(entry, now);
        record["reason"] = json!("storage_reservation_exceeded");
        record["short"] = json!(short);
        return Ok(Growth::Exceeded(match locked.write(&mut ledger) {
            Ok(()) => record,
            Err(error) => unrecorded(record, "storage_reservation_exceeded", error),
        }));
    }
    let before = entry_record(entry, now);
    for share in &mut entry.shares {
        if let Some(extra) = device_of(&share.volume_path).and_then(|device| over.get(&device)) {
            share.reserved_bytes = share.reserved_bytes.saturating_add(*extra);
            share.extended_bytes = share.extended_bytes.saturating_add(*extra);
        }
    }
    let record = entry_record(entry, now);
    match locked.write(&mut ledger) {
        Ok(()) => Ok(Growth::Extended(record)),
        // Nobody else can see the larger reservation, so it was not made: the
        // run is past the one on record.
        Err(error) => Ok(Growth::Exceeded(unrecorded(
            before,
            "storage_reservation_extension_unrecorded",
            error,
        ))),
    }
}

/// Records that the owner's run uses a shared area (#195). The reference is
/// held for as long as the reservation is, and ends with it: released when
/// the run is known to have ended, kept with the reservation's hold when its
/// end is unknown. Recording the same area again replaces the earlier
/// reference. A stale or foreign lease changes nothing.
pub fn refer(
    store: &FileTaskStore,
    lease: &Lease,
    reference: Reference,
) -> Result<Value, TaskError> {
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let now = now_unix_ms();
    let entry = owned(&mut ledger, lease)?;
    entry
        .references
        .retain(|held| !(held.kind == reference.kind && held.path == reference.path));
    entry.references.push(reference);
    let record = entry_record(entry, now);
    locked.write(&mut ledger)?;
    Ok(record)
}

/// Ends the owner's reservation. Releasing an entry that is no longer there
/// (released before, or superseded) changes nothing and says so.
pub fn release(store: &FileTaskStore, lease: &Lease, reason: &str) -> Result<Value, TaskError> {
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let now = now_unix_ms();
    let Some(index) = ledger.reservations.iter().position(|entry| {
        entry.task_id == lease.task_id
            && entry.generation == lease.generation
            && entry.owner_nonce == lease.nonce
    }) else {
        return Ok(json!({
            "schema": ADMISSION_SCHEMA, "released": false, "reason": "storage_reservation_not_present",
            "task_id": lease.task_id, "generation": lease.generation,
        }));
    };
    let released = release_entry(&mut ledger, index, reason, now);
    locked.write(&mut ledger)?;
    Ok(json!({
        "schema": ADMISSION_SCHEMA, "released": true, "reason": released.reason,
        "task_id": released.task_id, "generation": released.generation,
        "reserved_bytes": released.reserved_bytes, "last_owned_bytes": released.last_owned_bytes,
        "last_measure": released.last_measure, "at_unix_ms": now,
    }))
}

/// Ends the owner's part when its run is over. A run with an effect whose
/// outcome is unknown keeps its reservation, with the reason: its owner is
/// about to let go of the run lock, and `reconcile` reaches the same answer
/// from the same record.
pub fn finish(
    store: &FileTaskStore,
    lease: &Lease,
    task: &TaskSnapshotV1,
) -> Result<Value, TaskError> {
    let Some(reason) = closeout::retirement_hold(task) else {
        return release(store, lease, "run_ended");
    };
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let entry = owned(&mut ledger, lease)?;
    let mut changed = false;
    hold(entry, &reason, &mut changed);
    let record = json!({
        "schema": ADMISSION_SCHEMA, "released": false, "hold": reason,
        "task_id": lease.task_id, "generation": lease.generation,
        "reserved_bytes": reserved_total(entry),
    });
    if changed {
        locked.write(&mut ledger)?;
    }
    Ok(record)
}

/// Settles the reservations of owners that are gone (after a crash or a
/// restart). Safe to call at any time and any number of times.
pub fn reconcile(store: &FileTaskStore) -> Result<Value, TaskError> {
    let locked = lock(store)?;
    let mut ledger = locked.read()?;
    let before: Vec<(String, u64)> = ledger
        .reservations
        .iter()
        .map(|entry| (entry.task_id.clone(), entry.generation))
        .collect();
    let now = now_unix_ms();
    if settle_lost_owners(store, &mut ledger, None, now) {
        locked.write(&mut ledger)?;
    }
    let kept: Vec<(String, u64)> = ledger
        .reservations
        .iter()
        .map(|entry| (entry.task_id.clone(), entry.generation))
        .collect();
    Ok(json!({
        "schema": ADMISSION_SCHEMA, "reconciled": true, "at_unix_ms": now,
        "released": before.iter().filter(|entry| !kept.contains(entry))
            .map(|(task_id, generation)| json!({"task_id": task_id, "generation": generation})).collect::<Vec<_>>(),
        "held": ledger.reservations.iter().filter(|entry| entry.hold.is_some())
            .map(|entry| json!({"task_id": entry.task_id, "generation": entry.generation, "hold": entry.hold,
                                "reserved_bytes": reserved_total(entry)})).collect::<Vec<_>>(),
        "live": ledger.reservations.iter().filter(|entry| entry.hold.is_none()).count(),
    }))
}

/// What the ledger holds for one Task: its reservation, or how its last one
/// ended. Reads one whole revision without the lock and walks nothing.
pub fn entry(store: &FileTaskStore, task_id: &str) -> Value {
    let ledger = match store.maintenance_dir().and_then(|dir| read_ledger(&dir)) {
        Ok(ledger) => ledger,
        Err(error) => return json!({"state": "unknown", "reason": error.code()}),
    };
    if let Some(entry) = ledger
        .reservations
        .iter()
        .find(|entry| entry.task_id == task_id)
    {
        let mut record = entry_record(entry, now_unix_ms());
        record["state"] = json!(if entry.hold.is_some() {
            "held"
        } else {
            "reserved"
        });
        return record;
    }
    match ledger
        .released
        .iter()
        .rev()
        .find(|entry| entry.task_id == task_id)
    {
        Some(released) => json!({
            "state": "released", "reason": released.reason, "generation": released.generation,
            "at_unix_ms": released.at_unix_ms, "reserved_bytes": released.reserved_bytes,
            "last_owned_bytes": released.last_owned_bytes, "last_measure": released.last_measure,
        }),
        None => json!({"state": "none"}),
    }
}

/// Whether a run asking for `roots` would be admitted now, and what the
/// ledger holds. It reserves nothing, walks nothing and waits for no lock:
/// the numbers of other runs are their last recorded ones, with the time they
/// were taken. Only `reserve` admits a run.
pub fn preview(store: &FileTaskStore, roots: &[(&str, &Path)], budget: &StorageBudget) -> Value {
    let ledger = match store.maintenance_dir().and_then(|dir| read_ledger(&dir)) {
        Ok(ledger) => ledger,
        Err(error) => {
            return refusal(
                "storage_ledger_unavailable",
                budget,
                json!({"error": error.code(), "observation_only": true}),
            );
        }
    };
    let wanted = match volumes_of(roots) {
        Ok(wanted) => wanted,
        Err(root) => {
            return refusal(
                "storage_root_unavailable",
                budget,
                json!({"root": root, "observation_only": true}),
            );
        }
    };
    let now = now_unix_ms();
    let mut outstanding: BTreeMap<u64, u64> = BTreeMap::new();
    for entry in &ledger.reservations {
        for (device, bytes) in held(entry) {
            let total = outstanding.entry(device).or_default();
            *total = total.saturating_add(bytes);
        }
    }
    let (volumes, short) = volume_records(budget, &wanted, &outstanding);
    json!({
        "schema": ADMISSION_SCHEMA, "admitted": short.is_empty(),
        "reason": if short.is_empty() { None } else { Some("storage_capacity_insufficient") },
        "short_roots": short, "budget": budget.record(),
        "kind": "atomic_reservation_not_a_quota", "observation_only": true,
        "volumes": volumes, "at_unix_ms": now, "ledger_revision": ledger.revision,
        "reservations": ledger.reservations.iter().map(|entry| entry_record(entry, now)).collect::<Vec<_>>(),
        "recently_released": ledger.released,
    })
}

#[cfg(test)]
#[path = "reservation_tests.rs"]
mod tests;

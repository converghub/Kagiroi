//! Cross-store reference capture for the HOME-wide dependency areas (#195).
//!
//! The reservation ledger remains the owner authority. This index contains
//! locators and pending-registration fences only. Missing/empty index does
//! not prove zero consumers. Production roots start with incomplete coverage;
//! activation requires the separately reviewed old-entry drain/cutover.
//! Unknown direct/native readers cannot use a closed root without a handoff.
//!
//! The index outlives a restart of the machine and a volume's device number
//! does not: a directory the index names is the same directory by its path
//! and inode (another inode under the path is another directory, refused as
//! before), and the next write records this boot's device number. Identities
//! observed within one process, of open handles and the lock, are compared
//! whole as before.

use crate::domain::{regular, rejected};
use crate::{FileTaskStore, TaskError, reservation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub const SCHEMA: &str = "kagiroi.dependency_area_references.v1";
pub const INDEX: &str = ".references.v1.json";
pub const LOCK: &str = ".references.lock";
pub const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_CONSUMERS: usize = 1024;
static TEMP: AtomicU64 = AtomicU64::new(1);

/// A directory as observed: its path, and the device and inode `lstat`
/// gave. The device number of a volume is assigned when it is mounted and
/// changes across restarts (APFS on macOS), so it identifies a directory
/// only within one boot. An identity observed in this process is compared
/// whole (`current`); one read back from disk, written in this boot or an
/// earlier one, is compared by its path and inode (`same_directory`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DirectoryIdentityV1 {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}

impl DirectoryIdentityV1 {
    /// Whether this identity, as persisted (possibly in an earlier boot),
    /// names the directory `observed` names now: the same path and inode.
    /// A directory replaced under the same path has another inode and is
    /// not the same; only the device number may differ.
    fn same_directory(&self, observed: &Self) -> bool {
        self.path == observed.path && self.inode == observed.inode
    }
    fn read(path: &Path) -> Result<Self, TaskError> {
        let meta = fs::symlink_metadata(path)?;
        if !path.is_absolute()
            || fs::canonicalize(path)? != path
            || !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o022 != 0
        {
            return Err(rejected("dependency_reference_directory_invalid"));
        }
        Ok(Self {
            path: path.into(),
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
    fn current(&self) -> Result<(), TaskError> {
        if Self::read(&self.path)? != *self {
            return Err(rejected("dependency_reference_directory_changed"));
        }
        Ok(())
    }
}

const TASK_LANE_LEASE: &str = ".git/kagiroi/parallel-workspace-lease.json";

/// Observed from the actual consumer checkout, not deserialized from a
/// caller's parent claim. The configuration writer also checks its real
/// destination paths against this exact lane before writing anything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumerLane {
    task_id: String,
    lane: DirectoryIdentityV1,
    lease_generation: u64,
    lease_sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskLaneLease {
    schema: String,
    contract: String,
    name: String,
    owner: String,
    state: String,
    lease_expires_at_unix: u64,
    generation: u64,
    updated_at_unix: u64,
    reclaim_requires: String,
    acceptance_eligible: bool,
    release_proof: bool,
    direct_merge: bool,
}

impl ConsumerLane {
    pub fn observe(checkout: &Path) -> Result<Self, TaskError> {
        let lane = DirectoryIdentityV1::read(checkout)?;
        DirectoryIdentityV1::read(&checkout.join(".git"))?;
        DirectoryIdentityV1::read(&checkout.join(".git/kagiroi"))?;
        let bytes = regular(&checkout.join(TASK_LANE_LEASE), 64 << 10)?;
        let lease: TaskLaneLease = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("dependency_consumer_lane_lease_invalid"))?;
        let task_id = lease
            .owner
            .strip_prefix("kagiroi-task:")
            .ok_or_else(|| rejected("dependency_consumer_lane_owner_invalid"))?;
        crate::validate_task_id(task_id)?;
        if lease.schema != "kagiroi.parallel_workspace_lease.v1"
            || lease.contract != "ParallelWorkspaceLeaseV1"
            || lease.state != "active"
            || lease.name != checkout.file_name().and_then(|s| s.to_str()).unwrap_or("")
            || lease.generation == 0
            || lease.updated_at_unix == 0
            || lease.lease_expires_at_unix <= crate::closeout::now_unix_ms() / 1000
            || lease.reclaim_requires != "storage_lifecycle_plan_digest"
            || lease.acceptance_eligible
            || lease.release_proof
            || lease.direct_merge
        {
            return Err(rejected("dependency_consumer_lane_lease_invalid"));
        }
        lane.current()?;
        Ok(Self {
            task_id: task_id.into(),
            lane,
            lease_generation: lease.generation,
            lease_sha256: crate::sha256(&bytes),
        })
    }

    /// For comparison with the independently verified inherited capability.
    /// The lease digest is the Task/helper convention: bare SHA-256 hex.
    pub fn binding(&self) -> Value {
        json!({ "task_id": self.task_id, "lane": self.lane,
            "lease_generation": self.lease_generation, "lease_sha256": self.lease_sha256 })
    }

    fn validate_destinations(&self, homes: &[&Path]) -> Result<(), TaskError> {
        if Self::observe(&self.lane.path)? != *self || homes.is_empty() {
            return Err(rejected("dependency_consumer_lane_changed"));
        }
        for home in homes {
            let observed = DirectoryIdentityV1::read(home)?;
            if !observed.path.starts_with(&self.lane.path) || observed.path == self.lane.path {
                return Err(rejected("dependency_consumer_config_outside_lane"));
            }
            // A nested/different Task lane cannot borrow its ancestor's
            // valid claim merely because a lexical prefix happens to match.
            let nearest = home
                .ancestors()
                .take(64)
                .find(|dir| fs::symlink_metadata(dir.join(TASK_LANE_LEASE)).is_ok())
                .ok_or_else(|| rejected("dependency_consumer_config_lane_missing"))?;
            if nearest != self.lane.path {
                return Err(rejected("dependency_consumer_config_wrong_lane"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConsumerV1 {
    pub store: DirectoryIdentityV1,
    pub owner: reservation::ReferenceOwnerV1,
    pub area: DirectoryIdentityV1,
    pub key: String,
    /// Both pending and recorded keep the area until the primary owner ends.
    pub registration: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct IndexV1 {
    pub schema: String,
    pub root: DirectoryIdentityV1,
    pub revision: u64,
    /// No writer in this implementation upgrades a shared root to complete.
    pub capture_complete: bool,
    /// Exact stores whose consumers the external entry fence covers. Empty
    /// is never accepted as a completed inventory.
    pub covered_stores: Vec<DirectoryIdentityV1>,
    pub capture_fence_sha256: Option<String>,
    pub consumers: BTreeMap<String, ConsumerV1>,
}

pub(crate) struct Guard {
    root: DirectoryIdentityV1,
    file: File,
    pub receipt: Value,
    consumer_lane: Option<ConsumerLane>,
}

impl Guard {
    pub(crate) fn acquire(
        root: &Path,
        active: &dyn Fn() -> Result<(), TaskError>,
    ) -> Result<Self, TaskError> {
        let root = DirectoryIdentityV1::read(root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(root.path.join(LOCK))?;
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o077 != 0
        {
            return Err(rejected("dependency_reference_lock_invalid"));
        }
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            active()?;
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock
                || Instant::now() >= until
            {
                return Err(rejected("dependency_reference_lock_busy"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let guard = Self {
            root,
            file,
            receipt: Value::Null,
            consumer_lane: None,
        };
        guard.check()?;
        Ok(guard)
    }
    fn check(&self) -> Result<(), TaskError> {
        self.root.current()?;
        let named = fs::symlink_metadata(self.root.path.join(LOCK))?;
        let held = self.file.metadata()?;
        if (named.dev(), named.ino()) != (held.dev(), held.ino()) {
            return Err(rejected("dependency_reference_lock_changed"));
        }
        Ok(())
    }
    pub(crate) fn validate_configuration(&self, homes: &[&Path]) -> Result<(), TaskError> {
        self.check()?;
        if let Some(consumer) = &self.consumer_lane {
            consumer.validate_destinations(homes)?;
        }
        Ok(())
    }
    fn read(&self) -> Result<IndexV1, TaskError> {
        self.check()?;
        let path = self.root.path.join(INDEX);
        let bytes = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(IndexV1 {
                    schema: SCHEMA.into(),
                    root: self.root.clone(),
                    revision: 0,
                    capture_complete: false,
                    covered_stores: vec![],
                    capture_fence_sha256: None,
                    consumers: BTreeMap::new(),
                });
            }
            Err(e) => return Err(e.into()),
            Ok(_) => regular(&path, MAX_INDEX_BYTES)?,
        };
        let mut index: IndexV1 = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("dependency_reference_index_invalid"))?;
        // The root it was written for: the same path and inode. Written in an
        // earlier boot, it names the device number of that mount; the index
        // is this root's all the same, and the next write records this
        // boot's number. Another inode under the path is another directory,
        // and its index is not this root's.
        if index.schema != SCHEMA
            || !index.root.same_directory(&self.root)
            || index.consumers.len() > MAX_CONSUMERS
        {
            return Err(rejected("dependency_reference_index_invalid"));
        }
        index.root = self.root.clone();
        Ok(index)
    }
    fn write(&self, index: &mut IndexV1) -> Result<(), TaskError> {
        self.write_with_cap(index, crate::deps::STORE_CAP_BYTES)
    }
    fn write_with_cap(&self, index: &mut IndexV1, cap: u64) -> Result<(), TaskError> {
        self.check()?;
        if index.consumers.len() > MAX_CONSUMERS {
            return Err(rejected("dependency_reference_index_full"));
        }
        index.revision = index
            .revision
            .checked_add(1)
            .ok_or_else(|| rejected("dependency_reference_revision_exhausted"))?;
        let bytes = serde_json::to_vec(index)
            .map_err(|_| rejected("dependency_reference_index_invalid"))?;
        if bytes.len() as u64 > MAX_INDEX_BYTES {
            return Err(rejected("dependency_reference_index_full"));
        }
        let usage = crate::storage::usage(&self.root.path, crate::storage::MAX_WALK_ENTRIES);
        // The temp publication is additional physical occupancy until rename.
        if !usage.complete || usage.allocated_bytes.saturating_add(MAX_INDEX_BYTES) > cap {
            return Err(rejected("dependency_reference_store_cap_exceeded"));
        }
        let temp = self.root.path.join(format!(
            ".references.tmp-{}-{}",
            std::process::id(),
            TEMP.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&temp)?;
        file.write_all(&bytes)?;
        crate::durable::sync(&file)?;
        self.check()?;
        fs::rename(&temp, self.root.path.join(INDEX))?;
        crate::durable::sync(&File::open(&self.root.path)?)?;
        Ok(())
    }
}

/// Existing reservation, or an explicitly unregistered caller. The latter
/// never becomes a zero-cost registered consumer through ambient fallback.
pub enum Consumer<'a> {
    Reserved {
        store: &'a FileTaskStore,
        lease: &'a reservation::Lease,
    },
    /// Supplied only after the controller's inherited-FD parent validation.
    Borrowed {
        store: &'a FileTaskStore,
        owner: &'a reservation::ReferenceOwnerV1,
        consumer: &'a ConsumerLane,
    },
    Unregistered,
}

/// Records a consumer with the same root lock that covers the area check
/// and the Cargo config write. Primary reservation locks are acquired after
/// this lock. Neither is held while waiting for a builder or child.
pub(crate) fn register(
    mut guard: Guard,
    area: &Path,
    key: &str,
    built: bool,
    consumer: Consumer<'_>,
    cargo_homes: &[&Path],
    active: &dyn Fn() -> Result<(), TaskError>,
) -> Result<Guard, TaskError> {
    let mut index = guard.read()?;
    if matches!(consumer, Consumer::Unregistered) {
        if index.capture_complete {
            return Err(rejected("dependency_area_consumer_handoff_required"));
        }
        guard.receipt = json!({ "state": "unregistered", "recorded": false, "gc_eligible": false,
            "reason": "dependency_consumer_capture_incomplete" });
        return Ok(guard);
    }
    let identity = DirectoryIdentityV1::read(area)?;
    let (store, owner, lease, borrowed) = match consumer {
        Consumer::Reserved { store, lease } => (
            store,
            reservation::reference_owner(store, lease)?,
            Some(lease),
            None,
        ),
        Consumer::Borrowed {
            store,
            owner,
            consumer,
        } => {
            consumer.validate_destinations(cargo_homes)?;
            (
                store,
                reservation::borrow_reference(
                    store,
                    owner,
                    area,
                    key,
                    (identity.device, identity.inode),
                    &consumer.task_id,
                    &consumer.lane.path,
                    (consumer.lane.device, consumer.lane.inode),
                )?,
                None,
                Some((owner, consumer)),
            )
        }
        Consumer::Unregistered => unreachable!("handled before opening the area"),
    };
    let store_identity = DirectoryIdentityV1::read(store.root())?;
    if area.parent() != Some(guard.root.path.as_path())
        || area.file_name().and_then(|s| s.to_str()) != Some(key)
        || key.len() != 64
        || !key
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(rejected("dependency_reference_area_invalid"));
    }
    if index.capture_complete
        && !index
            .covered_stores
            .iter()
            .any(|covered| covered.same_directory(&store_identity))
    {
        return Err(rejected("dependency_reference_store_outside_capture"));
    }
    let locator = ConsumerV1 {
        store: store_identity,
        owner,
        area: identity.clone(),
        key: key.into(),
        registration: "pending".into(),
    };
    let id = crate::sha256(
        &serde_json::to_vec(&(
            &locator.store,
            &locator.owner.task_id,
            locator.owner.generation,
            &locator.owner.owner_nonce,
            key,
        ))
        .unwrap(),
    );
    index.consumers.insert(id.clone(), locator);
    guard.write(&mut index)?; // A crash before the primary write holds pending.
    active()?;
    let usage = crate::storage::usage(area, crate::storage::MAX_WALK_ENTRIES);
    if !usage.complete {
        return Err(rejected("dependency_reference_measure_incomplete"));
    }
    if let Some(lease) = lease {
        reservation::refer(
            store,
            lease,
            reservation::Reference {
                kind: "dependency_area".into(),
                path: area.to_string_lossy().into_owned(),
                identity: Some((identity.device, identity.inode)),
                key: key.into(),
                allocated_bytes: usage.allocated_bytes,
                built,
                at_unix_ms: crate::closeout::now_unix_ms(),
            },
        )?;
    } else {
        let (owner, consumer) = borrowed.unwrap();
        consumer.validate_destinations(cargo_homes)?;
        reservation::borrow_reference(
            store,
            owner,
            area,
            key,
            (identity.device, identity.inode),
            &consumer.task_id,
            &consumer.lane.path,
            (consumer.lane.device, consumer.lane.inode),
        )?;
    }
    index.consumers.get_mut(&id).unwrap().registration = "recorded".into();
    guard.write(&mut index)?;
    guard.receipt = json!({ "state": "recorded", "recorded": true, "reference_id": id, "index_revision": index.revision,
        "capture_complete": index.capture_complete, "allocated_bytes": usage.allocated_bytes,
        "entries": usage.entries, "complete": usage.complete, "borrowed_parent": borrowed.is_some() });
    if let Some((_, consumer)) = borrowed {
        guard.receipt["consumer_binding"] = consumer.binding();
        guard.consumer_lane = Some(consumer.clone());
    }
    Ok(guard)
}

#[cfg(test)]
#[path = "dependency_references_tests.rs"]
mod tests;

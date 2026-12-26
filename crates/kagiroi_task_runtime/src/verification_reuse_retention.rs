//! Original-cycle evidence pins, within the existing Task reservation and
//! storage lifecycle. This is a locator index, not an owner/acceptance ledger.
//! There is no proof-deletion API: the lifecycle only retires known payload
//! after the original dispatch's exact reservation generation has ended.

use crate::domain::{regular, rejected};
use crate::reservation::{self, Lease, ReferenceOwnerV1};
use crate::storage::{StorageBudget, Usage};
use crate::verification_reuse::{RetainedEvidence, RetainedOriginalV1};
use crate::verification_reuse_validator::{OriginalCycleReferenceV1, StrictOriginalValidator};
use crate::{FileTaskStore, TaskError};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SCHEMA: &str = "kagiroi.gate_reuse_retention.v1";
pub const INDEX: &str = ".git/kagiroi/gate-reuse-pins.v1.json";
pub const LOCK: &str = ".git/kagiroi/gate-reuse-pins.lock";
pub const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_NODES: usize = 8192;
const MAX_FILE_BYTES: u64 = 8 << 20;
static NEXT: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryIdentity {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}
impl DirectoryIdentity {
    fn observe(path: &Path) -> Result<Self, TaskError> {
        let meta = fs::symlink_metadata(path)?;
        if !path.is_absolute()
            || fs::canonicalize(path)? != path
            || !meta.is_dir()
            || meta.uid() != unsafe { libc::geteuid() }
            || meta.mode() & 0o022 != 0
        {
            return Err(rejected("reuse_retention_directory_invalid"));
        }
        Ok(Self {
            path: path.into(),
            device: meta.dev(),
            inode: meta.ino(),
        })
    }
    fn recheck(&self) -> Result<(), TaskError> {
        if Self::observe(&self.path)? != *self {
            return Err(rejected("reuse_retention_directory_changed"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedNode {
    pub relative_path: PathBuf,
    pub kind: String,
    pub device: u64,
    pub inode: u64,
    pub mode: u32,
    pub logical_bytes: u64,
    pub allocated_bytes: u64,
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalPin {
    pub store: DirectoryIdentity,
    pub owner: ReferenceOwnerV1,
    pub original: RetainedOriginalV1,
    pub cycle: OriginalCycleReferenceV1,
    pub source_commit: String,
    pub required_nodes: Vec<RetainedNode>,
    pub allocated_file_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConsumerPin {
    pub store: DirectoryIdentity,
    pub owner: ReferenceOwnerV1,
    pub original_key: String,
    pub original: RetainedOriginalV1,
    pub registration: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinIndex {
    pub schema: String,
    pub lane: DirectoryIdentity,
    pub revision: u64,
    pub originals: BTreeMap<String, OriginalPin>,
    pub consumers: BTreeMap<String, ConsumerPin>,
    pub proof_deletion_permitted: bool,
}

/// Register after the original record and all refs have become durable Task
/// artifacts. The current lease must own this exact Task lane. No input path
/// or reference supplied by a candidate grants an owner or a new budget.
pub fn register_original(
    store: &FileTaskStore,
    lease: &Lease,
    original: &RetainedOriginalV1,
    validator: &StrictOriginalValidator,
    budget: &StorageBudget,
) -> Result<Value, TaskError> {
    let retained = RetainedEvidence::load(store, original).map_err(reuse_error)?;
    let record = retained.validated_record(validator).map_err(reuse_error)?;
    let cycle = validator.original_reference();
    if record.binding.source_generation != cycle.source_generation {
        return Err(rejected("reuse_retention_source_mismatch"));
    }
    let owner = reservation::reference_owner(store, lease)?;
    if owner.task_id != original.task_id {
        return Err(rejected("reuse_retention_original_owner_mismatch"));
    }
    let lane = DirectoryIdentity::observe(&cycle.workspace)?;
    require_owned_lane(store, &owner, &lane)?;
    let mut guard = Guard::acquire(&lane)?;
    let bundle = validator.open_bundle().map_err(reuse_error)?;
    let snapshot = bundle
        .manifest
        .path
        .parent()
        .ok_or_else(|| rejected("reuse_retention_snapshot_missing"))?;
    let owner_root = bundle
        .terminal
        .path
        .parent()
        .ok_or_else(|| rejected("reuse_retention_owner_missing"))?;
    let nodes = collect_nodes(
        &lane,
        &[
            owner_root,
            snapshot,
            &lane.path.join("xtask/support/broker-policy.v1.json"),
        ],
    )?;
    if !bundle.unchanged() {
        return Err(rejected("reuse_retention_original_changed"));
    }
    let pin = OriginalPin {
        store: DirectoryIdentity::observe(store.root())?,
        owner,
        original: original.clone(),
        cycle: cycle.clone(),
        source_commit: store.load(&original.task_id)?.request.source.commit,
        allocated_file_bytes: nodes
            .iter()
            .filter(|n| n.kind == "file")
            .map(|n| n.allocated_bytes)
            .sum(),
        required_nodes: nodes,
    };
    retained.validated_record(validator).map_err(reuse_error)?;
    register_checked(&mut guard, store, lease, pin, budget)
}

fn register_checked(
    guard: &mut Guard,
    store: &FileTaskStore,
    lease: &Lease,
    pin: OriginalPin,
    budget: &StorageBudget,
) -> Result<Value, TaskError> {
    let mut index = guard.read()?;
    let key = pin.original.record.sha256.clone();
    if let Some(previous) = index.originals.get(&key) {
        let mut same = pin.clone();
        same.owner.ledger_revision = previous.owner.ledger_revision;
        if previous != &same {
            return Err(rejected("reuse_retention_original_rebound"));
        }
        return Ok(receipt(&index, &key, "original_already_recorded"));
    }
    if index.originals.len() >= 32 {
        return Err(rejected("reuse_retention_index_full"));
    }
    require_owned_lane(store, &pin.owner, &index.lane)?;
    check_nodes(&index.lane, &pin.required_nodes)?;
    index.originals.insert(key.clone(), pin);
    guard.publish(&mut index, store, lease, budget)?;
    Ok(receipt(&index, &key, "original_recorded"))
}

/// Add a consuming dispatch's existing reservation. A pending locator is
/// durable before `refer`; a crash keeps evidence, never authorizes deletion.
pub fn pin_consumer(
    consumer_store: &FileTaskStore,
    consumer_lease: &Lease,
    original_store: &FileTaskStore,
    original: &RetainedOriginalV1,
    validator: &StrictOriginalValidator,
    budget: &StorageBudget,
) -> Result<Value, TaskError> {
    let retained = RetainedEvidence::load(original_store, original).map_err(reuse_error)?;
    retained.validated_record(validator).map_err(reuse_error)?;
    pin_checked(
        consumer_store,
        consumer_lease,
        original_store,
        original,
        validator.original_reference(),
        budget,
        &|| {
            retained
                .validated_record(validator)
                .map(|_| ())
                .map_err(reuse_error)
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn pin_checked(
    consumer_store: &FileTaskStore,
    consumer_lease: &Lease,
    original_store: &FileTaskStore,
    original: &RetainedOriginalV1,
    cycle: &OriginalCycleReferenceV1,
    budget: &StorageBudget,
    revalidate: &dyn Fn() -> Result<(), TaskError>,
) -> Result<Value, TaskError> {
    revalidate()?;
    let lane = DirectoryIdentity::observe(&cycle.workspace)?;
    let mut guard = Guard::acquire(&lane)?;
    let mut index = guard.read()?;
    let key = original.record.sha256.clone();
    let pin = index
        .originals
        .get(&key)
        .ok_or_else(|| rejected("reuse_retention_original_unregistered"))?;
    if pin.original != *original
        || pin.store != DirectoryIdentity::observe(original_store.root())?
        || pin.cycle != *cycle
    {
        return Err(rejected("reuse_retention_original_mismatch"));
    }
    check_nodes(&lane, &pin.required_nodes)?;
    let bytes = pin.allocated_file_bytes;
    let owner = reservation::reference_owner(consumer_store, consumer_lease)?;
    current_owner(consumer_store, &owner)?;
    let store = DirectoryIdentity::observe(consumer_store.root())?;
    let id = crate::sha256(
        &serde_json::to_vec(&(
            &store,
            &owner.task_id,
            owner.generation,
            &owner.owner_nonce,
            &key,
        ))
        .map_err(|_| rejected("reuse_retention_encoding_failed"))?,
    );
    if index.consumers.len() >= 1024 && !index.consumers.contains_key(&id) {
        return Err(rejected("reuse_retention_index_full"));
    }
    index.consumers.insert(
        id.clone(),
        ConsumerPin {
            store,
            owner,
            original_key: key.clone(),
            original: original.clone(),
            registration: "pending".into(),
        },
    );
    guard.publish(&mut index, consumer_store, consumer_lease, budget)?;
    reservation::refer(
        consumer_store,
        consumer_lease,
        reservation::Reference {
            kind: "gate_reuse_evidence".into(),
            path: lane.path.to_string_lossy().into_owned(),
            identity: Some((lane.device, lane.inode)),
            key: key.clone(),
            allocated_bytes: bytes,
            built: false,
            at_unix_ms: crate::closeout::now_unix_ms(),
        },
    )?;
    revalidate()?;
    index.consumers.get_mut(&id).unwrap().registration = "recorded".into();
    guard.publish(&mut index, consumer_store, consumer_lease, budget)?;
    Ok(receipt(&index, &key, "consumer_recorded"))
}

fn receipt(index: &PinIndex, key: &str, state: &str) -> Value {
    json!({"schema":"kagiroi.gate_reuse_retention_observation.v1","state":state,
        "lane":index.lane,"index_revision":index.revision,"original_key":key,
        "proof_deletion_permitted":false,"acceptance_eligible":false,"release_proof":false})
}
fn reuse_error(error: crate::verification_reuse::Refusal) -> TaskError {
    rejected(format!("reuse_retention_original_unverified:{error:?}"))
}
fn require_owned_lane(
    store: &FileTaskStore,
    owner: &ReferenceOwnerV1,
    lane: &DirectoryIdentity,
) -> Result<(), TaskError> {
    let entry = current_owner(store, owner)?;
    if !entry["resources"].as_array().is_some_and(|rs| {
        rs.iter().any(|r| {
            r["kind"] == "task_lane"
                && r["path"] == lane.path.to_string_lossy().as_ref()
                && r["identity"] == json!([lane.device, lane.inode])
        })
    }) {
        return Err(rejected("reuse_retention_lane_not_owned"));
    }
    Ok(())
}
fn current_owner(store: &FileTaskStore, owner: &ReferenceOwnerV1) -> Result<Value, TaskError> {
    if store.load(&owner.task_id)?.cancel_requested {
        return Err(rejected("reuse_retention_consumer_cancelled"));
    }
    let inventory = reservation::reference_inventory(store)?;
    let entries = inventory["reservations"]
        .as_array()
        .ok_or_else(|| rejected("reuse_retention_primary_unreadable"))?;
    let entry = entries
        .iter()
        .find(|e| {
            e["task_id"] == owner.task_id
                && e["generation"] == owner.generation
                && e["owner_nonce"] == owner.owner_nonce
        })
        .ok_or_else(|| rejected("reuse_retention_owner_changed"))?;
    if !entry["hold"].is_null()
        || entry["expires_unix_ms"]
            .as_u64()
            .is_none_or(|t| t < crate::closeout::now_unix_ms())
        || !matches!(entry["phase"].as_str(), Some("active" | "reserved"))
    {
        return Err(rejected("reuse_retention_owner_not_active"));
    }
    Ok(entry.clone())
}

struct Guard {
    lane: DirectoryIdentity,
    file: File,
    first: bool,
    owner_pid: u32,
}
impl Guard {
    fn acquire(lane: &DirectoryIdentity) -> Result<Self, TaskError> {
        lane.recheck()?;
        DirectoryIdentity::observe(&lane.path.join(".git"))?;
        DirectoryIdentity::observe(&lane.path.join(".git/kagiroi"))?;
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        let (file, first) = match options.create_new(true).open(lane.path.join(LOCK)) {
            Ok(file) => (file, true),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                (options.create_new(false).open(lane.path.join(LOCK))?, false)
            }
            Err(error) => return Err(error.into()),
        };
        let m = file.metadata()?;
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != unsafe { libc::geteuid() }
            || m.mode() & 0o077 != 0
        {
            return Err(rejected("reuse_retention_lock_invalid"));
        }
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(rejected("reuse_retention_busy"));
        }
        lane.recheck()?;
        if fs::read_dir(lane.path.join(".git/kagiroi"))?.any(|entry| {
            entry.is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".gate-reuse-pins.")
                    && entry.file_name().to_string_lossy().ends_with(".stage")
            })
        }) {
            return Err(rejected("reuse_retention_publication_incomplete"));
        }
        Ok(Self {
            lane: lane.clone(),
            file,
            first,
            owner_pid: std::process::id(),
        })
    }
    fn read(&self) -> Result<PinIndex, TaskError> {
        let path = self.lane.path.join(INDEX);
        let absent = match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
            Err(error) => return Err(error.into()),
            Ok(_) => false,
        };
        if absent {
            if !self.first {
                return Err(rejected("reuse_retention_index_missing_after_registration"));
            }
            return Ok(PinIndex {
                schema: SCHEMA.into(),
                lane: self.lane.clone(),
                revision: 0,
                originals: BTreeMap::new(),
                consumers: BTreeMap::new(),
                proof_deletion_permitted: false,
            });
        }
        let value = kagiroi_broker::protected_data::unique_json(&regular(&path, MAX_INDEX_BYTES)?)
            .map_err(|_| rejected("reuse_retention_index_unreadable"))?;
        let index: PinIndex =
            serde_json::from_value(value).map_err(|_| rejected("reuse_retention_index_invalid"))?;
        if index.schema != SCHEMA
            || index.lane != self.lane
            || index.proof_deletion_permitted
            || index.originals.len() > 32
            || index.consumers.len() > 1024
        {
            return Err(rejected("reuse_retention_index_invalid"));
        }
        Ok(index)
    }
    fn publish(
        &mut self,
        index: &mut PinIndex,
        store: &FileTaskStore,
        lease: &Lease,
        budget: &StorageBudget,
    ) -> Result<(), TaskError> {
        self.lane.recheck()?;
        index.revision = index
            .revision
            .checked_add(1)
            .ok_or_else(|| rejected("reuse_retention_revision_overflow"))?;
        let bytes =
            serde_json::to_vec(index).map_err(|_| rejected("reuse_retention_encoding_failed"))?;
        if bytes.len() as u64 > MAX_INDEX_BYTES {
            return Err(rejected("reuse_retention_index_full"));
        }
        let path = self.lane.path.join(INDEX);
        let volume = path.parent().unwrap();
        let projected = Usage {
            allocated_bytes: (bytes.len() as u64 + 4095) / 4096 * 8192,
            logical_bytes: bytes.len() as u64 * 2,
            entries: 2,
            complete: true,
            ..Usage::default()
        };
        current_owner(store, &reservation::reference_owner(store, lease)?)?;
        let growth = reservation::record_projected_growth(
            store,
            lease,
            reservation::Phase::Active,
            "gate_reuse_metadata",
            &path,
            volume,
            &projected,
            budget,
        )?;
        if matches!(growth, reservation::Growth::Exceeded(_)) {
            return Err(rejected("reuse_retention_storage_budget_exceeded"));
        }
        let stage = volume.join(format!(
            ".gate-reuse-pins.{}.{}.stage",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&stage)?;
        file.write_all(&bytes)?;
        crate::durable::sync(&file)?;
        self.lane.recheck()?;
        fs::rename(&stage, &path)?;
        crate::durable::sync(&File::open(volume)?)?;
        if regular(&path, MAX_INDEX_BYTES)? != bytes {
            return Err(rejected("reuse_retention_publication_changed"));
        }
        Ok(())
    }
}
impl Drop for Guard {
    fn drop(&mut self) {
        if std::process::id() == self.owner_pid {
            unsafe {
                libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
            }
        }
    }
}

fn collect_nodes(
    lane: &DirectoryIdentity,
    roots: &[&Path],
) -> Result<Vec<RetainedNode>, TaskError> {
    let mut pending: Vec<PathBuf> = roots.iter().map(|p| p.to_path_buf()).collect();
    let mut nodes = BTreeMap::new();
    while let Some(path) = pending.pop() {
        if nodes.len() >= MAX_NODES {
            return Err(rejected("reuse_retention_roster_limit"));
        }
        let relative = path
            .strip_prefix(&lane.path)
            .map_err(|_| rejected("reuse_retention_outside_lane"))?;
        if relative.as_os_str().is_empty() || fs::canonicalize(&path)? != path {
            return Err(rejected("reuse_retention_path_invalid"));
        }
        if nodes.contains_key(relative) {
            continue;
        }
        let before = fs::symlink_metadata(&path)?;
        if before.uid() != unsafe { libc::geteuid() }
            || before.mode() & 0o022 != 0
            || (!before.is_file() && !before.is_dir())
        {
            return Err(rejected("reuse_retention_node_invalid"));
        }
        let sha = if before.is_file() {
            Some(crate::sha256(&regular(&path, MAX_FILE_BYTES)?))
        } else {
            for entry in fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
            None
        };
        let after = fs::symlink_metadata(&path)?;
        if (
            before.dev(),
            before.ino(),
            before.mtime(),
            before.mtime_nsec(),
            before.ctime(),
            before.ctime_nsec(),
        ) != (
            after.dev(),
            after.ino(),
            after.mtime(),
            after.mtime_nsec(),
            after.ctime(),
            after.ctime_nsec(),
        ) {
            return Err(rejected("reuse_retention_node_changed"));
        }
        nodes.insert(
            relative.to_path_buf(),
            RetainedNode {
                relative_path: relative.into(),
                kind: if before.is_dir() { "directory" } else { "file" }.into(),
                device: before.dev(),
                inode: before.ino(),
                mode: before.mode() & 0o7777,
                logical_bytes: if before.is_file() { before.len() } else { 0 },
                allocated_bytes: before.blocks() * 512,
                sha256: sha,
            },
        );
    }
    Ok(nodes.into_values().collect())
}
fn check_nodes(lane: &DirectoryIdentity, nodes: &[RetainedNode]) -> Result<(), TaskError> {
    let directories: BTreeSet<_> = nodes
        .iter()
        .filter(|n| n.kind == "directory")
        .map(|n| n.relative_path.as_path())
        .collect();
    let paths: Vec<_> = nodes
        .iter()
        .filter(|node| {
            !node
                .relative_path
                .ancestors()
                .skip(1)
                .any(|parent| directories.contains(parent))
        })
        .map(|n| lane.path.join(&n.relative_path))
        .collect();
    if collect_nodes(
        lane,
        &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
    )? != nodes
    {
        return Err(rejected("reuse_retention_required_node_changed"));
    }
    lane.recheck()
}

#[cfg(test)]
#[path = "verification_reuse_retention_tests.rs"]
mod tests;

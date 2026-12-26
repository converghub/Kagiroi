//! Store for sealed build artifacts (#239 P4/K4). Its current gate-target
//! seed format uses one private directory beside a
//! lanes root's lanes (`<lanes root>/.gate-target-seeds`), holding immutable
//! dependency seeds for one isolated Cargo gate.
//!
//! Layout (every name is fixed or derived from a key, a claim generation and
//! a nonce):
//! * `.lock`: the store lock. The same file the broker's in-flight markers
//!   ([`kagiroi_broker::prebuilt::prejoin`]) are serialized with; a caller
//!   never calls `prejoin` while it holds this lock.
//! * `gate-seed-policy.v1.json`: the store's explicit byte cap
//!   (`retain_bytes_cap`), the per-claim reservation and the free floor.
//! * `in-flight/<key>.json`, `claims/`: the broker's join markers.
//! * `reservations/<key>.<gen>.<nonce>.json`: what one producer claim may
//!   stage. `intents/<key>.<gen>.<nonce>.json`: what the producer is about to
//!   launch (written before its child) and where the child's original
//!   supervisor receipt will be; `intents/pending.<key>.<owner nonce>.json`:
//!   a producer that asked to join and, once it holds one, its claim
//!   (recorded before the claim's reservation exists, and kept until the
//!   claim's reservation and staging are settled: PR #259 external review 2,
//!   P2-A); it never outlives its producer's intent as evidence of anything:
//!   a close takes a pending record as "never launched" only when no intent
//!   of that producer or claim exists (or might exist: an unreadable one
//!   holds). `pins/<key>/<id>.json`: a placement in
//!   progress. `quarantine/<key>.json`: a published key found corrupt or
//!   tampered with (content, seal, mode); it is kept, never reclaimed and
//!   never built again. `oversize/<key>.json`: a key whose selection did not
//!   fit one claim's reservation; it is not built again (a typed miss).
//!   `lanes/<lane tag>/<record>`: an empty note, written (and its directory
//!   synced) before a lane's intent, pending record or pin, that the record
//!   is that lane's. Attribution is positive (PR #259 external review,
//!   P1-1): a readable record is a lane's when its binding names the lane
//!   and the lane's note is there (the two disagreeing holds the lane); a
//!   record that cannot be read is ignored by a lane only when another
//!   lane's note attributes it, and a record a lane noted is never left
//!   unresolved by that lane's close.
//!
//! Format: `kagiroi.gate_target_seed.store_policy.v3`. A store of a retired
//! format (v1, made before lane notes; v2, whose policy and lane records
//! carried the volume's device number) is refused, typed, by both the
//! opt-in and the close; its recovery is to discard the store.
//!
//! Identity (PR #259 external review 2, P1-A): nothing persisted names a
//! device number, which a host restart changes on the same APFS volume
//! (#269). A store is the one a lane opted into when its policy's random
//! `store_id` (written once, when the store is made) is the one the opt-in
//! recorded; a directory (the store root, a lane) is identified by its
//! inode and birth time ([`DirIdentity`]). Only a store root confirmed
//! absent is a discarded store; anything else that does not confirm the
//! recorded store holds the lane, and the one recovery is to discard the
//! store root.
//! * `.staging.<key>.<gen>.<nonce>/`: one producer claim's staging.
//!   `<key>/{seal.json,tree/}`: a published seed (read-only).
//!   `.reclaim.<key>.<nonce>/`: a reclaimed seed not yet deleted.
//!
//! Capacity: every entry of the store belongs to exactly one category of
//! [`Census`]. A claim's staging is counted only inside its reservation, as
//! `max(reservation, staged)`, so actual usage and reservation are never
//! counted twice; publication and failure move the bytes from the claim to
//! the published or reclaim category in the same locked section that removes
//! the reservation. Anything the census cannot attribute stops it (typed).
//!
//! Diagnostic records only: no acceptance, release proof or direct merge.
use crate::TaskError;
use crate::domain::{regular, rejected};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(crate) const STORE_DIR: &str = ".gate-target-seeds";
pub(crate) const POLICY_FILE: &str = "gate-seed-policy.v1.json";
pub(crate) const POLICY_SCHEMA: &str = "kagiroi.gate_target_seed.store_policy.v3";
/// Store formats no longer opened. The records of a v1 store carry no lane
/// notes, so one that cannot be read cannot be attributed (PR #259
/// external review, P1-1). A v2 store's policy, lane bindings and lane
/// note tags carry the device number a host restart changes (PR #259
/// external review 2, P1-A). Nothing is migrated, dual-read or read as
/// unattributed; the recovery is to discard the isolated evaluation store.
const RETIRED_POLICY_SCHEMAS: &[&str] = &[
    "kagiroi.gate_target_seed.store_policy.v1",
    "kagiroi.gate_target_seed.store_policy.v2",
];
pub(crate) const STORE_RECOVERY: &str = "discard_isolated_evaluation_store";
pub(crate) const POLICY_MODE: &str = "isolated_evaluation";
const RESERVATION_SCHEMA: &str = "kagiroi.gate_target_seed.reservation.v1";
pub(crate) const INTENT_SCHEMA: &str = "kagiroi.gate_target_seed.intent.v1";
const PENDING_SCHEMA: &str = "kagiroi.gate_target_seed.pending_intent.v2";
/// The prefix of the one temporary file a pending record is replaced
/// through (`intents/.next.pending.<key>.<owner nonce>.json`), under the
/// store lock: one seen by a reader under the lock was left by a stopped
/// writer before its rename, and is never a record.
const PENDING_NEXT_PREFIX: &str = ".next.";
/// A pin record carries its key and its id (PR #259 external review 4,
/// P2-2): its reader checks both against the path it was found at.
const PIN_SCHEMA: &str = "kagiroi.gate_target_seed.pin.v2";
/// Pin formats no longer read. A v1 pin carried no id, so its body could
/// not be bound to the path it was found at; it is never completed from
/// its path: the close keeps it typed (`pin_schema_retired`) with the
/// lane's pin, and the recovery is to discard the isolated evaluation
/// store ([`STORE_RECOVERY`]). Nothing is migrated or dual-read.
const RETIRED_PIN_SCHEMAS: &[&str] = &["kagiroi.gate_target_seed.pin.v1"];
const QUARANTINE_SCHEMA: &str = "kagiroi.gate_target_seed.quarantine.v1";
const OVERSIZE_SCHEMA: &str = "kagiroi.gate_target_seed.oversize.v1";
pub(crate) const SEAL: &str = "seal.json";
pub(crate) const TREE: &str = "tree";
const LOCK: &str = ".lock";
const IN_FLIGHT: &str = "in-flight";
const CLAIMS: &str = "claims";
const RESERVATIONS: &str = "reservations";
const INTENTS: &str = "intents";
const PINS: &str = "pins";
const QUARANTINE: &str = "quarantine";
const OVERSIZE: &str = "oversize";
const LANES: &str = "lanes";
const STAGING_PREFIX: &str = ".staging.";
const RECLAIM_PREFIX: &str = ".reclaim.";
/// Small control files a claim, pin or intent adds (the broker's own slack).
pub(crate) const CONTROL_SLACK_BYTES: u64 = 1 << 20;
const LOCK_WAIT: Duration = Duration::from_secs(60);
const MAX_ENTRIES: u64 = 400_000;
const MAX_DEPTH: usize = 24;
const MAX_RECORD: u64 = 1 << 20;
const MAX_SEAL_BYTES: u64 = 64 << 20;

pub(crate) fn hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

fn encode(value: &Value) -> Vec<u8> {
    kagiroi_broker::protected_data::encode(value)
}

/// The identity of a directory that a host restart keeps (PR #259 external
/// review 2, P1-A; the same rule as #269): its inode and birth time. The
/// device number is not part of it: it changes across a restart on the
/// same volume, so it is never persisted or compared across processes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DirIdentity {
    pub inode: u64,
    pub birth_ns: u64,
}

/// The [`DirIdentity`] of `meta` (a birth time before the epoch, or one the
/// filesystem does not give, is an error: the caller holds or blocks).
pub(crate) fn dir_identity(meta: &fs::Metadata) -> Result<DirIdentity, TaskError> {
    let birth = meta
        .created()
        .map_err(|e| rejected(format!("gate_seed_identity_birth_unavailable:{e}")))?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| rejected("gate_seed_identity_birth_invalid"))?;
    let birth_ns = u64::try_from(birth.as_nanos())
        .ok()
        .filter(|ns| *ns > 0)
        .ok_or_else(|| rejected("gate_seed_identity_birth_invalid"))?;
    Ok(DirIdentity {
        inode: meta.ino(),
        birth_ns,
    })
}

/// The device number of `meta`, for the in-process checks only (the store
/// directory a process opened, the census's one volume, the cross-device
/// check of a placement).
pub(crate) fn device(meta: &fs::Metadata) -> u64 {
    meta.dev()
}

/// The store's explicit settings, written once when the store is made, with
/// the store's identity: its random `store_id` and its root's inode and
/// birth time (never its device number).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StorePolicy {
    pub schema: String,
    pub mode: String,
    pub store_root: PathBuf,
    pub store_id: String,
    pub store_root_identity: DirIdentity,
    pub retain_bytes_cap: u64,
    pub reserve_bytes: u64,
    pub min_free_bytes: u64,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

impl StorePolicy {
    fn validate(&self) -> Result<(), TaskError> {
        if self.schema != POLICY_SCHEMA
            || self.mode != POLICY_MODE
            || !hex64(&self.store_id)
            || self.acceptance_eligible
            || self.release_proof
            || self.reserve_bytes == 0
            || self
                .reserve_bytes
                .checked_add(CONTROL_SLACK_BYTES)
                .is_none_or(|n| n > self.retain_bytes_cap)
        {
            return Err(rejected("gate_seed_store_policy_invalid"));
        }
        Ok(())
    }
}

/// The lane a producer, intent or pin belongs to (the Task storage context
/// the lane's parent capability carries), identified by its path and its
/// directory's [`DirIdentity`] (never its device number: PR #259 external
/// review 2, P1-A).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LaneBinding {
    pub task_id: String,
    pub lane_path: PathBuf,
    pub lane_identity: DirIdentity,
    pub lease_generation: u64,
    pub lease_sha256: String,
}

impl LaneBinding {
    pub(crate) fn same_lane(&self, task_id: &str, lane: &Path, identity: DirIdentity) -> bool {
        self.task_id == task_id && self.lane_path == lane && self.lane_identity == identity
    }
    /// The name of the lane's attribution directory (`lanes/<tag>`).
    fn tag(&self) -> String {
        lane_tag(&self.task_id, &self.lane_path, self.lane_identity)
    }
}

/// The attribution tag of a lane: the digest of what [`LaneBinding::same_lane`]
/// compares, so the Task runtime's close finds it from the same values.
fn lane_tag(task_id: &str, lane: &Path, identity: DirIdentity) -> String {
    crate::sha256(&encode(&json!({"task_id": task_id, "lane_path": lane,
        "lane_identity": identity})))
}

/// A producer's claim of a key (the broker's fencing token).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClaimId {
    pub key: String,
    pub generation: u64,
    pub nonce: String,
}

impl ClaimId {
    pub(crate) fn from_claim(claim: &kagiroi_broker::prebuilt::prejoin::Claim) -> Self {
        Self {
            key: claim.key.clone(),
            generation: claim.generation,
            nonce: claim.nonce.clone(),
        }
    }
    pub(crate) fn claim(&self) -> kagiroi_broker::prebuilt::prejoin::Claim {
        kagiroi_broker::prebuilt::prejoin::Claim {
            key: self.key.clone(),
            generation: self.generation,
            nonce: self.nonce.clone(),
        }
    }
    fn stem(&self) -> String {
        format!("{}.{}.{}", self.key, self.generation, self.nonce)
    }
    fn valid(&self) -> bool {
        hex64(&self.key) && self.generation > 0 && hex64(&self.nonce)
    }
}

/// The owner of a claim as the broker's marker records it.
pub(crate) fn owner_value(owner: &kagiroi_broker::prebuilt::prejoin::Owner) -> Value {
    json!({"pid": owner.pid, "start_token": owner.start_token, "boot_session": owner.boot_session,
           "lease_epoch": owner.lease_epoch, "owner_nonce": owner.owner_nonce,
           "checkout_root": owner.checkout_root})
}

/// Whether the process an owner record names may still be running. Only an
/// owner proven ended counts as ended (PR #259 external review 2, P1-B):
/// [`kagiroi_broker::hostproc::identity_status`] is `IDENTITY_STALE` (the
/// process is gone, terminal, or its pid now names another process). A
/// matched identity, and one that cannot be observed
/// (`IDENTITY_INDETERMINATE`: a live process whose identity could not be
/// read), keep the owner running; so does a record without a pid and start
/// token. Every gate seed decision that a producer, waiter or placement
/// ended goes through here.
pub(crate) fn owner_alive(owner: &Value) -> bool {
    let (Some(pid), Some(token)) = (owner["pid"].as_i64(), owner["start_token"].as_str()) else {
        return true;
    };
    let Ok(pid) = i32::try_from(pid) else {
        return true;
    };
    owner_status(pid, token) != kagiroi_broker::hostproc::IDENTITY_STALE
}

/// `identity_status` of an owner (a test can make every owner unobservable,
/// which the broker reports as indeterminate).
fn owner_status(pid: i32, token: &str) -> i32 {
    if !owners_observable() {
        return kagiroi_broker::hostproc::IDENTITY_INDETERMINATE;
    }
    kagiroi_broker::hostproc::identity_status(pid, token)
}

#[cfg(test)]
thread_local! {
    static OWNERS_UNOBSERVABLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Test fault injection: on this thread, no owner process can be observed
/// (as for a live process whose identity cannot be read).
#[cfg(test)]
pub(crate) fn owners_unobservable(on: bool) {
    OWNERS_UNOBSERVABLE.with(|flag| flag.set(on));
}

fn owners_observable() -> bool {
    #[cfg(test)]
    if OWNERS_UNOBSERVABLE.with(|flag| flag.get()) {
        return false;
    }
    true
}

/// What a producer writes before it launches its child.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Intent {
    pub schema: String,
    pub claim: ClaimId,
    pub owner: Value,
    pub lane: LaneBinding,
    pub reserve_bytes: u64,
    /// The original supervisor receipt the child's supervisor writes (inside
    /// the gate lane's root).
    pub receipt: PathBuf,
    /// The supervised argv the receipt must confirm.
    pub expected_argv: Value,
    /// The broker's host admission nonce of a managed child.
    pub host_admission_nonce: Option<String>,
}

/// A producer that asked to join a key, and (once it holds one) its claim
/// (PR #259 external review 2, P2-A): the claim stays named here until the
/// claim's reservation and staging are settled, whatever the broker's
/// marker says by then (terminal, or a later generation's).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Pending {
    pub schema: String,
    pub key: String,
    pub owner: Value,
    pub lane: LaneBinding,
    pub claim: Option<ClaimId>,
}

/// The artifact format inside a published key. The v3 policy admits gate
/// target seeds; a future family needs its own seal and policy contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArtifactFamily {
    GateTargetSeed,
}

impl ArtifactFamily {
    fn from_seal(seal: &Value) -> Option<Self> {
        match (seal["schema"].as_str()?, seal["contract"].as_str()?) {
            (crate::gate_seed::SEAL_SCHEMA, crate::gate_seed::CONTRACT) => {
                Some(Self::GateTargetSeed)
            }
            _ => None,
        }
    }

    fn verify(self, tree: &Path, seal: &Value) -> Result<(), TaskError> {
        match self {
            Self::GateTargetSeed => crate::gate_seed_tree::verify(tree, seal),
        }
    }
}

/// A published seed, opened and checked against its seal.
#[derive(Debug)]
pub(crate) struct Published {
    pub dir: PathBuf,
    pub seal: Value,
    pub seal_sha256: String,
}

impl Published {
    pub(crate) fn family(&self) -> Option<ArtifactFamily> {
        ArtifactFamily::from_seal(&self.seal)
    }
}

/// A published key checked against its seal ([`SealedStore::check_published`]).
#[derive(Debug)]
pub(crate) enum KeyCheck {
    Absent,
    Intact,
    /// Detected corruption: the quarantine reason and its detail.
    Corrupt(String, Value),
    /// The key could not be checked (kept, never deleted).
    Unconfirmed(String),
}

/// What is under a key's name.
#[derive(Debug)]
pub(crate) enum Opened {
    /// Nothing is published under the key.
    Absent,
    Published(Published),
    /// Something is there that is not a published seed of this user: a
    /// writable or foreign entry, an unreadable seal or one naming another
    /// key. Detected corruption (the caller quarantines it).
    Corrupt(String),
}

/// The store, opened: its directory identity and policy.
#[derive(Clone, Debug)]
pub(crate) struct SealedStore {
    pub root: PathBuf,
    /// The root's `(device, inode)` as this process opened it: checked under
    /// every lock of this process ([`SealedStore::lock`]), never persisted.
    pub identity: (u64, u64),
    pub policy: StorePolicy,
    pub policy_sha256: String,
}

/// The typed refusal of a policy of a retired store format.
fn retired_format(bytes: &[u8]) -> Option<TaskError> {
    let value: Value = serde_json::from_slice(bytes).ok()?;
    let schema = value["schema"].as_str()?;
    RETIRED_POLICY_SCHEMAS.contains(&schema).then(|| {
        rejected(format!(
            "gate_seed_store_format_retired:{schema}:recovery={STORE_RECOVERY}"
        ))
    })
}

/// The `store_id` of the store at `root`, read only, no lock (PR #259
/// external review 2, P1-A): only a missing policy is
/// [`Observed::Absent`]; a policy that cannot be read, or whose bytes carry
/// no store id (a retired format, a damaged file), is
/// [`Observed::Unconfirmed`]. Neither confirms a store.
pub(crate) fn store_id_at(root: &Path) -> Observed<String> {
    match observe_bytes(&root.join(POLICY_FILE), MAX_RECORD) {
        Observed::Present(bytes) => serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|policy| policy["store_id"].as_str().map(String::from))
            .filter(|id| hex64(id))
            .map_or_else(
                || Observed::Unconfirmed("store_id_unreadable".into()),
                Observed::Present,
            ),
        Observed::Absent => Observed::Absent,
        Observed::Unconfirmed(detail) => Observed::Unconfirmed(detail),
    }
}

/// The private store directory `path`: its in-process `(device, inode)`
/// and its persisted [`DirIdentity`].
fn private_dir(path: &Path) -> Result<((u64, u64), DirIdentity), TaskError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| rejected(format!("gate_seed_store_unreadable:{e}")))?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o7777 != 0o700 {
        return Err(rejected("gate_seed_store_not_private"));
    }
    Ok(((device(&meta), meta.ino()), dir_identity(&meta)?))
}

// PR #259 external review 8: every file system change of the store goes
// through `durable_fs` (synced against the state, not against what
// one call did).
#[cfg(test)]
pub(crate) use crate::durable_fs::fail_dir_syncs;
use crate::durable_fs::{self as durable, sync_dir};
pub(crate) use crate::durable_fs::{durable_basis, sync_dir_io};

/// What one look at a path of the store found (#239 P4, PR #259 external
/// review, "absent" and "could not be confirmed" are different values):
/// `NotFound` alone is [`Observed::Absent`]; every other error (`EACCES`,
/// `EIO`, `ENOTDIR`, ...) and an entry of the wrong type (a regular file
/// where a directory belongs, a link, a record that is not one regular file
/// of one link) is [`Observed::Unconfirmed`]. A caller keeps what depends on
/// an unconfirmed observation, or blocks (typed); it never takes it as
/// absent. Every existence check, listing and record read of the gate seed
/// goes through [`observe`], [`observe_file`], [`observe_dir`] and
/// [`observe_bytes`].
#[derive(Debug)]
pub(crate) enum Observed<T> {
    Absent,
    Present(T),
    Unconfirmed(String),
}

impl<T> Observed<T> {
    fn of_io(error: &std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::NotFound {
            Self::Absent
        } else {
            Self::Unconfirmed(error.to_string())
        }
    }

    /// `Ok(None)`: absent; `Ok(Some(_))`: present; unconfirmed is the typed
    /// error `<what>_unconfirmed:<detail>`.
    pub(crate) fn confirmed(self, what: &str) -> Result<Option<T>, TaskError> {
        match self {
            Self::Absent => Ok(None),
            Self::Present(value) => Ok(Some(value)),
            Self::Unconfirmed(detail) => Err(rejected(format!("{what}_unconfirmed:{detail}"))),
        }
    }
}

#[cfg(test)]
type ObserveFault = Box<dyn FnMut(&Path) -> Option<i32>>;

#[cfg(test)]
thread_local! {
    static OBSERVE_FAULT: std::cell::RefCell<Option<ObserveFault>> =
        const { std::cell::RefCell::new(None) };
}

/// Test fault injection: on this thread, every observation of a path for
/// which `fail` returns an errno fails with it (`None` clears it).
#[cfg(test)]
pub(crate) fn fail_observations(fail: Option<ObserveFault>) {
    OBSERVE_FAULT.with(|fault| *fault.borrow_mut() = fail);
}

fn injected(path: &Path) -> Option<std::io::Error> {
    #[cfg(test)]
    if let Some(code) =
        OBSERVE_FAULT.with(|fault| fault.borrow_mut().as_mut().and_then(|fail| fail(path)))
    {
        return Some(std::io::Error::from_raw_os_error(code));
    }
    let _ = path;
    None
}

/// `lstat(2)` of `path` (a link is not followed).
pub(crate) fn observe(path: &Path) -> Observed<fs::Metadata> {
    if let Some(error) = injected(path) {
        return Observed::of_io(&error);
    }
    match fs::symlink_metadata(path) {
        Ok(meta) => Observed::Present(meta),
        Err(error) => Observed::of_io(&error),
    }
}

/// `path` as a regular file: anything else there is unconfirmed.
pub(crate) fn observe_file(path: &Path) -> Observed<fs::Metadata> {
    match observe(path) {
        Observed::Present(meta) if meta.is_file() => Observed::Present(meta),
        Observed::Present(_) => Observed::Unconfirmed("not_a_regular_file".into()),
        Observed::Absent => Observed::Absent,
        Observed::Unconfirmed(detail) => Observed::Unconfirmed(detail),
    }
}

/// The names (sorted) in the directory `path`: a directory itself (not a
/// link), every entry listed, every name UTF-8.
pub(crate) fn observe_dir(path: &Path) -> Observed<Vec<String>> {
    match observe(path) {
        Observed::Present(meta) if meta.is_dir() => {}
        Observed::Present(_) => return Observed::Unconfirmed("not_a_directory".into()),
        Observed::Absent => return Observed::Absent,
        Observed::Unconfirmed(detail) => return Observed::Unconfirmed(detail),
    }
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => return Observed::of_io(&error),
    };
    let mut names = Vec::new();
    for entry in entries {
        match entry.map(|entry| entry.file_name().into_string()) {
            Ok(Ok(name)) => names.push(name),
            Ok(Err(_)) => return Observed::Unconfirmed("name_not_utf8".into()),
            Err(error) => return Observed::Unconfirmed(error.to_string()),
        }
    }
    names.sort();
    Observed::Present(names)
}

/// The bytes of the record `path`: one regular file of one link, at most
/// `max` bytes, opened without following a link and without blocking.
pub(crate) fn observe_bytes(path: &Path, max: u64) -> Observed<Vec<u8>> {
    if let Some(error) = injected(path) {
        return Observed::of_io(&error);
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) => return Observed::of_io(&error),
    };
    match file.metadata() {
        Ok(meta) if meta.is_file() && meta.nlink() == 1 && meta.len() <= max => {}
        Ok(_) => return Observed::Unconfirmed("record_identity_invalid".into()),
        Err(error) => return Observed::Unconfirmed(error.to_string()),
    }
    let mut bytes = Vec::new();
    match file.take(max + 1).read_to_end(&mut bytes) {
        Ok(_) if bytes.len() as u64 <= max => Observed::Present(bytes),
        Ok(_) => Observed::Unconfirmed("record_size_exceeded".into()),
        Err(error) => Observed::Unconfirmed(error.to_string()),
    }
}

fn read_json(path: &Path) -> Result<Value, TaskError> {
    serde_json::from_slice(&regular(path, MAX_RECORD)?)
        .map_err(|_| rejected("gate_seed_store_record_unreadable"))
}

/// Takes the lock of the store at `root` and checks the store is still the
/// directory `identity` names (in-process `(device, inode)`).
fn lock_at(root: &Path, identity: (u64, u64)) -> Result<Locked, TaskError> {
    let file = durable::open_lock_file(&root.join(LOCK))
        .map_err(|e| rejected(format!("gate_seed_store_lock_unopenable:{e}")))?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.uid() != euid() || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err(rejected("gate_seed_store_lock_invalid"));
    }
    let started = Instant::now();
    loop {
        // SAFETY: flock on a descriptor owned by `file`.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            break;
        }
        let error = std::io::Error::last_os_error();
        if !matches!(error.raw_os_error(), Some(c) if c == libc::EWOULDBLOCK || c == libc::EAGAIN) {
            return Err(rejected(format!("gate_seed_store_lock_failed:{error}")));
        }
        if started.elapsed() > LOCK_WAIT {
            return Err(rejected("gate_seed_store_lock_timeout"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if private_dir(root)?.0 != identity {
        return Err(rejected("gate_seed_store_identity_changed"));
    }
    Ok(Locked { _file: file })
}

/// Holds the store lock (dropping it releases the lock).
pub(crate) struct Locked {
    _file: File,
}

/// Why [`SealedStore::ensure`] did not give a store: the volume cannot hold
/// one (full, read-only or over quota: the store cannot be used, a typed
/// miss), or anything else (a setting, an existing store that is not
/// private, canonical or of this policy, a lock or identity anomaly: a
/// typed block).
#[derive(Debug)]
pub(crate) enum EnsureError {
    Unusable(String),
    Anomaly(TaskError),
}

impl EnsureError {
    fn of_io(what: &str, error: &std::io::Error) -> Self {
        let reason = format!("{what}:{error}");
        match error.raw_os_error() {
            Some(code) if [libc::ENOSPC, libc::EROFS, libc::EDQUOT].contains(&code) => {
                Self::Unusable(reason)
            }
            _ => Self::Anomaly(rejected(reason)),
        }
    }
}

impl From<TaskError> for EnsureError {
    fn from(error: TaskError) -> Self {
        Self::Anomaly(error)
    }
}

impl SealedStore {
    /// Makes (or opens) the store of `lanes_root` with these settings: the
    /// Task runtime's side. An existing store must have exactly this policy.
    /// The policy file is written and compared under the store lock, so
    /// Tasks that start together see one policy (never a partial file).
    pub(crate) fn ensure(
        lanes_root: &Path,
        retain_bytes_cap: u64,
        reserve_bytes: u64,
        min_free_bytes: u64,
    ) -> Result<Self, EnsureError> {
        let root = lanes_root.join(STORE_DIR);
        // PR #259 external review 8: the root's entry in the lanes root is
        // synced by every call, made now or before (`durable::existing_dir`).
        durable::make_dir_io(&root)
            .map_err(|error| EnsureError::of_io("gate_seed_store_uncreatable", &error))?;
        if fs::canonicalize(&root).ok().as_ref() != Some(&root) {
            return Err(rejected("gate_seed_store_not_canonical").into());
        }
        let (identity, root_identity) = private_dir(&root)?;
        let root_dir = durable::existing_dir(&root)?;
        // The policy this opt-in asks for, with the store id of the policy
        // already there (or of a new store).
        let settings = |store_id: String| StorePolicy {
            schema: POLICY_SCHEMA.into(),
            mode: POLICY_MODE.into(),
            store_root: root.clone(),
            store_id,
            store_root_identity: root_identity,
            retain_bytes_cap,
            reserve_bytes,
            min_free_bytes,
            acceptance_eligible: false,
            release_proof: false,
        };
        let path = root.join(POLICY_FILE);
        let _locked = lock_at(&root, identity)?;
        match fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A new store starts empty: an entry already there (other
                // than the lock) belongs to a store of another format or a
                // partial one, which is never adopted.
                let entries: Vec<String> = observe_dir(&root)
                    .confirmed("gate_seed_store_listing")?
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|name| name != LOCK)
                    .collect();
                if !entries.is_empty() {
                    return Err(rejected(format!(
                        "gate_seed_store_uninitialized_entries:{}",
                        entries.join(",")
                    ))
                    .into());
                }
                // The store's identity (PR #259 external review 2, P1-A):
                // a random id, durable with the policy before any lane
                // records it.
                let store_id = kagiroi_broker::hostproc::random_hex(32)
                    .filter(|id| hex64(id))
                    .ok_or_else(|| rejected("gate_seed_store_id_unavailable"))?;
                let policy = settings(store_id);
                policy.validate()?;
                let bytes = encode(&json!(policy));
                if let Err(error) = durable::write_new_io(&root_dir, POLICY_FILE, &bytes) {
                    // A partial or unsynced policy is removed again (under
                    // the lock): nobody has read it.
                    let _ = durable::remove_file(&path);
                    return Err(EnsureError::of_io(
                        "gate_seed_store_policy_unwritten",
                        &error,
                    ));
                }
            }
            Err(error) => {
                return Err(rejected(format!("gate_seed_store_policy_unreadable:{error}")).into());
            }
        }
        // An existing store must have exactly this policy (its own store id
        // and this root's identity included).
        let existing = regular(&path, MAX_RECORD)?;
        if let Some(retired) = retired_format(&existing) {
            return Err(retired.into());
        }
        let policy = serde_json::from_slice::<StorePolicy>(&existing)
            .ok()
            .map(|found| settings(found.store_id))
            .filter(|policy| policy.validate().is_ok() && encode(&json!(policy)) == existing)
            .ok_or_else(|| rejected("gate_seed_store_policy_differs"))?;
        Ok(Self {
            root,
            identity,
            policy,
            policy_sha256: crate::sha256(&existing),
        })
    }

    /// Opens the store a lane's opt-in names: the policy must be the one the
    /// opt-in bound (`policy_sha256`, which binds the store id) and the
    /// directory the one it records (its inode and birth time).
    pub(crate) fn open(root: &Path, policy_sha256: &str) -> Result<Self, TaskError> {
        if !root.is_absolute() || fs::canonicalize(root).ok().as_deref() != Some(root) {
            return Err(rejected("gate_seed_store_not_canonical"));
        }
        let (identity, root_identity) = private_dir(root)?;
        let bytes = regular(&root.join(POLICY_FILE), MAX_RECORD)?;
        if crate::sha256(&bytes) != policy_sha256 {
            return Err(rejected("gate_seed_store_policy_changed"));
        }
        if let Some(retired) = retired_format(&bytes) {
            return Err(retired);
        }
        let policy: StorePolicy = serde_json::from_slice(&bytes)
            .map_err(|_| rejected("gate_seed_store_policy_invalid"))?;
        policy.validate()?;
        if encode(&json!(policy)) != bytes
            || policy.store_root != root
            || policy.store_root_identity != root_identity
        {
            return Err(rejected("gate_seed_store_policy_invalid"));
        }
        Ok(Self {
            root: root.into(),
            identity,
            policy,
            policy_sha256: policy_sha256.into(),
        })
    }

    /// Takes the store lock (the file the broker's markers use) and checks
    /// the store is still the directory it opened.
    pub(crate) fn lock(&self) -> Result<Locked, TaskError> {
        lock_at(&self.root, self.identity)
    }

    pub(crate) fn key_dir(&self, key: &str) -> PathBuf {
        self.root.join(key)
    }
    pub(crate) fn staging(&self, claim: &ClaimId) -> PathBuf {
        self.root.join(format!("{STAGING_PREFIX}{}", claim.stem()))
    }
    fn reservation_path(&self, claim: &ClaimId) -> PathBuf {
        self.root
            .join(RESERVATIONS)
            .join(format!("{}.json", claim.stem()))
    }
    fn intent_path(&self, claim: &ClaimId) -> PathBuf {
        self.root
            .join(INTENTS)
            .join(format!("{}.json", claim.stem()))
    }
    fn pending_path(&self, key: &str, owner_nonce: &str) -> PathBuf {
        self.root
            .join(INTENTS)
            .join(format!("pending.{key}.{owner_nonce}.json"))
    }
    fn quarantine_path(&self, key: &str) -> PathBuf {
        self.root.join(QUARANTINE).join(format!("{key}.json"))
    }
    fn pin_path(&self, key: &str, id: &str) -> PathBuf {
        self.root.join(PINS).join(key).join(format!("{id}.json"))
    }
    /// The note that the record `record` (its path in the store) is the
    /// lane `tag`'s.
    fn note_path(&self, tag: &str, record: &str) -> PathBuf {
        self.root
            .join(LANES)
            .join(tag)
            .join(record.replace('/', "."))
    }

    /// Notes, before a record of `lane` is written (call under the lock),
    /// that the record is the lane's: an empty file, its directory synced.
    /// A record that later cannot be read is then attributed by its name
    /// alone ([`SealedStore::intents_of`], [`SealedStore::pins_of`]).
    fn note(&self, lane: &LaneBinding, record: &str) -> Result<(), TaskError> {
        let tag = lane.tag();
        durable::ensure_dir(&self.root.join(LANES))?;
        let notes = durable::ensure_dir(&self.root.join(LANES).join(&tag))?;
        durable::touch(&notes, &record.replace('/', "."))
    }

    /// Whose a record is, by the lanes' notes (PR #259 external review,
    /// P1-1): this lane's (`tag`) when one of its notes matches; another
    /// lane's only when that lane's note is found; otherwise unattributed. A
    /// note directory that cannot be listed (this lane's, or another lane's
    /// when no lane's note was found) leaves it unconfirmed.
    fn attribute(&self, tag: &str, matches: impl Fn(&str) -> bool) -> Attribution {
        let notes = |lane: &str| observe_dir(&self.root.join(LANES).join(lane));
        match notes(tag) {
            Observed::Present(names) if names.iter().any(|name| matches(name)) => {
                return Attribution::This;
            }
            Observed::Present(_) | Observed::Absent => {}
            Observed::Unconfirmed(detail) => {
                return Attribution::Unconfirmed(format!("{LANES}/{tag}:{detail}"));
            }
        }
        let lanes = match observe_dir(&self.root.join(LANES)) {
            Observed::Present(lanes) => lanes,
            Observed::Absent => return Attribution::Unattributed,
            Observed::Unconfirmed(detail) => {
                return Attribution::Unconfirmed(format!("{LANES}:{detail}"));
            }
        };
        let mut unconfirmed = None;
        for other in lanes.iter().filter(|other| *other != tag) {
            match notes(other) {
                Observed::Present(names) if names.iter().any(|name| matches(name)) => {
                    return Attribution::Other;
                }
                Observed::Present(_) | Observed::Absent => {}
                Observed::Unconfirmed(detail) => {
                    unconfirmed = Some(format!("{LANES}/{other}:{detail}"));
                }
            }
        }
        unconfirmed.map_or(Attribution::Unattributed, Attribution::Unconfirmed)
    }

    /// Keeps a record that cannot be read (`record`, its path in the
    /// store), unless another lane's note attributes it: then it is listed
    /// only (`other_lanes`).
    fn unreadable(&self, tag: &str, record: &str, detail: &str, unresolved: &mut Unresolved) {
        let note = record.replace('/', ".");
        let (reason, attribution) = match self.attribute(tag, |name| name == note) {
            Attribution::Other => {
                unresolved.other_lanes.push(record.into());
                return;
            }
            Attribution::This => ("record_unreadable", None),
            Attribution::Unattributed => ("record_unattributed", None),
            Attribution::Unconfirmed(detail) => ("record_attribution_unconfirmed", Some(detail)),
        };
        unresolved.keep(
            record,
            json!({"record": record, "reason": reason, "detail": detail,
                   "attribution": attribution}),
        );
    }

    /// A readable record's lane binding against this lane's note of it
    /// (PR #259 external review, P1-1). `Ok(true)`: this lane's;
    /// `Ok(false)`: another lane's (its binding names that lane and this
    /// lane has no note of it); `Err(reason)`: the two disagree (a binding
    /// of this lane without its note, this lane's note beside a binding of
    /// another lane) or the note cannot be looked up: kept.
    fn binding_check(
        &self,
        tag: &str,
        record: &str,
        binding: &LaneBinding,
        lane: (&str, &Path, DirIdentity),
    ) -> Result<bool, &'static str> {
        let ours = binding.same_lane(lane.0, lane.1, lane.2);
        match (ours, observe_file(&self.note_path(tag, record))) {
            (true, Observed::Present(_)) => Ok(true),
            (false, Observed::Absent) => Ok(false),
            (true, Observed::Absent) => Err("lane_note_missing"),
            (false, Observed::Present(_)) => Err("lane_binding_contradicts_note"),
            (_, Observed::Unconfirmed(_)) => Err("lane_note_unconfirmed"),
        }
    }

    /// The lane's notes after its close (call under the lock, once every
    /// removal is synced): a note whose record is gone is removed (best
    /// effort: a note left names a record that no longer exists and holds
    /// nothing); a note whose record is still there, or cannot be looked
    /// up, is kept unless something the close keeps already covers it
    /// (PR #259 external review, P1-1: a record this lane noted is never
    /// left unresolved, whatever its bytes say). Notes that cannot be
    /// listed are kept as such. Returns the notes that could not be
    /// removed.
    pub(crate) fn sweep_notes(
        &self,
        _locked: &Locked,
        task_id: &str,
        lane: &Path,
        identity: DirIdentity,
        unresolved: &mut Unresolved,
    ) -> Vec<String> {
        let tag = lane_tag(task_id, lane, identity);
        let dir = self.root.join(LANES).join(&tag);
        let mut left = Vec::new();
        let notes = match observe_dir(&dir) {
            Observed::Present(notes) => notes,
            Observed::Absent => return left,
            Observed::Unconfirmed(detail) => {
                unresolved.keep(
                    &format!("{LANES}/{tag}/"),
                    json!({"record": format!("{LANES}/{tag}"), "reason": "lane_notes_unconfirmed",
                           "detail": detail}),
                );
                return left;
            }
        };
        for note in notes {
            let Some(record) = note_record(&note) else {
                let name = format!("{LANES}/{tag}/{note}");
                unresolved.keep(
                    &name,
                    json!({"record": name, "reason": "lane_note_unrecognized"}),
                );
                continue;
            };
            match observe(&self.root.join(&record)) {
                Observed::Absent => {
                    if let Err(error) = durable::remove_file(&dir.join(&note)) {
                        left.push(format!("{LANES}/{tag}/{note}:{error}"));
                    }
                }
                _ if unresolved.covers(&record) => {}
                Observed::Present(_) => unresolved.keep(
                    &record,
                    json!({"record": record, "reason": "lane_note_record_unresolved"}),
                ),
                Observed::Unconfirmed(detail) => unresolved.keep(
                    &record,
                    json!({"record": record, "reason": "lane_note_record_unconfirmed",
                           "detail": detail}),
                ),
            }
        }
        let _ = durable::remove_empty_dir(&dir);
        left
    }

    /// Whether a key is quarantined (call under the lock). Only a missing
    /// record is "no" (PR #259 external review, P2-1); one that cannot be
    /// looked up is the typed error `gate_seed_quarantine_unconfirmed` (the
    /// caller blocks, or keeps the key).
    pub(crate) fn quarantined(&self, _locked: &Locked, key: &str) -> Result<bool, TaskError> {
        Ok(observe_file(&self.quarantine_path(key))
            .confirmed("gate_seed_quarantine")?
            .is_some())
    }

    /// Records a producer that asks to join (before `prejoin::join_with`).
    pub(crate) fn write_pending(
        &self,
        _locked: &Locked,
        key: &str,
        owner: &Value,
        lane: &LaneBinding,
    ) -> Result<(), TaskError> {
        let nonce = owner["owner_nonce"]
            .as_str()
            .filter(|n| hex64(n))
            .ok_or_else(|| rejected("gate_seed_owner_invalid"))?;
        let intents = durable::ensure_dir(&self.root.join(INTENTS))?;
        self.note(lane, &format!("{INTENTS}/pending.{key}.{nonce}.json"))?;
        let pending = Pending {
            schema: PENDING_SCHEMA.into(),
            key: key.into(),
            owner: owner.clone(),
            lane: lane.clone(),
            claim: None,
        };
        durable::write_new(
            &intents,
            &format!("pending.{key}.{nonce}.json"),
            &encode(&json!(pending)),
        )
        .map(|_| ())
    }

    /// Records, durably, the claim a pending producer holds (call under the
    /// lock; PR #259 external review 2, P2-A), before anything of the
    /// claim (its reservation, staging) exists, and before a close ends it:
    /// a settlement that fails after the marker's end is then retried from
    /// this record. The record is replaced through one temporary file and a
    /// rename, its directory synced. The same claim again only syncs it
    /// again; another claim, or a record that is not this producer's, is an
    /// error (nothing is written).
    pub(crate) fn record_pending_claim(
        &self,
        _locked: &Locked,
        key: &str,
        owner: &Value,
        claim: &ClaimId,
    ) -> Result<(), TaskError> {
        let nonce = owner["owner_nonce"]
            .as_str()
            .filter(|n| hex64(n))
            .ok_or_else(|| rejected("gate_seed_owner_invalid"))?;
        if !claim.valid() || claim.key != key {
            return Err(rejected("gate_seed_claim_invalid"));
        }
        let path = self.pending_path(key, nonce);
        let bytes = observe_bytes(&path, MAX_RECORD)
            .confirmed("gate_seed_pending")?
            .ok_or_else(|| rejected("gate_seed_pending_missing"))?;
        let mut pending = serde_json::from_slice::<Pending>(&bytes)
            .ok()
            .filter(|p| p.schema == PENDING_SCHEMA && p.key == key && p.owner == *owner)
            .ok_or_else(|| rejected("gate_seed_pending_unreadable"))?;
        let intents = durable::ensure_dir(&self.root.join(INTENTS))?;
        match &pending.claim {
            Some(recorded) if recorded == claim => return sync_dir(intents.path()),
            Some(_) => return Err(rejected("gate_seed_pending_claim_differs")),
            None => {}
        }
        pending.claim = Some(claim.clone());
        durable::replace(
            &intents,
            &format!("pending.{key}.{nonce}.json"),
            &encode(&json!(pending)),
        )
    }

    /// Removes a pending record (its producer now holds an intent, or did
    /// not claim) and syncs its directory. A record that is already gone is
    /// fine; any other failure is returned (the record stays, and a close
    /// then treats it as unresolved, never as "never launched").
    pub(crate) fn remove_pending(
        &self,
        _locked: &Locked,
        key: &str,
        owner: &Value,
    ) -> Result<(), TaskError> {
        let nonce = owner["owner_nonce"]
            .as_str()
            .filter(|n| hex64(n))
            .ok_or_else(|| rejected("gate_seed_owner_invalid"))?;
        let path = self.pending_path(key, nonce);
        // A temporary file a stopped replacement left goes first.
        durable::remove_file(&pending_next(&path))?;
        durable::remove_file(&path)
    }

    /// Whether an intent of `key` exists for `owner` (or for `claim`), under
    /// the lock: the recovery's check before a pending record is taken as a
    /// producer that never launched (#239 P4, review R259-1). An intent
    /// record of the key that cannot be read, or a name in the intents
    /// directory that cannot be attributed, is [`IntentPresence::Ambiguous`].
    pub(crate) fn intent_for(
        &self,
        _locked: &Locked,
        key: &str,
        owner: &Value,
        claim: Option<&ClaimId>,
    ) -> IntentPresence {
        let names = match observe_dir(&self.root.join(INTENTS)) {
            Observed::Present(names) => names,
            Observed::Absent => return IntentPresence::Absent,
            Observed::Unconfirmed(detail) => {
                return IntentPresence::Ambiguous(format!("intents_unlisted:{detail}"));
            }
        };
        let exact = claim.map(|claim| format!("{}.json", claim.stem()));
        for name in names {
            if name.starts_with("pending.") || pending_debris(&name) {
                continue;
            }
            if exact.as_deref() == Some(name.as_str()) {
                return IntentPresence::Present(format!("{INTENTS}/{name}"));
            }
            let Some(prefix) = name.split('.').next().filter(|p| hex64(p)) else {
                return IntentPresence::Ambiguous(format!("{INTENTS}/{name}:unattributed"));
            };
            if prefix != key {
                continue;
            }
            let bytes = match observe_bytes(&self.root.join(INTENTS).join(&name), MAX_RECORD) {
                Observed::Present(bytes) => bytes,
                // Removed since it was listed.
                Observed::Absent => continue,
                Observed::Unconfirmed(_) => {
                    return IntentPresence::Ambiguous(format!("{INTENTS}/{name}:unreadable"));
                }
            };
            match serde_json::from_slice::<Intent>(&bytes) {
                Ok(intent)
                    if intent.owner == *owner || claim.is_some_and(|c| *c == intent.claim) =>
                {
                    return IntentPresence::Present(format!("{INTENTS}/{name}"));
                }
                // An intent of the key that contradicts its own name (PR #259
                // external review 3, P2) may be the producer's: never another
                // producer's on what it names.
                Ok(intent) if intent_consistent(&name, &intent).is_err() => {
                    return IntentPresence::Ambiguous(format!("{INTENTS}/{name}:inconsistent"));
                }
                Ok(_) => {}
                Err(_) => {
                    return IntentPresence::Ambiguous(format!("{INTENTS}/{name}:unreadable"));
                }
            }
        }
        IntentPresence::Absent
    }

    /// Admits a producer claim when it fits the cap, the free floor and the
    /// census attributes every entry: writes its reservation and its empty
    /// staging directory, and returns the census it decided on.
    /// `Ok(Err(census))`: it does not fit (a typed miss).
    pub(crate) fn admit(
        &self,
        locked: &Locked,
        claim: &ClaimId,
    ) -> Result<Result<Census, Census>, TaskError> {
        if !claim.valid() {
            return Err(rejected("gate_seed_claim_invalid"));
        }
        let census = self.census(locked)?;
        if !census.fits(self.policy.reserve_bytes, &self.policy) {
            return Ok(Err(census));
        }
        let reservations = durable::ensure_dir(&self.root.join(RESERVATIONS))?;
        durable::write_new(
            &reservations,
            &format!("{}.json", claim.stem()),
            &encode(&json!({"schema": RESERVATION_SCHEMA, "claim": claim,
                "reserve_bytes": self.policy.reserve_bytes,
                "acceptance_eligible": false, "release_proof": false})),
        )?;
        durable::ensure_dir(&self.staging(claim))?;
        durable::ensure_dir(&self.staging(claim).join(TREE))?;
        Ok(Ok(census))
    }

    /// Records what an admitted producer is about to launch, before it
    /// launches it, and drops its pending record.
    pub(crate) fn write_intent(&self, locked: &Locked, intent: &Intent) -> Result<(), TaskError> {
        if intent.schema != INTENT_SCHEMA || !intent.claim.valid() {
            return Err(rejected("gate_seed_intent_invalid"));
        }
        if observe_file(&self.reservation_path(&intent.claim))
            .confirmed("gate_seed_intent_reservation")?
            .is_none()
        {
            return Err(rejected("gate_seed_intent_invalid"));
        }
        let intents = durable::ensure_dir(&self.root.join(INTENTS))?;
        self.note(
            &intent.lane,
            &format!("{INTENTS}/{}.json", intent.claim.stem()),
        )?;
        durable::write_new(
            &intents,
            &format!("{}.json", intent.claim.stem()),
            &encode(&json!(intent)),
        )?;
        // The intent is durable first; a pending record that cannot be
        // removed refuses the launch (the claim then ends as not started).
        self.remove_pending(locked, &intent.claim.key, &intent.owner)
    }

    /// Publishes a sealed, read-only staging as `<key>` (never replacing an
    /// existing key) and removes the claim's reservation in the same locked
    /// section. The claim's intent stays until the broker's marker records
    /// the publication ([`SealedStore::remove_intent`]): until then the claim
    /// is held, and [`crate::gate_seed::close_lane_claims`] can still close
    /// it from the child's original receipt. The staging must still be
    /// within its reservation (`Ok(Err(bytes))`: it is not, nothing moved).
    pub(crate) fn publish(
        &self,
        locked: &Locked,
        claim: &ClaimId,
    ) -> Result<Result<u64, u64>, TaskError> {
        let reservation = read_json(&self.reservation_path(claim))
            .map_err(|_| rejected("gate_seed_reservation_missing"))?;
        if reservation["claim"] != json!(claim) {
            return Err(rejected("gate_seed_reservation_changed"));
        }
        let staging = self.staging(claim);
        let mut usage = Usage::default();
        usage.walk(&staging, self.identity.0, 0)?;
        let reserved = reservation["reserve_bytes"].as_u64().unwrap_or(0);
        if usage.allocated > reserved {
            return Ok(Err(usage.allocated));
        }
        durable::publish_rename(&staging, &self.key_dir(&claim.key))?;
        // A stop here (published, reservation left) is settled by the close
        // of the claim ([`SealedStore::settle_published`]).
        self.release_reservation(locked, claim)?;
        Ok(Ok(usage.allocated))
    }

    /// Records that `key`'s selection did not fit one claim's reservation
    /// (call under the lock): later requests are a typed miss without a
    /// build.
    pub(crate) fn record_oversize(
        &self,
        _locked: &Locked,
        key: &str,
        detail: &Value,
    ) -> Result<(), TaskError> {
        let records = durable::ensure_dir(&self.root.join(OVERSIZE))?;
        let path = records.join(&format!("{key}.json"));
        // A record already there (an earlier write whose sync failed) is
        // synced again (PR #259 external review 8).
        if observe_file(&path)
            .confirmed("gate_seed_oversize")?
            .is_some()
        {
            return sync_dir(records.path());
        }
        durable::write_new(
            &records,
            &format!("{key}.json"),
            &encode(
                &json!({"schema": OVERSIZE_SCHEMA, "key": key, "detail": detail,
                "reserve_bytes": self.policy.reserve_bytes,
                "at_epoch_ms": kagiroi_broker::hostproc::epoch_ms(),
                "acceptance_eligible": false, "release_proof": false}),
            ),
        )
        .map(|_| ())
    }

    /// Whether `key` is recorded as not fitting a reservation (call under
    /// the lock); a record that cannot be looked up is the typed error
    /// `gate_seed_oversize_unconfirmed` (never "build it").
    pub(crate) fn oversize(&self, _locked: &Locked, key: &str) -> Result<bool, TaskError> {
        Ok(
            observe_file(&self.root.join(OVERSIZE).join(format!("{key}.json")))
                .confirmed("gate_seed_oversize")?
                .is_some(),
        )
    }

    /// Ends a claim whose producer's end was confirmed without a
    /// publication, once the broker's marker no longer holds it as building,
    /// in one locked section: its staging becomes a reclaim directory (the
    /// root synced), then its reservation is released and its directory
    /// synced, and only then is its intent removed (#239 P4).
    /// A stop or a failed sync before the intent goes leaves the intent, so
    /// a later close finishes the settlement; repeating it is safe.
    pub(crate) fn abandon(&self, locked: &Locked, claim: &ClaimId) -> Result<(), TaskError> {
        let staging = self.staging(claim);
        // A staging that cannot be looked up is not "none": the claim's
        // records stay (its reservation is not released past it).
        // The root is synced whether or not the rename happens in this call
        // (an earlier one may have renamed it and failed its sync): by the
        // rename's own sync, or here.
        if observe(&staging).confirmed("gate_seed_staging")?.is_some() {
            let nonce = kagiroi_broker::hostproc::random_hex(16)
                .ok_or_else(|| rejected("gate_seed_nonce_unavailable"))?;
            durable::rename(
                &staging,
                &self
                    .root
                    .join(format!("{RECLAIM_PREFIX}{}.{nonce}", claim.key)),
            )?;
        } else {
            sync_dir(&self.root)?;
        }
        self.release_reservation(locked, claim)?;
        self.remove_intent(locked, claim)
    }

    /// Opens the published `key` (call under the lock): a read-only
    /// directory of this user holding exactly its seal and tree
    /// ([`key_layout`]) with a seal that names it. A layout that cannot be
    /// confirmed is an error (kept, never quarantined or deleted). The content is
    /// checked against the seal by the caller ([`crate::gate_seed_tree::verify`]).
    pub(crate) fn published(&self, _locked: &Locked, key: &str) -> Result<Opened, TaskError> {
        let dir = self.key_dir(key);
        let meta = match fs::symlink_metadata(&dir) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Opened::Absent);
            }
            Err(error) => return Err(error.into()),
        };
        if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o222 != 0 {
            return Ok(Opened::Corrupt("published_not_read_only".into()));
        }
        // PR #259 external review 2 (P2-C): the key root holds exactly its
        // seal and its tree, so what is checked against the seal is all a
        // reclaim would delete.
        match key_layout(&dir) {
            KeyLayout::Sealed => {}
            KeyLayout::Unexpected(reason) => return Ok(Opened::Corrupt(reason)),
            KeyLayout::Unconfirmed(detail) => {
                return Err(rejected(format!("gate_seed_key_unconfirmed:{detail}")));
            }
        }
        let bytes = match observe_bytes(&dir.join(SEAL), MAX_SEAL_BYTES) {
            Observed::Present(bytes) => bytes,
            Observed::Absent => return Err(rejected("gate_seed_seal_unconfirmed:disappeared")),
            Observed::Unconfirmed(reason) => {
                return Err(rejected(format!("gate_seed_seal_unconfirmed:{reason}")));
            }
        };
        let Ok(seal) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(Opened::Corrupt("seal_unreadable".into()));
        };
        if seal["key"] != key {
            return Ok(Opened::Corrupt("seal_key_mismatch".into()));
        }
        Ok(Opened::Published(Published {
            dir,
            seal,
            seal_sha256: crate::sha256(&bytes),
        }))
    }

    /// Checks the published `key` against its seal (call under the lock):
    /// the seal's schema, contract and key, then every file and directory of
    /// its tree, content included ([`crate::gate_seed_tree::verify`]). The
    /// check a reclaim and a close make before they delete a key or release
    /// its last pin (PR #259 external review, P1-2).
    pub(crate) fn check_published(&self, locked: &Locked, key: &str) -> KeyCheck {
        let published = match self.published(locked, key) {
            Ok(Opened::Published(published)) => published,
            Ok(Opened::Absent) => return KeyCheck::Absent,
            Ok(Opened::Corrupt(reason)) => {
                return KeyCheck::Corrupt(format!("seed_published_corrupt:{reason}"), Value::Null);
            }
            Err(error) => return KeyCheck::Unconfirmed(error.to_string()),
        };
        let Some(family) = published.family() else {
            return KeyCheck::Corrupt(
                "seed_seal_unreadable".into(),
                json!({"schema": published.seal["schema"], "contract": published.seal["contract"],
                       "seal_sha256": published.seal_sha256}),
            );
        };
        match family.verify(&published.dir.join(TREE), &published.seal) {
            Ok(()) => KeyCheck::Intact,
            Err(TaskError::Corrupt(mismatch)) => KeyCheck::Corrupt(
                "seed_seal_mismatch".into(),
                json!({"mismatch": mismatch, "seal_sha256": published.seal_sha256}),
            ),
            Err(error) => KeyCheck::Unconfirmed(error.to_string()),
        }
    }

    /// Quarantines a key a reclaim found corrupt; one whose quarantine
    /// cannot be written is kept all the same (listed).
    fn keep_corrupt(
        &self,
        locked: &Locked,
        key: &str,
        reason: &str,
        detail: Value,
        quarantined: &mut Vec<Value>,
        kept: &mut Vec<Value>,
    ) {
        match self.quarantine(
            locked,
            key,
            &json!({"reason": reason, "detail": detail, "found_by": "reclaim"}),
        ) {
            Ok(()) => quarantined.push(json!({"key": key, "reason": reason})),
            Err(error) => kept.push(
                json!({"key": key, "reason": "seed_corrupt_quarantine_unrecorded",
                "seed": reason, "error": error.to_string()}),
            ),
        }
    }

    /// Pins `key` for one placement (call under the lock).
    pub(crate) fn pin(
        &self,
        _locked: &Locked,
        key: &str,
        id: &str,
        record: &Value,
    ) -> Result<PathBuf, TaskError> {
        if !hex64(id) || !hex64(key) {
            return Err(rejected("gate_seed_pin_invalid"));
        }
        let lane: LaneBinding = serde_json::from_value(record["lane"].clone())
            .map_err(|_| rejected("gate_seed_pin_invalid"))?;
        durable::ensure_dir(&self.root.join(PINS))?;
        let pins = durable::ensure_dir(&self.root.join(PINS).join(key))?;
        self.note(&lane, &format!("{PINS}/{key}/{id}.json"))?;
        durable::write_new(
            &pins,
            &format!("{id}.json"),
            &encode(&json!({
                "schema": PIN_SCHEMA, "key": key, "id": id, "pin": record,
                "acceptance_eligible": false, "release_proof": false,
            })),
        )
    }

    /// Releases one pin (call under the lock). The unlink is synced in
    /// `pins/<key>` before the pin counts as released (PR #259 external
    /// review, P2-4), and an empty key directory's removal in `pins`. A
    /// removal or sync that fails is returned; the close syncs the pin
    /// directories of its lane again ([`SealedStore::sync_settled`]) before
    /// the lane's pin may go.
    pub(crate) fn unpin(&self, _locked: &Locked, key: &str, id: &str) -> Result<(), TaskError> {
        durable::remove_file(&self.pin_path(key, id))?;
        // An empty key directory goes (one that still holds pins stays);
        // `pins` is synced either way.
        durable::remove_empty_dir(&self.root.join(PINS).join(key))?;
        Ok(())
    }

    /// Records that the published `key` did not match its seal: the key is
    /// kept as it is, never reclaimed and never built again. `Ok` only once
    /// the record is durable: a record already there has its directory
    /// synced again (a write whose sync failed left it); one that cannot be
    /// looked up is an error.
    pub(crate) fn quarantine(
        &self,
        _locked: &Locked,
        key: &str,
        detail: &Value,
    ) -> Result<(), TaskError> {
        // PR #259 external review 8: `quarantine/` itself is synced in the
        // store root by every call, made now or by an earlier one whose
        // sync failed.
        let records = durable::ensure_dir(&self.root.join(QUARANTINE))?;
        let path = self.quarantine_path(key);
        if observe_file(&path)
            .confirmed("gate_seed_quarantine")?
            .is_some()
        {
            return sync_dir(records.path());
        }
        durable::write_new(
            &records,
            &format!("{key}.json"),
            &encode(
                &json!({"schema": QUARANTINE_SCHEMA, "key": key, "detail": detail,
                "at_epoch_ms": kagiroi_broker::hostproc::epoch_ms(),
                "acceptance_eligible": false, "release_proof": false}),
            ),
        )
        .map(|_| ())
    }

    /// Every entry of the store, attributed (call under the lock).
    pub(crate) fn census(&self, _locked: &Locked) -> Result<Census, TaskError> {
        census_of(&self.root, self.identity.0)
    }

    /// Reclaims published keys, oldest publication first, until `need`
    /// more bytes fit the cap: only published keys with no pin, intent,
    /// reservation or quarantine record that are verified intact against
    /// their seal under the lock ([`SealedStore::check_published`], PR #259
    /// external review, P1-2). A key found corrupt is quarantined instead,
    /// and kept even when its quarantine cannot be written; a key that
    /// cannot be checked is kept. Nothing is reclaimed while the census has
    /// entries it cannot attribute (admission stops on them anyway). Each
    /// key is renamed to a reclaim directory under the lock and deleted
    /// after it; a reclaim directory left by a stopped process is deleted
    /// too. Returns the record.
    pub(crate) fn reclaim(&self, need: u64) -> Result<Value, TaskError> {
        let mut renamed = Vec::new();
        let mut quarantined = Vec::new();
        let mut kept = Vec::new();
        let mut skipped = Value::Null;
        let mut targets = Vec::new();
        {
            let locked = self.lock()?;
            let census = self.census(&locked)?;
            let mut excess = census
                .committed()
                .saturating_add(need)
                .saturating_add(CONTROL_SLACK_BYTES)
                .saturating_sub(self.policy.retain_bytes_cap);
            let mut candidates = Vec::new();
            if !census.unknown.is_empty() {
                skipped = json!({"reason": "census_unknown_entries", "unknown": census.unknown});
                excess = 0;
            }
            for (key, bytes) in &census.published_keys {
                if excess == 0 || self.referenced(&locked, key)? {
                    continue;
                }
                let at = match self.published(&locked, key) {
                    Ok(Opened::Published(published)) => {
                        published.seal["published_epoch_ms"].as_u64().unwrap_or(0)
                    }
                    Ok(Opened::Corrupt(reason)) => {
                        self.keep_corrupt(
                            &locked,
                            key,
                            &format!("seed_published_corrupt:{reason}"),
                            Value::Null,
                            &mut quarantined,
                            &mut kept,
                        );
                        continue;
                    }
                    Ok(Opened::Absent) => continue,
                    // Unreadable now: not reclaimed.
                    Err(error) => {
                        kept.push(json!({"key": key, "reason": "seed_unconfirmed",
                            "error": error.to_string()}));
                        continue;
                    }
                };
                candidates.push((at, key.clone(), *bytes));
            }
            candidates.sort();
            for (_, key, bytes) in candidates {
                if excess == 0 {
                    break;
                }
                match self.check_published(&locked, &key) {
                    KeyCheck::Intact => {}
                    KeyCheck::Absent => continue,
                    KeyCheck::Corrupt(reason, detail) => {
                        self.keep_corrupt(
                            &locked,
                            &key,
                            &reason,
                            detail,
                            &mut quarantined,
                            &mut kept,
                        );
                        continue;
                    }
                    KeyCheck::Unconfirmed(error) => {
                        kept.push(
                            json!({"key": key, "reason": "seed_unconfirmed", "error": error}),
                        );
                        continue;
                    }
                }
                let nonce = kagiroi_broker::hostproc::random_hex(16)
                    .ok_or_else(|| rejected("gate_seed_nonce_unavailable"))?;
                let to = self.root.join(format!("{RECLAIM_PREFIX}{key}.{nonce}"));
                durable::rename(&self.key_dir(&key), &to)?;
                renamed.push(json!({"key": key, "allocated_bytes": bytes}));
                excess = excess.saturating_sub(bytes);
            }
            // PR #259 external review 7 (P2-2): what is deleted is fixed
            // here, under the lock, and is exactly what the sync below
            // covers: this reclaim's renames and the entries earlier ones
            // left. An entry another reclaim renames after this lock is
            // released (its own sync may fail) is never deleted by this one.
            for name in observe_dir(&self.root)
                .confirmed("gate_seed_reclaim_listing")?
                .unwrap_or_default()
            {
                if name.starts_with(RECLAIM_PREFIX) {
                    targets.push(name);
                }
            }
            sync_dir(&self.root)?;
        }
        let mut deleted = Vec::new();
        for name in targets {
            let path = self.root.join(&name);
            match durable::remove_tree(&path) {
                Ok(()) => deleted.push(json!({"name": name})),
                Err(error) => deleted.push(json!({"name": name, "error": error.to_string()})),
            }
        }
        Ok(
            json!({"renamed": renamed, "deleted": deleted, "quarantined": quarantined,
                   "kept": kept, "skipped": skipped}),
        )
    }

    /// Whether anything still refers to `key`: a pin, an intent or a
    /// reservation of one of its claims, a pending record of a producer
    /// that may still be running, or a quarantine record. A pending record
    /// whose owner has ended (a waiter that died while it waited) does not
    /// keep a published key; an unreadable one does. Only what is confirmed
    /// absent refers to nothing (PR #259 external review, P2-2): a record,
    /// directory or listing that cannot be confirmed (`ENOTDIR` of a pins
    /// or key directory that is a regular file, `EACCES`, ...) keeps the
    /// key.
    fn referenced(&self, _locked: &Locked, key: &str) -> Result<bool, TaskError> {
        if !matches!(observe_file(&self.quarantine_path(key)), Observed::Absent) {
            return Ok(true);
        }
        match observe_dir(&self.root.join(PINS).join(key)) {
            Observed::Absent => {}
            Observed::Present(pins) if pins.is_empty() => {}
            Observed::Present(_) | Observed::Unconfirmed(_) => return Ok(true),
        }
        for dir in [INTENTS, RESERVATIONS] {
            let names = match observe_dir(&self.root.join(dir)) {
                Observed::Absent => continue,
                Observed::Unconfirmed(_) => return Ok(true),
                Observed::Present(names) => names,
            };
            for name in names {
                if name.starts_with(&format!("{key}.")) {
                    return Ok(true);
                }
                if name.starts_with(&format!("pending.{key}.")) {
                    let alive = match observe_bytes(&self.root.join(dir).join(&name), MAX_RECORD) {
                        Observed::Absent => false,
                        Observed::Present(bytes) => serde_json::from_slice::<Value>(&bytes)
                            .map(|record| owner_alive(&record["owner"]))
                            .unwrap_or(true),
                        Observed::Unconfirmed(_) => true,
                    };
                    if alive {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    /// Every intent and pending record of a lane (call under the lock),
    /// and what its close keeps of the others (PR #259 external review,
    /// P1-1): a readable record is this lane's when its binding names the
    /// lane and this lane's note of it is there; a record whose binding and
    /// note disagree is kept; a record that cannot be read is kept unless
    /// another lane's note attributes it ([`SealedStore::unreadable`]). A
    /// record of this lane that contradicts itself (its name, key, owner
    /// nonce and claim: [`pending_consistent`], [`intent_consistent`]) is
    /// kept typed (PR #259 external review 3, P2). Only a
    /// missing intents directory means "no records"; one that cannot be
    /// listed is kept (`intents:<detail>`), so the close keeps the lane's
    /// pin and every claim file (#239 P4).
    pub(crate) fn intents_of(
        &self,
        _locked: &Locked,
        task_id: &str,
        lane: &Path,
        identity: DirIdentity,
    ) -> Result<LaneRecords, TaskError> {
        let mut records = LaneRecords::default();
        let tag = lane_tag(task_id, lane, identity);
        let names = match observe_dir(&self.root.join(INTENTS)) {
            Observed::Present(names) => names,
            Observed::Absent => return Ok(records),
            Observed::Unconfirmed(detail) => {
                records.unresolved.keep(
                    &format!("{INTENTS}/"),
                    json!({"record": format!("{INTENTS}:{detail}"), "reason": "record_unreadable"}),
                );
                return Ok(records);
            }
        };
        for name in names {
            // The temporary file of a pending record's replacement that a
            // stopped writer left: the record itself is the one at its name.
            if pending_debris(&name) {
                continue;
            }
            let record = format!("{INTENTS}/{name}");
            let bytes = match observe_bytes(&self.root.join(&record), MAX_RECORD) {
                Observed::Present(bytes) => bytes,
                // Removed since it was listed.
                Observed::Absent => continue,
                Observed::Unconfirmed(detail) => {
                    self.unreadable(&tag, &record, &detail, &mut records.unresolved);
                    continue;
                }
            };
            let parsed = serde_json::from_slice::<Value>(&bytes)
                .ok()
                .and_then(|value| {
                    if value["schema"] == PENDING_SCHEMA {
                        let pending = serde_json::from_value::<Pending>(value).ok()?;
                        Some((pending.lane.clone(), LaneRecord::Pending(pending)))
                    } else {
                        let intent = serde_json::from_value::<Intent>(value)
                            .ok()
                            .filter(|intent| intent.schema == INTENT_SCHEMA)?;
                        Some((intent.lane.clone(), LaneRecord::Intent(intent)))
                    }
                });
            let Some((binding, item)) = parsed else {
                self.unreadable(&tag, &record, "record_invalid", &mut records.unresolved);
                continue;
            };
            match self.binding_check(&tag, &record, &binding, (task_id, lane, identity)) {
                // PR #259 external review 3 (P2): the lane's record is
                // checked as it was written (its name, key, owner nonce and
                // claim agree); one that contradicts itself is kept typed,
                // never closed on what it names.
                Ok(true) => match record_consistent(&name, &item) {
                    Err(reason) => records
                        .unresolved
                        .keep(&record, json!({"record": record, "reason": reason})),
                    Ok(()) => match item {
                        LaneRecord::Pending(pending) => records.pending.push(pending),
                        LaneRecord::Intent(intent) => records.intents.push(intent),
                    },
                },
                Ok(false) => {}
                Err(reason) => records
                    .unresolved
                    .keep(&record, json!({"record": record, "reason": reason})),
            }
        }
        Ok(records)
    }

    /// Every pin of a lane (call under the lock): `(key, id, record)`, and
    /// what its close keeps of the others, decided as in
    /// [`SealedStore::intents_of`]; a key directory that cannot be listed is
    /// attributed by the notes under its name. Only a missing pins
    /// directory means "no pins"; one that cannot be listed is kept
    /// (`pins:<detail>`), so the close keeps the lane's pin.
    pub(crate) fn pins_of(
        &self,
        _locked: &Locked,
        task_id: &str,
        lane: &Path,
        identity: DirIdentity,
    ) -> Result<LanePins, TaskError> {
        let mut found = LanePins::default();
        let tag = lane_tag(task_id, lane, identity);
        let keys = match observe_dir(&self.root.join(PINS)) {
            Observed::Present(keys) => keys,
            Observed::Absent => return Ok(found),
            Observed::Unconfirmed(detail) => {
                found.unresolved.keep(
                    &format!("{PINS}/"),
                    json!({"record": format!("{PINS}:{detail}"), "reason": "record_unreadable"}),
                );
                return Ok(found);
            }
        };
        for key in keys {
            let dir = format!("{PINS}/{key}");
            let files = match observe_dir(&self.root.join(&dir)) {
                Observed::Present(files) => files,
                Observed::Absent => continue,
                Observed::Unconfirmed(detail) => {
                    let prefix = format!("{PINS}.{key}.");
                    let reason = match self.attribute(&tag, |name| name.starts_with(&prefix)) {
                        Attribution::Other => {
                            found.unresolved.other_lanes.push(dir);
                            continue;
                        }
                        Attribution::This => "record_unreadable",
                        Attribution::Unattributed => "record_unattributed",
                        Attribution::Unconfirmed(_) => "record_attribution_unconfirmed",
                    };
                    found.unresolved.keep(
                        &format!("{dir}/"),
                        json!({"record": dir, "reason": reason, "detail": detail}),
                    );
                    continue;
                }
            };
            for file in files {
                let record = format!("{dir}/{file}");
                let bytes = match observe_bytes(&self.root.join(&record), MAX_RECORD) {
                    Observed::Present(bytes) => bytes,
                    Observed::Absent => continue,
                    Observed::Unconfirmed(detail) => {
                        self.unreadable(&tag, &record, &detail, &mut found.unresolved);
                        continue;
                    }
                };
                let parsed = serde_json::from_slice::<Value>(&bytes)
                    .ok()
                    .and_then(|value| {
                        let binding =
                            serde_json::from_value::<LaneBinding>(value["pin"]["lane"].clone())
                                .ok()?;
                        Some((binding, value))
                    });
                let Some((binding, value)) = parsed else {
                    self.unreadable(&tag, &record, "record_invalid", &mut found.unresolved);
                    continue;
                };
                // PR #259 external review 4 (P2-2): the lane's pin is
                // checked as it was written (its schema, its key and id
                // against its directory and file name); one that does not
                // agree is kept typed, never released on what its body says.
                let pin = format!("{key}/{file}");
                let kept = |reason: &str| json!({"record": record, "pin": pin, "reason": reason});
                match self.binding_check(&tag, &record, &binding, (task_id, lane, identity)) {
                    Ok(true) => match pin_consistent(&key, &file, &value) {
                        Ok(id) => found.pins.push((key.clone(), id, value)),
                        Err(reason) => found.unresolved.keep(&record, kept(reason)),
                    },
                    Ok(false) => {}
                    Err(reason) => found.unresolved.keep(&record, kept(reason)),
                }
            }
        }
        Ok(found)
    }

    /// The broker's in-flight marker of `key`, read only (call under the
    /// lock). Only a missing marker is [`Observed::Absent`] (PR #259
    /// external review, P2-3); one that cannot be looked up or read, and a
    /// readable one that breaks the broker's marker contract
    /// ([`marker_view`], PR #259 external review 2, P2-B), is
    /// [`Observed::Unconfirmed`]: the close keeps the producer's pending
    /// record and claim.
    pub(crate) fn observe_marker(&self, _locked: &Locked, key: &str) -> Observed<Marker> {
        let path = self.root.join(IN_FLIGHT).join(format!("{key}.json"));
        match observe_bytes(&path, MAX_RECORD) {
            Observed::Present(bytes) => match marker_view(key, &bytes) {
                Ok(marker) => Observed::Present(marker),
                Err(reason) => Observed::Unconfirmed(reason.into()),
            },
            Observed::Absent => Observed::Absent,
            Observed::Unconfirmed(detail) => Observed::Unconfirmed(detail),
        }
    }

    /// [`SealedStore::observe_marker`] as `(generation, nonce, state, owner)`;
    /// unconfirmed is the typed error `gate_seed_marker_unconfirmed`
    /// (fixtures read the marker through it).
    #[cfg(test)]
    pub(crate) fn marker(
        &self,
        locked: &Locked,
        key: &str,
    ) -> Result<Option<(u64, String, String, Value)>, TaskError> {
        Ok(self
            .observe_marker(locked, key)
            .confirmed("gate_seed_marker")?
            .map(|marker| (marker.generation, marker.nonce, marker.state, marker.owner)))
    }

    /// Makes the broker's markers durable before one is a settlement's basis
    /// (call under the lock; [`durable_basis`] of `in-flight`).
    pub(crate) fn durable_markers(&self, _locked: &Locked) -> Result<(), TaskError> {
        durable_basis(&self.root.join(IN_FLIGHT))
    }

    /// Makes the store root's entries (a published key's rename, a staging's
    /// move to reclaim) durable before one is a settlement's basis (call
    /// under the lock; [`durable_basis`] of the root).
    pub(crate) fn durable_root(&self, _locked: &Locked) -> Result<(), TaskError> {
        durable_basis(&self.root)
    }

    /// Removes a claim's intent and syncs its directory (already gone is
    /// fine).
    pub(crate) fn remove_intent(&self, _locked: &Locked, claim: &ClaimId) -> Result<(), TaskError> {
        durable::remove_file(&self.intent_path(claim))
    }

    /// Releases a claim's reservation, idempotently, and syncs its
    /// directory: a publication stopped after its rename and root sync left
    /// the reservation (#239 P4, review R259-3).
    pub(crate) fn release_reservation(
        &self,
        _locked: &Locked,
        claim: &ClaimId,
    ) -> Result<(), TaskError> {
        durable::remove_file(&self.reservation_path(claim))
    }

    /// Settles a claim whose seed is published (the broker's marker records
    /// the publication): its reservation is released and synced first, and
    /// only then is its intent removed, so a stop in between leaves the
    /// intent that lets a later close finish the settlement. Repeating it is
    /// safe.
    pub(crate) fn settle_published(
        &self,
        locked: &Locked,
        claim: &ClaimId,
    ) -> Result<(), TaskError> {
        self.release_reservation(locked, claim)?;
        self.remove_intent(locked, claim)
    }

    /// Syncs the intents and reservations directories again, and the pin
    /// directories of the lane's pins (its notes name them, also once a pin
    /// is gone: `pins/<key>`, or `pins` when the key directory was removed;
    /// PR #259 external review, P2-4). A missing directory has nothing to
    /// sync. A close that found a lane's records gone takes that as settled
    /// only once their removal is durable, so an earlier unlink whose sync
    /// failed is synced before the lane's pin may go (#239 P4).
    pub(crate) fn sync_settled(
        &self,
        _locked: &Locked,
        task_id: &str,
        lane: &Path,
        identity: DirIdentity,
    ) -> Result<(), TaskError> {
        let sync = |dir: &Path| match sync_dir_io(dir) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(rejected(format!(
                "gate_seed_store_unsynced:{}:{error}",
                dir.strip_prefix(&self.root).unwrap_or(dir).display()
            ))),
        };
        for dir in [RESERVATIONS, INTENTS] {
            sync(&self.root.join(dir))?;
        }
        let notes = observe_dir(
            &self
                .root
                .join(LANES)
                .join(lane_tag(task_id, lane, identity)),
        )
        .confirmed("gate_seed_store_unsynced:lane_notes")?
        .unwrap_or_default();
        let keys: std::collections::BTreeSet<String> = notes
            .iter()
            .filter_map(|note| note_record(note))
            .filter_map(|record| {
                let (key, _) = record.strip_prefix(&format!("{PINS}/"))?.split_once('/')?;
                Some(key.to_string())
            })
            .collect();
        for key in keys {
            let dir = self.root.join(PINS).join(&key);
            match observe(&dir) {
                Observed::Present(_) => sync(&dir)?,
                Observed::Absent => sync(&self.root.join(PINS))?,
                Observed::Unconfirmed(detail) => {
                    return Err(rejected(format!(
                        "gate_seed_store_unsynced:{PINS}/{key}:{detail}"
                    )));
                }
            }
        }
        Ok(())
    }
}

/// The store path of a claim's intent record.
pub(crate) fn intent_record(claim: &ClaimId) -> String {
    format!("{INTENTS}/{}.json", claim.stem())
}

/// The store path of a producer's pending record.
pub(crate) fn pending_record(key: &str, owner: &Value) -> String {
    format!(
        "{INTENTS}/pending.{key}.{}.json",
        owner["owner_nonce"].as_str().unwrap_or_default()
    )
}

/// The store path of a pin record.
pub(crate) fn pin_record(key: &str, id: &str) -> String {
    format!("{PINS}/{key}/{id}.json")
}

/// The layout of a published key's root ([`key_layout`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum KeyLayout {
    /// Exactly `seal.json` (a regular file) and `tree` (a directory).
    Sealed,
    /// An extra, missing or wrong-typed entry: detected corruption.
    Unexpected(String),
    /// The root or an entry could not be listed or looked up: kept.
    Unconfirmed(String),
}

/// The one check of a published key root's entries (PR #259 external
/// review 2, P2-C), shared by the placement, the close and the reclaim
/// ([`SealedStore::published`]) and by the census: the root holds exactly
/// `seal.json`, a regular file, and `tree`, a directory, so the seal and
/// tree checks cover everything under the key. An extra entry, a missing
/// one or one of the wrong type is [`KeyLayout::Unexpected`] (corruption: a
/// block and a quarantine, never a deletion); a listing or lookup that fails
/// (anything but the types above) is [`KeyLayout::Unconfirmed`].
pub(crate) fn key_layout(dir: &Path) -> KeyLayout {
    let names = match observe_dir(dir) {
        Observed::Present(names) => names,
        Observed::Absent => return KeyLayout::Unconfirmed("key_root_absent".into()),
        Observed::Unconfirmed(detail) => return KeyLayout::Unconfirmed(detail),
    };
    if names != [SEAL, TREE] {
        return KeyLayout::Unexpected(format!("key_root_entries_unexpected:{}", names.join(",")));
    }
    for (name, dir_expected) in [(SEAL, false), (TREE, true)] {
        match observe(&dir.join(name)) {
            Observed::Present(meta)
                if name == SEAL
                    && meta.is_file()
                    && (meta.nlink() != 1 || meta.len() > MAX_SEAL_BYTES) =>
            {
                return KeyLayout::Unexpected("seal_unreadable".into());
            }
            Observed::Present(meta)
                if meta.is_dir() == dir_expected && (dir_expected || meta.is_file()) => {}
            Observed::Present(_) => {
                return KeyLayout::Unexpected(format!("key_root_entry_type_unexpected:{name}"));
            }
            Observed::Absent => return KeyLayout::Unconfirmed(format!("{name}:absent")),
            Observed::Unconfirmed(detail) => {
                return KeyLayout::Unconfirmed(format!("{name}:{detail}"));
            }
        }
    }
    KeyLayout::Sealed
}

/// The broker's in-flight marker of a key, as the close reads it
/// ([`SealedStore::observe_marker`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Marker {
    pub generation: u64,
    pub nonce: String,
    /// One of [`MARKER_STATES`].
    pub state: String,
    /// The owner record, of the shape [`owner_value`] writes.
    pub owner: Value,
}

/// The marker states the broker writes (`prejoin`'s `building`, published,
/// unshareable, failed). Any other value breaks the marker contract.
pub(crate) const MARKER_STATES: [&str; 4] = [
    "building",
    kagiroi_broker::prebuilt::prejoin::PUBLISHED,
    kagiroi_broker::prebuilt::prejoin::UNSHAREABLE,
    kagiroi_broker::prebuilt::prejoin::FAILED,
];

/// The marker of `key` in `bytes` when it keeps the broker's marker
/// contract (`prejoin`'s marker reader): its schema, contract and key; a
/// positive generation; a 64-hex nonce; a known state; an owner with
/// exactly the broker's fields and their types (a positive pid, a 64-hex
/// start token and owner nonce, a boot session and checkout root). A
/// readable marker that breaks it is never read as "no claim" (PR #259
/// external review 2, P2-B): `Err` names what broke, and the caller keeps
/// what depends on it.
pub(crate) fn marker_view(key: &str, bytes: &[u8]) -> Result<Marker, &'static str> {
    use kagiroi_broker::prebuilt::prejoin;
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "marker_unreadable")?;
    if value["schema"] != prejoin::MARKER_SCHEMA
        || value["contract"] != prejoin::CONTRACT
        || value["key"] != key
    {
        return Err("marker_binding_mismatch");
    }
    let generation = value["generation"]
        .as_u64()
        .filter(|generation| *generation > 0)
        .ok_or("marker_generation_invalid")?;
    let nonce = value["nonce"]
        .as_str()
        .filter(|nonce| hex64(nonce))
        .ok_or("marker_nonce_invalid")?
        .to_string();
    let state = value["state"]
        .as_str()
        .filter(|state| MARKER_STATES.contains(state))
        .ok_or("marker_state_invalid")?
        .to_string();
    let owner = &value["owner"];
    let fields = owner.as_object().map_or(0, serde_json::Map::len);
    let text = |name: &str| owner[name].as_str().filter(|text| !text.is_empty());
    let shaped = fields == 6
        && owner["pid"].as_i64().is_some_and(|pid| pid > 0)
        && text("start_token").is_some_and(hex64)
        && text("boot_session").is_some()
        && owner["lease_epoch"].as_u64().is_some()
        && text("owner_nonce").is_some_and(hex64)
        && text("checkout_root").is_some();
    if !shaped {
        return Err("marker_owner_invalid");
    }
    Ok(Marker {
        generation,
        nonce,
        state,
        owner: owner.clone(),
    })
}

/// The record a lane note names (`<dir>.<name>` for `<dir>/<name>`).
fn note_record(note: &str) -> Option<String> {
    if let Some(rest) = note.strip_prefix(&format!("{INTENTS}.")) {
        return (!rest.is_empty()).then(|| format!("{INTENTS}/{rest}"));
    }
    let (key, file) = note.strip_prefix(&format!("{PINS}."))?.split_once('.')?;
    (hex64(key) && !file.is_empty()).then(|| format!("{PINS}/{key}/{file}"))
}

/// Whose a record is, by the lanes' notes ([`SealedStore::attribute`]).
enum Attribution {
    This,
    Other,
    Unattributed,
    Unconfirmed(String),
}

/// A readable record of the intents directory.
enum LaneRecord {
    Pending(Pending),
    Intent(Intent),
}

/// What a lane's close keeps (PR #259 external review, P1-1), by record.
#[derive(Default)]
pub(crate) struct Unresolved {
    /// `{"record" | "claim" | "pending" | "pin", "reason", ...}`.
    pub kept: Vec<Value>,
    /// The records (`dir/name`) and record directories (`dir/`) those
    /// cover: a lane note of a covered record is not kept twice.
    covered: Vec<String>,
    /// Records that cannot be read and that another lane's note attributes
    /// (listed for diagnosis only).
    pub other_lanes: Vec<String>,
}

impl Unresolved {
    pub(crate) fn keep(&mut self, record: &str, kept: Value) {
        self.covered.push(record.into());
        self.kept.push(kept);
    }

    pub(crate) fn covers(&self, record: &str) -> bool {
        self.covered.iter().any(|covered| {
            covered == record || (covered.ends_with('/') && record.starts_with(covered.as_str()))
        })
    }

    pub(crate) fn merge(&mut self, other: Unresolved) {
        self.kept.extend(other.kept);
        self.covered.extend(other.covered);
        self.other_lanes.extend(other.other_lanes);
    }
}

/// Whether an intent exists for a pending record's producer
/// ([`SealedStore::intent_for`]).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IntentPresence {
    Absent,
    /// The record that names the producer or its claim.
    Present(String),
    /// An intent record of the key or a name that cannot be read or
    /// attributed: it may be the producer's.
    Ambiguous(String),
}

/// The temporary file `path` (a pending record) is replaced through.
fn pending_next(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{PENDING_NEXT_PREFIX}{name}"))
}

/// Whether `name` in the intents directory is the temporary file of a
/// pending record's replacement (exactly `.next.pending.<key>.<nonce>.json`).
fn pending_debris(name: &str) -> bool {
    name.strip_prefix(PENDING_NEXT_PREFIX)
        .and_then(|rest| rest.strip_prefix("pending."))
        .and_then(|rest| rest.strip_suffix(".json"))
        .and_then(|rest| rest.split_once('.'))
        .is_some_and(|(key, nonce)| hex64(key) && hex64(nonce))
}

/// Whether a lane's record read back from the intents directory under the
/// name `name` agrees with itself as its writer made it (PR #259 external
/// review 3, P2): [`pending_consistent`] or [`intent_consistent`].
fn record_consistent(name: &str, record: &LaneRecord) -> Result<(), &'static str> {
    match record {
        LaneRecord::Pending(pending) => pending_consistent(name, pending),
        LaneRecord::Intent(intent) => intent_consistent(name, intent),
    }
}

/// A pending record read back is checked as [`SealedStore::write_pending`]
/// and [`SealedStore::record_pending_claim`] check it before they write it:
/// its key and owner nonce are 64 hex digits, its name is
/// `pending.<key>.<owner nonce>.json`, and a claim it names is a claim
/// ([`ClaimId::valid`]) of its own key. `Err(reason)`: it contradicts
/// itself, and the close keeps it, typed.
fn pending_consistent(name: &str, pending: &Pending) -> Result<(), &'static str> {
    let nonce = pending.owner["owner_nonce"]
        .as_str()
        .filter(|nonce| hex64(nonce))
        .ok_or("pending_owner_invalid")?;
    if !hex64(&pending.key) {
        return Err("pending_key_invalid");
    }
    if name != format!("pending.{}.{nonce}.json", pending.key) {
        return Err("pending_record_name_mismatch");
    }
    match &pending.claim {
        Some(claim) if !claim.valid() => Err("pending_claim_invalid"),
        Some(claim) if claim.key != pending.key => Err("pending_claim_key_mismatch"),
        _ => Ok(()),
    }
}

/// An intent read back is checked as [`SealedStore::write_intent`] checks it
/// before it writes it: its schema, a claim ([`ClaimId::valid`]), and its
/// name `<key>.<generation>.<nonce>.json` of that claim. `Err(reason)`: it
/// contradicts itself.
fn intent_consistent(name: &str, intent: &Intent) -> Result<(), &'static str> {
    if intent.schema != INTENT_SCHEMA {
        return Err("intent_schema_invalid");
    }
    if !intent.claim.valid() {
        return Err("intent_claim_invalid");
    }
    if name != format!("{}.json", intent.claim.stem()) {
        return Err("intent_record_name_mismatch");
    }
    Ok(())
}

/// A pin record read back as `pins/<key>/<file>` is checked as
/// [`SealedStore::pin`] wrote it (PR #259 external review 4, P2-2): its
/// schema is [`PIN_SCHEMA`] (a retired one is `pin_schema_retired`), its
/// directory's key is 64 hex digits, its file name is exactly `<id>.json`
/// for a 64-hex id, and its body names that key and that id. `Ok(id)`;
/// `Err(reason)`: it contradicts its path, and the close keeps it (and the
/// lane's pin), typed. An id missing from the body is never taken from the
/// path.
fn pin_consistent(key: &str, file: &str, value: &Value) -> Result<String, &'static str> {
    match value["schema"].as_str() {
        Some(PIN_SCHEMA) => {}
        Some(schema) if RETIRED_PIN_SCHEMAS.contains(&schema) => {
            return Err("pin_schema_retired");
        }
        _ => return Err("pin_schema_invalid"),
    }
    if !hex64(key) {
        return Err("pin_key_invalid");
    }
    let id = file
        .strip_suffix(".json")
        .filter(|id| hex64(id))
        .ok_or("pin_record_name_invalid")?;
    if value["key"] != key {
        return Err("pin_key_mismatch");
    }
    match value["id"].as_str() {
        None => Err("pin_id_missing"),
        Some(stored) if stored != id => Err("pin_id_mismatch"),
        Some(_) => Ok(id.to_string()),
    }
}

/// A lane's intent and pending records, and what its close keeps of the
/// others ([`SealedStore::intents_of`]).
#[derive(Default)]
pub(crate) struct LaneRecords {
    pub intents: Vec<Intent>,
    pub pending: Vec<Pending>,
    pub unresolved: Unresolved,
}

/// A lane's pins, and what its close keeps of the others
/// ([`SealedStore::pins_of`]).
#[derive(Default)]
pub(crate) struct LanePins {
    /// `(key, id, record)`.
    pub pins: Vec<(String, String, Value)>,
    pub unresolved: Unresolved,
}

/// The bytes of a store by category (allocated: `st_blocks * 512`, one
/// device, regular files and directories only).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct Census {
    /// Published keys without a quarantine record.
    pub published_bytes: u64,
    /// Published keys kept as corrupt.
    pub quarantined_bytes: u64,
    /// Reclaimed keys not yet deleted.
    pub reclaim_pending_bytes: u64,
    /// The lock, policy, markers, claims, reservations, intents, pins and
    /// quarantine records.
    pub metadata_bytes: u64,
    /// Per claim: `max(reservation, staged)`.
    pub claims: Vec<ClaimUsage>,
    /// Entries no category owns. A non-empty list stops admission.
    pub unknown: Vec<String>,
    pub free_bytes: u64,
    #[serde(skip)]
    pub published_keys: Vec<(String, u64)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ClaimUsage {
    pub stem: String,
    pub reserve_bytes: u64,
    pub staged_bytes: u64,
    pub charged_bytes: u64,
    pub unrealized_bytes: u64,
}

impl Census {
    pub(crate) fn committed(&self) -> u64 {
        self.published_bytes
            .saturating_add(self.quarantined_bytes)
            .saturating_add(self.reclaim_pending_bytes)
            .saturating_add(self.metadata_bytes)
            .saturating_add(self.claims.iter().map(|c| c.charged_bytes).sum())
    }
    pub(crate) fn unrealized(&self) -> u64 {
        self.claims.iter().map(|c| c.unrealized_bytes).sum()
    }
    /// Whether a new claim of `reserve` bytes is admitted.
    pub(crate) fn fits(&self, reserve: u64, policy: &StorePolicy) -> bool {
        self.unknown.is_empty()
            && self
                .committed()
                .checked_add(reserve)
                .and_then(|n| n.checked_add(CONTROL_SLACK_BYTES))
                .is_some_and(|n| n <= policy.retain_bytes_cap)
            && self.free_bytes
                >= policy
                    .min_free_bytes
                    .saturating_add(self.unrealized())
                    .saturating_add(reserve)
    }
    pub(crate) fn record(&self, policy: &StorePolicy) -> Value {
        json!({
            "accounting": "each_entry_in_one_category; claim=max(reservation,staged)",
            "published_bytes": self.published_bytes,
            "quarantined_bytes": self.quarantined_bytes,
            "reclaim_pending_bytes": self.reclaim_pending_bytes,
            "metadata_bytes": self.metadata_bytes,
            "claims": self.claims,
            "unrealized_reservation_bytes": self.unrealized(),
            "committed_bytes": self.committed(),
            "unknown": self.unknown,
            "free_bytes": self.free_bytes,
            "retain_bytes_cap": policy.retain_bytes_cap,
            "reserve_bytes": policy.reserve_bytes,
            "min_free_bytes": policy.min_free_bytes,
            "hard_filesystem_quota": false,
            "acceptance_eligible": false, "release_proof": false,
        })
    }
}

#[derive(Default)]
struct Usage {
    allocated: u64,
    entries: u64,
    /// A reclaim directory, which another process may be deleting outside
    /// the lock: an entry that vanished while it was walked is not counted
    /// (never an anomaly).
    vanishing: bool,
}

impl Usage {
    fn walk(&mut self, path: &Path, device: u64, depth: usize) -> Result<(), TaskError> {
        let vanishing = self.vanishing;
        let gone =
            |error: &std::io::Error| vanishing && error.kind() == std::io::ErrorKind::NotFound;
        self.entries += 1;
        if self.entries > MAX_ENTRIES || depth > MAX_DEPTH {
            return Err(rejected("gate_seed_census_budget_exceeded"));
        }
        let meta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if gone(&error) => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if self::device(&meta) != device || !(meta.is_file() || meta.is_dir()) {
            return Err(rejected(format!(
                "gate_seed_census_unknown_entry:{}",
                path.display()
            )));
        }
        self.allocated = self
            .allocated
            .saturating_add(meta.blocks().saturating_mul(512));
        if meta.is_dir() {
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(error) if gone(&error) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) if gone(&error) => continue,
                    Err(error) => return Err(error.into()),
                };
                self.walk(&entry.path(), device, depth + 1)?;
            }
        }
        Ok(())
    }
}

fn usage(path: &Path, device: u64) -> Result<u64, TaskError> {
    let mut usage = Usage::default();
    usage.walk(path, device, 0)?;
    Ok(usage.allocated)
}

/// The usage of a reclaim directory (see [`Usage::vanishing`]).
pub(crate) fn reclaim_usage(path: &Path, device: u64) -> Result<u64, TaskError> {
    let mut usage = Usage {
        vanishing: true,
        ..Usage::default()
    };
    usage.walk(path, device, 0)?;
    Ok(usage.allocated)
}

fn free_bytes(root: &Path) -> Result<u64, TaskError> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(root.as_os_str().as_bytes())
        .map_err(|_| rejected("gate_seed_store_path_invalid"))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: a NUL-terminated path and a buffer of the right size.
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    // SAFETY: statvfs succeeded and filled the buffer.
    let stat = unsafe { stat.assume_init() };
    Ok((stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64))
}

/// The census of the store at `root` (see [`Census`]).
pub(crate) fn census_of(root: &Path, device: u64) -> Result<Census, TaskError> {
    let mut census = Census {
        free_bytes: free_bytes(root)?,
        ..Census::default()
    };
    // The root directory entry itself is metadata.
    census.metadata_bytes = fs::symlink_metadata(root)?.blocks().saturating_mul(512);
    // A quarantine record that cannot be listed is not "no quarantine"
    // (PR #259 external review, P2-1): its key would count as an ordinary
    // published key, a reclaim candidate.
    let quarantined: std::collections::BTreeSet<String> = observe_dir(&root.join(QUARANTINE))
        .confirmed("gate_seed_census_quarantine")?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| name.strip_suffix(".json").map(String::from))
        .collect();
    let mut reservations = std::collections::BTreeMap::new();
    // Reservations that cannot be listed are not "none" (PR #259 external
    // review, P2-2): their claims would go uncounted.
    let reserved = observe_dir(&root.join(RESERVATIONS))
        .confirmed("gate_seed_census_reservations")?
        .unwrap_or_default();
    for name in reserved {
        let Some(stem) = name.strip_suffix(".json") else {
            census.unknown.push(format!("{RESERVATIONS}/{name}"));
            continue;
        };
        let value = read_json(&root.join(RESERVATIONS).join(&name))?;
        let claim: ClaimId = serde_json::from_value(value["claim"].clone())
            .map_err(|_| rejected("gate_seed_reservation_unreadable"))?;
        if claim.stem() != stem || value["schema"] != RESERVATION_SCHEMA {
            return Err(rejected("gate_seed_reservation_unreadable"));
        }
        reservations.insert(
            stem.to_string(),
            value["reserve_bytes"]
                .as_u64()
                .ok_or_else(|| rejected("gate_seed_reservation_unreadable"))?,
        );
    }
    let mut staged = std::collections::BTreeMap::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let file = [LOCK, POLICY_FILE].contains(&name.as_str());
        let dir = [
            IN_FLIGHT,
            CLAIMS,
            RESERVATIONS,
            INTENTS,
            PINS,
            QUARANTINE,
            OVERSIZE,
            LANES,
        ]
        .contains(&name.as_str());
        if file || dir {
            // A control name of the wrong type (a regular file where its
            // directory belongs) is not attributed (PR #259 external review,
            // P2-2): admission and reclaim stop on it.
            let meta = fs::symlink_metadata(&path)?;
            if (file && !meta.is_file()) || (dir && !meta.is_dir()) {
                census.unknown.push(format!("{name}:type_unexpected"));
            }
            census.metadata_bytes = census.metadata_bytes.saturating_add(usage(&path, device)?);
        } else if hex64(&name) {
            if quarantined.contains(&name) {
                // Kept as it was found, whatever it holds.
                let bytes = usage(&path, device)?;
                census.quarantined_bytes = census.quarantined_bytes.saturating_add(bytes);
                continue;
            }
            // PR #259 external review 2 (P2-C): a published key holds
            // exactly its seal and tree; anything else under it is not
            // attributed (admission and reclaim stop on it).
            match key_layout(&path) {
                KeyLayout::Sealed => {
                    let bytes = usage(&path, device)?;
                    census.published_bytes = census.published_bytes.saturating_add(bytes);
                    census.published_keys.push((name, bytes));
                }
                KeyLayout::Unexpected(reason) => census.unknown.push(format!("{name}:{reason}")),
                KeyLayout::Unconfirmed(detail) => {
                    return Err(rejected(format!(
                        "gate_seed_census_key_unconfirmed:{name}:{detail}"
                    )));
                }
            }
        } else if let Some(stem) = name.strip_prefix(STAGING_PREFIX) {
            if reservations.contains_key(stem) {
                staged.insert(stem.to_string(), usage(&path, device)?);
            } else {
                census.unknown.push(name);
            }
        } else if name.starts_with(RECLAIM_PREFIX) {
            census.reclaim_pending_bytes = census
                .reclaim_pending_bytes
                .saturating_add(reclaim_usage(&path, device)?);
        } else {
            census.unknown.push(name);
        }
    }
    for (stem, reserve) in reservations {
        let staged = staged.get(&stem).copied().unwrap_or(0);
        let charged = reserve.max(staged);
        census.claims.push(ClaimUsage {
            stem,
            reserve_bytes: reserve,
            staged_bytes: staged,
            charged_bytes: charged,
            unrealized_bytes: charged - staged,
        });
    }
    Ok(census)
}

/// A read-only description of a store for measurement: its census by
/// category and its keys, pins, intents and quarantine records. No lock is
/// taken; nothing is written. Used by the fixture tests and the §9 harness.
#[cfg(test)]
pub(crate) fn snapshot(root: &Path) -> Value {
    let census = fs::symlink_metadata(root)
        .map_err(TaskError::from)
        .and_then(|meta| census_of(root, device(&meta)));
    // Only a missing directory lists nothing (PR #259 external review 2,
    // P3): a listing that fails is a panic, so a fixture that reads a store
    // it cannot list never passes on an empty list.
    let names = |dir: &Path| -> Vec<String> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
            Err(error) => panic!("snapshot listing {}: {error}", dir.display()),
        };
        let mut names: Vec<String> = entries
            .map(|entry| match entry {
                Ok(entry) => entry.file_name().to_string_lossy().into_owned(),
                Err(error) => panic!("snapshot listing {}: {error}", dir.display()),
            })
            .collect();
        names.sort();
        names
    };
    let pins: Vec<String> = names(&root.join(PINS))
        .into_iter()
        .flat_map(|key| {
            names(&root.join(PINS).join(&key))
                .into_iter()
                .map(move |pin| format!("{key}/{pin}"))
        })
        .collect();
    json!({
        "store": root,
        "census": census.as_ref().map(|c| json!({
            "published_bytes": c.published_bytes, "quarantined_bytes": c.quarantined_bytes,
            "reclaim_pending_bytes": c.reclaim_pending_bytes, "metadata_bytes": c.metadata_bytes,
            "claims": c.claims, "unrealized_reservation_bytes": c.unrealized(),
            "committed_bytes": c.committed(), "unknown": c.unknown, "free_bytes": c.free_bytes,
        })).map_err(|e| e.to_string()).unwrap_or_else(|e| json!({"error": e})),
        "keys": names(root).into_iter().filter(|n| hex64(n)).collect::<Vec<_>>(),
        "pins": pins,
        "intents": names(&root.join(INTENTS)),
        "reservations": names(&root.join(RESERVATIONS)),
        "quarantine": names(&root.join(QUARANTINE)),
        "oversize": names(&root.join(OVERSIZE)),
        "other": names(root).into_iter().filter(|n| n.starts_with(STAGING_PREFIX) || n.starts_with(RECLAIM_PREFIX)).collect::<Vec<_>>(),
        "acceptance_eligible": false, "release_proof": false,
    })
}

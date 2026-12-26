//! PrebuiltXtaskOriginV2 / PrebuiltXtaskMaterializationV2 (Issue #195 PR2a).
//!
//! v1 (`super`) binds one checkout's producer owner, terminal, executable
//! and stamp. An origin separates *who produced which bytes from which
//! inputs* from a later per-consumer materialization. While the producer
//! checkout still verifies as a current v1 materialization, its executable
//! and the original bytes of every record the v1 node binds (owner terminal,
//! owner result, materialization record, producer stamp, and the child
//! receipt when it is still present) are copied into a private store entry
//! named by [`OriginKeyV2`]. [`verify_origin`] re-derives every binding from
//! those copies alone, so the provenance verifies after the producer
//! checkout is gone. The lineage predecessor/replacement records of v1 are a
//! same-checkout history and are not preserved.
//!
//! The key's toolchain inputs are not caller-supplied (PR2b): the producer
//! flight seals what it ran with beside its owner artifacts
//! ([`super::inputs`]), [`publish_origin`] takes them from that record after
//! binding it to the producer's terminal, result, materialization and stamp,
//! and [`verify_origin`] re-checks that binding from the preserved copy.
//!
//! Nothing here changes v1. Consumer placement and the v2 cycle-owner
//! admission are [`super::placement`]; [`validate_materialization_v2`] is the
//! consumer record's type and validation.
//!
//! Store layout (`store_root`, one private directory on one filesystem):
//!
//! ```text
//! .lock                          flock serializing claims, the final edge,
//!                                conflict records, pins and collection
//! claims/<key>.json              the key's current claim (generation, nonce)
//! .staging.<key>.<gen>.<nonce>/  a claimant's private staging
//! <key>/                         a published origin (never replaced)
//! <key>.conflict.<token>.json    the current claimant's refused publication
//!                                of different bytes
//! pins/<key>/<consumer>.json     a consumer placement using the origin;
//!                                collection refuses while any pin exists
//! .reclaim.<key>.<token>/        a collected origin being removed
//! in-flight/<prejoin key>.json   the build in flight for a pre-build key
//!                                (PrebuiltXtaskOriginPrejoinV1, [`super::prejoin`])
//! ```
//!
//! Concurrency and crash semantics (no exactly-once claim):
//! * [`claim_origin`] replaces the key's claim under the store lock with the
//!   next generation and a fresh nonce, which fences every earlier claim of
//!   the key. The caller claims only while it owns the key's producer (the
//!   existing owner lease joins concurrent requests, PR2b); a retry after a
//!   crash claims again and so fences the crashed owner.
//! * Staging runs without the lock, so different keys never serialize on the
//!   copy. origin.json is written last, after every copied file and its
//!   directory are synced; a staging directory is never looked up, complete
//!   or not.
//! * The final edge re-checks the claim and the key under the store lock,
//!   renames the verified staging with RENAME_EXCL and syncs the store
//!   directory. A crash before that sync may lose the rename; the retry
//!   claims anew and the old staging becomes collectable.
//! * A published key is never replaced. Equal executable bytes are an
//!   idempotent hit that writes nothing, for any owner (the key's current
//!   claim or a fenced one). Different bytes leave the original untouched;
//!   only the key's current claim writes a conflict record, holding the store
//!   lock from the claim re-check until the record and the store directory
//!   are synced, and fails with [`OriginError::Conflict`]. A fenced owner
//!   with different bytes fails with [`OriginError::OwnerSuperseded`] and
//!   writes nothing. A key path that does not verify is never overwritten
//!   either.
//! * flock is advisory; RENAME_EXCL keeps the final edge no-replace even
//!   against a writer outside this protocol.
//!
//! Diagnostic records only: no acceptance, release proof, direct merge or
//! authority follows from an origin or a materialization record.

use super::identity::{self, InputIdentity};
use super::inputs::{self, Toolchain, absolute_text, digest_text};
use super::{
    PRODUCER_KEYS, Profile, RECORD, current, hex64, keys, labeled, load, path_field, read_file,
    reference,
};
use crate::{fsio, hostproc, protected_data as data};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ORIGIN_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin.v2";
pub const ORIGIN_CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskOriginV2";
pub const KEY_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_key.v2";
pub const KEY_CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskOriginKeyV2";
/// Changing what the key binds requires a new version: an old key then misses.
/// 3: the toolchain inputs are the producer's sealed observation (PR2b).
/// 4: the build's input identity replaces the clean base generation (PR2c).
pub const KEY_CONTRACT_VERSION: u64 = 4;
pub const CLAIM_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_claim.v2";
pub const CONFLICT_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_conflict.v2";
pub const PIN_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_origin_pin.v1";
pub const MATERIALIZATION_V2_SCHEMA: &str =
    "kagiroi.build_flight_broker.prebuilt_xtask_materialization.v2";
pub const MATERIALIZATION_V2_CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskMaterializationV2";
/// The runtime workspace context contract a consumer binding was sealed for.
pub const RUNTIME_CONTEXT_VERSION: u64 = 1;
pub const ORIGIN_RECORD: &str = "origin.json";
pub const ORIGIN_BINARY: &str = "xtask";
pub const EVIDENCE: &str = "evidence";

const EFFECT_CLASS: &str = "publish_prebuilt_xtask_origin";
const AUTHORIZATION_MODE: &str = "store_claim_generation_fence";
const ROLLBACK_POSTURE: &str = "immutable_no_replace_preserve_conflicts";
const OWNER_BASE: &str = "out/run/build-broker/owner-artifacts-v2";
const CHILD_RECEIPTS: &str = "out/run/build-singleflight";
const STAGING_PREFIX: &str = ".staging.";
const PINS: &str = "pins";
const MAX_RECORD: u64 = 1 << 20;
const MAX_EVIDENCE: u64 = 16 << 20;
const MAX_BINARY: u64 = 512 << 20;
const LOCK_WAIT_MS: u64 = 60_000;
/// Evidence role and its file under `evidence/`. Only the child receipt is
/// optional (the producer's receipt directory may have been reclaimed).
const ROLES: &[(&str, &str)] = &[
    ("terminal", "terminal.json"),
    ("result", "result.json"),
    ("materialization", "materialization.json"),
    ("stamp", "stamp.json"),
    ("inputs", "inputs.json"),
    ("depinfo", "xtask.d"),
    ("child_receipt", "child-receipt.json"),
];
fn roles(profile: Profile) -> &'static [(&'static str, &'static str)] {
    match profile.tool() {
        super::ToolKind::Xtask => ROLES,
        super::ToolKind::DevController => &[
            ("terminal", "terminal.json"),
            ("result", "result.json"),
            ("materialization", "materialization.json"),
            ("stamp", "stamp.json"),
            ("inputs", "inputs.json"),
            ("depinfo", "kagiroi-dev-controller.d"),
            ("child_receipt", "child-receipt.json"),
        ],
        // The producer checkout's own standard-entry lock: the installer's
        // `cargo install` of the same contract produced exactly these bytes
        // there, which is what a consumer lock may then state.
        super::ToolKind::BrokerEntry => &[
            ("terminal", "terminal.json"),
            ("result", "result.json"),
            ("materialization", "materialization.json"),
            ("stamp", "stamp.json"),
            ("inputs", "inputs.json"),
            ("depinfo", "kagiroi-broker.d"),
            ("entry_lock", "entry-lock.json"),
            ("child_receipt", "child-receipt.json"),
        ],
    }
}

/// The producer checkout's standard-entry lock (BrokerEntry evidence): valid
/// for `checkout` under the compiled contract and naming the origin's bytes.
pub(super) fn entry_lock_binds(
    checkout: &Path,
    bytes: &[u8],
    binary_sha256: &Value,
    binary_size: &Value,
) -> Result<Value, &'static str> {
    let contract = crate::entry_lock::Contract::compiled().ok_or("entry_lock_contract")?;
    let lock = data::unique_json(bytes).map_err(|_| "entry_lock_json")?;
    if !crate::entry_lock::valid_lock(&contract, checkout, &lock) {
        return Err("entry_lock_invalid");
    }
    if lock["binary_sha256"] != *binary_sha256 || lock["binary_size"] != *binary_size {
        return Err("entry_lock_binary");
    }
    Ok(lock)
}
const ORIGIN_KEYS: &[&str] = &[
    "schema",
    "contract",
    "key",
    "key_inputs",
    "producer",
    "binary",
    "evidence",
    "publication",
    "complete",
    "effect_class",
    "authorization_mode",
    "rollback_posture",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
];
const INPUT_KEYS: &[&str] = &[
    "input_identity",
    "profile",
    "semantic_env_digest",
    "toolchain",
];
const MATERIALIZATION_V1_KEYS: &[&str] = &[
    "schema",
    "contract",
    "generation",
    "predecessor",
    "replacement",
    "binary_binding",
    "stamp_binding",
    "producer_receipt",
    "complete",
    "acceptance_eligible",
    "release_proof",
];
const MATERIALIZATION_V2_KEYS: &[&str] = &[
    "schema",
    "contract",
    "origin",
    "consumer",
    "base_source_generation",
    "input_identity",
    "local_binary",
    "publication_owner",
    "runtime_context_version",
    "complete",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
];

/// A typed refusal. [`OriginError::reason`] is its stable token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OriginError {
    /// A key input is missing or malformed: no key, never a partial one.
    KeyInput(&'static str),
    /// The producer checkout has no current sealed v1 materialization.
    ProducerNotCurrent(String),
    /// The sealed producer does not match the key (base, semantic env).
    ProducerInputMismatch(&'static str),
    /// A producer file changed from what its v1 node binds.
    ProducerEvidence(&'static str),
    /// The store root, its lock, a claim or a store entry is invalid.
    Store(&'static str),
    StoreLockTimeout,
    /// A newer claim of the key fenced this owner. It wrote nothing: no
    /// staging, no key and no conflict record.
    OwnerSuperseded,
    /// The key is published with other executable bytes; nothing was
    /// overwritten and `record` describes both sides. Only the key's current
    /// claim gets this (and writes `record`); a fenced owner with other bytes
    /// gets [`OriginError::OwnerSuperseded`].
    Conflict {
        key: OriginKeyV2,
        record: PathBuf,
    },
    /// The directory under the key does not verify; it was not overwritten.
    ExistingInvalid(Box<OriginError>),
    /// No origin.json: a staging or interrupted directory, never a hit.
    RecordMissing,
    RecordInvalid(&'static str),
    /// A file is missing, extra, not private, linked or of the wrong mode.
    Roster(&'static str),
    BinaryMismatch,
    /// An evidence file's bytes differ from its origin.json binding.
    EvidenceMismatch(&'static str),
    /// The preserved records do not bind each other or the key.
    Binding(&'static str),
    /// origin.json names another key than its inputs or its directory.
    KeyMismatch,
    Materialization(&'static str),
    /// No published origin under the key: a miss, never a partial hit.
    Missing,
    /// A consumer pin names the origin; it was not collected.
    /// A consumer's pin is absent (`missing`) or names another placement.
    Pin(&'static str),
    /// A consumer placement or its pointer is not admissible.
    Placement(&'static str),
    Io(String),
}
impl OriginError {
    pub fn reason(&self) -> String {
        match self {
            Self::KeyInput(field) => format!("prebuilt_origin_key_input_invalid:{field}"),
            Self::ProducerNotCurrent(detail) => {
                format!("prebuilt_origin_producer_not_current:{detail}")
            }
            Self::ProducerInputMismatch(field) => {
                format!("prebuilt_origin_producer_input_mismatch:{field}")
            }
            Self::ProducerEvidence(role) => {
                format!("prebuilt_origin_producer_evidence_changed:{role}")
            }
            Self::Store(detail) => format!("prebuilt_origin_store_invalid:{detail}"),
            Self::StoreLockTimeout => "prebuilt_origin_store_lock_timeout".into(),
            Self::OwnerSuperseded => "prebuilt_origin_owner_superseded".into(),
            Self::Conflict { .. } => "prebuilt_origin_key_conflict".into(),
            Self::ExistingInvalid(inner) => {
                format!("prebuilt_origin_existing_invalid:{}", inner.reason())
            }
            Self::RecordMissing => "prebuilt_origin_record_missing".into(),
            Self::RecordInvalid(field) => format!("prebuilt_origin_record_invalid:{field}"),
            Self::Roster(detail) => format!("prebuilt_origin_roster_invalid:{detail}"),
            Self::BinaryMismatch => "prebuilt_origin_binary_mismatch".into(),
            Self::EvidenceMismatch(role) => format!("prebuilt_origin_evidence_mismatch:{role}"),
            Self::Binding(field) => format!("prebuilt_origin_binding_invalid:{field}"),
            Self::KeyMismatch => "prebuilt_origin_key_mismatch".into(),
            Self::Materialization(field) => format!("prebuilt_materialization_v2_invalid:{field}"),
            Self::Missing => "prebuilt_origin_missing".into(),
            Self::Pin(detail) => format!("prebuilt_origin_pin_{detail}"),
            Self::Placement(field) => format!("prebuilt_origin_placement_invalid:{field}"),
            Self::Io(detail) => format!("prebuilt_origin_io:{detail}"),
        }
    }
}
impl fmt::Display for OriginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason())
    }
}
impl std::error::Error for OriginError {}
impl From<io::Error> for OriginError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

fn profile_name(profile: Profile) -> &'static str {
    profile.name()
}
fn mode_of(binding: &Value) -> u64 {
    binding["identity"]["mode"].as_u64().unwrap_or(0) & 0o7777
}
pub(super) fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// `sha256:` digest of a tool's version text (`rustc -vV`, `cargo -V`).
pub fn text_digest(text: &[u8]) -> String {
    fsio::sha256_label(text)
}

/// What a publisher or a consumer asks for besides the toolchain: the input
/// identity of the build ([`identity`]), the producer profile and the
/// producer flight's semantic env. The toolchain comes from an observation
/// ([`inputs::observe`]): the producer's sealed one when publishing, the
/// consumer's own when looking up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginRequest {
    /// What the build read, hashed in the producer checkout (PR2c review):
    /// another commit with the same inputs is the same key.
    pub input_identity: InputIdentity,
    /// Producer argv is `profile.command()`, its output `profile.binary()`.
    pub profile: Profile,
    /// The broker semantic-env digest the producer flight recorded.
    pub semantic_env_digest: String,
}
impl OriginRequest {
    pub fn with(&self, toolchain: Toolchain) -> OriginKeyInputs {
        OriginKeyInputs {
            input_identity: self.input_identity.clone(),
            profile: self.profile,
            semantic_env_digest: self.semantic_env_digest.clone(),
            toolchain,
        }
    }
}

/// The inputs that must all match for an origin to be reused. Nothing here
/// reads the ambient environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginKeyInputs {
    /// The build's input identity ([`identity::InputIdentity`]).
    pub input_identity: InputIdentity,
    /// Producer argv is `profile.command()`, its output `profile.binary()`.
    pub profile: Profile,
    /// The broker semantic-env digest the producer flight recorded.
    pub semantic_env_digest: String,
    /// The toolchain identity ([`inputs::Toolchain`]): executables, sysroot,
    /// host, Apple developer dir, SDK and linker, each by content.
    pub toolchain: Toolchain,
}
impl OriginKeyInputs {
    #[cfg(test)]
    pub(crate) fn request(&self) -> OriginRequest {
        OriginRequest {
            input_identity: self.input_identity.clone(),
            profile: self.profile,
            semantic_env_digest: self.semantic_env_digest.clone(),
        }
    }
    pub fn to_value(&self) -> Value {
        let mut value = json!({
            "input_identity": self.input_identity.value(),
            "profile": profile_name(self.profile),
            "semantic_env_digest": self.semantic_env_digest,
            "toolchain": self.toolchain.value(),
        });
        if self.profile.tool() != super::ToolKind::Xtask {
            value["tool_kind"] = json!(self.profile.tool().name());
        }
        value
    }
    /// The exact recorded form: an unknown or missing field is no input.
    pub fn from_value(value: &Value) -> Result<Self, OriginError> {
        let tool = match value.get("tool_kind") {
            None => super::ToolKind::Xtask,
            Some(recorded) => match super::ToolKind::from_recorded(recorded) {
                Some(tool) if tool != super::ToolKind::Xtask => tool,
                _ => return Err(OriginError::KeyInput("tool_kind")),
            },
        };
        let tool = tool.name();
        let input_keys = if tool != "xtask" {
            [INPUT_KEYS, &["tool_kind"]].concat()
        } else {
            INPUT_KEYS.to_vec()
        };
        if !keys(value, &input_keys) {
            return Err(OriginError::KeyInput("fields"));
        }
        let text = |name: &'static str| {
            value[name]
                .as_str()
                .map(str::to_owned)
                .ok_or(OriginError::KeyInput(name))
        };
        let profile =
            Profile::from_parts(tool, &text("profile")?).ok_or(OriginError::KeyInput("profile"))?;
        let inputs = Self {
            input_identity: InputIdentity::from_value(&value["input_identity"])
                .map_err(|_| OriginError::KeyInput("input_identity"))?,
            profile,
            semantic_env_digest: text("semantic_env_digest")?,
            toolchain: Toolchain::from_value(&value["toolchain"])
                .map_err(|_| OriginError::KeyInput("toolchain"))?,
        };
        inputs.validate()?;
        Ok(inputs)
    }
    fn validate(&self) -> Result<(), OriginError> {
        if InputIdentity::from_value(&self.input_identity.value()).as_ref()
            != Ok(&self.input_identity)
            || self.input_identity.manifest["profile"] != profile_name(self.profile)
            || self
                .input_identity
                .manifest
                .get("tool_kind")
                .and_then(Value::as_str)
                .unwrap_or("xtask")
                != self.profile.tool().name()
        {
            return Err(OriginError::KeyInput("input_identity"));
        }
        if !digest_text(&self.semantic_env_digest) {
            return Err(OriginError::KeyInput("semantic_env_digest"));
        }
        // A Toolchain is validated when formed; re-check the recorded form.
        if Toolchain::from_value(self.toolchain.value()).as_ref() != Ok(&self.toolchain) {
            return Err(OriginError::KeyInput("toolchain"));
        }
        Ok(())
    }
    /// sha256 of the canonical JSON of every input, the producer argv and
    /// the key contract version; any invalid input forms no key.
    pub fn key(&self) -> Result<OriginKeyV2, OriginError> {
        self.validate()?;
        let preimage = json!({
            "schema": KEY_SCHEMA,
            "contract": KEY_CONTRACT,
            "contract_version": KEY_CONTRACT_VERSION,
            "inputs": self.to_value(),
            "producer_argv": self.profile.command(),
            "producer_binary_path": self.profile.binary(),
        });
        Ok(OriginKeyV2(fsio::sha256_hex(
            fsio::canonical_json(&preimage).as_bytes(),
        )))
    }
}

/// 64 hex; only [`OriginKeyInputs::key`] forms one, and a recorded key is
/// used only to name a store entry that [`verify_origin`] re-derives.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OriginKeyV2(String);
impl OriginKeyV2 {
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// A key recorded by a placement; looking it up re-derives it.
    pub(super) fn recorded(text: &str) -> Option<Self> {
        hex64(text).then(|| Self(text.into()))
    }
}
impl fmt::Display for OriginKeyV2 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A claim of a key: the store's fencing token for one publisher.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginOwner {
    pub key: OriginKeyV2,
    pub generation: u64,
    pub nonce: String,
}

/// An origin whose every file and binding verified from the store alone.
#[derive(Clone, Debug)]
pub struct VerifiedOrigin {
    pub dir: PathBuf,
    pub key: OriginKeyV2,
    pub inputs: OriginKeyInputs,
    /// `sha256:` of the origin.json bytes.
    pub origin_digest: String,
    pub binary_path: PathBuf,
    pub binary_sha256: String,
    pub binary_size: u64,
    pub binary_device: u64,
    pub binary_inode: u64,
    /// origin.json `producer`: who produced the bytes (provenance only).
    pub producer: Value,
    /// The claim that published this origin.
    pub publication: OriginOwner,
}

#[derive(Clone, Debug)]
pub enum OriginPublication {
    /// This call renamed its verified staging to the key.
    Published(VerifiedOrigin),
    /// The key already held the same executable bytes; nothing was written.
    /// Any owner gets this, the key's current claim or a fenced one.
    Hit(VerifiedOrigin),
}
impl OriginPublication {
    pub fn origin(&self) -> &VerifiedOrigin {
        match self {
            Self::Published(origin) | Self::Hit(origin) => origin,
        }
    }
}

struct Store {
    root: PathBuf,
}
struct StoreLock {
    _file: File,
}
impl Store {
    fn open(root: &Path) -> Result<Self, OriginError> {
        if !root.is_absolute() {
            return Err(OriginError::Store("root_not_absolute"));
        }
        for directory in [root.to_path_buf(), root.join("claims")] {
            match fs::DirBuilder::new().mode(0o700).create(&directory) {
                Ok(()) => fsio::fsync_dir(directory.parent().unwrap())?,
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
            data::Directory::private(&directory)
                .map_err(|_| OriginError::Store("directory_not_private"))?;
        }
        Ok(Self { root: root.into() })
    }
    fn lock(&self) -> Result<StoreLock, OriginError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.root.join(".lock"))
            .map_err(|_| OriginError::Store("lock_unopenable"))?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || metadata.uid() != fsio::uid()
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
        {
            return Err(OriginError::Store("lock_invalid"));
        }
        let deadline = hostproc::monotonic_ms().saturating_add(LOCK_WAIT_MS);
        loop {
            // SAFETY: flock on a descriptor owned by `file`.
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Ok(StoreLock { _file: file });
            }
            let error = io::Error::last_os_error();
            if !matches!(error.raw_os_error(), Some(c) if c == libc::EWOULDBLOCK || c == libc::EAGAIN)
            {
                return Err(error.into());
            }
            if hostproc::monotonic_ms() >= deadline {
                return Err(OriginError::StoreLockTimeout);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    fn claim_path(&self, key: &str) -> PathBuf {
        self.root.join("claims").join(format!("{key}.json"))
    }
    fn read_claim(&self, key: &str) -> Result<Option<OriginOwner>, OriginError> {
        let path = self.claim_path(key);
        if !fsio::lexists(&path) {
            return Ok(None);
        }
        let blob = data::Blob::read(&path, 4096, Some(0o600))
            .map_err(|_| OriginError::Store("claim_unreadable"))?;
        let value = blob
            .json()
            .map_err(|_| OriginError::Store("claim_invalid"))?;
        let generation = value["generation"].as_u64().filter(|n| *n > 0);
        let nonce = value["nonce"].as_str().filter(|s| hex64(s));
        match (generation, nonce) {
            (Some(generation), Some(nonce))
                if keys(&value, &["schema", "key", "generation", "nonce"])
                    && value["schema"] == CLAIM_SCHEMA
                    && value["key"] == key
                    && hex64(key)
                    && blob.bytes == data::encode(&value) =>
            {
                Ok(Some(OriginOwner {
                    key: OriginKeyV2(key.into()),
                    generation,
                    nonce: nonce.into(),
                }))
            }
            _ => Err(OriginError::Store("claim_invalid")),
        }
    }
    /// Must be called with the store lock held.
    fn require_current(&self, owner: &OriginOwner) -> Result<(), OriginError> {
        match self.read_claim(owner.key.as_str())? {
            Some(claim) if claim == *owner => Ok(()),
            _ => Err(OriginError::OwnerSuperseded),
        }
    }
    fn staging(&self, owner: &OriginOwner) -> PathBuf {
        self.root.join(format!(
            "{STAGING_PREFIX}{}.{}.{}",
            owner.key, owner.generation, owner.nonce
        ))
    }
}

pub(super) fn create_file(path: &Path, payload: &[u8], mode: u32) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.set_permissions(fs::Permissions::from_mode(mode))?;
    file.write_all(payload)?;
    fsio::sync_file(&file)
}

/// Runs `f` on the store directory under the store lock, the lock that
/// serializes claims, the final edge, conflict records, pins, collection and
/// the in-flight markers of [`super::prejoin`].
pub(super) fn locked<T>(
    store_root: &Path,
    f: impl FnOnce(&Path) -> Result<T, OriginError>,
) -> Result<T, OriginError> {
    let store = Store::open(store_root)?;
    let _lock = store.lock()?;
    f(&store.root)
}

/// Takes the key for this publisher: the next generation with a fresh nonce,
/// fencing every earlier claim of the key.
pub fn claim_origin(store_root: &Path, key: &OriginKeyV2) -> Result<OriginOwner, OriginError> {
    let store = Store::open(store_root)?;
    let _lock = store.lock()?;
    let generation = match store.read_claim(key.as_str())? {
        None => 1,
        Some(previous) => previous
            .generation
            .checked_add(1)
            .ok_or(OriginError::Store("claim_generation_exhausted"))?,
    };
    let owner = OriginOwner {
        key: key.clone(),
        generation,
        nonce: hostproc::random_hex(32).ok_or(OriginError::Store("nonce_unavailable"))?,
    };
    let value = json!({"schema":CLAIM_SCHEMA,"key":key.as_str(),"generation":generation,"nonce":owner.nonce});
    let path = store.claim_path(key.as_str());
    fsio::atomic_write(&path, &data::encode(&value), ".origin-claim.")?;
    fsio::fsync_dir(path.parent().unwrap())?;
    Ok(owner)
}

/// The original bytes of a current v1 materialization and what they bind.
struct Gathered {
    root: PathBuf,
    current: Value,
    binary_sha256: String,
    binary_size: u64,
    /// (role, original bytes, producer path)
    files: Vec<(&'static str, Vec<u8>, PathBuf)>,
    producer: Value,
    receipt: Value,
    /// The key inputs: the request with the producer's sealed toolchain.
    inputs: OriginKeyInputs,
}

fn gather(producer_checkout: &Path, request: &OriginRequest) -> Result<Gathered, OriginError> {
    let not_current = |error: io::Error| OriginError::ProducerNotCurrent(error.to_string());
    let root = fs::canonicalize(producer_checkout).map_err(not_current)?;
    if root != producer_checkout {
        return Err(OriginError::ProducerEvidence("checkout_not_canonical"));
    }
    if InputIdentity::from_value(&request.input_identity.value()).as_ref()
        != Ok(&request.input_identity)
    {
        return Err(OriginError::KeyInput("input_identity"));
    }
    if !digest_text(&request.semantic_env_digest) {
        return Err(OriginError::KeyInput("semantic_env_digest"));
    }
    let profile = request.profile;
    let now = current(&root, profile).map_err(not_current)?;
    let record_path = path_field(&now["materialization"]["path"]).map_err(not_current)?;
    let terminal_path = record_path.with_file_name("terminal.json");
    let node = load(&root, &terminal_path).map_err(not_current)?;
    if reference(&node.binding) != now["materialization"] {
        return Err(OriginError::ProducerNotCurrent(
            "prebuilt_materialization_current_changed".into(),
        ));
    }
    let receipt = node.value["producer_receipt"].clone();
    let changed = OriginError::ProducerEvidence;

    let (record_binding, record_bytes) =
        read_file(&record_path, 128 << 10).map_err(|_| changed("materialization"))?;
    if record_binding != node.binding {
        return Err(changed("materialization"));
    }
    let (terminal_binding, terminal_bytes) =
        read_file(&terminal_path, MAX_EVIDENCE).map_err(|_| changed("terminal"))?;
    let terminal = data::unique_json(&terminal_bytes).map_err(|_| changed("terminal"))?;
    if terminal_binding["sha256"] != receipt["broker_terminal_digest"] {
        return Err(changed("terminal"));
    }
    let result_path = terminal_path.with_file_name("result.json");
    let (result_binding, result_bytes) =
        read_file(&result_path, MAX_EVIDENCE).map_err(|_| changed("result"))?;
    let result = data::unique_json(&result_bytes).map_err(|_| changed("result"))?;
    if result_binding["sha256"] != terminal["owner_artifacts"]["result_digest"] {
        return Err(changed("result"));
    }
    if result["action_identity"]["semantic_env_digest"] != request.semantic_env_digest.as_str() {
        return Err(OriginError::ProducerInputMismatch("semantic_env_digest"));
    }
    let stamp_path = root.join(profile.stamp());
    let (stamp_binding, stamp_bytes) =
        read_file(&stamp_path, 64 << 10).map_err(|_| changed("stamp"))?;
    if stamp_binding != now["stamp"] {
        return Err(changed("stamp"));
    }
    // The toolchain the producer flight sealed it ran with, bound to this
    // terminal, result, materialization, stamp and executable.
    let inputs_path = terminal_path.with_file_name(inputs::RECORD);
    if !fsio::lexists(&inputs_path) {
        return Err(changed("inputs_missing"));
    }
    let (inputs_binding, inputs_bytes) =
        read_file(&inputs_path, MAX_RECORD).map_err(|_| changed("inputs"))?;
    if mode_of(&inputs_binding) != 0o600 {
        return Err(changed("inputs"));
    }
    let expected = inputs::producer(
        receipt["build_action_id"].as_str().unwrap_or(""),
        terminal["lease_epoch"].as_u64().unwrap_or(0),
        terminal["owner_nonce"].as_str().unwrap_or(""),
        &receipt,
        &result["action_identity"]["semantic_env_digest"],
        &now["materialization"],
        stamp_binding["sha256"].as_str().unwrap_or(""),
    );
    let toolchain = inputs::bind(&inputs_bytes, &expected).map_err(|_| changed("inputs"))?;
    // The dep-info of this build names exactly the files the identity lists.
    let depinfo_path = root.join(identity::depinfo_path(profile));
    let (_, depinfo_bytes) =
        read_file(&depinfo_path, MAX_EVIDENCE).map_err(|_| changed("depinfo"))?;
    if identity::depinfo_files(&root, &depinfo_bytes).ok().as_ref()
        != request.input_identity.manifest["depinfo_files"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .as_ref()
    {
        return Err(OriginError::ProducerInputMismatch("input_identity"));
    }
    let key_inputs = request.with(toolchain);
    let mut files = vec![
        ("terminal", terminal_bytes, terminal_path),
        ("result", result_bytes, result_path),
        ("materialization", record_bytes, record_path),
        ("stamp", stamp_bytes, stamp_path),
        ("inputs", inputs_bytes, inputs_path),
        ("depinfo", depinfo_bytes, depinfo_path),
    ];
    if profile.tool() == super::ToolKind::BrokerEntry {
        let lock_path = root.join(
            crate::entry_lock::Contract::compiled()
                .ok_or(changed("entry_lock"))?
                .lock,
        );
        let (_, lock_bytes) =
            read_file(&lock_path, MAX_RECORD).map_err(|_| changed("entry_lock"))?;
        entry_lock_binds(
            &root,
            &lock_bytes,
            &now["binary"]["sha256"],
            &now["binary"]["identity"]["size"],
        )
        .map_err(changed)?;
        files.push(("entry_lock", lock_bytes, lock_path));
    }
    let child = result["child_receipt"]["path"].as_str().unwrap_or("");
    if !child.is_empty() {
        let child_path = PathBuf::from(child);
        if child_path.parent() != Some(root.join(CHILD_RECEIPTS).as_path()) {
            return Err(changed("child_receipt_path"));
        }
        // Present: preserved and bound by digest. Reclaimed: the producer
        // receipt still binds its digest, recorded as not preserved.
        if fsio::lexists(&child_path) {
            let (binding, bytes) =
                read_file(&child_path, MAX_EVIDENCE).map_err(|_| changed("child_receipt"))?;
            if binding["sha256"]
                != format!(
                    "sha256:{}",
                    result["child_receipt"]["digest"].as_str().unwrap_or("")
                )
            {
                return Err(changed("child_receipt"));
            }
            files.push(("child_receipt", bytes, child_path));
        }
    }
    let source_checkout = root
        .to_str()
        .ok_or(OriginError::ProducerEvidence("checkout_not_utf8"))?;
    let producer = json!({
        "source_checkout": source_checkout,
        "build_action_id": receipt["build_action_id"],
        "lease_epoch": terminal["lease_epoch"],
        "owner_nonce": terminal["owner_nonce"],
        "owner_episode_digest": receipt["owner_episode_digest"],
        "source_generation": receipt["source_generation"],
        "materialization_generation": node.value["generation"],
        "child_receipt_preserved": files.iter().any(|(role, _, _)| *role == "child_receipt"),
    });
    let binary_sha256 = now["binary"]["sha256"]
        .as_str()
        .ok_or(changed("binary"))?
        .to_owned();
    let binary_size = now["binary"]["identity"]["size"]
        .as_u64()
        .ok_or(changed("binary"))?;
    Ok(Gathered {
        root,
        current: now,
        binary_sha256,
        binary_size,
        files,
        producer,
        receipt,
        inputs: key_inputs,
    })
}

/// The origin at `<store_root>/<key>` (a canonical store root): `None` when
/// absent, an error when present but not a verified origin of exactly that
/// key. Staging directories and conflict records are never consulted.
pub fn lookup_origin(
    store_root: &Path,
    key: &OriginKeyV2,
) -> Result<Option<VerifiedOrigin>, OriginError> {
    let dir = store_root.join(key.as_str());
    if !fsio::lexists(&dir) {
        return Ok(None);
    }
    verify_dir(&dir, true).map(Some)
}

/// The published keys of `store_root` with their recorded key inputs, newest
/// origin record first, at most `limit`. Read only and unverified: a
/// candidate is verified when it is placed ([`lookup_origin`]); an entry that
/// cannot be read here is skipped (never a hit).
pub fn candidates(store_root: &Path, limit: usize) -> Vec<(OriginKeyV2, OriginKeyInputs)> {
    let Ok(entries) = fs::read_dir(store_root) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !hex64(&name) {
            continue;
        }
        let record = store_root.join(&name).join(ORIGIN_RECORD);
        let Ok(metadata) = fs::symlink_metadata(&record) else {
            continue;
        };
        let Ok(blob) = data::Blob::read(&record, MAX_RECORD as usize, Some(0o400)) else {
            continue;
        };
        let Ok(value) = blob.json() else {
            continue;
        };
        let Ok(inputs) = OriginKeyInputs::from_value(&value["key_inputs"]) else {
            continue;
        };
        if value["key"] != name.as_str() {
            continue;
        }
        found.push((
            metadata.mtime(),
            metadata.mtime_nsec(),
            OriginKeyV2(name),
            inputs,
        ));
    }
    found.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    found.truncate(limit);
    found
        .into_iter()
        .map(|(_, _, key, inputs)| (key, inputs))
        .collect()
}

/// Copies the producer checkout's current sealed xtask and the original
/// bytes of its evidence into the store. The key is formed from `request`
/// and the toolchain the producer flight sealed ([`super::inputs`]), never
/// from a caller's toolchain observation; `owner` must be a claim of exactly
/// that key ([`OriginError::ProducerInputMismatch`]`("toolchain")` when the
/// producer ran with another toolchain than the claim was formed from). The
/// v1 materialization must be current and sealed at the request's base
/// generation with its semantic env; `owner` must be the key's current claim
/// at the start and again at the final no-replace rename.
///
/// When the key is already published:
/// * same executable bytes: [`OriginPublication::Hit`] without writing, for
///   any owner (the current claim or a fenced one);
/// * different bytes: only the current claim writes a conflict record, under
///   the store lock, and gets [`OriginError::Conflict`];
/// * different bytes from a fenced owner: [`OriginError::OwnerSuperseded`]
///   and nothing written.
pub fn publish_origin(
    store_root: &Path,
    producer_checkout: &Path,
    request: &OriginRequest,
    owner: &OriginOwner,
) -> Result<OriginPublication, OriginError> {
    publish_with(
        store_root,
        producer_checkout,
        request,
        owner,
        &mut |_: &str| Ok(()),
    )
}

fn publish_with(
    store_root: &Path,
    producer_checkout: &Path,
    request: &OriginRequest,
    owner: &OriginOwner,
    edge: &mut dyn FnMut(&str) -> Result<(), OriginError>,
) -> Result<OriginPublication, OriginError> {
    let store = Store::open(store_root)?;
    let gathered = gather(producer_checkout, request)?;
    let inputs = &gathered.inputs;
    let key = inputs.key()?;
    if owner.key != key {
        return Err(OriginError::ProducerInputMismatch("toolchain"));
    }
    if store.root.starts_with(&gathered.root) {
        return Err(OriginError::Store("store_inside_producer_checkout"));
    }
    if let Some(hit) = settle_existing(&store, &key, &gathered, owner)? {
        return Ok(hit);
    }
    let staging = store.staging(owner);
    let created = {
        let _lock = store.lock()?;
        store.require_current(owner)?;
        match fs::DirBuilder::new().mode(0o700).create(&staging) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                return Err(OriginError::Store("staging_exists"));
            }
            Err(error) => return Err(error.into()),
        }
        data::Directory::private(&staging)?
    };
    let mut interrupted = false;
    let mut stop = |at: &str| {
        edge(at).inspect_err(|_| {
            interrupted = true;
        })
    };
    let staged = stage(&staging, &key, inputs, owner, &gathered, &mut stop);
    let discard = |staging: &Path| {
        if created.unchanged() {
            let _ = fs::remove_dir_all(staging);
        }
    };
    let (verified, files) = match staged {
        Ok(verified) => verified,
        Err(error) => {
            // A stop at an edge stands for a crash: its staging stays.
            if !interrupted {
                discard(&staging);
            }
            return Err(error);
        }
    };
    let destination = store.root.join(key.as_str());
    let lock = match store.lock() {
        Ok(lock) => lock,
        Err(error) => {
            discard(&staging);
            return Err(error);
        }
    };
    if let Err(error) = store.require_current(owner) {
        drop(lock);
        discard(&staging);
        return Err(error);
    }
    // A changed staging stays as evidence for the existing fenced collector.
    // Do not replace the final name or remove a namespace we cannot account for.
    if !created.unchanged() {
        return Err(OriginError::Roster("staging_changed_before_publish"));
    }
    files.check()?;
    let renamed = if fsio::lexists(&destination) {
        Err(io::Error::from(io::ErrorKind::AlreadyExists))
    } else {
        crate::devcycle::snapshot::rename_exclusive(&staging, &destination)
    };
    if let Err(error) = renamed {
        drop(lock);
        discard(&staging);
        return if error.kind() == io::ErrorKind::AlreadyExists {
            settle_existing(&store, &key, &gathered, owner)?
                .ok_or(OriginError::Store("existing_origin_vanished"))
        } else {
            Err(error.into())
        };
    }
    fsio::fsync_dir(&store.root)?;
    drop(lock);
    Ok(OriginPublication::Published(VerifiedOrigin {
        binary_path: destination.join(inputs.profile.tool().executable()),
        dir: destination,
        ..verified
    }))
}

/// Small, bounded set of the two directories and all files verified in one
/// private staging area. No binary contents are retained or rehashed under
/// the shared store lock.
struct StagedFiles(Vec<(PathBuf, File, data::Identity)>);

impl StagedFiles {
    fn new(staging: &Path, evidence: &Path) -> io::Result<Self> {
        let mut entries = Vec::new();
        for path in [staging, evidence] {
            let dir = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)?;
            let id = data::Identity::from(&dir.metadata()?);
            entries.push((path.into(), dir, id));
        }
        Ok(Self(entries))
    }

    fn read(&mut self, path: &Path, limit: u64) -> io::Result<(Value, Vec<u8>)> {
        let (binding, bytes, file) = super::read_open_file_until(path, limit, u64::MAX)?;
        let stat = file.metadata()?;
        if stat.nlink() != 1 || super::identity(&stat) != binding["identity"] {
            return Err(data::invalid("prebuilt_staged_file_changed"));
        }
        self.0
            .push((path.into(), file, data::Identity::from(&stat)));
        Ok((binding, bytes))
    }

    fn check(&self) -> Result<(), OriginError> {
        for (path, fd, id) in &self.0 {
            if !fd
                .metadata()
                .is_ok_and(|stat| data::Identity::from(&stat) == *id)
                || !id.unchanged(path)
            {
                return Err(OriginError::Roster("staging_changed_before_publish"));
            }
        }
        Ok(())
    }
}

fn stage(
    staging: &Path,
    key: &OriginKeyV2,
    inputs: &OriginKeyInputs,
    owner: &OriginOwner,
    gathered: &Gathered,
    stop: &mut dyn FnMut(&str) -> Result<(), OriginError>,
) -> Result<(VerifiedOrigin, StagedFiles), OriginError> {
    let evidence = staging.join(EVIDENCE);
    fs::DirBuilder::new().mode(0o700).create(&evidence)?;
    // std::fs::copy clones on APFS (fclonefileat) and copies elsewhere; the
    // staged verification below re-hashes the result against the v1 binding.
    let binary = staging.join(inputs.profile.tool().executable());
    fs::copy(gathered.root.join(inputs.profile.binary()), &binary)?;
    fs::set_permissions(&binary, fs::Permissions::from_mode(0o500))?;
    fsio::sync_file(&File::open(&binary)?)?;
    let mut entries = Map::new();
    for (role, file) in roles(inputs.profile) {
        let entry = match gathered.files.iter().find(|(r, _, _)| r == role) {
            Some((_, bytes, source)) => {
                create_file(&evidence.join(file), bytes, 0o400)?;
                json!({"file":format!("{EVIDENCE}/{file}"),"sha256":fsio::sha256_label(bytes),"size":bytes.len(),"source_path":path_text(source)})
            }
            None => Value::Null,
        };
        entries.insert((*role).into(), entry);
    }
    fsio::fsync_dir(&evidence)?;
    stop("evidence_copied")?;
    let record = json!({
        "schema": ORIGIN_SCHEMA,
        "contract": ORIGIN_CONTRACT,
        "key": key.as_str(),
        "key_inputs": inputs.to_value(),
        "producer": gathered.producer,
        "binary": {"file": inputs.profile.tool().executable(), "sha256": gathered.binary_sha256, "size": gathered.binary_size},
        "evidence": entries,
        "publication": {"generation": owner.generation, "nonce": owner.nonce},
        "complete": true,
        "effect_class": EFFECT_CLASS,
        "authorization_mode": AUTHORIZATION_MODE,
        "rollback_posture": ROLLBACK_POSTURE,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    });
    let payload = data::encode(&record);
    if payload.len() as u64 > MAX_RECORD {
        return Err(OriginError::RecordInvalid("oversized"));
    }
    create_file(&staging.join(ORIGIN_RECORD), &payload, 0o400)?;
    fsio::fsync_dir(staging)?;
    let mut files = StagedFiles::new(staging, &evidence)?;
    let verified = verify_dir_with(staging, false, |p, limit| files.read(p, limit))?;
    if verified.publication != *owner
        || current(&gathered.root, inputs.profile).ok().as_ref() != Some(&gathered.current)
    {
        return Err(OriginError::ProducerEvidence("changed_during_copy"));
    }
    stop("staged")?;
    Ok((verified, files))
}

/// `None` when the key is unpublished. Never an overwrite:
/// * equal executable bytes are a [`OriginPublication::Hit`] that writes
///   nothing, whether `owner` is the key's current claim or a fenced one;
/// * other bytes write a conflict record only for the key's current claim,
///   which holds the store lock from the claim re-check until the record and
///   the store directory are synced, then fail with [`OriginError::Conflict`];
///   a fenced `owner` fails with [`OriginError::OwnerSuperseded`] and writes
///   nothing;
/// * a key directory that does not verify is [`OriginError::ExistingInvalid`]
///   and writes nothing.
///
/// Must be called without the store lock held (the conflict branch takes it).
fn settle_existing(
    store: &Store,
    key: &OriginKeyV2,
    gathered: &Gathered,
    owner: &OriginOwner,
) -> Result<Option<OriginPublication>, OriginError> {
    match lookup_origin(&store.root, key) {
        Ok(None) => Ok(None),
        Ok(Some(found))
            if found.binary_sha256 == gathered.binary_sha256
                && found.binary_size == gathered.binary_size =>
        {
            Ok(Some(OriginPublication::Hit(found)))
        }
        Ok(Some(found)) => {
            // A published key is never replaced, so `found` stays valid; the
            // lock only fences the record: a superseded owner writes nothing.
            let lock = store.lock()?;
            store.require_current(owner)?;
            let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
            let record = store.root.join(format!("{key}.conflict.{token}.json"));
            let value = json!({
                "schema": CONFLICT_SCHEMA,
                "key": key.as_str(),
                "published": {"origin_digest": found.origin_digest, "binary_sha256": found.binary_sha256, "binary_size": found.binary_size, "producer": found.producer},
                "attempted": {"binary_sha256": gathered.binary_sha256, "binary_size": gathered.binary_size, "producer": gathered.producer, "producer_receipt": gathered.receipt, "claim": {"generation": owner.generation, "nonce": owner.nonce}},
                "overwritten": false,
                "role": "diagnostic_fallback",
                "acceptance_eligible": false,
                "release_proof": false,
                "direct_merge": false,
            });
            create_file(&record, &data::encode(&value), 0o600)?;
            fsio::fsync_dir(&store.root)?;
            drop(lock);
            Err(OriginError::Conflict {
                key: key.clone(),
                record,
            })
        }
        Err(error) => Err(OriginError::ExistingInvalid(Box::new(error))),
    }
}

fn roster(dir: &Path, expected: &BTreeSet<&str>) -> Result<(), OriginError> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(dir).map_err(|_| OriginError::Roster("unreadable"))? {
        let name = entry
            .map_err(|_| OriginError::Roster("unreadable"))?
            .file_name()
            .into_string()
            .map_err(|_| OriginError::Roster("name"))?;
        found.insert(name);
    }
    if found.iter().map(String::as_str).collect::<BTreeSet<_>>() != *expected {
        return Err(OriginError::Roster("entries"));
    }
    Ok(())
}

/// Re-hashes and re-binds a published origin from its own files: the
/// producer checkout is never read.
pub fn verify_origin(origin_dir: &Path) -> Result<VerifiedOrigin, OriginError> {
    verify_dir(origin_dir, true)
}

fn verify_dir(dir: &Path, published: bool) -> Result<VerifiedOrigin, OriginError> {
    verify_dir_with(dir, published, read_file)
}

fn verify_dir_with(
    dir: &Path,
    published: bool,
    mut read: impl FnMut(&Path, u64) -> io::Result<(Value, Vec<u8>)>,
) -> Result<VerifiedOrigin, OriginError> {
    let directory =
        data::Directory::private(dir).map_err(|_| OriginError::Roster("origin_directory"))?;
    let record_path = dir.join(ORIGIN_RECORD);
    if !fsio::lexists(&record_path) {
        return Err(OriginError::RecordMissing);
    }
    let (record_binding, record_bytes) =
        read(&record_path, MAX_RECORD).map_err(|_| OriginError::Roster("origin_record"))?;
    if mode_of(&record_binding) != 0o400 {
        return Err(OriginError::Roster("origin_record_mode"));
    }
    let origin =
        data::unique_json(&record_bytes).map_err(|_| OriginError::RecordInvalid("json"))?;
    if data::encode(&origin) != record_bytes {
        return Err(OriginError::RecordInvalid("encoding"));
    }
    if !keys(&origin, ORIGIN_KEYS)
        || origin["schema"] != ORIGIN_SCHEMA
        || origin["contract"] != ORIGIN_CONTRACT
        || origin["complete"] != true
        || origin["effect_class"] != EFFECT_CLASS
        || origin["authorization_mode"] != AUTHORIZATION_MODE
        || origin["rollback_posture"] != ROLLBACK_POSTURE
        || origin["role"] != "diagnostic_fallback"
        || origin["acceptance_eligible"] != false
        || origin["release_proof"] != false
        || origin["direct_merge"] != false
    {
        return Err(OriginError::RecordInvalid("header"));
    }
    let inputs = OriginKeyInputs::from_value(&origin["key_inputs"])?;
    let key = inputs.key()?;
    if origin["key"] != key.as_str()
        || (published && dir.file_name().and_then(|n| n.to_str()) != Some(key.as_str()))
    {
        return Err(OriginError::KeyMismatch);
    }
    let publication = &origin["publication"];
    let generation = publication["generation"].as_u64().filter(|n| *n > 0);
    let nonce = publication["nonce"].as_str().filter(|s| hex64(s));
    let (Some(generation), Some(nonce)) = (generation, nonce) else {
        return Err(OriginError::RecordInvalid("publication"));
    };
    if !keys(publication, &["generation", "nonce"]) {
        return Err(OriginError::RecordInvalid("publication"));
    }
    let evidence = &origin["evidence"];
    let role_names: Vec<&str> = roles(inputs.profile)
        .iter()
        .map(|(role, _)| *role)
        .collect();
    if !keys(evidence, &role_names) {
        return Err(OriginError::RecordInvalid("evidence"));
    }
    let mut files = BTreeSet::new();
    for (role, file) in roles(inputs.profile) {
        if !evidence[*role].is_null() {
            files.insert(*file);
        } else if *role != "child_receipt" {
            return Err(OriginError::RecordInvalid("evidence"));
        }
    }
    roster(
        dir,
        &BTreeSet::from([ORIGIN_RECORD, inputs.profile.tool().executable(), EVIDENCE]),
    )?;
    data::Directory::private(&dir.join(EVIDENCE))
        .map_err(|_| OriginError::Roster("evidence_directory"))?;
    roster(&dir.join(EVIDENCE), &files)?;
    let binary = &origin["binary"];
    if !keys(binary, &["file", "sha256", "size"])
        || binary["file"] != inputs.profile.tool().executable()
        || !labeled(&binary["sha256"])
        || !binary["size"].as_u64().is_some_and(|n| n > 0)
    {
        return Err(OriginError::RecordInvalid("binary"));
    }
    let binary_path = dir.join(inputs.profile.tool().executable());
    let (binary_binding, _) =
        read(&binary_path, MAX_BINARY).map_err(|_| OriginError::Roster("binary"))?;
    if mode_of(&binary_binding) != 0o500 {
        return Err(OriginError::Roster("binary_mode"));
    }
    if binary_binding["sha256"] != binary["sha256"]
        || binary_binding["identity"]["size"] != binary["size"]
    {
        return Err(OriginError::BinaryMismatch);
    }
    let mut payload = BTreeMap::new();
    for (role, file) in roles(inputs.profile) {
        let entry = &evidence[*role];
        if entry.is_null() {
            continue;
        }
        if !keys(entry, &["file", "sha256", "size", "source_path"])
            || entry["file"] != format!("{EVIDENCE}/{file}")
            || !labeled(&entry["sha256"])
            || entry["size"].as_u64().is_none()
            || entry["source_path"].as_str().is_none()
        {
            return Err(OriginError::RecordInvalid("evidence"));
        }
        let (binding, bytes) = read(&dir.join(EVIDENCE).join(file), MAX_EVIDENCE)
            .map_err(|_| OriginError::Roster("evidence_file"))?;
        if mode_of(&binding) != 0o400 {
            return Err(OriginError::Roster("evidence_mode"));
        }
        if binding["sha256"] != entry["sha256"] || binding["identity"]["size"] != entry["size"] {
            return Err(OriginError::EvidenceMismatch(*role));
        }
        payload.insert(*role, bytes);
    }
    bind(&origin, &inputs, &payload)?;
    if !directory.unchanged() {
        return Err(OriginError::Roster("origin_directory_changed"));
    }
    let identity = &binary_binding["identity"];
    Ok(VerifiedOrigin {
        dir: dir.into(),
        key: key.clone(),
        inputs,
        origin_digest: fsio::sha256_label(&record_bytes),
        binary_path,
        binary_sha256: binary["sha256"].as_str().unwrap_or("").into(),
        binary_size: binary["size"].as_u64().unwrap_or(0),
        binary_device: identity["dev"].as_u64().unwrap_or(0),
        binary_inode: identity["ino"].as_u64().unwrap_or(0),
        producer: origin["producer"].clone(),
        publication: OriginOwner {
            key,
            generation,
            nonce: nonce.into(),
        },
    })
}

/// The bindings v1 established, re-derived from the preserved bytes only.
fn bind(
    origin: &Value,
    inputs: &OriginKeyInputs,
    payload: &BTreeMap<&str, Vec<u8>>,
) -> Result<(), OriginError> {
    use OriginError::Binding;
    let part = |role: &str| {
        payload
            .get(role)
            .ok_or(OriginError::RecordInvalid("evidence"))
    };
    let (terminal_bytes, result_bytes) = (part("terminal")?, part("result")?);
    let (record_bytes, stamp_bytes) = (part("materialization")?, part("stamp")?);
    let terminal = data::unique_json(terminal_bytes).map_err(|_| Binding("terminal_json"))?;
    let result = data::unique_json(result_bytes).map_err(|_| Binding("result_json"))?;
    let record = data::unique_json(record_bytes).map_err(|_| Binding("materialization_json"))?;
    let stamp = data::unique_json(stamp_bytes).map_err(|_| Binding("stamp_json"))?;
    if data::encode(&record) != *record_bytes || data::encode(&stamp) != *stamp_bytes {
        return Err(Binding("record_encoding"));
    }
    if !keys(&record, MATERIALIZATION_V1_KEYS)
        || record["schema"] != "kagiroi.build_flight_broker.prebuilt_xtask_materialization.v1"
        || record["contract"] != "BuildFlightBrokerV1.PrebuiltXtaskMaterializationV1"
        || record["complete"] != true
        || record["acceptance_eligible"] != false
        || record["release_proof"] != false
    {
        return Err(Binding("materialization_record"));
    }
    let receipt = &record["producer_receipt"];
    if *receipt != stamp {
        return Err(Binding("stamp_receipt"));
    }
    if !keys(receipt, PRODUCER_KEYS)
        || receipt["schema"] != inputs.profile.stamp_schema()
        || receipt["contract"] != inputs.profile.stamp_contract()
        || receipt["complete"] != true
        || receipt["acceptance_eligible"] != false
        || receipt["release_proof"] != false
    {
        return Err(Binding("producer_receipt"));
    }
    let action = receipt["build_action_id"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or(Binding("producer_receipt"))?;
    let profile = inputs.profile;
    let base = receipt["source_generation"]
        .as_str()
        .and_then(|s| s.strip_prefix("sha256:"))
        .filter(|s| hex64(s))
        .ok_or(Binding("producer_base_generation"))?;
    if receipt["binary_path"] != profile.binary() {
        return Err(Binding("producer_profile"));
    }

    let binary = &origin["binary"];
    if receipt["binary_sha256"] != binary["sha256"] || receipt["binary_size"] != binary["size"] {
        return Err(Binding("producer_binary"));
    }
    let (held_binary, held_stamp) = (&record["binary_binding"], &record["stamp_binding"]);
    if held_binary["sha256"] != binary["sha256"]
        || held_binary["identity"]["size"] != binary["size"]
    {
        return Err(Binding("materialization_binary"));
    }
    if held_stamp["sha256"] != fsio::sha256_label(stamp_bytes)
        || held_stamp["identity"]["size"] != stamp_bytes.len() as u64
    {
        return Err(Binding("materialization_stamp"));
    }
    if receipt["broker_terminal_digest"] != fsio::sha256_label(terminal_bytes) {
        return Err(Binding("terminal_digest"));
    }
    let epoch = terminal["lease_epoch"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or(Binding("owner_terminal"))?;
    let nonce = terminal["owner_nonce"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or(Binding("owner_terminal"))?;
    if terminal["schema"] != "kagiroi.build_flight_broker.terminal.v2"
        || terminal["contract"] != "BuildFlightBrokerTerminalV2"
        || terminal["role"] != "owner"
        || terminal["complete"] != true
        || terminal["action_id"] != action
        || terminal["source_generation"] != base
        || terminal["verdict"]
            != json!({"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
        || terminal["acceptance_eligible"] != false
        || terminal["release_proof"] != false
    {
        return Err(Binding("owner_terminal"));
    }
    let owner = format!("{OWNER_BASE}/{action}/{epoch}.{nonce}");
    if receipt["broker_terminal_path"] != format!("{owner}/terminal.json") {
        return Err(Binding("terminal_path"));
    }
    if receipt["owner_episode_digest"]
        != fsio::sha256_label(format!("{action}\0{epoch}\0{nonce}\0").as_bytes())
    {
        return Err(Binding("owner_episode"));
    }
    if terminal["owner_artifacts"]["result_digest"] != fsio::sha256_label(result_bytes) {
        return Err(Binding("result_digest"));
    }
    if result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["action_identity"]["digest"] != action
        || result["action_identity"]["execution_class"] != "authority-free-local-diagnostic"
        || result["request_metadata"]["execution_class"] != "authority-free-local-diagnostic"
        || result["source_generation"]["before"] != base
        || result["source_generation"]["stable"] != true
        || result["child_receipt"]["verified"] != true
        || result["status"] != "done"
        || result["blocked"] != false
    {
        return Err(Binding("owner_result"));
    }
    if result["command"] != json!(profile.command()) {
        return Err(Binding("producer_command"));
    }
    if result["action_identity"]["semantic_env_digest"] != inputs.semantic_env_digest.as_str() {
        return Err(Binding("semantic_env"));
    }
    let child_digest = result["child_receipt"]["digest"]
        .as_str()
        .filter(|s| hex64(s))
        .ok_or(Binding("child_receipt_digest"))?;
    if receipt["child_receipt_digest"] != format!("sha256:{child_digest}") {
        return Err(Binding("child_receipt_digest"));
    }
    if let Some(child) = payload.get("child_receipt") {
        if fsio::sha256_hex(child) != child_digest {
            return Err(Binding("child_receipt_bytes"));
        }
    }
    // Provenance paths: compared as text, never opened.
    let checkout = origin["producer"]["source_checkout"]
        .as_str()
        .filter(|s| absolute_text(s))
        .ok_or(Binding("source_checkout"))?;
    let owner_dir = format!("{checkout}/{owner}");
    let child_path = result["child_receipt"]["path"].as_str().unwrap_or("");
    let evidence = &origin["evidence"];
    for (role, path) in [
        ("terminal", format!("{owner_dir}/terminal.json")),
        ("result", format!("{owner_dir}/result.json")),
        ("materialization", format!("{owner_dir}/{RECORD}")),
        ("stamp", format!("{checkout}/{}", profile.stamp())),
        ("inputs", format!("{owner_dir}/{}", inputs::RECORD)),
        ("child_receipt", child_path.to_owned()),
        (
            "entry_lock",
            format!(
                "{checkout}/{}",
                crate::entry_lock::Contract::compiled()
                    .map(|c| c.lock)
                    .unwrap_or_default()
            ),
        ),
    ] {
        if !evidence[role].is_null() && evidence[role]["source_path"] != path {
            return Err(Binding("source_paths"));
        }
    }
    if terminal["owner_artifacts"]["result_path"] != format!("{owner_dir}/result.json")
        || held_binary["path"] != format!("{checkout}/{}", profile.binary())
        || held_stamp["path"] != format!("{checkout}/{}", profile.stamp())
        || (payload.contains_key("child_receipt")
            && Path::new(child_path).parent()
                != Some(Path::new(&format!("{checkout}/{CHILD_RECEIPTS}"))))
    {
        return Err(Binding("source_paths"));
    }
    // The sealed producer inputs bind this terminal, result, materialization,
    // stamp and executable, and are the key's toolchain.
    let materialization = json!({"path": format!("{owner_dir}/{RECORD}"), "sha256": fsio::sha256_label(record_bytes)});
    let expected = inputs::producer(
        action,
        epoch,
        nonce,
        receipt,
        &result["action_identity"]["semantic_env_digest"],
        &materialization,
        &fsio::sha256_label(stamp_bytes),
    );
    let toolchain = inputs::bind(part("inputs")?, &expected).map_err(Binding)?;
    if toolchain != inputs.toolchain {
        return Err(Binding("inputs_toolchain_key"));
    }
    let producer = json!({
        "source_checkout": checkout,
        "build_action_id": action,
        "lease_epoch": epoch,
        "owner_nonce": nonce,
        "owner_episode_digest": receipt["owner_episode_digest"],
        "source_generation": receipt["source_generation"],
        "materialization_generation": record["generation"],
        "child_receipt_preserved": payload.contains_key("child_receipt"),
    });
    if origin["producer"] != producer {
        return Err(Binding("origin_producer"));
    }
    // The preserved dep-info, read against the producer checkout's recorded
    // path, names exactly the files of the key's input identity.
    let producer_root = origin["producer"]["source_checkout"]
        .as_str()
        .map(Path::new)
        .ok_or(Binding("producer_checkout"))?;
    let listed: Option<Vec<String>> = inputs.input_identity.manifest["depinfo_files"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });
    if identity::depinfo_files(producer_root, part("depinfo")?).ok() != listed {
        return Err(Binding("input_identity_depinfo"));
    }
    if profile.tool() == super::ToolKind::BrokerEntry {
        entry_lock_binds(
            producer_root,
            part("entry_lock")?,
            &binary["sha256"],
            &binary["size"],
        )
        .map_err(Binding)?;
    }
    Ok(())
}

/// Removes, under the store lock, the staging directories of superseded
/// claims (`.staging.<key>.<gen>.<nonce>` whose key has a newer claim).
/// Such an owner is fenced and can never publish, so its staging is garbage
/// whether it crashed or still runs. The current claimant's staging (it may
/// be live), malformed names and anything not a private directory are kept.
/// `owner` must itself be current: a fenced caller does not mutate the store.
/// Returns the removed paths.
pub fn collect_stale_staging(
    store_root: &Path,
    owner: &OriginOwner,
) -> Result<Vec<PathBuf>, OriginError> {
    let store = Store::open(store_root)?;
    let _lock = store.lock()?;
    store.require_current(owner)?;
    let mut removed = Vec::new();
    for entry in fs::read_dir(&store.root)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some(rest) = name.strip_prefix(STAGING_PREFIX) else {
            continue;
        };
        let parts: Vec<&str> = rest.split('.').collect();
        let [key, generation, nonce] = parts.as_slice() else {
            continue;
        };
        let generation = match generation.parse::<u64>() {
            Ok(n)
                if hex64(key) && hex64(nonce) && generation.bytes().all(|b| b.is_ascii_digit()) =>
            {
                n
            }
            _ => continue,
        };
        let Some(claim) = store.read_claim(key)? else {
            continue;
        };
        if generation >= claim.generation {
            continue;
        }
        let path = entry.path();
        if data::Directory::private(&path).is_err() {
            continue;
        }
        fs::remove_dir_all(&path)?;
        removed.push(path);
    }
    if !removed.is_empty() {
        fsio::fsync_dir(&store.root)?;
    }
    Ok(removed)
}

/// A consumer placement's use of an origin: which checkout, under which
/// local owner lease. One pin per consumer checkout and key; collection of
/// the key refuses while any pin exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OriginPin {
    pub key: OriginKeyV2,
    pub checkout_root: PathBuf,
    pub checkout_device: u64,
    pub checkout_inode: u64,
    pub owner: LocalOwner,
}
impl OriginPin {
    fn value(&self) -> Value {
        json!({
            "schema": PIN_SCHEMA,
            "key": self.key.as_str(),
            "consumer": {"checkout_root": path_text(&self.checkout_root), "device": self.checkout_device, "inode": self.checkout_inode},
            "lease_epoch": self.owner.lease_epoch,
            "owner_nonce": self.owner.owner_nonce,
        })
    }
    fn from_value(value: &Value, key: &OriginKeyV2) -> Option<Self> {
        let consumer = &value["consumer"];
        let root = consumer["checkout_root"]
            .as_str()
            .filter(|s| absolute_text(s))?;
        let pin = Self {
            key: key.clone(),
            checkout_root: PathBuf::from(root),
            checkout_device: consumer["device"].as_u64()?,
            checkout_inode: consumer["inode"].as_u64().filter(|n| *n > 0)?,
            owner: LocalOwner {
                lease_epoch: value["lease_epoch"].as_u64().filter(|n| *n > 0)?,
                owner_nonce: value["owner_nonce"].as_str().filter(|s| hex64(s))?.into(),
            },
        };
        (keys(
            value,
            &["schema", "key", "consumer", "lease_epoch", "owner_nonce"],
        ) && keys(consumer, &["checkout_root", "device", "inode"])
            && pin.value() == *value)
            .then_some(pin)
    }
}
fn pin_path(store: &Store, key: &OriginKeyV2, checkout_root: &Path) -> PathBuf {
    let consumer = fsio::sha256_hex(checkout_root.as_os_str().as_encoded_bytes());
    store
        .root
        .join(PINS)
        .join(key.as_str())
        .join(format!("{consumer}.json"))
}
fn read_pin_at(path: &Path, key: &OriginKeyV2) -> Result<Option<OriginPin>, OriginError> {
    if !fsio::lexists(path) {
        return Ok(None);
    }
    let blob =
        data::Blob::read(path, 4096, Some(0o600)).map_err(|_| OriginError::Pin("invalid"))?;
    let value = blob.json().map_err(|_| OriginError::Pin("invalid"))?;
    match OriginPin::from_value(&value, key) {
        Some(pin) if blob.bytes == data::encode(&value) => Ok(Some(pin)),
        _ => Err(OriginError::Pin("invalid")),
    }
}

/// Writes `pin` under the store lock while its key is published (a placement
/// pins before it clones). It replaces only this consumer's own earlier pin
/// of the key, and only one of an older owner of the same checkout (a lower
/// lease epoch) or of a checkout that is no longer there at that path (another
/// device/inode): an older owner that resumes, or the cleanup of its failed
/// placement, can never replace or remove a newer owner's pin
/// ([`OriginError::Pin`]`("superseded")`). Returns the pin's path.
pub fn pin_origin(store_root: &Path, pin: &OriginPin) -> Result<PathBuf, OriginError> {
    if !absolute_text(&path_text(&pin.checkout_root)) || !hex64(&pin.owner.owner_nonce) {
        return Err(OriginError::Pin("invalid"));
    }
    let store = Store::open(store_root)?;
    let _lock = store.lock()?;
    if !fsio::lexists(&store.root.join(pin.key.as_str()).join(ORIGIN_RECORD)) {
        return Err(OriginError::Missing);
    }
    let path = pin_path(&store, &pin.key, &pin.checkout_root);
    let existing = read_pin_at(&path, &pin.key)?;
    if existing.as_ref() == Some(pin) {
        return Ok(path);
    }
    if let Some(existing) = existing
        && existing != *pin
        && (existing.checkout_device, existing.checkout_inode)
            == (pin.checkout_device, pin.checkout_inode)
        && existing.owner.lease_epoch >= pin.owner.lease_epoch
    {
        return Err(OriginError::Pin("superseded"));
    }
    let directory = path.parent().unwrap();
    for directory in [directory.parent().unwrap(), directory] {
        match fs::DirBuilder::new().mode(0o700).create(directory) {
            Ok(()) => fsio::fsync_dir(directory.parent().unwrap())?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        data::Directory::private(directory).map_err(|_| OriginError::Store("pins_not_private"))?;
    }
    let token = hostproc::random_hex(16).ok_or(OriginError::Store("nonce_unavailable"))?;
    let staged = directory.join(format!(".pin.{token}"));
    create_file(&staged, &data::encode(&pin.value()), 0o600)?;
    if let Err(error) = fs::rename(&staged, &path) {
        let _ = fs::remove_file(&staged);
        return Err(error.into());
    }
    fsio::fsync_dir(directory)?;
    Ok(path)
}

/// The pin `checkout_root` holds on `key`: `None` when absent,
/// [`OriginError::Pin`]`("invalid")` when it is not exactly a pin of `key`.
pub fn read_pin(
    store_root: &Path,
    key: &OriginKeyV2,
    checkout_root: &Path,
) -> Result<Option<OriginPin>, OriginError> {
    let store = Store {
        root: store_root.into(),
    };
    read_pin_at(&pin_path(&store, key, checkout_root), key)
}

/// Removes the consumer's pin when it is exactly `pin` (a later placement's
/// pin of the same checkout is kept). Returns whether a pin was removed.
pub fn release_pin(store_root: &Path, pin: &OriginPin) -> Result<bool, OriginError> {
    let store = Store::open(store_root)?;
    let _lock = store.lock()?;
    let path = pin_path(&store, &pin.key, &pin.checkout_root);
    if read_pin_at(&path, &pin.key)?.as_ref() != Some(pin) {
        return Ok(false);
    }
    fs::remove_file(&path)?;
    fsio::fsync_dir(path.parent().unwrap())?;
    Ok(true)
}

/// What a consumer observed of its own checkout and placed executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsumerObservation {
    pub checkout_root: PathBuf,
    pub checkout_device: u64,
    pub checkout_inode: u64,
    /// `sourcegen::clean_head_generation` of the consumer (64 hex), taken
    /// before any candidate is applied.
    pub clean_base_generation: String,
    pub profile: Profile,
    pub binary_sha256: String,
    pub binary_size: u64,
    pub binary_device: u64,
    pub binary_inode: u64,
}

/// The local owner that seals a consumer binding: the consumer flight's lease
/// epoch and owner nonce (its owner directory is `<epoch>.<nonce>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalOwner {
    pub lease_epoch: u64,
    pub owner_nonce: String,
}

/// Reads the consumer's placed executable with the v1 file checks (canonical
/// path, one link, owned, not group/other writable) and its checkout identity.
pub fn observe_consumer(
    checkout_root: &Path,
    profile: Profile,
    clean_base_generation: &str,
) -> Result<ConsumerObservation, OriginError> {
    let invalid = OriginError::Materialization;
    if !hex64(clean_base_generation) {
        return Err(invalid("consumer_base_generation"));
    }
    if fs::canonicalize(checkout_root).ok().as_deref() != Some(checkout_root) {
        return Err(invalid("consumer_checkout"));
    }
    let checkout = fs::symlink_metadata(checkout_root)?;
    if !checkout.is_dir() {
        return Err(invalid("consumer_checkout"));
    }
    let (binding, _) = read_file(&checkout_root.join(profile.binary()), MAX_BINARY)
        .map_err(|_| invalid("consumer_binary"))?;
    let identity = &binding["identity"];
    if mode_of(&binding) & 0o100 == 0 {
        return Err(invalid("consumer_binary"));
    }
    Ok(ConsumerObservation {
        checkout_root: checkout_root.into(),
        checkout_device: checkout.dev(),
        checkout_inode: checkout.ino(),
        clean_base_generation: clean_base_generation.into(),
        profile,
        binary_sha256: binding["sha256"].as_str().unwrap_or("").into(),
        binary_size: identity["size"].as_u64().unwrap_or(0),
        binary_device: identity["dev"].as_u64().unwrap_or(0),
        binary_inode: identity["ino"].as_u64().unwrap_or(0),
    })
}

/// The PrebuiltXtaskMaterializationV2 record a consumer seals for `origin`.
/// It references the origin; it never rewrites the origin's generation or
/// paths as the consumer's.
pub fn materialization_v2(
    origin: &VerifiedOrigin,
    consumer: &ConsumerObservation,
    owner: &LocalOwner,
) -> Value {
    json!({
        "schema": MATERIALIZATION_V2_SCHEMA,
        "contract": MATERIALIZATION_V2_CONTRACT,
        "origin": {"key": origin.key.as_str(), "origin_digest": origin.origin_digest, "binary_sha256": origin.binary_sha256, "binary_size": origin.binary_size},
        "consumer": {"checkout_root": path_text(&consumer.checkout_root), "device": consumer.checkout_device, "inode": consumer.checkout_inode},
        "base_source_generation": format!("sha256:{}", consumer.clean_base_generation),
        "input_identity": origin.inputs.input_identity.digest,
        "local_binary": {"path": consumer.profile.binary(), "sha256": consumer.binary_sha256, "size": consumer.binary_size, "device": consumer.binary_device, "inode": consumer.binary_inode},
        "publication_owner": {"lease_epoch": owner.lease_epoch, "owner_nonce": owner.owner_nonce},
        "runtime_context_version": RUNTIME_CONTEXT_VERSION,
        "complete": true,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    })
}

/// A consumer binding is valid only for this verified origin, this
/// consumer's observed checkout and clean base, and the observed local
/// executable: the origin's bytes under the consumer's own single-link inode.
pub fn validate_materialization_v2(
    record: &Value,
    origin: &VerifiedOrigin,
    consumer: &ConsumerObservation,
) -> Result<(), OriginError> {
    let invalid = OriginError::Materialization;
    if !keys(record, MATERIALIZATION_V2_KEYS)
        || record["schema"] != MATERIALIZATION_V2_SCHEMA
        || record["contract"] != MATERIALIZATION_V2_CONTRACT
        || record["complete"] != true
        || record["role"] != "diagnostic_fallback"
        || record["acceptance_eligible"] != false
        || record["release_proof"] != false
        || record["direct_merge"] != false
    {
        return Err(invalid("header"));
    }
    if record["runtime_context_version"] != RUNTIME_CONTEXT_VERSION {
        return Err(invalid("runtime_context_version"));
    }
    if record["origin"]
        != json!({"key": origin.key.as_str(), "origin_digest": origin.origin_digest, "binary_sha256": origin.binary_sha256, "binary_size": origin.binary_size})
    {
        return Err(invalid("origin"));
    }
    // The consumer's own clean base when it placed: its HEAD is unchanged
    // since its checkout hashed to the origin's input identity.
    if record["base_source_generation"] != format!("sha256:{}", consumer.clean_base_generation) {
        return Err(invalid("base_source_generation"));
    }
    if record["input_identity"] != origin.inputs.input_identity.digest.as_str() {
        return Err(invalid("input_identity"));
    }
    if consumer.profile != origin.inputs.profile {
        return Err(invalid("profile"));
    }
    if record["consumer"]
        != json!({"checkout_root": path_text(&consumer.checkout_root), "device": consumer.checkout_device, "inode": consumer.checkout_inode})
    {
        return Err(invalid("consumer"));
    }
    if consumer.binary_sha256 != origin.binary_sha256
        || consumer.binary_size != origin.binary_size
        || record["local_binary"]
            != json!({"path": consumer.profile.binary(), "sha256": consumer.binary_sha256, "size": consumer.binary_size, "device": consumer.binary_device, "inode": consumer.binary_inode})
    {
        return Err(invalid("local_binary"));
    }
    if (consumer.binary_device, consumer.binary_inode)
        == (origin.binary_device, origin.binary_inode)
    {
        return Err(invalid("shares_origin_inode"));
    }
    let owner = &record["publication_owner"];
    if !keys(owner, &["lease_epoch", "owner_nonce"])
        || !owner["lease_epoch"].as_u64().is_some_and(|n| n > 0)
        || !owner["owner_nonce"].as_str().is_some_and(hex64)
    {
        return Err(invalid("publication_owner"));
    }
    Ok(())
}

#[cfg(test)]
#[path = "origin_tests.rs"]
mod tests;

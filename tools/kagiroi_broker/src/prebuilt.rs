//! PrebuiltXtaskProducerV1 / PrebuiltXtaskMaterializationV1.
//!
//! The mutable executable and stamp are usable only when they equal a sealed
//! owner materialization. An owner terminal alone is not a completed producer.
//! These host records carry no guest admission or acceptance authority.

use crate::bounded_payload_hash::Hasher;
use crate::fsio::{self, BindingIdentity};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;

pub mod broker_entry;
pub mod identity;
pub mod inputs;
pub mod origin;
pub mod placement;
pub mod prejoin;
pub mod publication;
pub mod route;

pub const RECORD: &str = "prebuilt-xtask-materialization.json";
pub const STAGE: &str = ".prebuilt-xtask-materialization.write.json";
pub const LINK_STAGE: &str = ".prebuilt-xtask-materialization.stage.json";
const MAX_GENERATION: u64 = 4096;
const MAX_DEPTH: usize = 128;
const MAX_NODES: usize = 4096;
const PRODUCER_KEYS: &[&str] = &[
    "schema",
    "contract",
    "source_generation",
    "binary_path",
    "binary_sha256",
    "binary_size",
    "build_action_id",
    "owner_episode_digest",
    "child_receipt_digest",
    "broker_terminal_path",
    "broker_terminal_digest",
    "complete",
    "acceptance_eligible",
    "release_proof",
];

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn keys(value: &Value, names: &[&str]) -> bool {
    value
        .as_object()
        .is_some_and(|v| v.len() == names.len() && names.iter().all(|k| v.contains_key(*k)))
}
fn hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn labeled(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|v| v.strip_prefix("sha256:"))
        .is_some_and(hex64)
}
fn bytes(value: &Value) -> Vec<u8> {
    let mut bytes = fsio::canonical_json(value).into_bytes();
    bytes.push(b'\n');
    bytes
}

/// A finite tool family. An executable path, Cargo graph and stamp from one
/// family never authorize another family, even if binary bytes happen to match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Xtask,
    DevController,
    /// The standard broker entry (Issue #195). Its producer is the exact
    /// Cargo build of the `broker-entry` profile; its consumer is the
    /// checkout's standard entry (`out/broker/bin`), placed only by
    /// [`broker_entry`], never by a flight's own route.
    BrokerEntry,
}
impl ToolKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Xtask => "xtask",
            Self::DevController => "dev_controller",
            Self::BrokerEntry => "broker_entry",
        }
    }
    pub fn package(self) -> &'static str {
        match self {
            Self::Xtask => "xtask",
            Self::DevController => "kagiroi_dev_controller",
            Self::BrokerEntry => "kagiroi_broker",
        }
    }
    pub fn executable(self) -> &'static str {
        match self {
            Self::Xtask => "xtask",
            Self::DevController => "kagiroi-dev-controller",
            Self::BrokerEntry => "kagiroi-broker",
        }
    }
    /// The recorded `tool_kind` of a manifest or key: absent for the v1
    /// xtask family.
    pub fn from_recorded(value: &Value) -> Option<Self> {
        match value.as_str() {
            Some("dev_controller") => Some(Self::DevController),
            Some("broker_entry") => Some(Self::BrokerEntry),
            None if value.is_null() => Some(Self::Xtask),
            _ => None,
        }
    }
}

/// The native host target the broker entry is built for: the target this
/// broker itself was compiled for (the installer's `rustc -vV` host). A host
/// outside this finite list has no BrokerEntry profile at all.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub const BROKER_ENTRY_TARGET: Option<&str> = Some("aarch64-apple-darwin");
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
pub const BROKER_ENTRY_TARGET: Option<&str> = Some("x86_64-apple-darwin");
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub const BROKER_ENTRY_TARGET: Option<&str> = Some("aarch64-unknown-linux-gnu");
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub const BROKER_ENTRY_TARGET: Option<&str> = Some("x86_64-unknown-linux-gnu");
#[cfg(not(any(
    all(
        target_os = "macos",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ),
    all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
)))]
pub const BROKER_ENTRY_TARGET: Option<&str> = None;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const BROKER_ENTRY_BINARY: &str = "out/cargo/aarch64-apple-darwin/broker-entry/kagiroi-broker";
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
const BROKER_ENTRY_BINARY: &str = "out/cargo/x86_64-apple-darwin/broker-entry/kagiroi-broker";
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const BROKER_ENTRY_BINARY: &str = "out/cargo/aarch64-unknown-linux-gnu/broker-entry/kagiroi-broker";
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const BROKER_ENTRY_BINARY: &str = "out/cargo/x86_64-unknown-linux-gnu/broker-entry/kagiroi-broker";
#[cfg(not(any(
    all(
        target_os = "macos",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ),
    all(
        target_os = "linux",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
)))]
const BROKER_ENTRY_BINARY: &str = "";
/// With `--target`, Cargo builds host units (build scripts, proc macros)
/// under the profile directory without the triple.
pub const BROKER_ENTRY_HOST_DIR: &str = "out/cargo/broker-entry";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    Debug,
    /// The clean live cycle owner, separate from Cargo integration-test executables.
    XtaskController,
    Release,
    /// The controller's dedicated `controller` profile (#195 R1): dev's
    /// opt-level, debug assertions, overflow checks, panic and package
    /// overrides, with no debuginfo, split objects or incremental state in
    /// the whole build. Its own Cargo directory `out/cargo/controller`.
    ControllerDebug,
    ControllerRelease,
    /// The standard broker entry's dedicated native profile.
    BrokerEntry,
}
impl Profile {
    pub const ALL: [Self; 6] = [
        Self::Debug,
        Self::XtaskController,
        Self::Release,
        Self::ControllerDebug,
        Self::ControllerRelease,
        Self::BrokerEntry,
    ];
    /// The profiles of this host: BrokerEntry only with a known native
    /// target.
    pub fn available() -> impl Iterator<Item = Self> {
        Self::ALL
            .into_iter()
            .filter(|p| *p != Self::BrokerEntry || BROKER_ENTRY_TARGET.is_some())
    }
    pub fn detect(command: &[Vec<u8>]) -> Option<Self> {
        Self::available().find(|p| {
            command
                .iter()
                .map(Vec::as_slice)
                .eq(p.command().iter().map(|s| s.as_bytes()))
        })
    }
    pub fn tool(self) -> ToolKind {
        match self {
            Self::Debug | Self::XtaskController | Self::Release => ToolKind::Xtask,
            Self::ControllerDebug | Self::ControllerRelease => ToolKind::DevController,
            Self::BrokerEntry => ToolKind::BrokerEntry,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "debug",
            Self::XtaskController | Self::ControllerDebug => "controller",
            Self::Release | Self::ControllerRelease => "release",
            Self::BrokerEntry => "broker-entry",
        }
    }
    pub fn from_parts(tool: &str, profile: &str) -> Option<Self> {
        Self::available().find(|p| p.tool().name() == tool && p.name() == profile)
    }
    /// The exact producer argv. BrokerEntry is the `cargo install` of
    /// `scripts/kagiroi_broker_install.py` as a plain build: the same
    /// committed `[profile.broker-entry]`, native target and feature, with
    /// no install root (the running entry is never overwritten) and no
    /// inline `--config` (the broker refuses inline config; the installer
    /// checks the compiled fingerprint against the same contract).
    pub fn command(self) -> Vec<&'static str> {
        if self == Self::BrokerEntry {
            return vec![
                "cargo",
                "build",
                "--locked",
                "--package",
                "kagiroi_broker",
                "--bin",
                "kagiroi-broker",
                "--profile",
                "broker-entry",
                "--target",
                BROKER_ENTRY_TARGET.unwrap_or(""),
                "--features",
                "standard-entry",
            ];
        }
        let mut command = vec!["cargo", "build"];
        if self.name() == "release" {
            command.push("--release");
        }
        command.extend([
            "--package",
            self.tool().package(),
            "--bin",
            self.tool().executable(),
        ]);
        if matches!(self, Self::XtaskController | Self::ControllerDebug) {
            command.extend(["--profile", "controller"]);
        }
        command
    }
    pub const fn binary(self) -> &'static str {
        match self {
            Self::Debug => "out/cargo/debug/xtask",
            Self::XtaskController => "out/cargo/controller/xtask",
            Self::Release => "out/cargo/release/xtask",
            Self::ControllerDebug => "out/cargo/controller/kagiroi-dev-controller",
            Self::ControllerRelease => "out/cargo/release/kagiroi-dev-controller",
            Self::BrokerEntry => BROKER_ENTRY_BINARY,
        }
    }
    pub(crate) fn from_binary(value: &Value) -> io::Result<Self> {
        Self::available()
            .find(|p| value == p.binary())
            .ok_or_else(|| invalid("prebuilt_materialization_binary_invalid"))
    }
    pub fn stamp_schema(self) -> &'static str {
        match self.tool() {
            ToolKind::Xtask => "kagiroi.build_flight_broker.prebuilt_xtask_producer.v1",
            ToolKind::DevController => {
                "kagiroi.build_flight_broker.prebuilt_dev_controller_producer.v1"
            }
            ToolKind::BrokerEntry => {
                "kagiroi.build_flight_broker.prebuilt_broker_entry_producer.v1"
            }
        }
    }
    pub fn stamp_contract(self) -> &'static str {
        match self.tool() {
            ToolKind::Xtask => "BuildFlightBrokerV1.PrebuiltXtaskProducerV1",
            ToolKind::DevController => "BuildFlightBrokerV1.PrebuiltDevControllerProducerV1",
            ToolKind::BrokerEntry => "BuildFlightBrokerV1.PrebuiltBrokerEntryProducerV1",
        }
    }
    fn stamp(self) -> String {
        format!("{}.kagiroi-build-receipt.json", self.binary())
    }
}

fn identity(m: &fs::Metadata) -> Value {
    json!(BindingIdentity::from(m))
}

/// The exact file binding used by the existing embedded Python reader. Large
/// executable bytes are hashed as a stream rather than kept in the DAG cache.
fn read_file(path: &Path, maximum: u64) -> io::Result<(Value, Vec<u8>)> {
    read_file_until(path, maximum, u64::MAX)
}
fn check_deadline(deadline: u64) -> io::Result<()> {
    if crate::hostproc::monotonic_ms() >= deadline {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "prebuilt_publication_deadline",
        ));
    }
    Ok(())
}
fn read_file_until(path: &Path, maximum: u64, deadline: u64) -> io::Result<(Value, Vec<u8>)> {
    let (binding, payload, _) = read_open_file_until(path, maximum, deadline)?;
    Ok((binding, payload))
}

/// Return the very descriptor used to compute the binding when publication
/// must keep the inode alive between verification and its final edge.
fn read_open_file_until(
    path: &Path,
    maximum: u64,
    deadline: u64,
) -> io::Result<(Value, Vec<u8>, File)> {
    check_deadline(deadline)?;
    if !path.is_absolute() || fs::canonicalize(path)?.as_os_str() != path.as_os_str() {
        return Err(invalid("prebuilt_canonical_file_required"));
    }
    for parent in path.ancestors().skip(1) {
        let m = fs::symlink_metadata(parent)?;
        if !m.is_dir() || m.file_type().is_symlink() {
            return Err(invalid("prebuilt_parent_invalid"));
        }
    }
    let before = fs::symlink_metadata(path)?;
    // SAFETY: geteuid has no preconditions or process-global effects.
    if !before.is_file()
        || before.nlink() != 1
        || before.uid() != unsafe { libc::geteuid() }
        || before.mode() & 0o022 != 0
        || before.len() == 0
        || before.len() > maximum
    {
        return Err(invalid("prebuilt_file_identity_invalid"));
    }
    // O_NONBLOCK: a FIFO swapped in after the check never makes the open
    // wait; the identity of the opened descriptor is compared below.
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(invalid("prebuilt_file_identity_invalid"));
    }
    let mut hash = Hasher::new()?;
    let mut payload = Vec::new();
    let mut size = 0u64;
    let mut buffer = [0u8; 65536];
    loop {
        check_deadline(deadline)?;
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > maximum {
            return Err(invalid("prebuilt_file_oversized"));
        }
        hash.update(&buffer[..n])?;
        if maximum <= 16 << 20 {
            payload.extend_from_slice(&buffer[..n]);
        }
    }
    let after = file.metadata()?;
    let named = fs::symlink_metadata(path)?;
    let id = BindingIdentity::from(&before);
    if size != before.len()
        || [opened, after, named]
            .iter()
            .any(|m| m.nlink() != 1 || BindingIdentity::from(m) != id)
    {
        return Err(invalid("prebuilt_file_changed"));
    }
    Ok((
        json!({"path":path,"identity":id,"sha256":format!("sha256:{}",hex::encode(hash.finalize()?))}),
        payload,
        file,
    ))
}
fn record(path: &Path, maximum: u64) -> io::Result<(Value, Value)> {
    let (binding, payload) = read_file(path, maximum)?;
    let value: Value =
        serde_json::from_slice(&payload).map_err(|_| invalid("prebuilt_json_invalid"))?;
    if binding["identity"]["mode"].as_u64().unwrap_or(0) & 0o7777 != 0o600
        || bytes(&value) != payload
    {
        return Err(invalid("prebuilt_record_mode_or_encoding_invalid"));
    }
    Ok((binding, value))
}
/// Owner TerminalV2 / result.json keep their established serialization. The
/// byte digest binds them; canonical JSON is required only for the producer
/// stamp and materialization record introduced by this contract.
fn document(path: &Path, maximum: u64) -> io::Result<(Value, Value)> {
    let (binding, payload) = read_file(path, maximum)?;
    let value =
        serde_json::from_slice(&payload).map_err(|_| invalid("prebuilt_owner_json_invalid"))?;
    Ok((binding, value))
}
fn reference(binding: &Value) -> Value {
    json!({"path":binding["path"],"sha256":binding["sha256"]})
}
fn path_field(value: &Value) -> io::Result<PathBuf> {
    value
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| invalid("prebuilt_path_missing"))
}
fn valid_binding(binding: &Value, path: &Path, digest: &Value, size: u64) -> bool {
    let i = &binding["identity"];
    keys(binding, &["path", "identity", "sha256"])
        && binding["path"] == path.to_string_lossy().as_ref()
        && binding["sha256"] == *digest
        && labeled(digest)
        && keys(
            i,
            &[
                "dev",
                "ino",
                "mode",
                "uid",
                "gid",
                "size",
                "mtime",
                "mtime_nsec",
                "ctime",
                "ctime_nsec",
            ],
        )
        && i["size"] == size
        && i["ino"].as_u64().is_some_and(|n| n > 0)
        && ["dev", "uid", "gid"]
            .iter()
            .all(|k| i[*k].as_u64().is_some())
        && ["mtime", "ctime"].iter().all(|k| i[*k].as_i64().is_some())
        && ["mtime_nsec", "ctime_nsec"]
            .iter()
            .all(|k| i[*k].as_u64().is_some_and(|n| n < 1_000_000_000))
        && i["mode"]
            .as_u64()
            .is_some_and(|m| m & 0o170000 == 0o100000 && m & 0o022 == 0)
}

#[derive(Clone, Debug)]
pub struct Node {
    pub binding: Value,
    pub value: Value,
    pub terminal_path: PathBuf,
    height: usize,
}

struct Graph<'a> {
    root: &'a Path,
    // One validation only. Share immutable nodes with the traversal and
    // terminal list; the cache is discarded before the next observation.
    cache: BTreeMap<PathBuf, Rc<Node>>,
    visiting: BTreeSet<PathBuf>,
    planned: usize,
    max_depth: usize,
    max_nodes: usize,
}
impl<'a> Graph<'a> {
    fn new(root: &'a Path, planned: bool) -> Self {
        Self {
            root,
            cache: BTreeMap::new(),
            visiting: BTreeSet::new(),
            planned: usize::from(planned),
            max_depth: MAX_DEPTH,
            max_nodes: MAX_NODES,
        }
    }
    fn reference(&mut self, value: &Value) -> io::Result<Rc<Node>> {
        let path = path_field(&value["path"])?;
        if !keys(value, &["path", "sha256"])
            || !labeled(&value["sha256"])
            || path.file_name().and_then(|s| s.to_str()) != Some(RECORD)
        {
            return Err(invalid("prebuilt_materialization_predecessor_invalid"));
        }
        let node = self.load(&path.with_file_name("terminal.json"))?;
        if node.binding["path"] != value["path"] || node.binding["sha256"] != value["sha256"] {
            return Err(invalid("prebuilt_materialization_predecessor_changed"));
        }
        Ok(node)
    }
    fn intent(
        &mut self,
        source: &str,
        action: &str,
        profile: Profile,
        intent: &Value,
    ) -> io::Result<()> {
        let generation = intent["generation"]
            .as_u64()
            .filter(|n| (1..=MAX_GENERATION).contains(n))
            .ok_or_else(|| invalid("prebuilt_materialization_intent_invalid"))?;
        if !keys(intent, &["generation", "predecessor", "replacement"]) {
            return Err(invalid("prebuilt_materialization_intent_invalid"));
        }
        if generation == 1 {
            return if intent["predecessor"].is_null() && intent["replacement"].is_null() {
                Ok(())
            } else {
                Err(invalid("prebuilt_materialization_genesis_invalid"))
            };
        }
        let previous = self.reference(&intent["predecessor"])?;
        let producer = &previous.value["producer_receipt"];
        if previous.value["generation"]
            .as_u64()
            .and_then(|n| n.checked_add(1))
            != Some(generation)
            || producer["build_action_id"] != action
            || producer["source_generation"] != format!("sha256:{source}")
            || producer["binary_path"] != profile.binary()
        {
            return Err(invalid(
                "prebuilt_materialization_predecessor_identity_invalid",
            ));
        }
        let replacement = &intent["replacement"];
        if !keys(replacement, &["materialization", "binary", "stamp"]) {
            return Err(invalid("prebuilt_materialization_replacement_invalid"));
        }
        let other = self.reference(&replacement["materialization"])?;
        if other.value["producer_receipt"]["build_action_id"] == action
            || other.value["producer_receipt"]["binary_path"] != profile.binary()
            || replacement["binary"] != other.value["binary_binding"]
            || replacement["stamp"] != other.value["stamp_binding"]
        {
            return Err(invalid(
                "prebuilt_materialization_replacement_binding_invalid",
            ));
        }
        Ok(())
    }
    fn load(&mut self, terminal_path: &Path) -> io::Result<Rc<Node>> {
        let owner_base = self.root.join("out/run/build-broker/owner-artifacts-v2");
        if !terminal_path.starts_with(&owner_base)
            || terminal_path.file_name().and_then(|s| s.to_str()) != Some("terminal.json")
        {
            return Err(invalid("prebuilt_materialization_owner_path_invalid"));
        }
        let owner = terminal_path
            .parent()
            .ok_or_else(|| invalid("prebuilt_materialization_owner_path_invalid"))?;
        let path = owner.join(RECORD);
        if [STAGE, LINK_STAGE]
            .iter()
            .any(|name| fsio::lexists(&owner.join(name)))
        {
            return Err(invalid("prebuilt_materialization_publication_incomplete"));
        }
        if self.visiting.contains(&path) || self.visiting.len() + self.planned >= self.max_depth {
            return Err(invalid("prebuilt_materialization_lineage_unbounded"));
        }
        if let Some(node) = self.cache.get(&path) {
            if self.visiting.len() + self.planned + node.height > self.max_depth {
                return Err(invalid("prebuilt_materialization_lineage_unbounded"));
            }
            return Ok(node.clone());
        }
        if self.cache.len() + self.visiting.len() + self.planned >= self.max_nodes {
            return Err(invalid("prebuilt_materialization_lineage_unbounded"));
        }
        self.visiting.insert(path.clone());
        let (binding, value) = record(&path, 128 << 10)?;
        if !keys(
            &value,
            &[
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
            ],
        ) || value["schema"] != "kagiroi.build_flight_broker.prebuilt_xtask_materialization.v1"
            || value["contract"] != "BuildFlightBrokerV1.PrebuiltXtaskMaterializationV1"
            || value["complete"] != true
            || value["acceptance_eligible"] != false
            || value["release_proof"] != false
        {
            return Err(invalid("prebuilt_materialization_record_invalid"));
        }
        let producer = &value["producer_receipt"];
        if !keys(producer, PRODUCER_KEYS) {
            return Err(invalid("prebuilt_materialization_producer_invalid"));
        }
        let (terminal_binding, terminal) = document(terminal_path, 16 << 20)?;
        let action = producer["build_action_id"]
            .as_str()
            .filter(|s| hex64(s))
            .ok_or_else(|| invalid("prebuilt_materialization_identity_invalid"))?;
        let source = producer["source_generation"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha256:"))
            .filter(|s| hex64(s))
            .ok_or_else(|| invalid("prebuilt_materialization_identity_invalid"))?;
        let epoch = terminal["lease_epoch"]
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("prebuilt_materialization_owner_directory_invalid"))?;
        let nonce = terminal["owner_nonce"]
            .as_str()
            .filter(|s| hex64(s))
            .ok_or_else(|| invalid("prebuilt_materialization_owner_directory_invalid"))?;
        if owner != owner_base.join(action).join(format!("{epoch}.{nonce}")) {
            return Err(invalid("prebuilt_materialization_owner_directory_invalid"));
        }
        let result = owner_result(owner, &terminal, source, action)?;
        let profile = Profile::from_binary(&producer["binary_path"])?;
        let episode = fsio::sha256_label(format!("{action}\0{epoch}\0{nonce}\0").as_bytes());
        if producer["schema"] != profile.stamp_schema()
            || producer["contract"] != profile.stamp_contract()
            || producer["broker_terminal_path"]
                != terminal_path
                    .strip_prefix(self.root)
                    .map_err(|_| invalid("prebuilt_owner_root_mismatch"))?
                    .to_string_lossy()
                    .as_ref()
            || producer["broker_terminal_digest"] != terminal_binding["sha256"]
            || producer["owner_episode_digest"] != episode
            || !labeled(&producer["child_receipt_digest"])
            || producer["child_receipt_digest"]
                != format!(
                    "sha256:{}",
                    result["child_receipt"]["digest"].as_str().unwrap_or("")
                )
            || result["command"] != json!(profile.command())
            || !labeled(&producer["binary_sha256"])
            || !producer["binary_size"].as_u64().is_some_and(|n| n > 0)
            || producer["complete"] != true
            || producer["acceptance_eligible"] != false
            || producer["release_proof"] != false
        {
            return Err(invalid("prebuilt_materialization_producer_binding_invalid"));
        }
        let stamp = bytes(producer);
        if !valid_binding(
            &value["binary_binding"],
            &self.root.join(profile.binary()),
            &producer["binary_sha256"],
            producer["binary_size"].as_u64().unwrap(),
        ) || !valid_binding(
            &value["stamp_binding"],
            &self.root.join(profile.stamp()),
            &json!(fsio::sha256_label(&stamp)),
            stamp.len() as u64,
        ) {
            return Err(invalid("prebuilt_materialization_output_binding_invalid"));
        }
        self.intent(source, action, profile, &json!({"generation":value["generation"],"predecessor":value["predecessor"],"replacement":value["replacement"]}))?;
        let height = 1 + [
            &value["predecessor"]["path"],
            &value["replacement"]["materialization"]["path"],
        ]
        .iter()
        .filter_map(|v| v.as_str())
        .filter_map(|p| self.cache.get(Path::new(p)))
        .map(|node| node.height)
        .max()
        .unwrap_or(0);
        if self.visiting.len() + self.planned + height - 1 > self.max_depth {
            return Err(invalid("prebuilt_materialization_lineage_unbounded"));
        }
        self.visiting.remove(&path);
        let node = Rc::new(Node {
            binding,
            value,
            terminal_path: terminal_path.into(),
            height,
        });
        self.cache.insert(path, node.clone());
        Ok(node)
    }
}

fn owner_result(owner: &Path, terminal: &Value, source: &str, action: &str) -> io::Result<Value> {
    let result_path = owner.join("result.json");
    if terminal["schema"] != "kagiroi.build_flight_broker.terminal.v2"
        || terminal["contract"] != "BuildFlightBrokerTerminalV2"
        || terminal["role"] != "owner"
        || terminal["complete"] != true
        || terminal["action_id"] != action
        || terminal["source_generation"] != source
        || terminal["verdict"]
            != json!({"status":"done","blocked":false,"blocking_reason":"not_applicable","exit_code":0,"acceptance_eligible":false})
        || terminal["acceptance_eligible"] != false
        || terminal["release_proof"] != false
        || terminal["owner_artifacts"]["result_path"] != result_path.to_string_lossy().as_ref()
    {
        return Err(invalid("prebuilt_producer_owner_terminal_invalid"));
    }
    let (binding, result) = document(&result_path, 16 << 20)?;
    if terminal["owner_artifacts"]["result_digest"] != binding["sha256"]
        || result["schema"] != "kagiroi.build_flight_broker.v1"
        || result["contract"] != "BuildFlightBrokerV1"
        || result["action_identity"]["digest"] != action
        || result["action_identity"]["execution_class"] != "authority-free-local-diagnostic"
        || result["request_metadata"]["execution_class"] != "authority-free-local-diagnostic"
        || result["source_generation"]["before"] != source
        || result["source_generation"]["stable"] != true
        || result["child_receipt"]["verified"] != true
        || result["status"] != "done"
        || result["blocked"] != false
    {
        return Err(invalid("prebuilt_producer_owner_result_invalid"));
    }
    Ok(result)
}

pub fn load(root: &Path, terminal: &Path) -> io::Result<Node> {
    let node = Graph::new(root, false).load(terminal)?;
    Ok(Rc::unwrap_or_clone(node))
}
pub fn current(root: &Path, profile: Profile) -> io::Result<Value> {
    let (binary, _) = read_file(&root.join(profile.binary()), 512 << 20)?;
    let (stamp, producer) = record(&root.join(profile.stamp()), 64 << 10)?;
    if !keys(&producer, PRODUCER_KEYS)
        || binary["identity"]["mode"].as_u64().unwrap_or(0) & 0o100 == 0
    {
        return Err(invalid("prebuilt_materialization_current_invalid"));
    }
    let node = load(
        root,
        &root.join(path_field(&producer["broker_terminal_path"])?),
    )?;
    if producer != node.value["producer_receipt"]
        || binary != node.value["binary_binding"]
        || stamp != node.value["stamp_binding"]
        || producer["binary_path"] != profile.binary()
    {
        return Err(invalid("prebuilt_materialization_current_changed"));
    }
    Ok(json!({"materialization":reference(&node.binding),"binary":binary,"stamp":stamp}))
}
pub fn snapshot(root: &Path, terminal: &Path, profile: Profile) -> io::Result<String> {
    let node = load(root, terminal)?;
    let current = current(root, profile)?;
    if current["materialization"] != reference(&node.binding) {
        return Err(invalid("prebuilt_materialization_join_not_current"));
    }
    Ok(fsio::sha256_hex(fsio::canonical_json(&current).as_bytes()))
}

/// PrebuiltIsolatedCycleOwnerV1: the checkout's sealed debug xtask may own
/// a DevelopmentCycle whose working tree holds a candidate applied as data
/// (`dev --isolated-candidate-execution seatbelt-cargo`) only when the named
/// executable is this checkout's binary, its materialization is current, and
/// the materialization was produced from `base_generation`, the generation of
/// a clean checkout of the current HEAD (`sourcegen::clean_head_generation`).
/// The cycle code is then base code; candidate code runs only in the isolated
/// gate lane. A host diagnostic: no containment, acceptance or release claim.
///
/// PrebuiltIsolatedCycleOwnerV2 ([`placement::admit`]) is taken only when the
/// checkout has no v1 stamp and holds an origin placement pointer: the placed
/// bytes of another checkout's verified producer, at the same clean base.
/// With a v1 stamp the v1 path below decides, unchanged.
pub fn isolated_owner(root: &Path, named: &[u8], base_generation: &str) -> Result<Value, String> {
    use std::os::unix::ffi::OsStrExt;
    let named = Path::new(std::ffi::OsStr::from_bytes(named));
    let named = if named.is_absolute() {
        named.to_path_buf()
    } else {
        root.join(named)
    };
    let profile = [Profile::Debug, Profile::ControllerDebug]
        .into_iter()
        .find(|p| named == root.join(p.binary()))
        .ok_or("prebuilt_owner_binary_not_this_checkout")?;
    if !fsio::lexists(&root.join(profile.stamp()))
        && fsio::lexists(&placement::pointer_path(root, profile))
    {
        return placement::admit(root, base_generation, profile).map_err(|error| error.reason());
    }
    let current = local_head_materialization(root, profile, base_generation)?;
    let base = format!("sha256:{base_generation}");
    Ok(json!({
        "contract": "PrebuiltIsolatedCycleOwnerV1",
        "materialization": current["materialization"],
        "binary": current["binary"],
        "base_source_generation": base,
        "candidate_execution": "seatbelt-cargo",
        "acceptance_eligible": false,
        "release_proof": false,
    }))
}

/// Only a producer sealed by this checkout can supply the ordinary live owner.
/// A placement for isolated candidate gates is a separate contract.
pub(crate) fn clean_live_materialization(
    git: &crate::gitio::Git,
    root: &Path,
    expected: &str,
    class: &str,
    base: Option<&[u8]>,
) -> Result<Value, String> {
    if class != "authority-free-local-diagnostic" {
        return Err("development_clean_owner_class_invalid".into());
    }
    let clean = crate::sourcegen::clean_head_generation(git, root).map_err(|e| e.0.to_owned())?;
    let actual = crate::sourcegen::source_generation(git, root).map_err(|e| e.0.to_owned())?;
    if clean != expected || actual != clean {
        return Err("development_clean_owner_source_not_clean_head".into());
    }
    if let Some(base) = base {
        // The selector only admits full lowercase object ids. The object must be a commit.
        let base = std::str::from_utf8(base).map_err(|_| "development_clean_owner_base_invalid")?;
        if git.line(root, &["cat-file", "-t", base]).as_deref() != Some(b"commit") {
            return Err("development_clean_owner_base_invalid".into());
        }
    }
    local_head_materialization(root, Profile::XtaskController, &clean)
}

fn local_head_materialization(
    root: &Path,
    profile: Profile,
    base_generation: &str,
) -> Result<Value, String> {
    let current = current(root, profile).map_err(|error| error.to_string())?;
    let path = current["materialization"]["path"]
        .as_str()
        .ok_or("prebuilt_materialization_path_invalid")?;
    let node = load(root, &Path::new(path).with_file_name("terminal.json"))
        .map_err(|error| error.to_string())?;
    if current["materialization"] != reference(&node.binding) {
        return Err("prebuilt_materialization_current_changed".into());
    }
    let base = format!("sha256:{base_generation}");
    if node.value["producer_receipt"]["source_generation"] != base.as_str() {
        return Err("prebuilt_owner_not_built_from_head".into());
    }
    Ok(current)
}

#[derive(Debug)]
pub enum Resolution {
    Reuse(PathBuf),
    Build(Value),
}
pub fn resolve(
    root: &Path,
    source: &str,
    action: &str,
    profile: Profile,
    terminals: &[PathBuf],
) -> io::Result<Resolution> {
    if terminals.is_empty() {
        return Ok(Resolution::Build(
            json!({"generation":1,"predecessor":null,"replacement":null}),
        ));
    }
    let mut graph = Graph::new(root, false);
    let mut nodes = BTreeMap::new();
    for terminal in terminals {
        let node = graph.load(terminal)?;
        let path = path_field(&node.binding["path"])?;
        if nodes.insert(path, node).is_some() {
            return Err(invalid("prebuilt_materialization_duplicate_owner"));
        }
    }
    let mut children = BTreeSet::new();
    let mut roots = 0;
    for node in nodes.values() {
        let producer = &node.value["producer_receipt"];
        if producer["build_action_id"] != action
            || producer["source_generation"] != format!("sha256:{source}")
            || producer["binary_path"] != profile.binary()
        {
            return Err(invalid("prebuilt_materialization_history_identity_invalid"));
        }
        if node.value["predecessor"].is_null() {
            roots += 1;
        } else {
            let previous = path_field(&node.value["predecessor"]["path"])?;
            if !nodes.contains_key(&previous) || !children.insert(previous) {
                return Err(invalid("prebuilt_materialization_history_fork"));
            }
        }
    }
    let heads: Vec<_> = nodes
        .iter()
        .filter(|(path, _)| !children.contains(*path))
        .map(|(_, node)| node)
        .collect();
    if heads.len() != 1 || roots != 1 {
        return Err(invalid("prebuilt_materialization_history_ambiguous"));
    }
    let head = heads[0];
    let now = current(root, profile)?;
    if now["materialization"] == reference(&head.binding) {
        return Ok(Resolution::Reuse(head.terminal_path.clone()));
    }
    let other = graph.reference(&now["materialization"])?;
    if other.value["producer_receipt"]["build_action_id"] == action {
        return Err(invalid(
            "prebuilt_materialization_current_is_old_generation",
        ));
    }
    Ok(Resolution::Build(
        json!({"generation":head.value["generation"].as_u64().unwrap()+1,"predecessor":reference(&head.binding),"replacement":now}),
    ))
}

pub struct Producer {
    pub profile: Profile,
    pub intent: Value,
}
impl Producer {
    pub fn new(profile: Profile) -> Self {
        Self {
            profile,
            intent: json!({"generation":1,"predecessor":null,"replacement":null}),
        }
    }
    pub fn validate(
        &self,
        root: &Path,
        source: &str,
        action: &str,
        before_build: bool,
    ) -> io::Result<()> {
        Graph::new(root, true).intent(source, action, self.profile, &self.intent)?;
        let replacement = &self.intent["replacement"];
        if !replacement.is_null() {
            if before_build {
                if current(root, self.profile)? != *replacement {
                    return Err(invalid(
                        "prebuilt_materialization_replacement_changed_before_build",
                    ));
                }
            } else if read_file(&root.join(self.profile.stamp()), 64 << 10)?.0
                != replacement["stamp"]
            {
                return Err(invalid(
                    "prebuilt_materialization_replacement_changed_before_publish",
                ));
            }
        }
        Ok(())
    }
}
fn write_new(path: &Path, payload: &[u8]) -> io::Result<()> {
    let mut file: File = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.write_all(payload)?;
    crate::fsio::sync_file(&file)
}

#[cfg(test)]
#[path = "prebuilt_tests.rs"]
mod tests;

#[cfg(test)]
#[test]
fn clean_live_owner_requires_the_current_clean_checkout_and_its_own_producer() {
    use tests::{A, Fixture, genesis};
    let mut f = Fixture::new();
    let git = crate::gitio::Git::from_settings(
        Path::new("/usr/bin/git"),
        &BTreeMap::from([
            ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ]),
        &[
            "user.name=fixture".into(),
            "user.email=fixture@example.invalid".into(),
        ],
    );
    fs::write(f.root.join(".gitignore"), b"/out/\n").unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["add", ".gitignore"],
        vec!["commit", "-qm", "base"],
    ] {
        assert!(git.stdout(&f.root, &args).is_some());
    }
    let clean = crate::sourcegen::clean_head_generation(&git, &f.root).unwrap();
    let head = git.line(&f.root, &["rev-parse", "HEAD"]).unwrap();
    let tree = git.line(&f.root, &["rev-parse", "HEAD^{tree}"]).unwrap();
    let class = "authority-free-local-diagnostic";
    let root = f.root.clone();
    let check = |class, base| clean_live_materialization(&git, &root, &clean, class, base);
    assert!(check(class, None).is_err());
    f.profile = Profile::XtaskController;
    f.publish(A, &clean, genesis());
    let sealed = check(class, None).unwrap();
    fs::create_dir_all(root.join("out/cargo/debug")).unwrap();
    fs::write(root.join(Profile::Debug.binary()), b"test-built xtask").unwrap();
    assert_eq!(check(class, None).unwrap(), sealed);
    assert!(check(class, Some(&head)).is_ok());
    assert_eq!(
        check(class, Some(&tree)).unwrap_err(),
        "development_clean_owner_base_invalid"
    );
    assert_eq!(
        check("descendant-contained", None).unwrap_err(),
        "development_clean_owner_class_invalid"
    );
    fs::write(root.join("new.rs"), b"candidate").unwrap();
    assert_eq!(
        check(class, None).unwrap_err(),
        "development_clean_owner_source_not_clean_head"
    );
    assert!(git.stdout(&root, &["add", "new.rs"]).is_some());
    assert_eq!(
        check(class, None).unwrap_err(),
        "development_clean_owner_source_not_clean_head"
    );
    assert!(git.stdout(&root, &["commit", "-qm", "new head"]).is_some());
    let next = crate::sourcegen::clean_head_generation(&git, &root).unwrap();
    assert_eq!(
        clean_live_materialization(&git, &root, &next, class, None).unwrap_err(),
        "prebuilt_owner_not_built_from_head"
    );
}

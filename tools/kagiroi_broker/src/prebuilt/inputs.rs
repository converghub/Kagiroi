//! PrebuiltXtaskProducerInputsV1 (Issue #195 PR2b).
//!
//! The toolchain a prebuilt xtask producer flight actually ran with. The
//! producer flight observes it before its child ([`observe`], the same
//! pre-lease stage as the capture/docgen Cargo identity), re-hashes every
//! observed file after a successful build ([`recheck`]) and, while it is
//! still the active owner and its v1 materialization is complete and current,
//! seals one record beside its owner artifacts ([`seal`]). The record binds the
//! observation to that owner's terminal, result, materialization record,
//! producer stamp and executable by digest, so an origin takes its key inputs
//! from what the producer ran with, not from what a caller observed later.
//!
//! The v1 records and readers are unchanged: this is a new file in the owner
//! directory, published with the existing no-replace owner protocol after the
//! v1 materialization. A producer without it (observation unavailable,
//! changed during the build, an interrupted or recovered publication) remains
//! a valid v1 producer and is never an origin.
//!
//! Observation cost (one producer flight): a Rustup query, `rustc -vV`,
//! `cargo -V`, `xcode-select -p` and three `xcrun` queries, and a content hash
//! of rustc, cargo, every file directly in the sysroot `lib/` (the compiler
//! driver dylib) and `lib/rustlib/<host>/lib/` (std and its dependencies),
//! `SDKSettings.json`, the `cc` on the child PATH, the Xcode `cc` and `ld`.
//! The sysroot is hashed by content, not by Rustup's component manifest, so a
//! file changed in place under the same path changes the key. The post-build
//! recheck compares the metadata identity (inode, size, mtime, ctime) of every
//! path the observation read, so it hashes nothing again.
//!
//! Diagnostic record only: no acceptance, release proof or direct merge.

use super::{Profile, current, hex64, identity, keys, load, path_field, read_file, reference};
use crate::{
    cargo_tool::CargoTool,
    compiler_wrapper,
    envscan::{self, Env},
    fsio,
    native_recovery::publication::Fixed,
    protected_data as data, supervise,
};
use serde_json::{Value, json};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::OwnedFd;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicI32;
use std::time::Duration;

pub const RECORD: &str = "prebuilt-xtask-inputs.json";
pub const SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_inputs.v1";
pub const CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskProducerInputsV1";
const SYSROOT_SCHEMA: &str = "kagiroi.build_flight_broker.prebuilt_xtask_sysroot.v1";
const EFFECT_CLASS: &str = "seal_prebuilt_xtask_producer_inputs";
const AUTHORIZATION_MODE: &str = "bound_owner_publication";
const ROLLBACK_POSTURE: &str = "forward_only_owner_record_no_replace";
/// The observation was taken before the child and every hashed file was
/// unchanged after its successful exit.
const OBSERVED: &str = "before_exec_and_after_success";
const MAX_RECORD: usize = 1 << 20;
const QUERY_OUTPUT: u64 = 64 << 10;
const RECORD_KEYS: &[&str] = &[
    "schema",
    "contract",
    "toolchain",
    "toolchain_digest",
    "observed",
    "producer",
    "complete",
    "effect_class",
    "authorization_mode",
    "rollback_posture",
    "role",
    "acceptance_eligible",
    "release_proof",
    "direct_merge",
];
const TOOLCHAIN_KEYS: &[&str] = &[
    "rustc",
    "cargo",
    "rustc_version_verbose_sha256",
    "cargo_version_sha256",
    "host_triple",
    "sysroot",
    "apple_developer_dir",
    "apple_sdk",
    "linker",
];
/// Environment that would make the child use another compiler, target or
/// toolchain than the observed one. The rustc wrapper variables are
/// refused by [`compiler_wrapper`].
const OVERRIDES: &[&str] = &[
    "RUSTC",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_TARGET",
    "RUSTUP_TOOLCHAIN",
    "RUSTUP_HOME",
];
const FLAGS: &[&str] = &[
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
];

pub(super) fn digest_text(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(hex64)
}
pub(super) fn absolute_text(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 4096
        && value.starts_with('/')
        && !value.contains('\0')
        && data::normalized(Path::new(value)).is_ok_and(|p| p.as_os_str() == value)
}
pub(super) fn triple_text(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.contains('-')
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(&b))
}
fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
fn text(path: &Path) -> io::Result<String> {
    path.to_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid("prebuilt_inputs_path_not_utf8"))
}

/// The toolchain identity a producer ran with: exact fields, every path
/// absolute and normalized, every digest `sha256:`-labeled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Toolchain(Value);
impl Toolchain {
    pub fn from_value(value: &Value) -> Result<Self, &'static str> {
        let path = |v: &Value| v.as_str().is_some_and(absolute_text);
        let digest = |v: &Value| v.as_str().is_some_and(digest_text);
        let file = |v: &Value| {
            keys(v, &["path", "sha256", "size"])
                && path(&v["path"])
                && digest(&v["sha256"])
                && v["size"].as_u64().is_some_and(|n| n > 0)
        };
        if !keys(value, TOOLCHAIN_KEYS) {
            return Err("toolchain_fields");
        }
        let sysroot = &value["sysroot"];
        if !keys(sysroot, &["path", "digest", "files"])
            || !path(&sysroot["path"])
            || !digest(&sysroot["digest"])
            || !sysroot["files"].as_u64().is_some_and(|n| n > 0)
        {
            return Err("toolchain_sysroot");
        }
        let root = sysroot["path"].as_str().unwrap_or("");
        for (name, binary) in [("rustc", "bin/rustc"), ("cargo", "bin/cargo")] {
            if !file(&value[name]) || value[name]["path"] != format!("{root}/{binary}") {
                return Err(if name == "rustc" {
                    "toolchain_rustc"
                } else {
                    "toolchain_cargo"
                });
            }
        }
        if !digest(&value["rustc_version_verbose_sha256"])
            || !digest(&value["cargo_version_sha256"])
        {
            return Err("toolchain_version");
        }
        if !value["host_triple"].as_str().is_some_and(triple_text) {
            return Err("toolchain_host_triple");
        }
        if !path(&value["apple_developer_dir"]) {
            return Err("toolchain_apple_developer_dir");
        }
        let sdk = &value["apple_sdk"];
        if !keys(sdk, &["path", "canonical_path", "settings_sha256"])
            || !path(&sdk["path"])
            || !path(&sdk["canonical_path"])
            || !digest(&sdk["settings_sha256"])
        {
            return Err("toolchain_apple_sdk");
        }
        let linker = &value["linker"];
        if !keys(
            linker,
            &[
                "path",
                "sha256",
                "resolved_path",
                "resolved_sha256",
                "ld_path",
                "ld_sha256",
            ],
        ) || ["path", "resolved_path", "ld_path"]
            .iter()
            .any(|k| !path(&linker[*k]))
            || ["sha256", "resolved_sha256", "ld_sha256"]
                .iter()
                .any(|k| !digest(&linker[*k]))
        {
            return Err("toolchain_linker");
        }
        Ok(Self(value.clone()))
    }
    pub fn value(&self) -> &Value {
        &self.0
    }
    /// `sha256:` of the canonical JSON of the identity.
    pub fn digest(&self) -> String {
        fsio::sha256_label(fsio::canonical_json(&self.0).as_bytes())
    }
    pub fn sysroot(&self) -> &str {
        self.0["sysroot"]["path"].as_str().unwrap_or("")
    }
}

/// The metadata identity (device, inode, size, links, mode, owner, mtime,
/// ctime) of every file and directory an observation read, by key field.
/// The post-build [`recheck`] compares these: any replacement or in-place
/// write changes the inode or the ctime, so the content hashed before the
/// child is the content the child could read.
#[derive(Clone, Debug, Default)]
struct Witness(Vec<(&'static str, PathBuf, data::Identity)>);
impl Witness {
    /// `{path, sha256, size}` of a regular, non-symlink file no group or
    /// other may write (root-owned system tools included).
    fn file(&mut self, field: &'static str, path: &Path) -> io::Result<Value> {
        let before = data::Identity::at(path)?;
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.mode() & 0o022 != 0 || metadata.len() == 0 {
            return Err(invalid("prebuilt_inputs_file_invalid"));
        }
        let digest = fsio::hash_file(path)?;
        if !before.unchanged(path) {
            return Err(invalid("prebuilt_inputs_file_changed"));
        }
        self.0.push((field, path.into(), before));
        Ok(
            json!({"path": text(path)?, "sha256": format!("sha256:{digest}"), "size": metadata.len()}),
        )
    }
    /// A directory or symbolic link whose entries or target the observation
    /// resolved (no content of its own).
    fn entry(&mut self, field: &'static str, path: &Path) -> io::Result<()> {
        self.0.push((field, path.into(), data::Identity::at(path)?));
        Ok(())
    }
    fn check(&self) -> Result<(), &'static str> {
        match self
            .0
            .iter()
            .find(|(_, path, identity)| !identity.unchanged(path))
        {
            Some((field, _, _)) => Err(field),
            None => Ok(()),
        }
    }
}

/// Every regular file directly in `<sysroot>/lib` and
/// `<sysroot>/lib/rustlib/<host>/lib`: name, size and content digest.
/// Directories are skipped; any other entry type is refused.
fn sysroot_content(witness: &mut Witness, sysroot: &Path, host: &str) -> io::Result<(String, u64)> {
    let mut files = Vec::new();
    for relative in ["lib".to_owned(), format!("lib/rustlib/{host}/lib")] {
        let directory = sysroot.join(&relative);
        witness.entry("sysroot", &directory)?;
        let mut names = fs::read_dir(&directory)?
            .map(|entry| {
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("prebuilt_inputs_sysroot_name"))
            })
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        for name in names {
            let path = directory.join(&name);
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                continue;
            }
            if !metadata.is_file() {
                return Err(invalid("prebuilt_inputs_sysroot_entry"));
            }
            let file = witness.file("sysroot", &path)?;
            files.push(json!({"name": format!("{relative}/{name}"), "size": file["size"], "sha256": file["sha256"]}));
        }
    }
    if files.is_empty() {
        return Err(invalid("prebuilt_inputs_sysroot_empty"));
    }
    let count = files.len() as u64;
    let listing = json!({"schema": SYSROOT_SCHEMA, "host": host, "files": files});
    Ok((
        fsio::sha256_label(fsio::canonical_json(&listing).as_bytes()),
        count,
    ))
}

/// The sysroot rule of [`observe`] for a sysroot the caller names: the
/// digest and count of every regular file directly in `<sysroot>/lib` and
/// `<sysroot>/lib/rustlib/<host>/lib`, by content. The same-lane gate pass
/// reuse (#273) observes the stable toolchain its tests compile with by this
/// rule, so both contracts bind a sysroot the same way.
pub fn sysroot_digest(sysroot: &Path, host: &str) -> io::Result<(String, u64)> {
    sysroot_content(&mut Witness::default(), sysroot, host)
}

/// Runs one fixed read-only query in its own supervised session and returns
/// its standard output. Precedes the producer's lease, like the Rustup query
/// of [`CargoTool::discover`].
fn query(argv: &[&[u8]], env: &Env, cwd: &Path, interrupt: &AtomicI32) -> io::Result<Vec<u8>> {
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_read_timeout(Some(Duration::from_secs(1)))?;
    let run = {
        let spawn = supervise::Spawn {
            argv: argv.iter().map(|word| word.to_vec()).collect(),
            env: env.clone(),
            cwd: cwd.to_path_buf(),
            timeout_secs: Some(30),
            stdout: Some(File::from(OwnedFd::from(writer))),
        };
        supervise::run(&spawn, interrupt, |_| Ok(()))
    };
    if !run.spawned
        || run.exited.is_none()
        || run.exit_code != 0
        || run.timed_out
        || run.interrupted_by.is_some()
        || !run.cleanup_complete()
    {
        return Err(crate::cargo_tool::observation_error(
            invalid("prebuilt_inputs_query_failed"),
            argv,
            Some(&run),
        ));
    }
    let mut output = Vec::new();
    (&mut reader)
        .take(QUERY_OUTPUT + 1)
        .read_to_end(&mut output)?;
    if output.len() as u64 > QUERY_OUTPUT {
        return Err(invalid("prebuilt_inputs_query_oversized"));
    }
    Ok(output)
}
/// A query whose output is one absolute path line.
fn query_path(argv: &[&[u8]], env: &Env, cwd: &Path, interrupt: &AtomicI32) -> io::Result<PathBuf> {
    let output = query(argv, env, cwd, interrupt)?;
    let line = std::str::from_utf8(&output)
        .map_err(|_| invalid("prebuilt_inputs_query_not_utf8"))?
        .trim_end_matches('\n');
    if line.contains(['\n', '\r']) || !Path::new(line).is_absolute() {
        return Err(invalid("prebuilt_inputs_query_path_invalid"));
    }
    Ok(PathBuf::from(line))
}
fn environment_path(env: &Env, name: &str) -> Option<PathBuf> {
    envscan::lookup(env, name)
        .filter(|value| !value.is_empty())
        .map(|value| PathBuf::from(std::ffi::OsStr::from_bytes(value)))
}

/// One observation: the toolchain identity and the metadata witness of every
/// path it read, for the post-build [`recheck`].
#[derive(Clone, Debug)]
pub struct Observation {
    toolchain: Toolchain,
    witness: Witness,
}
impl Observation {
    pub fn toolchain(&self) -> &Toolchain {
        &self.toolchain
    }
}

/// Observes the toolchain a child with `env` started in `root` would use for
/// the producer command. `Err` is a typed reason; the caller keeps its v1
/// producer and never seals inputs (never an origin).
#[derive(Debug)]
pub enum ObserveFailure {
    Unobservable(String),
    Stopped { reason: String, observation: Value },
}
pub fn observe(
    root: &Path,
    env: &Env,
    interrupt: &AtomicI32,
) -> Result<Observation, ObserveFailure> {
    observe_with(root, env, interrupt).map_err(|error| {
        let reason = format!("prebuilt_inputs_unobservable:{error}");
        match crate::cargo_tool::ObservationFailure::from_error(&error) {
            Some(failure) if failure.state.stops_build() => ObserveFailure::Stopped {
                reason,
                observation: failure.record(),
            },
            _ => ObserveFailure::Unobservable(reason),
        }
    })
}
fn observe_with(root: &Path, env: &Env, interrupt: &AtomicI32) -> io::Result<Observation> {
    if compiler_wrapper::refuse_ambient_wrapper(env).is_err() {
        return Err(invalid("toolchain_override"));
    }
    if OVERRIDES
        .iter()
        .any(|name| envscan::lookup(env, name).is_some_and(|v| !v.is_empty()))
    {
        return Err(invalid("toolchain_override"));
    }
    if env.iter().any(|(name, value)| {
        (name.starts_with(b"CARGO_TARGET_") && name.ends_with(b"_LINKER") && !value.is_empty())
            || (FLAGS.iter().any(|flag| flag.as_bytes() == name.as_slice())
                && envscan::contains_ignore_ascii_case(value, b"linker"))
    }) {
        return Err(invalid("linker_override"));
    }
    let tool = CargoTool::discover(root, env, interrupt)?;
    let cargo = tool.executable.clone();
    let sysroot = cargo
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| invalid("sysroot"))?
        .to_path_buf();
    let rustc = sysroot.join("bin/rustc");
    let rustc_bytes = rustc.as_os_str().as_bytes();
    let rustc_version = query(&[rustc_bytes, b"-vV"], env, root, interrupt)?;
    let host = std::str::from_utf8(&rustc_version)
        .map_err(|_| invalid("rustc_version"))?
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .filter(|host| triple_text(host))
        .ok_or_else(|| invalid("host_triple"))?
        .to_owned();
    let cargo_version = query(&[cargo.as_os_str().as_bytes(), b"-V"], env, root, interrupt)?;
    let developer = match environment_path(env, "DEVELOPER_DIR") {
        Some(path) => path,
        None => query_path(&[b"/usr/bin/xcode-select", b"-p"], env, root, interrupt)?,
    };
    let sdk = match environment_path(env, "SDKROOT") {
        Some(path) => path,
        None => query_path(
            &[b"/usr/bin/xcrun", b"--sdk", b"macosx", b"--show-sdk-path"],
            env,
            root,
            interrupt,
        )?,
    };
    let cc = envscan::lookup(env, "PATH")
        .unwrap_or(b"")
        .split(|byte| *byte == b':')
        .filter(|entry| entry.starts_with(b"/"))
        .map(|entry| PathBuf::from(std::ffi::OsStr::from_bytes(entry)).join("cc"))
        .find(|path| path.is_file() && crate::runtime::executable_by_caller(path))
        .ok_or_else(|| invalid("linker_not_found"))?;
    let resolved = fs::canonicalize(query_path(
        &[b"/usr/bin/xcrun", b"--find", b"cc"],
        env,
        root,
        interrupt,
    )?)?;
    let ld = fs::canonicalize(query_path(
        &[b"/usr/bin/xcrun", b"--find", b"ld"],
        env,
        root,
        interrupt,
    )?)?;
    let mut witness = Witness::default();
    let rustc_file = witness.file("rustc", &rustc)?;
    let cargo_file = witness.file("cargo", &cargo)?;
    let (sysroot_digest, files) = sysroot_content(&mut witness, &sysroot, &host)?;
    witness.entry("apple_sdk", &sdk)?;
    let sdk_canonical = fs::canonicalize(&sdk)?;
    let settings = witness.file("apple_sdk", &sdk_canonical.join("SDKSettings.json"))?;
    witness.entry("linker", &cc)?;
    let cc_file = witness.file("linker", &fs::canonicalize(&cc)?)?;
    let resolved_file = witness.file("linker", &resolved)?;
    let ld_file = witness.file("linker", &ld)?;
    let value = json!({
        "rustc": rustc_file,
        "cargo": cargo_file,
        "rustc_version_verbose_sha256": fsio::sha256_label(&rustc_version),
        "cargo_version_sha256": fsio::sha256_label(&cargo_version),
        "host_triple": host,
        "sysroot": {"path": text(&sysroot)?, "digest": sysroot_digest, "files": files},
        "apple_developer_dir": text(&fs::canonicalize(developer)?)?,
        "apple_sdk": {"path": text(&sdk)?, "canonical_path": text(&sdk_canonical)?, "settings_sha256": settings["sha256"]},
        "linker": {"path": text(&cc)?, "sha256": cc_file["sha256"], "resolved_path": text(&resolved)?, "resolved_sha256": resolved_file["sha256"], "ld_path": text(&ld)?, "ld_sha256": ld_file["sha256"]},
    });
    let toolchain = Toolchain::from_value(&value).map_err(invalid)?;
    Ok(Observation { toolchain, witness })
}

/// Requires every file and directory the observation read to keep its
/// metadata identity (no query is run, nothing is re-hashed): the build ran
/// with what was observed before it.
pub fn recheck(observed: &Observation) -> Result<(), String> {
    observed
        .witness
        .check()
        .map_err(|field| format!("prebuilt_inputs_changed:{field}"))
}

/// What an inputs record must name of its producer: built only from the
/// producer's own records, so the record cannot point at another owner,
/// generation, environment, materialization or executable.
#[allow(clippy::too_many_arguments)]
pub(super) fn producer(
    action: &str,
    epoch: u64,
    nonce: &str,
    receipt: &Value,
    semantic_env_digest: &Value,
    materialization: &Value,
    stamp_digest: &str,
) -> Value {
    json!({
        "build_action_id": action,
        "lease_epoch": epoch,
        "owner_nonce": nonce,
        "source_generation": receipt["source_generation"],
        "semantic_env_digest": semantic_env_digest,
        "broker_terminal_digest": receipt["broker_terminal_digest"],
        "materialization": materialization,
        "producer_receipt_digest": stamp_digest,
        "binary_sha256": receipt["binary_sha256"],
        "binary_size": receipt["binary_size"],
    })
}

/// Validates sealed inputs bytes against the producer they must bind and
/// returns the toolchain they record. `Err` is a stable binding token.
pub(super) fn bind(bytes: &[u8], expected_producer: &Value) -> Result<Toolchain, &'static str> {
    let record = data::unique_json(bytes).map_err(|_| "inputs_json")?;
    if data::encode(&record) != bytes {
        return Err("inputs_encoding");
    }
    if !keys(&record, RECORD_KEYS)
        || record["schema"] != SCHEMA
        || record["contract"] != CONTRACT
        || record["observed"] != OBSERVED
        || record["complete"] != true
        || record["effect_class"] != EFFECT_CLASS
        || record["authorization_mode"] != AUTHORIZATION_MODE
        || record["rollback_posture"] != ROLLBACK_POSTURE
        || record["role"] != "diagnostic_fallback"
        || record["acceptance_eligible"] != false
        || record["release_proof"] != false
        || record["direct_merge"] != false
    {
        return Err("inputs_header");
    }
    let toolchain = Toolchain::from_value(&record["toolchain"]).map_err(|_| "inputs_toolchain")?;
    if record["toolchain_digest"] != toolchain.digest() {
        return Err("inputs_toolchain_digest");
    }
    if record["producer"] != *expected_producer {
        return Err("inputs_producer");
    }
    Ok(toolchain)
}

/// The inputs record a sealed producer must carry, derived from its current
/// v1 materialization in `root` (the terminal names its owner directory).
fn expected(root: &Path, terminal_path: &Path, profile: Profile) -> io::Result<(Value, Value)> {
    let node = load(root, terminal_path)?;
    let now = current(root, profile)?;
    if now["materialization"] != reference(&node.binding) {
        return Err(invalid("prebuilt_inputs_materialization_not_current"));
    }
    let receipt = &node.value["producer_receipt"];
    let (terminal_binding, terminal_bytes) = read_file(terminal_path, 16 << 20)?;
    if terminal_binding["sha256"] != receipt["broker_terminal_digest"] {
        return Err(invalid("prebuilt_inputs_terminal_changed"));
    }
    let terminal = data::unique_json(&terminal_bytes)?;
    let (result_binding, result_bytes) =
        read_file(&terminal_path.with_file_name("result.json"), 16 << 20)?;
    if result_binding["sha256"] != terminal["owner_artifacts"]["result_digest"] {
        return Err(invalid("prebuilt_inputs_result_changed"));
    }
    let result = data::unique_json(&result_bytes)?;
    let producer = producer(
        receipt["build_action_id"].as_str().unwrap_or(""),
        terminal["lease_epoch"].as_u64().unwrap_or(0),
        terminal["owner_nonce"].as_str().unwrap_or(""),
        receipt,
        &result["action_identity"]["semantic_env_digest"],
        &now["materialization"],
        now["stamp"]["sha256"].as_str().unwrap_or(""),
    );
    Ok((producer, now))
}

/// The v1 outputs keep the identity `now` recorded: the stamp and the
/// materialization record by content, the executable by metadata (one link,
/// same inode, size, mtime and ctime), so a fence does not re-hash it.
fn unchanged(root: &Path, profile: Profile, now: &Value) -> io::Result<()> {
    let (stamp, _) = read_file(&root.join(profile.stamp()), 64 << 10)?;
    let (record, _) = read_file(&path_field(&now["materialization"]["path"])?, 128 << 10)?;
    let binary = fs::symlink_metadata(root.join(profile.binary()))?;
    if stamp != now["stamp"]
        || reference(&record) != now["materialization"]
        || binary.nlink() != 1
        || identity(&binary) != now["binary"]["identity"]
    {
        return Err(invalid("prebuilt_inputs_materialization_changed"));
    }
    Ok(())
}

/// Seals `toolchain` beside the owner terminal at `terminal_path`, whose v1
/// materialization must be complete and current in `root`. `fence` is the
/// owner's publication fence (still the active owner, not interrupted).
/// Returns the sealed record's path. Never replaces another record.
pub fn seal(
    root: &Path,
    terminal_path: &Path,
    profile: Profile,
    toolchain: &Toolchain,
    fence: &mut impl FnMut() -> io::Result<()>,
) -> io::Result<PathBuf> {
    fence()?;
    let (producer, now) = expected(root, terminal_path, profile)?;
    let record = json!({
        "schema": SCHEMA,
        "contract": CONTRACT,
        "toolchain": toolchain.value(),
        "toolchain_digest": toolchain.digest(),
        "observed": OBSERVED,
        "producer": producer,
        "complete": true,
        "effect_class": EFFECT_CLASS,
        "authorization_mode": AUTHORIZATION_MODE,
        "rollback_posture": ROLLBACK_POSTURE,
        "role": "diagnostic_fallback",
        "acceptance_eligible": false,
        "release_proof": false,
        "direct_merge": false,
    });
    let owner = terminal_path
        .parent()
        .ok_or_else(|| invalid("prebuilt_inputs_owner_invalid"))?;
    let fixed = Fixed::new(owner, RECORD)?;
    let path = fixed.path.clone();
    let mut checked = || {
        fence()?;
        unchanged(root, profile, &now)
    };
    fixed.publish(&data::encode(&record), &mut checked)?;
    checked()?;
    Ok(path)
}

/// Reads the sealed inputs of the current producer whose owner terminal is
/// `terminal_path` and returns the toolchain it ran with.
pub fn read(root: &Path, terminal_path: &Path, profile: Profile) -> io::Result<Toolchain> {
    let (producer, _) = expected(root, terminal_path, profile)?;
    let blob = data::Blob::read(
        &terminal_path.with_file_name(RECORD),
        MAX_RECORD,
        Some(0o600),
    )?;
    bind(&blob.bytes, &producer).map_err(invalid)
}

#[cfg(test)]
#[path = "inputs_tests.rs"]
mod tests;

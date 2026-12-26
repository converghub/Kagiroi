//! Flight identity of the bash broker: the execution input projection
//! (`compute_semantic_env_projection`), the external compile input
//! projection (`compute_external_compile_input_projection`), the direct
//! x86_64-unknown-none RUSTFLAGS normalization, and the digests that bind a
//! flight (`invocation_digest`, `action_id`, worktree and git-common
//! identities, owner nonce, flight id).
//!
//! The projection consumes the environment bash's Python helper would see:
//! the scrubbed broker environment with `PATH=/usr/bin:/bin` and without the
//! `broker_python` scrub list.

use crate::envscan::Env;
use crate::fsio::{canonical_json, sha256_hex, sha256_label};
use crate::hostproc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::io::FromRawFd;
use std::path::Path;

pub const CONTRACT_SCHEMA: &str = "kagiroi.execution_input_contract.v1";

/// Raised as exit 74 with bash's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityError(pub &'static str);

/// `sha256(bytes)` hex of a NUL-framed stream.
pub fn digest_stream(parts: &[&[u8]]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part);
    }
    hex::encode(hasher.finalize())
}

/// `printf 'BuildFlightBrokerV1.worktree\0%s\0' "$repo_root" | hash_stream`.
pub fn worktree_identity(repo_root: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    digest_stream(&[
        b"BuildFlightBrokerV1.worktree\0",
        repo_root.as_os_str().as_bytes(),
        b"\0",
    ])
}

/// `printf 'BuildFlightBrokerV1.git-common\0%s\0' "$git_common_dir"`.
pub fn git_common_identity(git_common_dir: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    digest_stream(&[
        b"BuildFlightBrokerV1.git-common\0",
        git_common_dir.as_os_str().as_bytes(),
        b"\0",
    ])
}

/// `printf '%s' "$scope" | hash_stream`.
pub fn scope_digest(scope: &[u8]) -> String {
    sha256_hex(scope)
}

/// `BuildFlightBrokerV1.flight.v1` id of an observed owner.
pub fn flight_id(action: &str, epoch: u64, nonce: &str) -> String {
    digest_stream(&[
        b"BuildFlightBrokerV1.flight.v1\0",
        action.as_bytes(),
        b"\0",
        epoch.to_string().as_bytes(),
        b"\0",
        nonce.as_bytes(),
        b"\0",
    ])
}

/// `owner_episode_digest` (with its `sha256:` label).
pub fn owner_episode_digest(action: &str, epoch: u64, nonce: &str) -> String {
    format!(
        "sha256:{}",
        digest_stream(&[
            action.as_bytes(),
            b"\0",
            epoch.to_string().as_bytes(),
            b"\0",
            nonce.as_bytes(),
            b"\0",
        ])
    )
}

/// `owner_nonce`: pid, time and action bound with 32 random bytes.
pub fn owner_nonce(pid: u32, action: &str) -> Option<String> {
    let random = hostproc::random_bytes(32)?;
    let now = hostproc::now_utc();
    Some(digest_stream(&[
        pid.to_string().as_bytes(),
        b"\0",
        now.as_bytes(),
        b"\0",
        action.as_bytes(),
        b"\0",
        &random,
    ]))
}

/// Inputs of `invocation_digest` for the native classes the binary runs.
pub struct Invocation<'a> {
    pub worktree_identity: &'a str,
    pub contract_digest: &'a str,
    pub semantic_env_digest: &'a str,
    pub execution_class: &'a str,
    pub singleflight_identity_mode: &'a str,
    pub singleflight_identity_digest: &'a str,
    pub capture_path: Option<&'a str>,
    pub capture_tool_digest: Option<&'a str>,
    pub docgen_exact: bool,
    pub docgen_tool_digest: Option<&'a str>,
    pub passthrough: &'a [Vec<u8>],
    pub argv: &'a [Vec<u8>],
}

/// The generic invocation keeps its original NUL frame byte-for-byte.
pub fn invocation_digest(input: &Invocation<'_>) -> String {
    invocation_frame(input, None)
}

pub const QEMU_TRUSTED_COMMAND_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin:/opt/homebrew/bin";

/// Identity only, never guest admission. The caller must retain and recheck
/// the verified projection and exact command before each effect.
pub fn qemu_invocation_digest(
    input: &Invocation<'_>,
    projection_digest: &str,
) -> Result<String, IdentityError> {
    if input.execution_class != "qemu-guest-contained"
        || input.capture_path.is_some()
        || input.docgen_exact
        || !projection_digest
            .strip_prefix("sha256:")
            .is_some_and(crate::protected_data::hex64)
    {
        return Err(IdentityError("native_qemu_invocation_identity_invalid"));
    }
    Ok(invocation_frame(input, Some(projection_digest)))
}

/// Identity only, never admission. The Containerization projection digest
/// binds the C2b-authenticated producers, inputs and verifier source; the
/// caller retains and rechecks the session before every effect.
pub fn containerization_invocation_digest(
    input: &Invocation<'_>,
    mode: crate::native_guest::workload::Containerization,
    projection_digest: &str,
) -> Result<String, IdentityError> {
    if input.execution_class != "descendant-contained"
        || input.capture_path.is_some()
        || input.docgen_exact
        || !crate::containerization_projection::session::native_mode(mode)
        || !projection_digest
            .strip_prefix("sha256:")
            .is_some_and(crate::protected_data::hex64)
    {
        return Err(IdentityError(
            "native_containerization_invocation_identity_invalid",
        ));
    }
    Ok(invocation_frame_with(
        input,
        None,
        Some((
            crate::containerization_projection::Domain::new(mode).name(),
            projection_digest,
        )),
    ))
}

fn invocation_frame(input: &Invocation<'_>, qemu: Option<&str>) -> String {
    invocation_frame_with(input, qemu, None)
}

fn invocation_frame_with(
    input: &Invocation<'_>,
    qemu: Option<&str>,
    containerization: Option<(&str, &str)>,
) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"BuildFlightBrokerV1.invocation.v3\0");
    let mut put = |name: &[u8], value: &[u8]| {
        hasher.update(name);
        hasher.update(b"\0");
        hasher.update(value);
        hasher.update(b"\0");
    };
    put(b"worktree-identity", input.worktree_identity.as_bytes());
    put(
        b"execution-input-contract",
        input.contract_digest.as_bytes(),
    );
    put(b"semantic-env", input.semantic_env_digest.as_bytes());
    put(b"execution-class", input.execution_class.as_bytes());
    if let Some(projection) = qemu {
        put(b"qemu-guest-contained-projection", projection.as_bytes());
        put(
            b"qemu-guest-trusted-command-path",
            QEMU_TRUSTED_COMMAND_PATH.as_bytes(),
        );
    }
    if let Some((mode, projection)) = containerization {
        put(b"containerization-lifecycle-mode", mode.as_bytes());
        put(b"containerization-native-projection", projection.as_bytes());
    }
    put(
        b"singleflight-identity-mode",
        input.singleflight_identity_mode.as_bytes(),
    );
    put(
        b"singleflight-identity-digest",
        input.singleflight_identity_digest.as_bytes(),
    );
    put(
        b"captured-stdout-required",
        if input.capture_path.is_some() {
            b"true"
        } else {
            b"false"
        },
    );
    put(
        b"captured-stdout-path",
        input.capture_path.unwrap_or("").as_bytes(),
    );
    if input.capture_path.is_some() {
        put(
            b"captured-stdout-cargo-tool-identity",
            input
                .capture_tool_digest
                .unwrap_or("untrusted")
                .trim_start_matches("sha256:")
                .as_bytes(),
        );
        put(
            b"captured-stdout-singleflight-identity",
            input.singleflight_identity_digest.as_bytes(),
        );
    }
    if input.docgen_exact {
        put(
            b"docgen-cargo-tool-identity",
            input
                .docgen_tool_digest
                .unwrap_or("untrusted")
                .trim_start_matches("sha256:")
                .as_bytes(),
        );
        put(
            b"docgen-singleflight-identity",
            input.singleflight_identity_digest.as_bytes(),
        );
    }
    put(b"check-instructions", b"false");
    for item in input.passthrough {
        put(b"option", item);
    }
    for item in input.argv {
        put(b"argv", item);
    }
    hex::encode(hasher.finalize())
}

/// `action_id` (BuildFlightBrokerV1.action.v3).
pub fn action_id(source: &str, invocation: &str, semantic: &str, class: &str) -> String {
    digest_stream(&[
        b"BuildFlightBrokerV1.action.v3\0",
        source.as_bytes(),
        b"\0",
        invocation.as_bytes(),
        b"\0",
        semantic.as_bytes(),
        b"\0",
        class.as_bytes(),
        b"\0",
    ])
}

// ---------------------------------------------------------------------------
// Direct cargo x86_64-unknown-none RUSTFLAGS normalization.

/// `direct_cargo_x86_rustflags_*` facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X86Rustflags {
    pub applied: bool,
    pub valid: bool,
    pub blocking_reason: String,
}

const OWNED_PLAIN: &str =
    "--cfg curve25519_dalek_backend=\"serial\" --cfg polyval_force_soft --cfg aes_force_soft";
const OWNED_ENCODED: &str = "--cfg\u{1f}curve25519_dalek_backend=\"serial\"\u{1f}--cfg\u{1f}polyval_force_soft\u{1f}--cfg\u{1f}aes_force_soft";

fn owned_cfg(value: &str) -> bool {
    [
        "curve25519_dalek_backend",
        "polyval_force_soft",
        "aes_force_soft",
    ]
    .iter()
    .any(|name| value == *name || value.starts_with(&format!("{name}=")))
}

fn plain_overrides_owned(flags: &str) -> bool {
    let normalized: String = flags
        .chars()
        .map(|c| {
            if matches!(c, '\n' | '\r' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect();
    if normalized.trim().is_empty() {
        return false;
    }
    let mut expect_cfg = false;
    for token in normalized.split_whitespace() {
        if expect_cfg {
            if owned_cfg(token) {
                return true;
            }
            expect_cfg = false;
        }
        if token == "--cfg" {
            expect_cfg = true;
        } else if let Some(value) = token.strip_prefix("--cfg=")
            && owned_cfg(value)
        {
            return true;
        }
    }
    false
}

fn encoded_overrides_owned(encoded: &str) -> bool {
    let mut expect_cfg = false;
    for token in encoded.split('\u{1f}') {
        if expect_cfg {
            if owned_cfg(token) {
                return true;
            }
            expect_cfg = false;
        }
        if token == "--cfg" {
            expect_cfg = true;
        } else if let Some(value) = token.strip_prefix("--cfg=")
            && owned_cfg(value)
        {
            return true;
        }
    }
    false
}

fn env_get<'a>(env: &'a Env, name: &str) -> Option<&'a [u8]> {
    env.iter()
        .find(|(key, _)| key.as_slice() == name.as_bytes())
        .map(|(_, value)| value.as_slice())
}

fn env_set(env: &mut Env, name: &str, value: &str) {
    env.retain(|(key, _)| key.as_slice() != name.as_bytes());
    env.push((name.as_bytes().to_vec(), value.as_bytes().to_vec()));
}

fn env_unset(env: &mut Env, name: &str) {
    env.retain(|(key, _)| key.as_slice() != name.as_bytes());
}

/// `normalize_direct_cargo_x86_rustflags` applied to `env` in place.
pub fn normalize_x86_rustflags(
    env: &mut Env,
    direct_target: Option<&[u8]>,
    policy_override: bool,
) -> X86Rustflags {
    let mut facts = X86Rustflags {
        applied: false,
        valid: true,
        blocking_reason: "not_applicable".to_string(),
    };
    if direct_target != Some(b"x86_64-unknown-none") {
        return facts;
    }
    facts.applied = true;
    let fail = |facts: &mut X86Rustflags, reason: &str| {
        facts.valid = false;
        facts.blocking_reason = reason.to_string();
    };
    if policy_override {
        fail(&mut facts, "direct_cargo_x86_env_override_forbidden");
        return facts;
    }
    if let Some(encoded) = env_get(env, "CARGO_ENCODED_RUSTFLAGS") {
        let encoded = String::from_utf8_lossy(encoded).into_owned();
        if !encoded.is_empty()
            && (encoded.starts_with('\u{1f}')
                || encoded.ends_with('\u{1f}')
                || encoded.contains("\u{1f}\u{1f}"))
        {
            fail(&mut facts, "direct_cargo_x86_malformed_encoded_rustflags");
            return facts;
        }
        if encoded_overrides_owned(&encoded) {
            fail(&mut facts, "direct_cargo_x86_crypto_cfg_override_forbidden");
            return facts;
        }
        env_unset(env, "RUSTFLAGS");
        env_unset(env, "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS");
        let value = if encoded.is_empty() {
            OWNED_ENCODED.to_string()
        } else {
            format!("{encoded}\u{1f}{OWNED_ENCODED}")
        };
        env_set(env, "CARGO_ENCODED_RUSTFLAGS", &value);
        return facts;
    }
    let plain = env_get(env, "RUSTFLAGS")
        .or_else(|| env_get(env, "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS"))
        .map(|value| String::from_utf8_lossy(value).into_owned())
        .unwrap_or_default();
    if plain_overrides_owned(&plain) {
        fail(&mut facts, "direct_cargo_x86_crypto_cfg_override_forbidden");
        return facts;
    }
    env_unset(env, "CARGO_ENCODED_RUSTFLAGS");
    env_unset(env, "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS");
    let value = if plain.is_empty() {
        OWNED_PLAIN.to_string()
    } else {
        format!("{plain} {OWNED_PLAIN}")
    };
    env_set(env, "RUSTFLAGS", &value);
    facts
}

// ---------------------------------------------------------------------------
// External compile input projection.

fn expected_external_entry() -> Value {
    json!({
        "id": "compat_rootfs_cpio",
        "classification": "compile_public",
        "path": "dist/compat/rootfs.cpio",
        "consumer": "kernel_compile",
        "target_scope": "all_kagiroi_kernel_compile_targets",
        "required": true,
        "content_identity": "sha256",
        "max_bytes": 1_610_612_736u64,
        "raw_bytes_persisted": false,
    })
}

/// `os.stat` identity fields of the external input contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatId {
    device: u64,
    inode: u64,
    size: u64,
    mtime_ns: i128,
    ctime_ns: i128,
    mode: u32,
    uid: u32,
    nlink: u64,
    kind: u32,
}

impl StatId {
    fn from_raw(raw: &libc::stat) -> Self {
        StatId {
            device: raw.st_dev as u64,
            inode: raw.st_ino,
            size: raw.st_size as u64,
            mtime_ns: raw.st_mtime as i128 * 1_000_000_000 + raw.st_mtime_nsec as i128,
            ctime_ns: raw.st_ctime as i128 * 1_000_000_000 + raw.st_ctime_nsec as i128,
            mode: (raw.st_mode as u32) & 0o7777,
            uid: raw.st_uid,
            nlink: raw.st_nlink as u64,
            kind: (raw.st_mode as u32) & (libc::S_IFMT as u32),
        }
    }

    fn is_dir(&self) -> bool {
        self.kind == libc::S_IFDIR as u32
    }

    fn is_regular(&self) -> bool {
        self.kind == libc::S_IFREG as u32
    }

    fn value(&self) -> serde_json::Map<String, Value> {
        let mut map = serde_json::Map::new();
        map.insert("device".into(), json!(self.device));
        map.insert("inode".into(), json!(self.inode));
        map.insert("size".into(), json!(self.size));
        map.insert("mtime_ns".into(), json!(self.mtime_ns as i64));
        map.insert("ctime_ns".into(), json!(self.ctime_ns as i64));
        map.insert("mode".into(), json!(self.mode));
        map.insert("uid".into(), json!(self.uid));
        map.insert("nlink".into(), json!(self.nlink));
        map
    }
}

fn last_error() -> std::io::Error {
    std::io::Error::last_os_error()
}

fn fstat_fd(fd: libc::c_int) -> std::io::Result<StatId> {
    // SAFETY: `stat` is plain old data written by fstat.
    let mut raw: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid descriptor and writable buffer.
    if unsafe { libc::fstat(fd, &mut raw) } != 0 {
        return Err(last_error());
    }
    Ok(StatId::from_raw(&raw))
}

fn fstatat_nofollow(dir: libc::c_int, name: &std::ffi::CStr) -> std::io::Result<StatId> {
    // SAFETY: `stat` is plain old data written by fstatat.
    let mut raw: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid descriptor, C string and writable buffer.
    if unsafe { libc::fstatat(dir, name.as_ptr(), &mut raw, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        return Err(last_error());
    }
    Ok(StatId::from_raw(&raw))
}

fn open_at(
    dir: Option<libc::c_int>,
    name: &std::ffi::CStr,
    directory: bool,
) -> std::io::Result<File> {
    let mut flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    if directory {
        flags |= libc::O_DIRECTORY;
    }
    // SAFETY: valid C string (and descriptor when given).
    let fd = unsafe {
        match dir {
            Some(dir) => libc::openat(dir, name.as_ptr(), flags),
            None => libc::open(name.as_ptr(), flags),
        }
    };
    if fd < 0 {
        return Err(last_error());
    }
    // SAFETY: `fd` is a fresh descriptor owned by the returned File.
    Ok(unsafe { File::from_raw_fd(fd) })
}

enum ExternalFailure {
    Missing,
    Unreadable,
    Nonregular,
    SizeLimit,
    Unstable,
}

struct ExternalObservation {
    sha256: String,
    byte_len: u64,
    file_identity: serde_json::Map<String, Value>,
    parent_identities: Vec<Value>,
}

fn map_io(error: std::io::Error) -> ExternalFailure {
    match error.raw_os_error() {
        Some(libc::ENOENT) => ExternalFailure::Missing,
        _ => ExternalFailure::Unreadable,
    }
}

/// The descriptor walk of the projection.  `present` turns true once the
/// basename `stat` succeeds, exactly where bash sets `present = True`.
fn observe_external(
    repo_root: &Path,
    relative: &str,
    max_bytes: u64,
    hash: bool,
    present: &mut bool,
) -> Result<ExternalObservation, ExternalFailure> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::AsRawFd;
    let parts: Vec<&str> = relative.split('/').collect();
    let names: Vec<std::ffi::CString> = parts
        .iter()
        .map(|part| std::ffi::CString::new(*part).map_err(|_| ExternalFailure::Unreadable))
        .collect::<Result<_, _>>()?;
    let root = fs::canonicalize(repo_root).map_err(map_io)?;
    let root_name = std::ffi::CString::new(root.as_os_str().as_bytes())
        .map_err(|_| ExternalFailure::Unreadable)?;
    let mut opened: Vec<(File, Option<StatId>)> =
        vec![(open_at(None, &root_name, true).map_err(map_io)?, None)];
    let mut parent_identities = Vec::new();
    for index in 0..parts.len() - 1 {
        let directory = opened.last().expect("root opened").0.as_raw_fd();
        let before = fstatat_nofollow(directory, &names[index]).map_err(map_io)?;
        if !before.is_dir() {
            return Err(ExternalFailure::Nonregular);
        }
        let child = open_at(Some(directory), &names[index], true).map_err(map_io)?;
        let child_id = fstat_fd(child.as_raw_fd()).map_err(map_io)?;
        if child_id != before {
            return Err(ExternalFailure::Unstable);
        }
        let mut entry = serde_json::Map::new();
        entry.insert("path".into(), json!(parts[..=index].join("/")));
        entry.extend(child_id.value());
        parent_identities.push(Value::Object(entry));
        opened.push((child, Some(child_id)));
    }
    let directory = opened.last().expect("parent opened").0.as_raw_fd();
    let basename = &names[parts.len() - 1];
    let before = fstatat_nofollow(directory, basename).map_err(map_io)?;
    *present = true;
    if !before.is_regular() {
        return Err(ExternalFailure::Nonregular);
    }
    if before.size > max_bytes {
        return Err(ExternalFailure::SizeLimit);
    }
    let mut file = open_at(Some(directory), basename, false).map_err(map_io)?;
    let opened_id = fstat_fd(file.as_raw_fd()).map_err(map_io)?;
    if opened_id != before {
        return Err(ExternalFailure::Unstable);
    }
    let mut hasher = Sha256::new();
    if hash {
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let read = file.read(&mut buffer).map_err(map_io)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    let closed = fstat_fd(file.as_raw_fd()).map_err(map_io)?;
    let after = fstatat_nofollow(directory, basename).map_err(map_io)?;
    if before != closed || before != after {
        return Err(ExternalFailure::Unstable);
    }
    for index in 1..opened.len() {
        let expected = opened[index].1.expect("child identity");
        if fstat_fd(opened[index].0.as_raw_fd()).map_err(map_io)? != expected {
            return Err(ExternalFailure::Unstable);
        }
        let current =
            fstatat_nofollow(opened[index - 1].0.as_raw_fd(), &names[index - 1]).map_err(map_io)?;
        if current != expected {
            return Err(ExternalFailure::Unstable);
        }
    }
    Ok(ExternalObservation {
        sha256: format!("sha256:{}", hex::encode(hasher.finalize())),
        byte_len: before.size,
        file_identity: before.value(),
        parent_identities,
    })
}

/// External compile input consumer (`external_compile_input_consumer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Consumer {
    NotApplicable,
    DirectKernelCargo,
    XtaskKernelBuild,
}

impl Consumer {
    pub fn as_str(self) -> &'static str {
        match self {
            Consumer::NotApplicable => "not_applicable",
            Consumer::DirectKernelCargo => "direct_kernel_cargo",
            Consumer::XtaskKernelBuild => "xtask_kernel_build",
        }
    }
}

/// The one external compile input, `dist/compat/rootfs.cpio`, as the consumer
/// would read it now.
pub fn external_projection(
    contract: &Value,
    repo_root: &Path,
    consumer: Consumer,
) -> Result<Value, IdentityError> {
    let entry = expected_external_entry();
    if contract.get("schema").and_then(Value::as_str) != Some(CONTRACT_SCHEMA)
        || contract.get("external_compile_inputs") != Some(&json!([entry.clone()]))
    {
        return Err(IdentityError(
            "failed to compute external compile input identity",
        ));
    }
    let applicable = consumer != Consumer::NotApplicable;
    let mut kind = "not_applicable";
    let mut present = false;
    let mut byte_len = 0u64;
    let mut content = String::new();
    let mut file_identity = serde_json::Map::new();
    let mut parent_identities = Vec::new();
    let mut valid = true;
    let mut reason = "not_applicable".to_string();
    if applicable {
        let path = entry["path"].as_str().unwrap_or_default();
        let max_bytes = entry["max_bytes"].as_u64().unwrap_or_default();
        let mut observed_present = false;
        match observe_external(repo_root, path, max_bytes, true, &mut observed_present) {
            Ok(observation) => {
                kind = "regular_file";
                byte_len = observation.byte_len;
                content = observation.sha256;
                file_identity = observation.file_identity;
                parent_identities = observation.parent_identities;
            }
            Err(failure) => {
                valid = false;
                let (failed_kind, failed_reason) = match failure {
                    ExternalFailure::Missing => ("missing", "external_compile_input_missing"),
                    ExternalFailure::Unreadable => {
                        ("unreadable", "external_compile_input_unreadable")
                    }
                    ExternalFailure::Nonregular => {
                        ("nonregular", "external_compile_input_nonregular")
                    }
                    ExternalFailure::SizeLimit => {
                        ("oversized", "external_compile_input_size_limit_exceeded")
                    }
                    ExternalFailure::Unstable => ("unstable", "external_compile_input_unstable"),
                };
                kind = failed_kind;
                reason = failed_reason.into();
            }
        }
        present = observed_present;
    }
    let core = json!({
        "contract_entry": entry,
        "consumer": consumer.as_str(),
        "applicable": applicable,
        "present": present,
        "kind": kind,
        "byte_len": byte_len,
        "sha256": content,
    });
    let encoded = canonical_json(&core);
    let projection_digest = format!(
        "sha256:{}",
        digest_stream(&[
            b"BuildFlightBrokerV1.external-compile-input.v1\0",
            encoded.as_bytes(),
        ])
    );
    let mut result = serde_json::Map::new();
    result.insert(
        "schema".into(),
        json!("kagiroi.external_compile_input_projection.v1"),
    );
    result.insert(
        "contract".into(),
        json!("BuildFlightBrokerV1.ExternalCompileInputProjectionV1"),
    );
    if let Value::Object(core) = core {
        result.extend(core);
    }
    result.insert("projection_digest".into(), json!(projection_digest));
    result.insert("file_identity".into(), Value::Object(file_identity));
    result.insert("parent_identities".into(), Value::Array(parent_identities));
    result.insert("raw_bytes_persisted".into(), json!(false));
    result.insert("valid".into(), json!(valid));
    result.insert("blocking_reason".into(), json!(reason));
    Ok(Value::Object(result))
}

/// `external_compile_input_still_matches`.
pub fn external_still_matches(projection: &Value, repo_root: &Path) -> bool {
    if projection.get("applicable") != Some(&json!(true)) {
        return true;
    }
    if projection.get("valid") != Some(&json!(true)) {
        return false;
    }
    let path = projection["contract_entry"]["path"]
        .as_str()
        .unwrap_or_default();
    let mut present = false;
    match observe_external(repo_root, path, u64::MAX, false, &mut present) {
        Ok(observation) => {
            Value::Object(observation.file_identity) == projection["file_identity"]
                && Value::Array(observation.parent_identities) == projection["parent_identities"]
        }
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Execution input projection.

/// Facts the projection needs besides the contract and environment.
pub struct ProjectionInputs<'a> {
    pub execution_class: &'a str,
    pub x86: &'a X86Rustflags,
    pub command_audit_reason: &'a str,
    pub external: &'a Value,
    pub prebuilt_consumer: Option<&'a Value>,
    pub internal_authority_present: bool,
}

/// A computed projection (`semantic_env_contract_json` and its fields).
#[derive(Debug, Clone)]
pub struct Projection {
    pub value: Value,
    pub digest: String,
    pub contract_digest: String,
    pub valid: bool,
    pub blocking_reason: String,
}

fn string_set(contract: &Value, key: &str) -> Vec<String> {
    contract
        .get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// `compute_semantic_env_projection` for an environment without RemoteOps
/// inputs (the native classes reject those before this stage).
pub fn semantic_projection(
    contract_raw: &[u8],
    env: &Env,
    inputs: &ProjectionInputs<'_>,
) -> Result<Projection, IdentityError> {
    let failure = IdentityError("failed to compute semantic environment identity");
    let contract: Value = serde_json::from_slice(contract_raw).map_err(|_| failure.clone())?;
    if contract.get("schema").and_then(Value::as_str) != Some(CONTRACT_SCHEMA) {
        return Err(failure);
    }
    let expected_fd_authority = json!([{
        "reference_key": "KAGIROI_REMOTE_OPS_TOKEN_FILE",
        "ingress_owner": "BuildFlightBrokerV1",
        "projection_contract": "remoteops.secret_fd_projection.v1",
        "owner_projection": "unlinked_read_only_fd",
        "delegation_scope": "exact_runtime_consumer",
        "payload": "exact_32_ascii_hex_optional_single_lf_or_crlf",
    }]);
    if contract.get("secret_fd_authorities") != Some(&expected_fd_authority)
        || contract.get("secret_file_mappings") != Some(&json!([]))
    {
        return Err(failure);
    }
    let mut class_by_key: BTreeMap<String, &'static str> = BTreeMap::new();
    for class in [
        "compile_public",
        "runtime_resource",
        "profile_and_toolchain",
    ] {
        for key in string_set(&contract, class) {
            class_by_key.insert(key, class);
        }
    }
    let prefixes = string_set(&contract, "semantic_prefixes");
    let ignored: BTreeSet<String> = string_set(&contract, "broker_internal_ignored")
        .into_iter()
        .collect();
    let markers = string_set(&contract, "secret_name_segments");
    let suffixes = string_set(&contract, "secret_reference_suffixes");
    let secret_named = |key: &str| {
        let upper = key.to_uppercase();
        markers.iter().any(|marker| upper.contains(marker.as_str()))
    };
    let mut environment: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in env {
        let Ok(name) = String::from_utf8(name.clone()) else {
            continue;
        };
        environment.insert(name, String::from_utf8_lossy(value).into_owned());
    }
    let mut selected: BTreeSet<String> = class_by_key.keys().cloned().collect();
    for key in environment.keys() {
        if ignored.contains(key) {
            continue;
        }
        if prefixes
            .iter()
            .any(|prefix| key.starts_with(prefix.as_str()))
            || secret_named(key)
        {
            selected.insert(key.clone());
        }
    }
    // Python decodes environment bytes with surrogateescape and then fails
    // to encode a non-UTF-8 selected name or value: exit 74 in bash.
    for (name, value) in env {
        if let Ok(text) = std::str::from_utf8(name)
            && selected.contains(text)
            && std::str::from_utf8(value).is_err()
        {
            return Err(failure);
        }
        if std::str::from_utf8(name).is_err() {
            let lossy = String::from_utf8_lossy(name);
            if prefixes
                .iter()
                .any(|prefix| lossy.starts_with(prefix.as_str()))
                || secret_named(&lossy)
            {
                return Err(failure);
            }
        }
    }
    let contract_digest_hex = sha256_hex(contract_raw);
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.execution_input_projection.v1\0");
    hasher.update(Sha256::digest(contract_raw));
    hasher.update(b"execution-class.v1\0");
    hasher.update(inputs.execution_class.as_bytes());
    hasher.update(b"\0");
    hasher.update(b"direct-cargo-x86-rustflags.v1\0");
    hasher.update(if inputs.x86.applied { b"1" } else { b"0" });
    hasher.update(b"\0");
    let external_digest = inputs
        .external
        .get("projection_digest")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if inputs.external.get("schema").and_then(Value::as_str)
        != Some("kagiroi.external_compile_input_projection.v1")
        || inputs.external.get("contract").and_then(Value::as_str)
            != Some("BuildFlightBrokerV1.ExternalCompileInputProjectionV1")
        || !external_digest.starts_with("sha256:")
        || external_digest.len() != 71
    {
        return Err(failure);
    }
    hasher.update(b"external-compile-input.v1\0");
    hasher.update(external_digest.as_bytes());
    hasher.update(b"\0");
    if let Some(consumer) = inputs.prebuilt_consumer {
        hasher.update(b"prebuilt-cold-consumer.v1\0");
        hasher.update(canonical_json(consumer).as_bytes());
        hasher.update(b"\0");
    }
    let mut entries = Vec::new();
    let mut invalid_secret_keys: Vec<String> = Vec::new();
    let mut invalid_reference_keys: Vec<String> = Vec::new();
    for key in &selected {
        let present = environment.contains_key(key);
        let mut class_name = class_by_key
            .get(key)
            .copied()
            .unwrap_or("semantic_ambient")
            .to_string();
        let is_secret = secret_named(key);
        let reference = is_secret && suffixes.iter().any(|suffix| key.ends_with(suffix.as_str()));
        let value_for_digest: Vec<u8>;
        if is_secret && !reference && present {
            class_name = "ambient_secret_rejected".to_string();
            invalid_secret_keys.push(key.clone());
            value_for_digest = b"<ambient-secret-rejected>".to_vec();
        } else if key == "KAGIROI_REMOTE_OPS_TOKEN_FILE" && present {
            class_name = "secret_reference_invalid".to_string();
            invalid_reference_keys.push(key.clone());
            value_for_digest = b"<invalid-remoteops-secret-file-authority>".to_vec();
        } else if reference && present && key.ends_with("_FILE") {
            class_name = "secret_reference_invalid".to_string();
            invalid_reference_keys.push(key.clone());
            value_for_digest = b"<native-execution-secret-reference-forbidden>".to_vec();
        } else {
            if reference {
                class_name = "secret_reference".to_string();
            }
            value_for_digest = environment
                .get(key)
                .map(|value| value.as_bytes().to_vec())
                .unwrap_or_default();
        }
        hasher.update(key.as_bytes());
        hasher.update(b"\0");
        hasher.update(class_name.as_bytes());
        hasher.update(b"\0");
        hasher.update(if present { b"1" } else { b"0" });
        hasher.update(b"\0");
        hasher.update(&value_for_digest);
        hasher.update(b"\0");
        entries.push(json!({"key": key, "class": class_name, "present": present}));
    }
    let external_valid = inputs.external.get("valid") == Some(&json!(true));
    let consumer_valid = inputs
        .prebuilt_consumer
        .is_none_or(|value| value["valid"] == true);
    let valid = invalid_secret_keys.is_empty()
        && invalid_reference_keys.is_empty()
        && inputs.x86.valid
        && external_valid
        && consumer_valid
        && !inputs.internal_authority_present
        && inputs.command_audit_reason == "not_applicable";
    let blocking_reason = if !consumer_valid {
        inputs.prebuilt_consumer.unwrap()["blocking_reason"]
            .as_str()
            .unwrap_or("prebuilt_consumer_invalid")
            .to_string()
    } else if !inputs.x86.valid {
        inputs.x86.blocking_reason.clone()
    } else if !external_valid {
        inputs
            .external
            .get("blocking_reason")
            .and_then(Value::as_str)
            .unwrap_or("external_compile_input_invalid")
            .to_string()
    } else if inputs.internal_authority_present {
        "remote_ops_internal_authority_input_forbidden".to_string()
    } else if inputs.command_audit_reason != "not_applicable" {
        inputs.command_audit_reason.to_string()
    } else if !invalid_secret_keys.is_empty() {
        "ambient_secret_requires_file_reference".to_string()
    } else if !invalid_reference_keys.is_empty() {
        if invalid_reference_keys
            .iter()
            .any(|key| key == "KAGIROI_REMOTE_OPS_TOKEN_FILE")
        {
            "not_applicable".to_string()
        } else {
            "secret_file_reference_invalid".to_string()
        }
    } else {
        "not_applicable".to_string()
    };
    let digest = format!("sha256:{}", hex::encode(hasher.finalize()));
    let mut value = json!({
        "schema": "kagiroi.execution_input_projection.v1",
        "contract_schema": CONTRACT_SCHEMA,
        "contract_digest": format!("sha256:{contract_digest_hex}"),
        "semantic_env_digest": digest,
        "execution_class": inputs.execution_class,
        "execution_class_in_semantic_identity": true,
        "entries": entries,
        "raw_values_persisted": false,
        "secret_file_identity": "not_applicable_no_secret_authority",
        "secret_derived_metadata_persisted": false,
        "ambient_secret_keys": invalid_secret_keys,
        "invalid_secret_reference_keys": invalid_reference_keys,
        "secret_file_injections": [],
        "remote_ops_secret_authority": {
            "contract": "remoteops.secret_file_authority.v1",
            "reference_key": "KAGIROI_REMOTE_OPS_TOKEN_FILE",
            "present": false,
            "validated": false,
            "raw_secret_present": false,
            "token_path_persisted": false,
            "content_sha256_persisted": false,
            "acceptance_eligible": false,
            "release_proof": false,
            "external_projection_input_rejected": inputs.internal_authority_present,
        },
        "direct_cargo_x86_rustflags": {
            "contract": "DirectCargoX86RustflagsV1",
            "applied": inputs.x86.applied,
            "valid": inputs.x86.valid,
            "normalized_before_projection": true,
            "raw_values_persisted": false,
        },
        "external_compile_inputs": inputs.external,
        "valid": valid,
        "blocking_reason": blocking_reason,
    });
    if let Some(consumer) = inputs.prebuilt_consumer {
        value["prebuilt_xtask_consumer"] = consumer.clone();
    }
    Ok(Projection {
        value,
        digest,
        contract_digest: sha256_label(contract_raw),
        valid,
        blocking_reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contract() -> Vec<u8> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap();
        fs::read(root.join("xtask/support/execution-input-contract-v1.json")).unwrap()
    }

    fn env(items: &[(&str, &str)]) -> Env {
        items
            .iter()
            .map(|(name, value)| (name.as_bytes().to_vec(), value.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn not_applicable_external_projection_digest_is_stable() {
        let contract: Value = serde_json::from_slice(&contract()).unwrap();
        let projection =
            external_projection(&contract, Path::new("/"), Consumer::NotApplicable).unwrap();
        // SHA-256 of the domain prefix and canonical JSON with the 1536 MiB base limit.
        assert_eq!(
            projection["projection_digest"],
            "sha256:ac795da909bea52a87b065ed6a18e9f6c9f6af9f9231f1d4496ac9cfe174fa5c"
        );
        assert_eq!(projection["valid"], true);
        assert!(external_still_matches(&projection, Path::new("/")));
    }

    #[test]
    fn compat_rootfs_limit_is_inclusive_and_bound_to_the_contract() {
        let mut contract: Value = serde_json::from_slice(&contract()).unwrap();
        let entry = &contract["external_compile_inputs"][0];
        assert_eq!(entry, &expected_external_entry());
        let limit = entry["max_bytes"].as_u64().unwrap();
        assert_eq!(limit, 1536u64 << 20);

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let relative = entry["path"].as_str().unwrap();
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = File::create(path).unwrap();
        // Inspect sparse file metadata without reading a GiB of zeros.
        for size in [(1u64 << 30) + 1, limit] {
            file.set_len(size).unwrap();
            let mut present = false;
            let observed = observe_external(root, relative, limit, false, &mut present)
                .ok()
                .expect("in-range compat rootfs");
            assert!(present);
            assert_eq!(observed.byte_len, size);
        }
        file.set_len(limit + 1).unwrap();
        for consumer in [Consumer::DirectKernelCargo, Consumer::XtaskKernelBuild] {
            let blocked = external_projection(&contract, root, consumer).unwrap();
            assert_eq!(blocked["valid"], false);
            assert_eq!(blocked["kind"], "oversized");
            assert_eq!(
                blocked["blocking_reason"],
                "external_compile_input_size_limit_exceeded"
            );
        }
        for invalid in [1u64 << 30, limit + 1] {
            contract["external_compile_inputs"][0]["max_bytes"] = json!(invalid);
            assert!(external_projection(&contract, root, Consumer::NotApplicable).is_err());
        }
    }

    #[test]
    fn projection_selects_prefixes_and_fixed_keys() {
        let raw = contract();
        let contract_value: Value = serde_json::from_slice(&raw).unwrap();
        let external =
            external_projection(&contract_value, Path::new("/"), Consumer::NotApplicable).unwrap();
        let x86 = X86Rustflags {
            applied: false,
            valid: true,
            blocking_reason: "not_applicable".into(),
        };
        let inputs = ProjectionInputs {
            execution_class: "authority-free-local-diagnostic",
            x86: &x86,
            command_audit_reason: "not_applicable",
            external: &external,
            prebuilt_consumer: None,
            internal_authority_present: false,
        };
        let base = semantic_projection(
            &raw,
            &env(&[("PATH", "/usr/bin:/bin"), ("HOME", "/h"), ("LC_ALL", "C")]),
            &inputs,
        )
        .unwrap();
        assert!(base.valid);
        assert_eq!(base.contract_digest, sha256_label(&raw));
        let entries = base.value["entries"].as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry["key"] == "HOME" && entry["present"] == true)
        );
        assert!(!entries.iter().any(|entry| entry["key"] == "LC_ALL"));
        let ambient = semantic_projection(
            &raw,
            &env(&[
                ("PATH", "/usr/bin:/bin"),
                ("HOME", "/h"),
                ("QEMU_AUDIO_DRV", "none"),
                ("KAGIROI_BUILD_BROKER_ACTION_ID", "ignored"),
            ]),
            &inputs,
        )
        .unwrap();
        assert_ne!(ambient.digest, base.digest);
        let entries = ambient.value["entries"].as_array().unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry["key"] == "QEMU_AUDIO_DRV"
                    && entry["class"] == "semantic_ambient")
        );
        assert!(
            !entries
                .iter()
                .any(|entry| entry["key"] == "KAGIROI_BUILD_BROKER_ACTION_ID")
        );
        let audited = semantic_projection(
            &raw,
            &env(&[("PATH", "/usr/bin:/bin")]),
            &ProjectionInputs {
                command_audit_reason: "direct_cargo_subcommand_unsupported",
                ..inputs
            },
        )
        .unwrap();
        assert!(!audited.valid);
        assert_eq!(
            audited.blocking_reason,
            "direct_cargo_subcommand_unsupported"
        );
    }

    #[test]
    fn x86_normalization_appends_owned_flags_or_blocks_overrides() {
        let mut environment = env(&[("RUSTFLAGS", "-C opt-level=1")]);
        let facts = normalize_x86_rustflags(&mut environment, Some(b"x86_64-unknown-none"), false);
        assert!(facts.applied && facts.valid);
        assert_eq!(
            env_get(&environment, "RUSTFLAGS").unwrap(),
            format!("-C opt-level=1 {OWNED_PLAIN}").as_bytes()
        );
        let mut environment = env(&[("RUSTFLAGS", "--cfg aes_force_soft")]);
        let facts = normalize_x86_rustflags(&mut environment, Some(b"x86_64-unknown-none"), false);
        assert_eq!(
            facts.blocking_reason,
            "direct_cargo_x86_crypto_cfg_override_forbidden"
        );
        let mut environment = env(&[]);
        let facts = normalize_x86_rustflags(&mut environment, Some(b"aarch64-unknown-none"), false);
        assert!(!facts.applied);
        let facts = normalize_x86_rustflags(&mut environment, Some(b"x86_64-unknown-none"), true);
        assert_eq!(
            facts.blocking_reason,
            "direct_cargo_x86_env_override_forbidden"
        );
    }

    #[test]
    fn identity_digests_are_nul_framed() {
        assert_eq!(
            worktree_identity(Path::new("/r")),
            digest_stream(&[b"BuildFlightBrokerV1.worktree\0/r\0"])
        );
        assert_eq!(
            action_id("s", "i", "e", "c"),
            digest_stream(&[b"BuildFlightBrokerV1.action.v3\0s\0i\0e\0c\0"])
        );
        let digest = invocation_digest(&Invocation {
            worktree_identity: "w",
            contract_digest: "c",
            semantic_env_digest: "e",
            execution_class: "k",
            singleflight_identity_mode: "m",
            singleflight_identity_digest: "d",
            capture_path: None,
            capture_tool_digest: None,
            docgen_exact: false,
            docgen_tool_digest: None,
            passthrough: &[b"--timeout-secs".to_vec(), b"5".to_vec()],
            argv: &[b"true".to_vec()],
        });
        assert_eq!(
            digest,
            digest_stream(&[b"BuildFlightBrokerV1.invocation.v3\0worktree-identity\0w\0execution-input-contract\0c\0semantic-env\0e\0execution-class\0k\0singleflight-identity-mode\0m\0singleflight-identity-digest\0d\0captured-stdout-required\0false\0captured-stdout-path\0\0check-instructions\0false\0option\0--timeout-secs\0option\x005\0argv\0true\0"])
        );
    }

    /// Pairing row `test_real_broker_identity_projects_policy_only_into_its_own_argv`:
    /// with fixed worktree and semantic inputs (as the retired fixture), the
    /// storage limit reaches the identity only through its own argv. Two
    /// limits give two actions; the kernel-build action computed before and
    /// after them is the same and differs from both.
    #[test]
    fn a_storage_limit_changes_only_the_identity_of_its_own_argv() {
        const CLASS: &str = "authority-free-local-diagnostic";
        let identity = |argv: &[&str]| {
            let argv = argv
                .iter()
                .map(|item| item.as_bytes().to_vec())
                .collect::<Vec<_>>();
            let invocation = invocation_digest(&Invocation {
                worktree_identity: "fixture-worktree",
                contract_digest: "fixture-contract",
                semantic_env_digest: "fixture-semantic-env",
                execution_class: CLASS,
                singleflight_identity_mode: "fixture",
                singleflight_identity_digest: "fixture-singleflight",
                capture_path: None,
                capture_tool_digest: None,
                docgen_exact: false,
                docgen_tool_digest: None,
                passthrough: &[],
                argv: &argv,
            });
            action_id("fixture-source", &invocation, "fixture-semantic-env", CLASS)
        };
        let kernel = [
            "cargo",
            "build",
            "--package",
            "kagiroi_kernel",
            "--bin",
            "kagiroi_kernel",
            "--features",
            "kernel-build",
            "--target",
            "aarch64-unknown-none",
        ];
        let budget = |limit: &'static str| {
            [
                "python3",
                "scripts/kagiroi_storage_budget.py",
                "--limit-bytes",
                limit,
            ]
        };
        let before = identity(&kernel);
        let limited = [
            identity(&budget("307000000000")),
            identity(&budget("308000000000")),
        ];
        let after = identity(&kernel);
        assert_eq!(before, after, "the kernel-build action moved");
        assert_ne!(limited[0], limited[1], "budget limits share one action");
        assert!(limited.iter().all(|action| *action != before));
        assert!(before.len() == 64 && limited.iter().all(|action| action.len() == 64));
    }

    #[test]
    fn docgen_identity_binds_the_tool_and_singleflight_in_the_bash_order() {
        let input = Invocation {
            worktree_identity: "w",
            contract_digest: "c",
            semantic_env_digest: "e",
            execution_class: "k",
            singleflight_identity_mode: "m",
            singleflight_identity_digest: "d",
            capture_path: None,
            capture_tool_digest: None,
            docgen_exact: true,
            docgen_tool_digest: Some("tool"),
            passthrough: &[],
            argv: &[b"cargo".to_vec()],
        };
        assert_eq!(invocation_digest(&input), digest_stream(&[b"BuildFlightBrokerV1.invocation.v3\0worktree-identity\0w\0execution-input-contract\0c\0semantic-env\0e\0execution-class\0k\0singleflight-identity-mode\0m\0singleflight-identity-digest\0d\0captured-stdout-required\0false\0captured-stdout-path\0\0docgen-cargo-tool-identity\0tool\0docgen-singleflight-identity\0d\0check-instructions\0false\0argv\0cargo\0"]));
        assert_ne!(
            invocation_digest(&input),
            invocation_digest(&Invocation {
                docgen_tool_digest: None,
                ..input
            })
        );
    }

    #[test]
    fn qemu_identity_matches_the_existing_bash_nul_frame_and_binds_the_projection() {
        let args: Vec<Vec<u8>> = [
            "out/cargo/debug/xtask",
            "--arch",
            "aarch64",
            "mac-graphics-cold-search",
            "capture",
            "--workload-root",
            "/repo/out/review/workload",
            "--manifest-sha256",
            &"b".repeat(64),
            "--evidence-root",
            "/repo/out/review/capture",
        ]
        .iter()
        .map(|s| s.as_bytes().to_vec())
        .collect();
        let input = Invocation {
            worktree_identity: "w",
            contract_digest: "c",
            semantic_env_digest: "e",
            execution_class: "qemu-guest-contained",
            singleflight_identity_mode: "m",
            singleflight_identity_digest: "d",
            capture_path: None,
            capture_tool_digest: None,
            docgen_exact: false,
            docgen_tool_digest: None,
            passthrough: &[b"--timeout-secs".to_vec(), b"900".to_vec()],
            argv: &args,
        };
        let projection = format!("sha256:{}", "a".repeat(64));
        // Independent golden from the Bash printf sequence: guest fields
        // occur after execution-class and before singleflight identity.
        let digest = qemu_invocation_digest(&input, &projection).unwrap();
        assert_eq!(
            digest,
            "58d849749ad3e265a45c0e019d4fef63f4f75a170e380aa83b90f721048988e6"
        );
        assert_ne!(digest, invocation_digest(&input));
        assert_ne!(
            digest,
            qemu_invocation_digest(&input, &format!("sha256:{}", "c".repeat(64))).unwrap()
        );
        assert!(qemu_invocation_digest(&input, "unverified").is_err());
        assert!(
            qemu_invocation_digest(
                &Invocation {
                    execution_class: "descendant-contained",
                    ..input
                },
                &projection
            )
            .is_err()
        );
        assert!(
            qemu_invocation_digest(
                &Invocation {
                    capture_path: Some("out/capture"),
                    ..input
                },
                &projection
            )
            .is_err()
        );
        assert!(
            qemu_invocation_digest(
                &Invocation {
                    docgen_exact: true,
                    ..input
                },
                &projection
            )
            .is_err()
        );
    }

    #[test]
    fn containerization_identity_uses_the_typed_native_workloads_and_binds_each_mode() {
        use crate::native_guest::workload::Containerization::*;
        let args = [b"bash".to_vec()];
        let input = Invocation {
            worktree_identity: "w",
            contract_digest: "c",
            semantic_env_digest: "e",
            execution_class: "descendant-contained",
            singleflight_identity_mode: "m",
            singleflight_identity_digest: "d",
            capture_path: None,
            capture_tool_digest: None,
            docgen_exact: false,
            docgen_tool_digest: None,
            passthrough: &[],
            argv: &args,
        };
        let projection = format!("sha256:{}", "a".repeat(64));
        let mut seen = std::collections::BTreeSet::new();
        for mode in [
            OuterKvmKernelBuild,
            InputVmCapture,
            SurfaceCapture,
            HelloHotloadCapture,
            BoundaryPolicyCapture,
        ] {
            let digest = containerization_invocation_digest(&input, mode, &projection).unwrap();
            assert!(
                seen.insert(digest.clone()),
                "workload identity alias: {mode:?}"
            );
            assert_ne!(digest, invocation_digest(&input));
            assert_ne!(
                digest,
                containerization_invocation_digest(
                    &input,
                    mode,
                    &format!("sha256:{}", "b".repeat(64))
                )
                .unwrap()
            );
            assert!(containerization_invocation_digest(&input, mode, "unbound").is_err());
            for class in [
                "authority-free-local-diagnostic",
                "containerization-guest-contained",
                "qemu-guest-contained",
            ] {
                assert!(
                    containerization_invocation_digest(
                        &Invocation {
                            execution_class: class,
                            ..input
                        },
                        mode,
                        &projection
                    )
                    .is_err()
                );
            }
            assert!(
                containerization_invocation_digest(
                    &Invocation {
                        capture_path: Some("out/capture"),
                        ..input
                    },
                    mode,
                    &projection
                )
                .is_err()
            );
            assert!(
                containerization_invocation_digest(
                    &Invocation {
                        docgen_exact: true,
                        ..input
                    },
                    mode,
                    &projection
                )
                .is_err()
            );
        }
        for mode in [
            VmLifecycle,
            OuterKvmDeviceObservation,
            OuterKvmNestedQemuObservation,
        ] {
            assert!(containerization_invocation_digest(&input, mode, &projection).is_err());
        }
    }
}

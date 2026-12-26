#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) mod storage_placements;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) mod storage_placements {
    pub(crate) fn guest_services(_: &str, _: Option<&str>) -> anyhow::Result<serde_json::Value> {
        anyhow::bail!("GUEST_IMAGE_STORAGE_PROFILE_HOST_UNSUPPORTED")
    }
    pub(crate) fn verify(
        _: &serde_json::Value,
        _: &str,
        _: &str,
        _: &str,
    ) -> anyhow::Result<Vec<String>> {
        anyhow::bail!("GUEST_IMAGE_STORAGE_PROFILE_HOST_UNSUPPORTED")
    }
}
#[cfg(unix)]
pub(crate) mod proc_macro_seed;
pub(crate) mod service_trial;
pub(crate) mod storage_units;

use crate::cmd::aarch64_exception_return_inventory::{self, VerificationOriginV1};
use crate::cmd::kex;
use crate::cmd::wasm::build_wasm_policy;
use crate::env::arch::TargetArch;
use crate::env::build_env::{
    LinkerTarget, apply_compile_rustflags, apply_compile_rustflags_async, apply_fast_build_profile,
    apply_fast_build_profile_async, apply_fast_linker_env, apply_fast_linker_env_async,
    cargo_profile_dir, fingerprint_cfg_flag, full_compile_env_fingerprint,
    is_runtime_or_secret_build_env, merge_rustflags_with_build_env_fingerprint,
};
use crate::env::env_utils::workspace_root;
use crate::paths::out_paths;
use crate::util::build_cache::{BuildCache, CacheEntry, OutputFingerprint};
use crate::util::host_sha256::HostSha256;
use anyhow::{Context, Result, bail, ensure};
use kagiroi_broker::cargo_artifact::detach_from_build;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::process::Command as AsyncCommand;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TestLane {
    Core,
    Service,
    Fullstack,
    SemanticPr,
    SemanticNightly,
}

impl TestLane {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Core => "core",
            Self::Service => "service",
            Self::Fullstack => "fullstack",
            Self::SemanticPr => "semantic-pr",
            Self::SemanticNightly => "semantic-nightly",
        }
    }
}

const LOCK_WAIT_BOUND_TICKS_ENV: &str = "KAGIROI_LOCK_WAIT_BOUND_TICKS";
const LOCK_WAIT_BOUND_FEATURE: &str = "lock-wait-bound-diagnostic";

/// Diagnostic kernel build only: the explicit `--lock-wait-bound-ticks` argv
/// selects the Kernel feature and hands its bound to the Kernel compile. The
/// bound never lives in source, and builds without the argv never set it.
pub(crate) fn select_lock_wait_bound_diagnostic(ticks: u64) {
    crate::env::mutation::set_var(LOCK_WAIT_BOUND_TICKS_ENV, ticks.to_string());
    let features = kernel_features_from_env().unwrap_or_default();
    let mut features: Vec<&str> = features
        .split(',')
        .map(str::trim)
        .filter(|feature| !feature.is_empty() && *feature != LOCK_WAIT_BOUND_FEATURE)
        .collect();
    features.push(LOCK_WAIT_BOUND_FEATURE);
    crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", features.join(","));
}

fn kernel_features_from_env() -> Option<String> {
    // Prefer KAGIROI_KERNEL_FEATURES, fallback to KAGIROI_FEATURES for convenience
    env::var("KAGIROI_KERNEL_FEATURES")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| env::var("KAGIROI_FEATURES").ok().filter(|s| !s.is_empty()))
}

const CARGO_ENCODED_RUSTFLAGS_KEY: &str = "CARGO_ENCODED_RUSTFLAGS";
const CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS_KEY: &str =
    "CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS";
const CARGO_ENCODED_RUSTFLAGS_SEPARATOR: char = '\u{1f}';
const X86_64_FREESTANDING_CRYPTO_OWNED_CFGS: &[&str] = &[
    "curve25519_dalek_backend",
    "polyval_force_soft",
    "aes_force_soft",
];
const X86_64_FREESTANDING_CRYPTO_RUSTFLAGS: &str = concat!(
    r#"--cfg curve25519_dalek_backend="serial" "#,
    "--cfg polyval_force_soft --cfg aes_force_soft"
);
const X86_64_NON_PIE_RUSTFLAGS: &str = "-C link-arg=-no-pie";
/// Newer code goes on with the pointers to functions the desktop holds
/// (`crate::cmd::live_core`). LLVM otherwise keeps one of several functions
/// that are the same by chance: a pointer then no longer tells which was
/// meant, and the others have no address at all.
const AARCH64_DISPLAY_RUSTFLAGS: &str = "-Zmerge-functions=disabled";
const AARCH64_STORAGE_LINKER_RUSTFLAGS: &str =
    "-C link-arg=-TlibraryOS/storageos/linker-aarch64.ld";
// The unified stop record walks the stopping core's frame chain, so every
// Kernel function keeps a frame record on both architectures.
const KERNEL_FRAME_POINTER_RUSTFLAGS: &str = "-C force-frame-pointers=yes";
const AARCH64_KERNEL_RUSTFLAGS: &str =
    "-C link-arg=-Tkernel/linker-aarch64.ld -C force-frame-pointers=yes";

mod kernel_elf {
    use super::*;

    /// The final ELF passed the checks required for this target. Only
    /// `inspect` can return this value, including on a cache hit. The
    /// exception-return inventory only applies to AArch64.
    #[must_use]
    pub(super) struct Inspected(());

    pub(super) fn inspect(
        arch: TargetArch,
        release: bool,
        verification_origin: VerificationOriginV1,
    ) -> Result<Inspected> {
        if !matches!(arch, TargetArch::Aarch64) {
            return Ok(Inspected(()));
        }
        let kernel_elf = kernel_output_path(arch, release);
        let profile = cargo_profile_dir(release);
        // One read and one SHA-256 of the final ELF serve all three checks.
        let elf =
            aarch64_exception_return_inventory::verify_built_aarch64_kernel_exception_returns(
                &kernel_elf,
                profile,
                verification_origin,
            )?;
        crate::cmd::aarch64_kernel_alias::verify_built(&elf, profile)?;
        crate::cmd::kernel_terminal_park_inventory::verify_built(&elf, profile)?;
        Ok(Inspected(()))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EffectiveFreestandingRustflags {
    Plain(String),
    Encoded(String),
}

impl EffectiveFreestandingRustflags {
    fn cache_identity(&self) -> String {
        match self {
            Self::Plain(value) => format!("RUSTFLAGS\0{value}"),
            Self::Encoded(value) => format!("{CARGO_ENCODED_RUSTFLAGS_KEY}\0{value}"),
        }
    }
}

fn append_rustflags_segment(merged: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if !merged.is_empty() {
        merged.push(' ');
    }
    merged.push_str(trimmed);
}

fn x86_freestanding_crypto_cfg_is_owned(value: &str) -> bool {
    X86_64_FREESTANDING_CRYPTO_OWNED_CFGS.iter().any(|name| {
        value == *name
            || value
                .strip_prefix(name)
                .is_some_and(|rest| rest.starts_with('='))
    })
}

fn reject_ambient_x86_crypto_override(tokens: &[&str]) -> Result<()> {
    let mut cfg_value_follows = false;
    let overrides_backend = tokens.iter().any(|token| {
        if cfg_value_follows {
            cfg_value_follows = false;
            return x86_freestanding_crypto_cfg_is_owned(token);
        }
        if *token == "--cfg" {
            cfg_value_follows = true;
            return false;
        }
        token
            .strip_prefix("--cfg=")
            .is_some_and(x86_freestanding_crypto_cfg_is_owned)
    });
    if overrides_backend {
        bail!("ambient Rust flags must not override Kagiroi-owned freestanding x86_64 crypto cfgs");
    }
    Ok(())
}

fn validate_ambient_encoded_rustflags(value: &str, reject_backend_override: bool) -> Result<()> {
    if value.is_empty() {
        return Ok(());
    }
    let tokens = value
        .split(CARGO_ENCODED_RUSTFLAGS_SEPARATOR)
        .collect::<Vec<_>>();
    for token in &tokens {
        if token.is_empty() {
            bail!(
                "{CARGO_ENCODED_RUSTFLAGS_KEY} contains an empty flag token; \
                 deterministic freestanding builds reject malformed encoded flags"
            );
        }
    }
    if reject_backend_override {
        reject_ambient_x86_crypto_override(&tokens)?;
    }
    Ok(())
}

fn append_encoded_rustflags_segment(encoded: &mut String, segment: &str) {
    for token in segment.split_whitespace() {
        if !encoded.is_empty() {
            encoded.push(CARGO_ENCODED_RUSTFLAGS_SEPARATOR);
        }
        encoded.push_str(token);
    }
}

fn compose_freestanding_rustflags_from(
    plain: Option<&str>,
    encoded: Option<&str>,
    target_specific: Option<&str>,
    fingerprint: &str,
    arch: TargetArch,
    extra: Option<&str>,
) -> Result<EffectiveFreestandingRustflags> {
    if let Some(encoded) = encoded {
        validate_ambient_encoded_rustflags(encoded, matches!(arch, TargetArch::X86_64))?;
        let mut merged = encoded.to_string();
        append_encoded_rustflags_segment(&mut merged, fingerprint);
        if matches!(arch, TargetArch::X86_64) {
            append_encoded_rustflags_segment(&mut merged, X86_64_FREESTANDING_CRYPTO_RUSTFLAGS);
        }
        if let Some(extra) = extra {
            append_encoded_rustflags_segment(&mut merged, extra);
        }
        return Ok(EffectiveFreestandingRustflags::Encoded(merged));
    }

    // Cargo only consults target-specific rustflags when neither encoded nor
    // global RUSTFLAGS is present. Preserve that exact precedence before
    // promoting the effective value into the single flag channel owned by
    // this build command.
    let effective_plain = match plain {
        Some(value) => Some(value),
        None if matches!(arch, TargetArch::X86_64) => target_specific,
        None => None,
    };
    let mut merged = effective_plain.unwrap_or_default().trim().to_string();
    if matches!(arch, TargetArch::X86_64) {
        let tokens = merged.split_whitespace().collect::<Vec<_>>();
        reject_ambient_x86_crypto_override(&tokens)?;
    }
    append_rustflags_segment(&mut merged, fingerprint);
    if matches!(arch, TargetArch::X86_64) {
        append_rustflags_segment(&mut merged, X86_64_FREESTANDING_CRYPTO_RUSTFLAGS);
    }
    if let Some(extra) = extra {
        append_rustflags_segment(&mut merged, extra);
    }
    Ok(EffectiveFreestandingRustflags::Plain(merged))
}

fn utf8_env_optional(key: &str) -> Result<Option<String>> {
    match env::var(key) {
        Ok(value) => Ok(Some(value)),
        Err(env::VarError::NotPresent) => Ok(None),
        Err(env::VarError::NotUnicode(_)) => {
            bail!("{key} must be valid UTF-8 for deterministic build identity")
        }
    }
}

fn effective_freestanding_rustflags(
    arch: TargetArch,
    extra: Option<&str>,
) -> Result<EffectiveFreestandingRustflags> {
    let plain = utf8_env_optional("RUSTFLAGS")?;
    let encoded = utf8_env_optional(CARGO_ENCODED_RUSTFLAGS_KEY)?;
    let target_specific = if matches!(arch, TargetArch::X86_64) {
        utf8_env_optional(CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS_KEY)?
    } else {
        None
    };
    compose_freestanding_rustflags_from(
        plain.as_deref(),
        encoded.as_deref(),
        target_specific.as_deref(),
        &fingerprint_cfg_flag(),
        arch,
        extra,
    )
}

fn apply_freestanding_rustflags_async(
    cmd: &mut AsyncCommand,
    arch: TargetArch,
    extra: Option<&str>,
) -> Result<()> {
    if matches!(arch, TargetArch::X86_64) {
        cmd.env_remove(CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS_KEY);
    }
    match effective_freestanding_rustflags(arch, extra)? {
        EffectiveFreestandingRustflags::Plain(value) => {
            cmd.env_remove(CARGO_ENCODED_RUSTFLAGS_KEY);
            cmd.env("RUSTFLAGS", value);
        }
        EffectiveFreestandingRustflags::Encoded(value) => {
            cmd.env_remove("RUSTFLAGS");
            cmd.env(CARGO_ENCODED_RUSTFLAGS_KEY, value);
        }
    }
    Ok(())
}

fn apply_freestanding_rustflags(
    cmd: &mut Command,
    arch: TargetArch,
    extra: Option<&str>,
) -> Result<()> {
    if matches!(arch, TargetArch::X86_64) {
        cmd.env_remove(CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS_KEY);
    }
    match effective_freestanding_rustflags(arch, extra)? {
        EffectiveFreestandingRustflags::Plain(value) => {
            cmd.env_remove(CARGO_ENCODED_RUSTFLAGS_KEY);
            cmd.env("RUSTFLAGS", value);
        }
        EffectiveFreestandingRustflags::Encoded(value) => {
            cmd.env_remove("RUSTFLAGS");
            cmd.env(CARGO_ENCODED_RUSTFLAGS_KEY, value);
        }
    }
    Ok(())
}

fn user_program_extra_rustflags(program: &str, arch: TargetArch) -> Option<&'static str> {
    if matches!(arch, TargetArch::X86_64) && program != "orchestratoros" {
        Some(X86_64_NON_PIE_RUSTFLAGS)
    } else if matches!(arch, TargetArch::Aarch64) && program == "storageos" {
        Some(AARCH64_STORAGE_LINKER_RUSTFLAGS)
    } else if matches!(arch, TargetArch::Aarch64) && program == "displayos" {
        Some(AARCH64_DISPLAY_RUSTFLAGS)
    } else {
        None
    }
}

fn kernel_extra_rustflags(arch: TargetArch) -> Option<&'static str> {
    Some(match arch {
        TargetArch::Aarch64 => AARCH64_KERNEL_RUSTFLAGS,
        TargetArch::X86_64 => KERNEL_FRAME_POINTER_RUSTFLAGS,
    })
}

fn fingerprint_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("fingerprint対象ファイルを開けません: {}", path.display()))?;
    let mut buf = [0u8; 64 * 1024];
    let mut hash: u64 = 14_695_981_039_346_656_037; // FNV-1a offset basis (64-bit)
    const FNV_PRIME: u64 = 1_099_511_628_211;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            hash ^= b as u64;
            hash = hash.wrapping_mul(FNV_PRIME);
        }
    }
    let len = fs::metadata(path)
        .with_context(|| {
            format!(
                "fingerprint対象ファイルのメタ情報取得に失敗: {}",
                path.display()
            )
        })?
        .len();
    Ok(format!("{}:{:016x}", len, hash))
}

const BUILD_CACHE_ENV_KEY: &str = "KAGIROI_BUILD_CACHE";
const USER_PROGRAM_COMPILE_PORT_ENVS: &[&str] = &[
    "CODEX_APP_SERVER_PORT",
    "DISPLAYOS_NET_DNS_OVERRIDE_PORT",
    "DISPLAYOS_NET_EXTERNAL_PORT",
    "DISPLAYOS_NET_SOCKET_PORT",
    "DISPLAYOS_NET_SOCKET_V1_PORT",
    "DISPLAYOS_NET_TCP_PORT",
    "NET_SOCKET_V1_DEMO_PORT",
];

fn build_cache_enabled() -> bool {
    if storage_units::capturing() {
        return false;
    }
    env::var(BUILD_CACHE_ENV_KEY)
        .map(|v| v == "1")
        .unwrap_or(false)
}

fn build_cache_key(step: &str, arch: TargetArch, release: bool) -> String {
    format!(
        "{step}:{}:{}",
        arch.user_target(),
        if release { "release" } else { "debug" }
    )
}

fn build_cache_path() -> PathBuf {
    out_paths::resolve_build_cache_path()
}

fn cache_hit(
    step: &str,
    arch: TargetArch,
    release: bool,
    fingerprint: &str,
    outputs: &[PathBuf],
) -> Result<bool> {
    if !build_cache_enabled() {
        return Ok(false);
    }
    let path = build_cache_path();
    let cache = BuildCache::load(&path)?;
    let key = build_cache_key(step, arch, release);
    if let Some(entry) = cache.entry(&key) {
        if cache_entry_matches_outputs(entry, step, arch, fingerprint, outputs)? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn cache_entry_matches_outputs(
    entry: &CacheEntry,
    step: &str,
    arch: TargetArch,
    fingerprint: &str,
    outputs: &[PathBuf],
) -> Result<bool> {
    let current_outputs = outputs
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    if entry.fingerprint != fingerprint || entry.outputs != current_outputs {
        return Ok(false);
    }
    let Some(stored_output_fingerprints) = &entry.output_fingerprints else {
        return Ok(false);
    };
    if !cached_outputs_are_valid(step, arch, outputs)? {
        return Ok(false);
    }
    let current_output_fingerprints = output_fingerprints_for(outputs)?;
    Ok(stored_output_fingerprints == &current_output_fingerprints)
}

fn cached_outputs_are_valid(step: &str, arch: TargetArch, outputs: &[PathBuf]) -> Result<bool> {
    if !outputs.iter().all(|p| p.exists()) {
        return Ok(false);
    }
    if step != "user-programs" {
        return Ok(true);
    }
    for path in outputs {
        if !verify_kex_output_cas(path, arch)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn verify_kex_output_cas(path: &Path, arch: TargetArch) -> Result<bool> {
    if path.extension().and_then(|ext| ext.to_str()) != Some("kex") {
        return Ok(true);
    }
    let parent = match path.parent() {
        Some(parent) => parent,
        None => return Ok(false),
    };
    if parent.file_name().and_then(|name| name.to_str()) == Some("cas") {
        return Ok(false);
    }
    let bytes = fs::read(path)
        .with_context(|| format!("KEX current head の読み込みに失敗: {}", path.display()))?;
    let Ok((_, verified_key)) = kex::verified_build_digests(&bytes, arch) else {
        return Ok(false);
    };
    let cas_hash = hex::encode(verified_key);
    let cas_path = parent.join("cas").join(format!("{cas_hash}.kex"));
    let mut cas = match fs::File::open(&cas_path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => {
            return Err(err)
                .with_context(|| format!("KEX CAS の読み込みに失敗: {}", cas_path.display()));
        }
    };
    // Compare the complete signed file, including the signature omitted
    // from the key. Never allocate a second image based on a cache file.
    let meta = cas.metadata()?;
    if !meta.is_file() || meta.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut buffer = [0u8; 64 * 1024];
    for expected in bytes.chunks(buffer.len()) {
        let chunk = &mut buffer[..expected.len()];
        cas.read_exact(chunk)
            .with_context(|| format!("KEX CAS の読み込みに失敗: {}", cas_path.display()))?;
        if chunk != expected {
            return Ok(false);
        }
    }
    Ok(cas.read(&mut buffer[..1])? == 0)
}

fn output_fingerprints_for(outputs: &[PathBuf]) -> Result<Vec<OutputFingerprint>> {
    // Bound I/O concurrency to xtask's existing worker pool. Collect in input
    // order so simultaneous failures still report the first failing path.
    let fingerprints: Vec<Result<OutputFingerprint>> = outputs
        .par_iter()
        .map(|path| {
            let fingerprint = fingerprint_file(path).with_context(|| {
                format!(
                    "build-cache output fingerprint 生成に失敗: {}",
                    path.display()
                )
            })?;
            Ok(OutputFingerprint {
                path: path.display().to_string(),
                fingerprint,
            })
        })
        .collect();
    fingerprints.into_iter().collect()
}

fn update_cache(
    step: &str,
    arch: TargetArch,
    release: bool,
    fingerprint: String,
    outputs: &[PathBuf],
) -> Result<()> {
    if !build_cache_enabled() {
        return Ok(());
    }
    let path = build_cache_path();
    let mut cache = BuildCache::load(&path)?;
    let key = build_cache_key(step, arch, release);
    let output_list = outputs
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>();
    let output_fingerprints = output_fingerprints_for(outputs)?;
    cache.update(key, fingerprint, output_list, output_fingerprints);
    cache.save(&path)?;
    Ok(())
}

fn is_excluded_rel(rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    rel.starts_with(".git/")
        || rel.starts_with("target/")
        || rel.starts_with("out/")
        || rel.starts_with("dist/")
        || rel.starts_with("tmp/")
        || rel.starts_with("gen/kex/")
}

fn collect_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let root = workspace_root();
    collect_files_from_root(&root, paths)
}

fn collect_files_from_root(root: &Path, paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for path in paths {
        let abs = if path.is_absolute() {
            path.clone()
        } else {
            root.join(path)
        };
        if abs.is_file() {
            // Explicit file roots are intentional build inputs even when their
            // parent tree is normally excluded from recursive discovery.
            out.push(abs);
            continue;
        }
        if abs.is_dir() {
            collect_files_in_dir(&abs, root, &mut out)?;
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

fn collect_files_in_dir(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if let Ok(rel) = path.strip_prefix(root) {
            if is_excluded_rel(&rel.to_string_lossy()) {
                continue;
            }
        }
        if path.is_dir() {
            collect_files_in_dir(&path, root, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn add_env_fingerprint(hasher: &mut Sha256, key: &str) {
    let value = env::var(key).ok();
    hasher.update(key.as_bytes());
    hasher.update(b"@");
    hasher.update(if value.is_some() { b"1" } else { b"0" });
    hasher.update(b"=");
    if let Some(value) = value.as_deref() {
        hasher.update(value.as_bytes());
    }
    hasher.update(b"\0");
}

fn add_kv_fingerprint(hasher: &mut Sha256, key: &str, value: &str) {
    hasher.update(key.as_bytes());
    hasher.update(b"=");
    hasher.update(value.as_bytes());
    hasher.update(b"\0");
}

fn fingerprint_inputs(label: &str, files: &[PathBuf]) -> Result<String> {
    // Preserve the exact SHA-256 input stream and cache identity. The host
    // implementation avoids the workspace's unoptimised no_std SHA backend;
    // every input is still read on each request and failures never fall back.
    let mut hasher = HostSha256::new("BUILD_INPUT_FINGERPRINT")?;
    feed_input_fingerprint(label, files, |bytes| hasher.update(bytes))?;
    Ok(hex::encode(hasher.finalize()?))
}

fn feed_input_fingerprint(
    label: &str,
    files: &[PathBuf],
    mut update: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let root = workspace_root();
    for (key, value) in [("label", label), ("toolchain", toolchain_identity()?)] {
        update(key.as_bytes())?;
        update(b"=")?;
        update(value.as_bytes())?;
        update(b"\0")?;
    }
    for path in files {
        let rel = path
            .strip_prefix(&root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        update(rel.as_bytes())?;
        update(b"\0")?;
        let meta = fs::metadata(path)
            .with_context(|| format!("fingerprint input metadata: {}", path.display()))?;
        if !meta.is_file() {
            bail!(
                "fingerprint input is not a regular file: {}",
                path.display()
            );
        }
        update(&meta.len().to_le_bytes())?;
        let mut file = fs::File::open(path)
            .with_context(|| format!("open fingerprint input: {}", path.display()))?;
        let mut buffer = [0u8; 1024 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .with_context(|| format!("read fingerprint input: {}", path.display()))?;
            if read == 0 {
                break;
            }
            update(&buffer[..read])?;
        }
    }
    Ok(())
}

fn toolchain_identity() -> Result<&'static str> {
    static TOOLCHAIN_IDENTITY: OnceLock<Result<String, String>> = OnceLock::new();
    TOOLCHAIN_IDENTITY
        .get_or_init(|| {
            let mut identity = String::new();
            for (tool, args) in [("rustc", &["-vV"][..]), ("cargo", &["-Vv"][..])] {
                let output = Command::new(tool)
                    .args(args)
                    .output()
                    .map_err(|error| format!("run {tool} {}: {error}", args.join(" ")))?;
                if !output.status.success() {
                    return Err(format!(
                        "{tool} {} failed: {}",
                        args.join(" "),
                        String::from_utf8_lossy(&output.stderr).trim()
                    ));
                }
                identity.push_str(tool);
                identity.push('\0');
                identity.push_str(&String::from_utf8_lossy(&output.stdout));
                identity.push('\0');
            }
            Ok(hex::encode(Sha256::digest(identity.as_bytes())))
        })
        .as_deref()
        .map_err(|error| anyhow::anyhow!("toolchain identity unavailable: {error}"))
}

/// User programs the image build compiles for the guest before the KEX pass,
/// in dependency order (DisplayOS embeds them).
pub(crate) mod browser_system;

pub(crate) const GUEST_BASE_PROGRAMS: [&str; 15] = [
    "hello_world",
    "busy_loop",
    "yield_ping",
    "spin_nosyscall",
    "proc_ipc_demo",
    "net_socket_v1_demo",
    "codex_app_server",
    "win_hello",
    "kagiroi_native_window_probe",
    "endpoint_mmio_probe",
    "virtio_gpu_probe",
    "wayland_probe_xdg_toplevel",
    "storageos",
    "networkos",
    "diagnosticsos",
];
const GUEST_ORCHESTRATOROS_PACKAGE: &str = "orchestratoros";
const GUEST_LINUX_COMPAT_PACKAGE: &str = "linux_compat_guest_app";
const GUEST_DISPLAYOS_PACKAGE: &str = "displayos";
const GUEST_KERNEL_PACKAGE: &str = "kagiroi_kernel";
const GUEST_BOOT_PACKAGE: &str = "boot";

/// The packages the image build compiles for an architecture's guest target
/// (`TargetArch::kernel_target`): the user programs, the orchestrator (normal
/// and recovery), the Linux compat guest, DisplayOS and the kernel.
fn guest_kernel_target_packages() -> Vec<&'static str> {
    let mut packages = GUEST_BASE_PROGRAMS.to_vec();
    packages.extend([
        GUEST_ORCHESTRATOROS_PACKAGE,
        GUEST_LINUX_COMPAT_PACKAGE,
        GUEST_DISPLAYOS_PACKAGE,
        GUEST_KERNEL_PACKAGE,
    ]);
    packages.sort_unstable();
    packages.dedup();
    packages
}

/// Every workspace package whose build output ends up in a guest image: the
/// packages compiled for a guest target, the boot loader, and the Wasm
/// scheduling policy DisplayOS embeds when `kwasm-policy` is enabled. The
/// build commands name their packages only through these constants, so the
/// dev-loop live classifier that derives guest linkage from this list follows
/// the build.
pub(crate) fn guest_image_root_packages() -> Vec<&'static str> {
    let mut roots = guest_kernel_target_packages();
    roots.extend([GUEST_BOOT_PACKAGE, crate::cmd::wasm::WASM_POLICY_PACKAGE]);
    roots.sort_unstable();
    roots.dedup();
    roots
}

const COMPAT_ROOTFS_CPIO: &str = "dist/compat/rootfs.cpio";
const COMPAT_ROOTFS_SHA256: &str = "dist/compat/rootfs.cpio.sha256";
const COMPAT_ROOTFS_BUILDER: &str = "scripts/build_compat_rootfs.py";
const WINDOWS_GUEST_BUNDLE: &str = "dist/compat/windows-guest.zip";
const WINDOWS_GUEST_INSTALLER: &str = "scripts/kagiroi_windows_guest.py";
static WINDOWS_GUEST: OnceLock<WindowsLayout> = OnceLock::new();
static CPP_GUEST: OnceLock<()> = OnceLock::new();
static X64_GUEST: OnceLock<String> = OnceLock::new();

pub(crate) fn select_x64_guest(arch: TargetArch, label: &str) -> Result<()> {
    ensure!(arch == TargetArch::Aarch64, "x64 guest requires AArch64");
    ensure!(
        (1..=32).contains(&label.len())
            && label.as_bytes()[0].is_ascii_alphanumeric()
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_')),
        "invalid x64 guest label"
    );
    ensure!(
        X64_GUEST.get_or_init(|| label.to_string()) == label,
        "conflicting x64 guest labels"
    );
    Ok(())
}

pub(crate) fn select_cpp_guest() {
    CPP_GUEST.get_or_init(|| ());
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowsLayout {
    Standard,
    Arm64Browser,
    Arm64Chrome,
}

fn windows_runtime(root: &Path) -> Result<serde_json::Value> {
    let runtime = Command::new("python3")
        .current_dir(root)
        .args(["-I", "-S", WINDOWS_GUEST_INSTALLER, "--inputs"])
        .output()?;
    ensure!(runtime.status.success(), "WINDOWS_GUEST_INPUTS_UNAVAILABLE");
    Ok(serde_json::from_slice(&runtime.stdout)?)
}

fn windows_layout(runtime: &serde_json::Value) -> WindowsLayout {
    if runtime["schema"].as_str() != Some("kagiroi.windows.chrome_arm64.v1") {
        return WindowsLayout::Standard;
    }
    // v1 omits the browser field for the original Chrome archive. The
    // Chromium snapshot and portable app bundles explicitly set that field.
    if runtime.get("browser").is_none()
        && runtime["archive_sha256"].is_string()
        && runtime["wine_arm64"].is_object()
    {
        WindowsLayout::Arm64Chrome
    } else {
        WindowsLayout::Arm64Browser
    }
}

pub(crate) fn select_windows_guest() -> Result<()> {
    let layout = windows_layout(&windows_runtime(&workspace_root())?);
    ensure!(
        *WINDOWS_GUEST.get_or_init(|| layout) == layout,
        "conflicting Windows guest layouts"
    );
    if layout != WindowsLayout::Standard {
        for feature in ["aarch64-large-user-images", "aarch64-wide-private-mmap"] {
            if let Some(features) = crate::env::image_build_profile::append_kernel_feature(
                kernel_features_from_env().as_deref(),
                None,
                feature,
            ) {
                crate::env::mutation::set_var("KAGIROI_KERNEL_FEATURES", features);
            }
        }
    }
    Ok(())
}

pub(crate) fn windows_desktop_layout(desktop: bool) -> WindowsLayout {
    if desktop {
        WINDOWS_GUEST
            .get()
            .copied()
            .unwrap_or(WindowsLayout::Standard)
    } else {
        WindowsLayout::Standard
    }
}

pub(crate) const GUEST_SERVICE_SOURCES: [&str; 5] = [
    "apps/guest_service/supervisor.py",
    "apps/guest_service/tools.py",
    "apps/guest_service/live.py",
    "apps/guest_service/codex_peer.py",
    "apps/guest_service/file_index.py",
];
/// What the builder consumed, recorded by the builder beside the rootfs.
const COMPAT_ROOTFS_INPUTS_STAMP: &str = "dist/compat/rootfs.cpio.inputs.json";
const COMPAT_ROOTFS_INPUTS_SCHEMA: &str = "kagiroi.compat_rootfs.builder_inputs.v1";
const BROKER_EXTERNAL_COMPILE_INPUT_SHA256: &str =
    "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256";
const BROKER_EXTERNAL_COMPILE_INPUT_PATH: &str = "KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH";
const BROKER_ACTION_ID: &str = "KAGIROI_BUILD_BROKER_ACTION_ID";
const BROKER_SOURCE_GENERATION: &str = "KAGIROI_BUILD_BROKER_SOURCE_GENERATION";
const BROKER_SEMANTIC_ENV_DIGEST: &str = "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST";
const BROKER_REQUEST_STARTED_MONOTONIC_MS: &str =
    "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS";
const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH: &str =
    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH";
const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256: &str =
    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256";
const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SCHEMA: &str =
    "kagiroi.linux_compat_guest.producer_receipt.v1";
const LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_CONTRACT: &str = "LinuxCompatGuestProducerReceiptV1";
const COMPAT_ROOTFS_GIT_CLIENT_MARKER: &str = "codex_guest_git_client=true";
const COMPAT_ROOTFS_PROBE_TOOLS_MARKER: &str = "codex_guest_probe_tools=true";
const COMPAT_ROOTFS_HOSTS_MARKER: &str = "linux_compat_hosts=true";
const COMPAT_ROOTFS_HOSTS_NODENAME_MARKER: &str = "linux_compat_hosts_nodename=kagiroi";
const COMPAT_ROOTFS_NSSWITCH_HOSTS_MARKER: &str = "linux_compat_nsswitch_hosts=files,dns";
const COMPAT_ROOTFS_NSSWITCH_NETWORKS_MARKER: &str = "linux_compat_nsswitch_networks=files";
const COMPAT_ROOTFS_OPENSSL_CONFIG_MARKER: &str = "linux_compat_openssl_config=true";
const COMPAT_ROOTFS_CA_CERTIFICATES_MARKER: &str = "linux_compat_ca_certificates=true";
const COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER: &str =
    "linux_compat_ca_bundle_path=/etc/ssl/certs/ca-certificates.crt";
const COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER: &str =
    "linux_compat_ca_bundle_release_proof=false";
const COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER: &str =
    "linux_compat_ca_bundle_direct_merge=false";
const COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER: &str = "linux_compat_ca_bundle_secret=false";
const COMPAT_ROOTFS_AGENT_WORKSPACE_GIT_SEED_MARKER: &str = "agent_workspace_git_seed=true";
const AGENT_WORKSPACE_REMOTE_URL_ENV: &str = "KAGIROI_AGENT_WORKSPACE_REMOTE_URL";
const CODEX_NATIVE_PACKAGE_ENV: &str = "KAGIROI_CODEX_NATIVE_PACKAGE";

/// Only regular package files have a content identity usable for reuse.
fn compat_rootfs_package_digest(path: &Path) -> Result<String> {
    let metadata = fs::metadata(path)
        .with_context(|| format!("COMPAT_ROOTFS_PACKAGE_UNAVAILABLE: {}", path.display()))?;
    ensure!(
        !metadata.is_dir(),
        "COMPAT_ROOTFS_DIRECTORY_PACKAGE_NOT_REUSABLE: {} has no content identity; use a regular package archive",
        path.display()
    );
    ensure!(
        metadata.is_file(),
        "COMPAT_ROOTFS_PACKAGE_TYPE_UNSUPPORTED: {} must be a regular file",
        path.display()
    );
    sha256_file_hex(path)
}

// The seeded disk profile boots the ordinary shell with the same compiler
// distribution as S2b. Selecting its input must not launch an S2b workload.
fn self_host_seed(hello: Option<&str>, storage: Option<&str>) -> Option<&'static str> {
    match hello {
        Some("self-host-s1a-probe") => Some("s1a"),
        Some("self-host-s1b-probe") => Some("s1b"),
        Some("self-host-s2a-probe") => Some("s2a"),
        Some("self-host-s3-probe") => Some("s3"),
        Some("self-host-s2b-probe" | "self-host-s2b-candidate-probe") => Some("s2b"),
        None | Some("") if storage == Some("self-host-seeded-build-volume") => Some("s2b"),
        _ => None,
    }
}

pub(crate) fn dawn_browser_engines() -> Option<&'static str> {
    match std::env::var("KAGIROI_DAWN_BROWSER").as_deref() {
        Ok("1" | "all") => Some("all"),
        Ok("netsurf") => Some("netsurf"),
        Ok("chromium") => Some("chromium"),
        Ok("chrome") => Some("chrome"),
        Ok("firefox") => Some("firefox"),
        _ => None,
    }
}

pub(crate) fn dawn_browser_requested() -> bool {
    dawn_browser_engines().is_some()
}

pub(crate) fn dawn_codex_workspace_requested() -> bool {
    std::env::var("KAGIROI_DAWN_CODEX_WORKSPACE").is_ok_and(|v| v == "1")
}

fn selected_self_host_seed() -> Option<&'static str> {
    if dawn_codex_workspace_requested() {
        return Some("s2a");
    }
    self_host_seed(
        std::env::var("HELLO_WORLD_FEATURES").ok().as_deref(),
        std::env::var("STORAGEOS_FEATURES").ok().as_deref(),
    )
}

// The sync and async kernel builders must select the same address space.
// Chromium needs a naturally aligned 32 GiB anonymous reservation even
// with software rendering and with no Codex package in the rootfs.
fn guest_memory_features(
    arch: TargetArch,
    browser: bool,
    codex: bool,
    workspace: bool,
) -> Option<&'static str> {
    if arch != TargetArch::Aarch64 {
        None
    } else if browser {
        Some("aarch64-large-user-images,aarch64-wide-private-mmap")
    } else if codex {
        Some("aarch64-large-user-images")
    } else if workspace {
        Some("aarch64-heap-160m")
    } else {
        None
    }
}

fn guest_memory_features_from_env(arch: TargetArch) -> Option<&'static str> {
    guest_memory_features(
        arch,
        dawn_browser_requested(),
        env::var_os(CODEX_NATIVE_PACKAGE_ENV).is_some(),
        full_guest_build_workspace(),
    )
}

fn full_guest_build_workspace() -> bool {
    matches!(selected_self_host_seed(), Some("s2a" | "s2b" | "s3"))
}

const DIST_KEY: &str = "xtask/support/distribution-ml-dsa-87.spki";
const RELEASE_KEY: &str = "abi/src/kex_release_ml_dsa_87.spki";
const DIST_VERIFIER: &str = "scripts/kagiroi_distribution_inputs.py";

// A previously built CPIO is reusable only under the approval that produced
// it. Use the same verifier for materialization and cache hits. Missing key
// slots, incomplete provisioning or a dangling link are never development.
fn distribution_inputs(root: &Path) -> Result<Option<serde_json::Value>> {
    let provisioned = |name: &str| -> Result<bool> {
        let meta = root.join(name).symlink_metadata()?;
        ensure!(meta.is_file(), "invalid public key slot {name}");
        Ok(meta.len() > 0)
    };
    let has_key = provisioned(DIST_KEY)?;
    let has_release = provisioned(RELEASE_KEY)?;
    let has_manifest = match root.join("dist/compat/pqc-inputs").symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        other => {
            ensure!(other?.is_dir(), "invalid distribution input directory");
            true
        }
    };
    if !has_key && !has_release && !has_manifest {
        return Ok(None);
    }
    ensure!(has_key && has_manifest, "incomplete distribution approval");
    ensure!(
        root.join(DIST_VERIFIER).symlink_metadata()?.is_file(),
        "invalid distribution verifier"
    );
    let response = Command::new("python3")
        .current_dir(root)
        .args(["-I", "-S", "-B", DIST_VERIFIER, "verify-manifest"])
        .output()?;
    ensure!(
        response.status.success(),
        "distribution approval rejected: {}",
        String::from_utf8_lossy(&response.stderr)
    );
    let verified: serde_json::Value = serde_json::from_slice(&response.stdout)?;
    let mut expected = serde_json::Map::new();
    for path in [
        DIST_KEY,
        "dist/compat/pqc-inputs/manifest.json",
        "dist/compat/pqc-inputs/manifest.sig",
        DIST_VERIFIER,
    ] {
        ensure!(
            root.join(path).symlink_metadata()?.is_file(),
            "invalid distribution input {path}"
        );
        expected.insert(path.into(), sha256_file_hex(&root.join(path))?.into());
    }
    ensure!(
        verified.as_object() == Some(&expected),
        "distribution inputs changed during verification"
    );
    Ok(Some(verified))
}

/// The builder inputs a current rootfs must have been built from, as plain
/// sha256 digests of bytes: the builder script, the Codex native package (if
/// any) and the agent workspace remote URL (if any). The builder records the
/// same fields in `COMPAT_ROOTFS_INPUTS_STAMP`.
fn compat_rootfs_expected_inputs(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
) -> Result<serde_json::Value> {
    let mut expected = serde_json::json!({
        "schema": COMPAT_ROOTFS_INPUTS_SCHEMA,
        "builder_sha256": sha256_file_hex(&root.join(COMPAT_ROOTFS_BUILDER))?,
        "wayland_keymap_sha256": sha256_file_hex(&root.join("libraryOS/common/src/dawn-us.xkb"))?,
        "codex_native_package_sha256": codex_native_package.map(compat_rootfs_package_digest).transpose()?,
        "agent_workspace_remote_url_sha256": agent_workspace_remote_url
            .map(|url| hex::encode(Sha256::digest(url.as_bytes()))),
    });
    if let Some(inputs) = distribution_inputs(root)? {
        expected["pqc_source_inputs"] = inputs;
    }
    if CPP_GUEST.get().is_some() {
        ensure!(
            selected_self_host_seed().is_none()
                && !dawn_browser_requested()
                && codex_native_package.is_none()
                && WINDOWS_GUEST.get().is_none(),
            "C++ requires its own development image"
        );
        let mut inputs = serde_json::Map::new();
        for name in [
            "xtask/support/self_host/dawn_cpp.py",
            "libraryOS/displayos/cpp/summary.cpp",
        ] {
            inputs.insert(name.into(), sha256_file_hex(&root.join(name))?.into());
        }
        expected["cpp_guest"] = inputs.into();
    }
    if let Some(label) = X64_GUEST.get() {
        ensure!(
            selected_self_host_seed().is_none()
                && !dawn_browser_requested()
                && !dawn_codex_workspace_requested()
                && codex_native_package.is_none()
                && WINDOWS_GUEST.get().is_none(),
            "x64 guest requires an offline desktop"
        );
        let result = Command::new("python3")
            .current_dir(root)
            .args([
                "-I",
                "-S",
                "-B",
                "scripts/kagiroi_x64_guest.py",
                "inputs",
                label,
            ])
            .output()?;
        ensure!(
            result.status.success(),
            "X64_GUEST_INPUTS_UNAVAILABLE: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let inputs: serde_json::Value = serde_json::from_slice(&result.stdout)?;
        ensure!(
            inputs["schema"] == "kagiroi.dawn.x64_guest.v1"
                && inputs["label"].as_str() == Some(label.as_str()),
            "unexpected x64 collection"
        );
        expected["x64_guest"] = inputs;
    }
    if let Some(engines) = dawn_browser_engines() {
        expected["dawn_browser_engines"] = engines.into();
        expected["dawn_browser_index"] =
            sha256_file_hex(&root.join("scripts/kagiroi_debian_browser.py"))?.into();
        if matches!(engines, "chromium" | "all") {
            let assets = root.join("libraryOS/displayos/assets/fonts");
            let mut fonts = serde_json::Map::new();
            for name in [
                "NotoSansJP-Regular.otf",
                "NotoSansJP-LICENSE.txt",
                "SOURCES.txt",
            ] {
                fonts.insert(name.into(), sha256_file_hex(&assets.join(name))?.into());
            }
            expected["dawn_chromium_fonts"] = fonts.into();
        }
    }
    if dawn_codex_workspace_requested() {
        expected["dawn_codex_workspace"] =
            sha256_file_hex(&root.join("xtask/support/self_host/dawn_hello_test.py"))?.into();
        expected["dawn_hello_builder"] =
            sha256_file_hex(&root.join("xtask/support/self_host/dawn_hello_build.py"))?.into();
    }
    let mut services = serde_json::Map::new();
    for name in GUEST_SERVICE_SOURCES {
        services.insert(name.into(), sha256_file_hex(&root.join(name))?.into());
    }
    expected["guest_services"] = services.into();
    if WINDOWS_GUEST.get().is_some() {
        ensure!(
            selected_self_host_seed().is_none(),
            "Windows and self-host profiles are exclusive"
        );
        let runtime = windows_runtime(root)?;
        ensure!(
            WINDOWS_GUEST.get() == Some(&windows_layout(&runtime)),
            "WINDOWS_GUEST_LAYOUT_CHANGED"
        );
        expected["windows_guest"] = serde_json::json!({
            "bundle_sha256": compat_rootfs_package_digest(&root.join(WINDOWS_GUEST_BUNDLE))?,
            "runtime": runtime,
        });
    }
    let profile = match selected_self_host_seed() {
        Some("s1a") => Some((
            "self_host_s1a",
            &["xtask/support/self_host/s1a_guest.py"][..],
        )),
        Some("s1b") => Some((
            "self_host_s1b",
            &[
                "xtask/support/self_host/s1b_guest.py",
                "apps/hello_world/build.rs",
                "apps/hello_world/linker.ld",
                "Cargo.lock",
                "xtask/support/self_host/s1b.Cargo.lock",
                "dist/compat/self-host-s1b/generic-array-0.14.7.crate",
                "dist/compat/self-host-s1b/typenum-1.20.0.crate",
                "dist/compat/self-host-s1b/version_check-0.9.5.crate",
                "dist/compat/self-host-s1a/rust-std-nightly-aarch64-unknown-none.tar.xz",
            ][..],
        )),
        Some(mode @ ("s2a" | "s2b" | "s3")) => Some((
            if mode == "s2a" {
                "self_host_s2a"
            } else if mode == "s3" {
                "self_host_s3"
            } else {
                "self_host_s2b"
            },
            &[
                "xtask/support/self_host/s1b_guest.py",
                "dist/compat/self-host-s1a/rust-std-nightly-aarch64-unknown-none.tar.xz",
            ][..],
        )),
        _ => None,
    };
    if let Some((key, profile_inputs)) = profile {
        let mut inputs = serde_json::Map::new();
        for path in [
            "scripts/kagiroi_self_host_rust_seed.py",
            "dist/compat/self-host-s1a/channel-rust-nightly.toml",
            "dist/compat/self-host-s1a/channel-rust-nightly.toml.asc",
            "dist/compat/self-host-s1a/rust-key.gpg",
            "dist/compat/self-host-s1a/rustc-nightly-aarch64-unknown-linux-gnu.tar.xz",
            "dist/compat/self-host-s1a/cargo-nightly-aarch64-unknown-linux-gnu.tar.xz",
            "dist/compat/self-host-s1a/rust-std-nightly-aarch64-unknown-linux-gnu.tar.xz",
        ]
        .into_iter()
        .chain(profile_inputs.iter().copied())
        {
            inputs.insert(path.into(), sha256_file_hex(&root.join(path))?.into());
        }
        if matches!(key, "self_host_s2a" | "self_host_s2b" | "self_host_s3") {
            let mut command = std::process::Command::new("python3");
            command.current_dir(root).args(["-I", "-S"]);
            if key == "self_host_s3" {
                #[cfg(unix)]
                proc_macro_seed::verify(root)?;
                command.arg("scripts/kagiroi_self_host_kernel_inputs.py");
            } else {
                command.args([
                    "scripts/kagiroi_self_host_app_inputs.py",
                    "--profile",
                    if key == "self_host_s2a" { "s2a" } else { "s2b" },
                ]);
            }
            let output = command
                .arg("--stamp")
                .output()
                .context("S2A_SOURCE_INPUTS_UNAVAILABLE")?;
            ensure!(
                output.status.success(),
                "S2A_SOURCE_INPUTS_INVALID: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let app: std::collections::BTreeMap<String, String> =
                serde_json::from_slice(&output.stdout)?;
            ensure!(!app.is_empty(), "S2A_SOURCE_INPUTS_EMPTY");
            inputs.extend(app.into_iter().map(|(k, v)| (k, v.into())));
            if matches!(key, "self_host_s2b" | "self_host_s3") {
                for path in ["apps/hello_world/build.rs", "apps/hello_world/linker.ld"] {
                    inputs.insert(path.into(), sha256_file_hex(&root.join(path))?.into());
                }
            }
        }
        expected[key] = inputs.into();
    }
    Ok(expected)
}

/// Why the rootfs is not the one the current builder inputs produce; empty
/// when it is. Only contents count: a rootfs cloned with its digest file and
/// inputs stamp stays current whatever its modification times are.
fn compat_rootfs_staleness(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
) -> Result<Vec<&'static str>> {
    // Validate explicit inputs even when the image or stamp is absent. An
    // unavailable or unidentifiable input must not trigger a builder here.
    let expected =
        compat_rootfs_expected_inputs(root, codex_native_package, agent_workspace_remote_url)?;
    let mut reasons = Vec::new();
    let cpio = root.join(COMPAT_ROOTFS_CPIO);
    let actual = if fs::symlink_metadata(&cpio).is_ok_and(|meta| meta.is_file()) {
        Some(sha256_file_hex(&cpio)?)
    } else {
        reasons.push("rootfs_missing");
        None
    };
    let recorded = fs::read_to_string(root.join(COMPAT_ROOTFS_SHA256))
        .ok()
        .and_then(|text| text.split_whitespace().next().map(str::to_string));
    if actual.is_some() && recorded != actual {
        reasons.push("rootfs_sha256_file_mismatch");
    }
    let stamp = fs::read(root.join(COMPAT_ROOTFS_INPUTS_STAMP))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok());
    match stamp {
        None => reasons.push("inputs_stamp_missing"),
        Some(stamp) => {
            for (key, reason) in [
                ("schema", "inputs_stamp_schema_mismatch"),
                ("builder_sha256", "builder_changed"),
                ("pqc_source_inputs", "pqc_source_inputs_changed"),
                ("wayland_keymap_sha256", "wayland_keymap_changed"),
                ("dawn_browser_index", "dawn_browser_inputs_changed"),
                ("dawn_browser_engines", "dawn_browser_engines_changed"),
                ("dawn_chromium_fonts", "dawn_chromium_fonts_changed"),
                ("dawn_hello_builder", "dawn_hello_builder_changed"),
                ("dawn_codex_workspace", "dawn_codex_workspace_changed"),
                ("guest_services", "guest_services_changed"),
                ("windows_guest", "windows_guest_inputs_changed"),
                ("cpp_guest", "cpp_guest_inputs_changed"),
                ("x64_guest", "x64_guest_inputs_changed"),
                // Only an explicit --pkg-manager adds this top-level input.
                // A bundled CLI is already covered by windows_guest.runtime.
                ("package_cli", "package_cli_inputs_changed"),
                ("self_host_s1a", "self_host_s1a_inputs_changed"),
                ("self_host_s1b", "self_host_s1b_inputs_changed"),
                ("self_host_s2a", "self_host_s2a_inputs_changed"),
                ("self_host_s2b", "self_host_s2b_inputs_changed"),
                ("self_host_s3", "self_host_s3_inputs_changed"),
                (
                    "codex_native_package_sha256",
                    "codex_native_package_changed",
                ),
                (
                    "agent_workspace_remote_url_sha256",
                    "agent_workspace_remote_url_changed",
                ),
            ] {
                if stamp.get(key) != expected.get(key) {
                    reasons.push(reason);
                }
            }
            if actual.is_some()
                && stamp
                    .get("rootfs_sha256")
                    .and_then(serde_json::Value::as_str)
                    != actual.as_deref()
            {
                reasons.push("inputs_stamp_rootfs_mismatch");
            }
        }
    }
    for (present, reason) in [
        (
            compat_rootfs_manifest_has_guest_git_client(root),
            "manifest_git_client_missing",
        ),
        (
            compat_rootfs_manifest_has_guest_probe_tools(root),
            "manifest_probe_tools_missing",
        ),
        (
            compat_rootfs_manifest_has_hosts(root),
            "manifest_hosts_missing",
        ),
        (
            compat_rootfs_manifest_has_nsswitch(root),
            "manifest_nsswitch_missing",
        ),
        (
            compat_rootfs_manifest_has_openssl_config(root),
            "manifest_openssl_config_missing",
        ),
        (
            compat_rootfs_manifest_has_ca_bundle(root),
            "manifest_ca_bundle_missing",
        ),
    ] {
        if !present {
            reasons.push(reason);
        }
    }
    if let Some(remote_url) = agent_workspace_remote_url
        && !compat_rootfs_manifest_has_agent_workspace_git_seed(root, remote_url)
    {
        reasons.push("manifest_agent_workspace_git_seed_missing");
    }
    if let Some(path) = codex_native_package
        && !compat_rootfs_manifest_has_codex_payload(root, path)
    {
        reasons.push("manifest_codex_payload_missing");
    }
    Ok(reasons)
}

fn compat_rootfs_needs_rebuild(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
) -> Result<bool> {
    Ok(
        !compat_rootfs_staleness(root, codex_native_package, agent_workspace_remote_url)?
            .is_empty(),
    )
}

fn with_preprovisioned_compat_rootfs_at(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
    operation: impl FnOnce() -> Result<()>,
) -> Result<()> {
    if compat_rootfs_needs_rebuild(root, codex_native_package, agent_workspace_remote_url)? {
        bail!("MAC_GRAPHICS_ROOTFS_REQUIRES_PRIOR_PROVISION");
    }
    operation()
}

/// The updater proof rederives the complete guest source tree. Reject an
/// older (even correctly hashed) K0 seed before allocating its workspace.
/// Children instead consume the sealed image of their verified parent.
pub(crate) fn require_current_updater_seed() -> Result<()> {
    ensure!(
        selected_self_host_seed() == Some("s3") && env::var_os(CODEX_NATIVE_PACKAGE_ENV).is_none(),
        "GUEST_UPDATER_SEED_PROFILE"
    );
    let root = workspace_root();
    let remote = agent_workspace_git_remote_url(&root)?;
    require_current_updater_seed_at(&root, remote.as_deref())
}

fn require_current_updater_seed_at(root: &Path, remote: Option<&str>) -> Result<()> {
    let reasons = compat_rootfs_staleness(root, None, remote)?;
    ensure!(
        reasons.is_empty(),
        "GUEST_UPDATER_SEED_STALE: {}",
        reasons.join(",")
    );
    Ok(())
}

/// The pinned Mac build must reject stale dependencies before any build effect.
pub(crate) fn with_preprovisioned_compat_rootfs(
    operation: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let root = workspace_root();
    let package = env::var_os(CODEX_NATIVE_PACKAGE_ENV).map(PathBuf::from);
    let remote = agent_workspace_git_remote_url(&root)?;
    with_preprovisioned_compat_rootfs_at(&root, package.as_deref(), remote.as_deref(), operation)
}

fn ensure_compat_rootfs_current() -> Result<()> {
    let root = workspace_root();
    let codex_native_package = env::var_os(CODEX_NATIVE_PACKAGE_ENV).map(PathBuf::from);
    let agent_workspace_remote_url = agent_workspace_git_remote_url(&root)?;
    let bound_flight = env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_SHA256).is_some();
    ensure_compat_rootfs_current_at(
        &root,
        codex_native_package.as_deref(),
        agent_workspace_remote_url.as_deref(),
        bound_flight,
        || {
            run_compat_rootfs_builder(
                &root,
                codex_native_package.as_deref(),
                agent_workspace_remote_url.as_deref(),
            )
        },
    )
}

/// A stale rootfs is rebuilt only outside a broker flight. Inside one the
/// rootfs bytes are already bound to the flight (the external compile input
/// digest), so rebuilding them here would break that binding mid-flight; the
/// flight fails typed instead and the rootfs is provisioned before the next.
fn ensure_compat_rootfs_current_at(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
    bound_flight: bool,
    rebuild: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let reasons = compat_rootfs_staleness(root, codex_native_package, agent_workspace_remote_url)?;
    if reasons.is_empty() {
        return Ok(());
    }
    if bound_flight {
        bail!(
            "COMPAT_ROOTFS_STALE_IN_BOUND_FLIGHT: {} is not current ({}); run the brokered `xtask check compat-rootfs` query and provision outside this flight using its exact materialize_argv (builder: {})",
            COMPAT_ROOTFS_CPIO,
            reasons.join(","),
            COMPAT_ROOTFS_BUILDER
        );
    }
    println!(
        "📦 compat rootfs: {} が古いため再生成します ({})",
        COMPAT_ROOTFS_CPIO,
        reasons.join(",")
    );
    rebuild()
}

fn run_compat_rootfs_builder(
    root: &Path,
    codex_native_package: Option<&Path>,
    agent_workspace_remote_url: Option<&str>,
) -> Result<()> {
    let argv = compat_rootfs_builder_argv(codex_native_package, agent_workspace_remote_url);
    let status = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .status()
        .with_context(|| format!("{} の実行に失敗しました", COMPAT_ROOTFS_BUILDER))?;
    if !status.success() {
        bail!("{} が失敗しました: {}", COMPAT_ROOTFS_BUILDER, status);
    }
    Ok(())
}

fn compat_rootfs_builder_argv(package: Option<&Path>, remote: Option<&str>) -> Vec<String> {
    let mut argv = vec![
        "python3".into(),
        COMPAT_ROOTFS_BUILDER.into(),
        "--keep-cache".into(),
    ];
    if let Some(path) = package {
        argv.extend([
            "--codex-native-package".into(),
            path.to_string_lossy().into_owned(),
        ]);
    }
    if let Some(url) = remote {
        argv.extend(["--agent-workspace-remote-url".into(), url.into()]);
    }
    if let Some(engines) = dawn_browser_engines() {
        argv.extend(["--dawn-browser".to_string(), engines.to_string()]);
    }
    if dawn_codex_workspace_requested() {
        argv.push("--dawn-codex-workspace".into());
    } else if let Some(profile) = selected_self_host_seed() {
        argv.push(format!("--self-host-{profile}"));
    }
    if CPP_GUEST.get().is_some() {
        argv.push("--cpp-guest".into());
    }
    if let Some(label) = X64_GUEST.get() {
        argv.extend(["--x64-guest".into(), label.clone()]);
    }
    if WINDOWS_GUEST.get().is_some() {
        argv.push("--windows-guest".into());
    }
    argv
}

fn compat_rootfs_freshness_report(
    root: &Path,
    package: Option<&Path>,
    remote: Option<&str>,
    bound_flight: bool,
) -> Result<(serde_json::Value, u8)> {
    let reasons = compat_rootfs_staleness(root, package, remote)?;
    let fresh = reasons.is_empty();
    let rootfs_sha256 = if fresh {
        Some(sha256_file_hex(&root.join(COMPAT_ROOTFS_CPIO))?)
    } else {
        None
    };
    Ok((
        serde_json::json!({
            "schema": "kagiroi.compat_rootfs.freshness.v1",
            "state": if fresh { "fresh" } else { "stale" },
            "reasons": reasons,
            "rootfs_sha256": rootfs_sha256,
            "expected_inputs": compat_rootfs_expected_inputs(root, package, remote)?,
            "materialize_argv": compat_rootfs_builder_argv(package, remote),
            "materialize_scope": "compat-rootfs-materialize",
            "bound_flight": bound_flight,
            "role": "diagnostic_fallback", "acceptance_eligible": false, "release_proof": false,
        }),
        if fresh { 0 } else { 3 },
    ))
}

/// Read-only with respect to rootfs/build inputs. The optional report is a fresh
/// file under out/, published atomically without replacing prior evidence.
pub fn check_compat_rootfs(out: Option<&Path>) -> Result<u8> {
    let root = workspace_root();
    let package = env::var_os(CODEX_NATIVE_PACKAGE_ENV).map(PathBuf::from);
    let bound_flight = env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_SHA256).is_some();
    let query = agent_workspace_git_remote_url(&root).and_then(|remote| {
        compat_rootfs_freshness_report(&root, package.as_deref(), remote.as_deref(), bound_flight)
    });
    let (report, exit_code) = query.unwrap_or_else(|error| {
        (
            serde_json::json!({
                "schema": "kagiroi.compat_rootfs.freshness.v1", "state": "unknown",
                "reasons": ["COMPAT_ROOTFS_QUERY_FAILED"], "detail": error.to_string(),
                "rootfs_sha256": null, "expected_inputs": null, "materialize_argv": null,
                "bound_flight": bound_flight, "role": "diagnostic_fallback",
                "acceptance_eligible": false, "release_proof": false,
            }),
            1,
        )
    });
    let mut bytes = serde_json::to_vec_pretty(&report)?;
    bytes.push(b'\n');
    if let Some(out) = out {
        ensure!(
            !out.components()
                .any(|component| matches!(component, std::path::Component::ParentDir)),
            "COMPAT_ROOTFS_QUERY_OUTPUT_MUST_BE_UNDER_OUT"
        );
        let path = if out.is_absolute() {
            out.to_path_buf()
        } else {
            root.join(out)
        };
        ensure!(
            path.starts_with(root.join("out")),
            "COMPAT_ROOTFS_QUERY_OUTPUT_MUST_BE_UNDER_OUT"
        );
        let parent = path.parent().context("rootfs query report parent")?;
        for ancestor in parent.ancestors() {
            if let Ok(metadata) = fs::symlink_metadata(ancestor) {
                ensure!(
                    !metadata.file_type().is_symlink(),
                    "COMPAT_ROOTFS_QUERY_OUTPUT_SYMLINK"
                );
            }
        }
        fs::create_dir_all(parent)?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist_noclobber(&path)
            .map_err(|error| error.error)?;
    }
    std::io::stdout().lock().write_all(&bytes)?;
    Ok(exit_code)
}

fn compat_rootfs_manifest_path(root: &Path) -> PathBuf {
    root.join(COMPAT_ROOTFS_CPIO.replace(".cpio", ".packages.txt"))
}

fn compat_rootfs_manifest_text(root: &Path) -> Option<String> {
    fs::read_to_string(compat_rootfs_manifest_path(root)).ok()
}

fn compat_rootfs_manifest_has_guest_git_client(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| text.contains(COMPAT_ROOTFS_GIT_CLIENT_MARKER))
}

fn compat_rootfs_manifest_has_guest_probe_tools(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| text.contains(COMPAT_ROOTFS_PROBE_TOOLS_MARKER))
}

fn compat_rootfs_manifest_has_hosts(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| {
            text.contains(COMPAT_ROOTFS_HOSTS_MARKER)
                && text.contains(COMPAT_ROOTFS_HOSTS_NODENAME_MARKER)
        })
}

fn compat_rootfs_manifest_has_nsswitch(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| {
            text.contains(COMPAT_ROOTFS_NSSWITCH_HOSTS_MARKER)
                && text.contains(COMPAT_ROOTFS_NSSWITCH_NETWORKS_MARKER)
        })
}

fn compat_rootfs_manifest_has_openssl_config(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| text.contains(COMPAT_ROOTFS_OPENSSL_CONFIG_MARKER))
}

fn compat_rootfs_manifest_has_ca_bundle(root: &Path) -> bool {
    compat_rootfs_manifest_text(root)
        .as_deref()
        .is_some_and(|text| {
            let ca_bundle_sha256 =
                compat_rootfs_manifest_value(text, "linux_compat_ca_bundle_sha256");
            text.contains(COMPAT_ROOTFS_CA_CERTIFICATES_MARKER)
                && text.contains(COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER)
                && text.contains(COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER)
                && text.contains(COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER)
                && text.contains(COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER)
                && ca_bundle_sha256
                    .as_deref()
                    .is_some_and(valid_compat_rootfs_ca_bundle_sha256)
                && text.contains("linux_compat_ca_bundle_source_count=")
                && !text.contains("linux_compat_ca_bundle_source_count=0")
                && !text.contains("linux_compat_ca_bundle_release_proof=true")
                && !text.contains("linux_compat_ca_bundle_direct_merge=true")
                && !text.contains("linux_compat_ca_bundle_secret=true")
        })
}

fn compat_rootfs_manifest_value(text: &str, key: &str) -> Option<String> {
    text.lines()
        .filter_map(|line| line.split_once('='))
        .find_map(|(lhs, rhs)| (lhs.trim() == key).then(|| rhs.trim().to_string()))
}

fn valid_compat_rootfs_ca_bundle_sha256(value: &str) -> bool {
    let digest = value.strip_prefix("sha256:").unwrap_or(value);
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn compat_rootfs_manifest_has_agent_workspace_git_seed(root: &Path, remote_url: &str) -> bool {
    let Some(text) = compat_rootfs_manifest_text(root) else {
        return false;
    };
    if !agent_workspace_git_remote_url_allowed(remote_url) {
        return false;
    }
    let digest = sha256_prefixed(remote_url.as_bytes());
    text.contains(COMPAT_ROOTFS_AGENT_WORKSPACE_GIT_SEED_MARKER)
        && text.contains("agent_workspace_git_seed_release_proof=false")
        && text.contains("agent_workspace_git_seed_direct_merge=false")
        && text.contains("agent_workspace_git_seed_path=/workspace/kagiroi/.git/config")
        && text.contains(&format!("agent_workspace_git_remote_url_sha256={digest}"))
}

/// The address itself is left out: it can hold a password or a token.
const COMPAT_ROOTFS_REMOTE_URL_INVALID: &str = "COMPAT_ROOTFS_REMOTE_URL_INVALID: \
     the address of this repository must be https://HOST/PATH without a user name, password, \
     port, '?' or '#'. An origin can also be git@github.com:OWNER/NAME.git or \
     ssh://git@github.com/OWNER/NAME.git. Set KAGIROI_AGENT_WORKSPACE_REMOTE_URL to the https \
     address of the same repository, and keep it set for the commands that follow";

fn agent_workspace_git_remote_url(root: &Path) -> Result<Option<String>> {
    profile_workspace_remote_url(
        root,
        selected_self_host_seed(),
        env::var(AGENT_WORKSPACE_REMOTE_URL_ENV),
    )
}

fn profile_workspace_remote_url(
    root: &Path,
    profile: Option<&str>,
    explicit: Result<String, env::VarError>,
) -> Result<Option<String>> {
    // The fixed offline images have no Git seed. A normal image's origin
    // or lane contract must not leak into any self-build request. An explicit
    // conflicting input is an error, including at freshness-query time.
    if profile.is_some() {
        ensure!(
            matches!(explicit, Err(env::VarError::NotPresent)),
            "COMPAT_ROOTFS_SELF_HOST_REMOTE_CONFLICT"
        );
        return Ok(None);
    }
    let requested = match explicit {
        Ok(raw) => Some(raw),
        Err(env::VarError::NotUnicode(_)) => bail!(COMPAT_ROOTFS_REMOTE_URL_INVALID),
        Err(env::VarError::NotPresent) => {
            let output = Command::new("git")
                .arg("-C")
                .arg(root)
                .arg("remote")
                .arg("get-url")
                .arg("origin")
                .output()
                .context("read rootfs origin input")?;
            if output.status.success() {
                let origin = String::from_utf8(output.stdout)?;
                Some(github_ssh_as_https(origin.trim()).unwrap_or_else(|| origin.trim().into()))
            } else {
                None
            }
        }
    };
    resolve_compat_rootfs_remote_url(root, requested)
}

/// A lane inherits an explicit input choice made by its creator, independently
/// of the image's stamp. This is input configuration, never execution authority.
/// An explicit local choice must agree; no URL comparison is omitted.
fn resolve_compat_rootfs_remote_url(
    root: &Path,
    requested: Option<String>,
) -> Result<Option<String>> {
    if let Some(url) = &requested {
        ensure!(
            agent_workspace_git_remote_url_allowed(url),
            COMPAT_ROOTFS_REMOTE_URL_INVALID
        );
    }
    let path = root.join(".git/kagiroi/parallel-workspace.json");
    let inherited = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(requested),
        Err(error) => return Err(error).context("inspect rootfs bootstrap inputs"),
        Ok(metadata) => {
            ensure!(
                metadata.is_file() && metadata.len() <= 4 * 1024 * 1024,
                "COMPAT_ROOTFS_BOOTSTRAP_INPUTS_INVALID"
            );
            let value: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            let Some(inputs) = value.pointer("/compat_rootfs/input_contract") else {
                return Ok(requested);
            };
            ensure!(
                value["schema"] == "kagiroi.parallel_workspace.v1"
                    && value["complete"] == true
                    && value["compat_rootfs"]["copied"] == true
                    && value["workspace"].as_str() == fs::canonicalize(root)?.to_str()
                    && inputs["schema"] == "kagiroi.compat_rootfs.bootstrap_inputs.v1"
                    && inputs["acceptance_eligible"] == false
                    && inputs["release_proof"] == false,
                "COMPAT_ROOTFS_BOOTSTRAP_INPUTS_INVALID"
            );
            let remote = match &inputs["agent_workspace_remote_url"] {
                serde_json::Value::Null => None,
                serde_json::Value::String(url) if agent_workspace_git_remote_url_allowed(url) => {
                    Some(url.clone())
                }
                _ => bail!("COMPAT_ROOTFS_BOOTSTRAP_INPUTS_INVALID"),
            };
            let digest = remote
                .as_ref()
                .map(|url| hex::encode(Sha256::digest(url.as_bytes())));
            ensure!(
                inputs.get("agent_workspace_remote_url").is_some()
                    && inputs.get("agent_workspace_remote_url_sha256")
                        == Some(&serde_json::json!(digest)),
                "COMPAT_ROOTFS_BOOTSTRAP_INPUTS_INVALID"
            );
            remote
        }
    };
    if let Some(requested) = requested {
        ensure!(
            inherited.as_deref() == Some(requested.as_str()),
            "COMPAT_ROOTFS_BOOTSTRAP_REMOTE_CONFLICT"
        );
        Ok(Some(requested))
    } else {
        Ok(inherited)
    }
}

/// The HTTPS address of the repository that one of GitHub's two SSH addresses
/// names. `scripts/kagiroi_parallel_workspace.py` reads an origin the same way.
fn github_ssh_as_https(origin: &str) -> Option<String> {
    let path = origin
        .strip_prefix("git@github.com:")
        .or_else(|| origin.strip_prefix("ssh://git@github.com/"))?;
    let (owner, name) = path.strip_suffix(".git")?.split_once('/')?;
    let plain = |part: &str, marks: &[u8]| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || marks.contains(&byte))
    };
    (plain(owner, b"-_") && plain(name, b"-_.") && !matches!(name, "." | ".."))
        .then(|| format!("https://github.com/{owner}/{name}.git"))
}

fn agent_workspace_git_remote_url_allowed(remote_url: &str) -> bool {
    if remote_url.is_empty()
        || remote_url.trim() != remote_url
        || remote_url.len() > 512
        || remote_url.bytes().any(|byte| byte.is_ascii_control())
        || !remote_url.starts_with("https://")
        || remote_url.contains('?')
        || remote_url.contains('#')
    {
        return false;
    }
    let without_scheme = &remote_url["https://".len()..];
    let Some((host, path)) = without_scheme.split_once('/') else {
        return false;
    };
    if host.is_empty() || host.contains('@') || host.contains(':') || path.is_empty() {
        return false;
    }
    path.split('/')
        .all(|component| !component.is_empty() && component != "." && component != "..")
}

fn compat_rootfs_manifest_has_codex_payload(root: &Path, package: &Path) -> bool {
    let Some(text) = compat_rootfs_manifest_text(root) else {
        return false;
    };
    let marker = format!("codex_native_package={}", package.display());
    if !text.contains(&marker) {
        return false;
    }
    compat_rootfs_package_digest(package)
        .is_ok_and(|digest| text.contains(&format!("codex_native_package_sha256={digest}")))
}

fn sha256_file_hex(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)
        .with_context(|| format!("sha256対象ファイルを開けません: {}", path.display()))?;
    let mut hasher = HostSha256::new("BUILD_FILE_DIGEST")?;
    let mut buf = [0_u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .with_context(|| format!("sha256対象ファイルを読めません: {}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n])?;
    }
    Ok(hex::encode(hasher.finalize()?))
}

fn validate_external_compile_input_projection(path: &Path, expected: &str) -> Result<()> {
    let Some(expected_hex) = expected.strip_prefix("sha256:") else {
        bail!("{BROKER_EXTERNAL_COMPILE_INPUT_SHA256} must use sha256:<hex>");
    };
    if expected_hex.len() != 64
        || !expected_hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("{BROKER_EXTERNAL_COMPILE_INPUT_SHA256} is invalid");
    }
    let observed = sha256_file_hex(path)?;
    if observed != expected_hex {
        bail!("broker external compile input changed: {}", path.display());
    }
    Ok(())
}

pub(crate) fn compat_rootfs_compile_input_path(
    root: &Path,
    selected: Option<&std::ffi::OsStr>,
) -> Result<PathBuf> {
    // Match the Kernel's generic opaque-input selector. GIO's required
    // nonempty selection is enforced before this generic build entry.
    let path = selected
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join(COMPAT_ROOTFS_CPIO));
    ensure!(
        path.is_absolute(),
        "external compile input path must be absolute"
    );
    Ok(path)
}

fn verify_compat_rootfs_broker_projection() -> Result<()> {
    let expected = env::var(BROKER_EXTERNAL_COMPILE_INPUT_SHA256)
        .with_context(|| format!("{BROKER_EXTERNAL_COMPILE_INPUT_SHA256} is required"))?;
    let path = compat_rootfs_compile_input_path(
        &workspace_root(),
        env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_PATH).as_deref(),
    )?;
    validate_external_compile_input_projection(&path, &expected)
}

fn sha256_prefixed(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("sha256:{}", hex::encode(hasher.finalize()))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct BuildBrokerFlightIdentityV1 {
    action_id: String,
    source_generation: String,
    semantic_env_digest: String,
    request_started_monotonic_ms: String,
}

impl BuildBrokerFlightIdentityV1 {
    fn from_env() -> Result<Self> {
        let action_id = env::var(BROKER_ACTION_ID)
            .with_context(|| format!("{BROKER_ACTION_ID} is required"))?;
        validate_prefixed_sha256(BROKER_ACTION_ID, &action_id)?;
        let source_generation = env::var(BROKER_SOURCE_GENERATION)
            .with_context(|| format!("{BROKER_SOURCE_GENERATION} is required"))?;
        validate_prefixed_sha256(BROKER_SOURCE_GENERATION, &source_generation)?;
        let semantic_env_digest = env::var(BROKER_SEMANTIC_ENV_DIGEST)
            .with_context(|| format!("{BROKER_SEMANTIC_ENV_DIGEST} is required"))?;
        validate_prefixed_sha256(BROKER_SEMANTIC_ENV_DIGEST, &semantic_env_digest)?;
        let request_started_monotonic_ms = env::var(BROKER_REQUEST_STARTED_MONOTONIC_MS)
            .with_context(|| format!("{BROKER_REQUEST_STARTED_MONOTONIC_MS} is required"))?;
        let request_started_valid = request_started_monotonic_ms
            .as_bytes()
            .first()
            .is_some_and(|byte| matches!(*byte, b'1'..=b'9'))
            && request_started_monotonic_ms
                .as_bytes()
                .get(1..)
                .is_some_and(|tail| tail.iter().all(u8::is_ascii_digit))
            && request_started_monotonic_ms
                .parse::<u128>()
                .is_ok_and(|value| value > 0);
        if !request_started_valid {
            bail!("{BROKER_REQUEST_STARTED_MONOTONIC_MS} is invalid");
        }
        Ok(Self {
            action_id,
            source_generation,
            semantic_env_digest,
            request_started_monotonic_ms,
        })
    }

    fn action_hex(&self) -> &str {
        self.action_id
            .strip_prefix("sha256:")
            .expect("validated broker action id")
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct LinuxCompatGuestProducerReceiptV1 {
    schema: String,
    contract: String,
    role: String,
    status: String,
    blocked: bool,
    blocking_reason: String,
    broker_action_id: String,
    broker_source_generation: String,
    broker_semantic_env_digest: String,
    broker_request_started_monotonic_ms: String,
    target_arch: String,
    cargo_profile: String,
    artifact_path: String,
    artifact_sha256: String,
    artifact_byte_len: u64,
    producer_completed_unix_ms: u64,
    producer_completed: bool,
    complete: bool,
    acceptance_eligible: bool,
    release_proof: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LinuxCompatGuestProducerHandleV1 {
    receipt_path: PathBuf,
    receipt_sha256: String,
    artifact_sha256: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct StableFileIdentityV1 {
    device: u64,
    inode: u64,
    mode: u32,
    link_count: u64,
    uid: u32,
    byte_len: u64,
    modified_secs: i64,
    modified_nanos: i64,
    changed_secs: i64,
    changed_nanos: i64,
}

impl StableFileIdentityV1 {
    fn from_metadata(metadata: &fs::Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
            link_count: metadata.nlink(),
            uid: metadata.uid(),
            byte_len: metadata.size(),
            modified_secs: metadata.mtime(),
            modified_nanos: metadata.mtime_nsec(),
            changed_secs: metadata.ctime(),
            changed_nanos: metadata.ctime_nsec(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LinuxCompatGuestArtifactIdentityV1 {
    sha256: String,
    byte_len: u64,
}

fn validate_bare_sha256(label: &str, value: &str) -> Result<()> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("{label} is invalid");
    }
    Ok(())
}

fn validate_prefixed_sha256(label: &str, value: &str) -> Result<()> {
    let value = value
        .strip_prefix("sha256:")
        .with_context(|| format!("{label} must use sha256:<hex>"))?;
    validate_bare_sha256(label, value)
}

fn workspace_absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        workspace_root().join(path)
    }
}

fn linux_compat_guest_producer_receipt_path(
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
) -> PathBuf {
    workspace_absolute(out_paths::resolve_run_dir())
        .join("build-inputs")
        .join("linux-compat-guest")
        .join(identity.action_hex())
        .join(&identity.request_started_monotonic_ms)
        .join(arch.user_target())
        .join(cargo_profile_dir(release))
        .join("producer.json")
}

fn linux_compat_guest_artifact_path(arch: TargetArch, release: bool) -> PathBuf {
    out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(cargo_profile_dir(release))
        .join("linux_compat_guest")
}

fn stable_read_receipt(path: &Path) -> Result<Vec<u8>> {
    let before = fs::symlink_metadata(path)
        .with_context(|| format!("producer receipt is missing: {}", path.display()))?;
    // SAFETY: `geteuid` has no preconditions and does not dereference memory.
    let current_euid = unsafe { libc::geteuid() };
    if !before.file_type().is_file()
        || before.file_type().is_symlink()
        || before.uid() != current_euid
        || before.nlink() != 1
        || before.mode() & 0o7777 != 0o600
        || before.len() == 0
        || before.len() > 64 * 1024
    {
        bail!("producer receipt identity is invalid: {}", path.display());
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(path)
        .with_context(|| format!("producer receipt cannot be opened: {}", path.display()))?;
    let opened = file.metadata()?;
    let mut payload = Vec::with_capacity(before.len() as usize);
    (&mut file).take(64 * 1024 + 1).read_to_end(&mut payload)?;
    let closed = file.metadata()?;
    let after = fs::symlink_metadata(path)?;
    let before = StableFileIdentityV1::from_metadata(&before);
    if before != StableFileIdentityV1::from_metadata(&opened)
        || before != StableFileIdentityV1::from_metadata(&closed)
        || before != StableFileIdentityV1::from_metadata(&after)
        || payload.len() as u64 != before.byte_len
    {
        bail!("producer receipt changed during read: {}", path.display());
    }
    Ok(payload)
}

fn inspect_linux_compat_guest_artifact(path: &Path) -> Result<LinuxCompatGuestArtifactIdentityV1> {
    inspect_linux_compat_guest_artifact_with_hook(path, |_| {})
}

fn inspect_linux_compat_guest_artifact_with_hook<F>(
    path: &Path,
    after_open: F,
) -> Result<LinuxCompatGuestArtifactIdentityV1>
where
    F: FnOnce(&Path),
{
    let before = fs::symlink_metadata(path)
        .with_context(|| format!("linux_compat_guest artifact is missing: {}", path.display()))?;
    // SAFETY: `geteuid` has no preconditions and does not dereference memory.
    let current_euid = unsafe { libc::geteuid() };
    if !before.file_type().is_file()
        || before.file_type().is_symlink()
        || before.uid() != current_euid
        || before.nlink() != 1
    {
        bail!(
            "linux_compat_guest artifact identity is invalid: {}",
            path.display()
        );
    }
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options.open(path).with_context(|| {
        format!(
            "linux_compat_guest artifact cannot be opened: {}",
            path.display()
        )
    })?;
    let opened = file.metadata()?;
    after_open(path);
    let mut hasher = HostSha256::new("LINUX_COMPAT_GUEST_ARTIFACT")?;
    let mut prefix = Vec::with_capacity(4);
    let mut byte_len = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer).with_context(|| {
            format!(
                "linux_compat_guest artifact cannot be read: {}",
                path.display()
            )
        })?;
        if count == 0 {
            break;
        }
        if prefix.len() < 4 {
            let required = (4 - prefix.len()).min(count);
            prefix.extend_from_slice(&buffer[..required]);
        }
        hasher.update(&buffer[..count])?;
        byte_len = byte_len
            .checked_add(count as u64)
            .context("linux_compat_guest artifact length overflow")?;
    }
    let closed = file.metadata()?;
    let after = fs::symlink_metadata(path).with_context(|| {
        format!(
            "linux_compat_guest artifact disappeared: {}",
            path.display()
        )
    })?;
    let before = StableFileIdentityV1::from_metadata(&before);
    if before != StableFileIdentityV1::from_metadata(&opened)
        || before != StableFileIdentityV1::from_metadata(&closed)
        || before != StableFileIdentityV1::from_metadata(&after)
        || byte_len != before.byte_len
    {
        bail!(
            "linux_compat_guest artifact changed during read: {}",
            path.display()
        );
    }
    if byte_len < 64 || prefix != b"\x7fELF" {
        bail!(
            "linux_compat_guest artifact is not an embeddable ELF: {}",
            path.display()
        );
    }
    Ok(LinuxCompatGuestArtifactIdentityV1 {
        sha256: format!("sha256:{}", hex::encode(hasher.finalize()?)),
        byte_len,
    })
}

fn producer_receipt_for(
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
    artifact: Option<&LinuxCompatGuestArtifactIdentityV1>,
    blocking_reason: &str,
) -> Result<LinuxCompatGuestProducerReceiptV1> {
    let completed = artifact.is_some();
    let artifact_path = if completed {
        linux_compat_guest_artifact_path(arch, release)
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("linux_compat_guest artifact path is not UTF-8"))?
    } else {
        String::new()
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before UNIX_EPOCH")?
        .as_millis();
    let producer_completed_unix_ms = u64::try_from(now).context("producer timestamp overflow")?;
    Ok(LinuxCompatGuestProducerReceiptV1 {
        schema: LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SCHEMA.to_string(),
        contract: LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_CONTRACT.to_string(),
        role: "compile_input_producer".to_string(),
        status: if completed { "done" } else { "awaiting_review" }.to_string(),
        blocked: !completed,
        blocking_reason: blocking_reason.to_string(),
        broker_action_id: identity.action_id.clone(),
        broker_source_generation: identity.source_generation.clone(),
        broker_semantic_env_digest: identity.semantic_env_digest.clone(),
        broker_request_started_monotonic_ms: identity.request_started_monotonic_ms.clone(),
        target_arch: arch.user_target().to_string(),
        cargo_profile: cargo_profile_dir(release).to_string(),
        artifact_path,
        artifact_sha256: artifact.map_or_else(String::new, |value| value.sha256.clone()),
        artifact_byte_len: artifact.map_or(0, |value| value.byte_len),
        producer_completed_unix_ms,
        producer_completed: completed,
        complete: true,
        acceptance_eligible: false,
        release_proof: false,
    })
}

fn publish_linux_compat_guest_producer_receipt(
    path: &Path,
    receipt: &LinuxCompatGuestProducerReceiptV1,
) -> Result<String> {
    let parent = path
        .parent()
        .context("producer receipt path has no parent")?;
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "producer receipt directory cannot be created: {}",
            parent.display()
        )
    })?;
    let parent_metadata = fs::symlink_metadata(parent)?;
    if parent_metadata.file_type().is_symlink() || !parent_metadata.is_dir() {
        bail!(
            "producer receipt directory identity is invalid: {}",
            parent.display()
        );
    }
    if fs::symlink_metadata(path).is_ok() {
        bail!("producer receipt already exists: {}", path.display());
    }
    let mut payload = serde_json::to_vec(receipt).context("serialize producer receipt")?;
    payload.push(b'\n');
    let receipt_sha256 = sha256_prefixed(&payload);
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("system clock is before UNIX_EPOCH")?
        .as_nanos();
    let temporary = parent.join(format!(
        ".linux-compat-guest-producer.{}.{}.tmp",
        std::process::id(),
        nonce
    ));
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let mut file = options
        .open(&temporary)
        .with_context(|| format!("producer receipt staging failed: {}", temporary.display()))?;
    let publish_result = (|| -> Result<()> {
        file.write_all(&payload)?;
        file.sync_all()?;
        drop(file);
        fs::hard_link(&temporary, path)
            .with_context(|| format!("producer receipt publication failed: {}", path.display()))?;
        fs::remove_file(&temporary)?;
        let mut directory_options = OpenOptions::new();
        directory_options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        directory_options.open(parent)?.sync_all()?;
        Ok(())
    })();
    if temporary.exists() {
        let _ = fs::remove_file(&temporary);
    }
    publish_result?;
    Ok(receipt_sha256)
}

fn validate_linux_compat_guest_producer_receipt_at(
    receipt_path: &Path,
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    validate_linux_compat_guest_producer_receipt_with_artifact_path(
        receipt_path,
        identity,
        arch,
        release,
        &linux_compat_guest_artifact_path(arch, release),
    )
}

fn validate_linux_compat_guest_producer_receipt_with_artifact_path(
    receipt_path: &Path,
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
    expected_artifact_path: &Path,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    let payload = stable_read_receipt(receipt_path)?;
    let receipt_sha256 = sha256_prefixed(&payload);
    let receipt: LinuxCompatGuestProducerReceiptV1 =
        serde_json::from_slice(&payload).context("producer receipt JSON is invalid")?;
    let expected_artifact_path = expected_artifact_path
        .to_path_buf()
        .into_os_string()
        .into_string()
        .map_err(|_| anyhow::anyhow!("linux_compat_guest artifact path is not UTF-8"))?;
    if receipt.schema != LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SCHEMA
        || receipt.contract != LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_CONTRACT
        || receipt.role != "compile_input_producer"
        || receipt.status != "done"
        || receipt.blocked
        || receipt.blocking_reason != "not_applicable"
        || receipt.broker_action_id != identity.action_id
        || receipt.broker_source_generation != identity.source_generation
        || receipt.broker_semantic_env_digest != identity.semantic_env_digest
        || receipt.broker_request_started_monotonic_ms != identity.request_started_monotonic_ms
        || receipt.target_arch != arch.user_target()
        || receipt.cargo_profile != cargo_profile_dir(release)
        || receipt.artifact_path != expected_artifact_path
        || receipt.producer_completed_unix_ms == 0
        || !receipt.producer_completed
        || !receipt.complete
        || receipt.acceptance_eligible
        || receipt.release_proof
    {
        bail!(
            "producer receipt is stale or foreign: {}",
            receipt_path.display()
        );
    }
    validate_prefixed_sha256("producer artifact_sha256", &receipt.artifact_sha256)?;
    let artifact = inspect_linux_compat_guest_artifact(Path::new(&receipt.artifact_path))?;
    if artifact.sha256 != receipt.artifact_sha256 || artifact.byte_len != receipt.artifact_byte_len
    {
        bail!(
            "producer artifact no longer matches receipt: {}",
            receipt.artifact_path
        );
    }
    Ok(LinuxCompatGuestProducerHandleV1 {
        receipt_path: receipt_path.to_path_buf(),
        receipt_sha256,
        artifact_sha256: receipt.artifact_sha256,
    })
}

fn current_linux_compat_guest_producer_receipt(
    arch: TargetArch,
    release: bool,
) -> Result<Option<LinuxCompatGuestProducerHandleV1>> {
    let identity = BuildBrokerFlightIdentityV1::from_env()?;
    let receipt_path = linux_compat_guest_producer_receipt_path(&identity, arch, release);
    match fs::symlink_metadata(&receipt_path) {
        Ok(_) => {
            validate_linux_compat_guest_producer_receipt_at(&receipt_path, &identity, arch, release)
                .map(Some)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| {
            format!(
                "producer receipt metadata unavailable: {}",
                receipt_path.display()
            )
        }),
    }
}

fn require_current_linux_compat_guest_producer_receipt(
    arch: TargetArch,
    release: bool,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    current_linux_compat_guest_producer_receipt(arch, release)?.with_context(|| {
        format!(
            "same-flight linux_compat_guest producer receipt is missing for {} {}",
            arch.user_target(),
            cargo_profile_dir(release)
        )
    })
}

fn revalidate_current_linux_compat_guest_producer_receipt(
    expected: &LinuxCompatGuestProducerHandleV1,
    arch: TargetArch,
    release: bool,
) -> Result<()> {
    let observed = require_current_linux_compat_guest_producer_receipt(arch, release)?;
    if &observed != expected {
        bail!(
            "same-flight linux_compat_guest producer receipt identity changed: {}",
            expected.receipt_path.display()
        );
    }
    Ok(())
}

fn remove_unproven_linux_compat_guest_artifact(arch: TargetArch, release: bool) -> Result<()> {
    let path = linux_compat_guest_artifact_path(arch, release);
    detach_from_build(&path)
        .with_context(|| format!("copy {} from the build directory", path.display()))?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink()
                || !metadata.file_type().is_file()
                || metadata.nlink() != 1
            {
                bail!(
                    "unproven linux_compat_guest artifact is non-regular: {}",
                    path.display()
                );
            }
            fs::remove_file(&path).with_context(|| {
                format!(
                    "unproven linux_compat_guest artifact cannot be removed: {}",
                    path.display()
                )
            })?;
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| {
                format!(
                    "unproven linux_compat_guest artifact cannot be inspected: {}",
                    path.display()
                )
            });
        }
    }
    Ok(())
}

fn finalize_linux_compat_guest_producer(
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    let artifact_path = linux_compat_guest_artifact_path(arch, release);
    detach_from_build(&artifact_path)
        .with_context(|| format!("copy {} from the build directory", artifact_path.display()))?;
    let artifact = inspect_linux_compat_guest_artifact(&artifact_path)?;
    let receipt = producer_receipt_for(identity, arch, release, Some(&artifact), "not_applicable")?;
    let receipt_path = linux_compat_guest_producer_receipt_path(identity, arch, release);
    let receipt_sha256 = publish_linux_compat_guest_producer_receipt(&receipt_path, &receipt)?;
    validate_linux_compat_guest_producer_receipt_at(&receipt_path, identity, arch, release).map(
        |mut handle| {
            handle.receipt_sha256 = receipt_sha256;
            handle
        },
    )
}

fn publish_linux_compat_guest_producer_blocked(
    identity: &BuildBrokerFlightIdentityV1,
    arch: TargetArch,
    release: bool,
    blocking_reason: &str,
) {
    let receipt_path = linux_compat_guest_producer_receipt_path(identity, arch, release);
    if fs::symlink_metadata(&receipt_path).is_ok() {
        return;
    }
    if let Ok(receipt) = producer_receipt_for(identity, arch, release, None, blocking_reason) {
        let _ = publish_linux_compat_guest_producer_receipt(&receipt_path, &receipt);
    }
}

fn user_programs_outputs(arch: TargetArch, release: bool) -> Vec<PathBuf> {
    let mut outputs = Vec::new();
    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(profile);
    let kex_dir = kex::kex_dir_for_build(arch, release);
    let programs = [
        "hello_world",
        "busy_loop",
        "yield_ping",
        "spin_nosyscall",
        "proc_ipc_demo",
        "net_socket_v1_demo",
        "codex_app_server",
        "win_hello",
        "kagiroi_native_window_probe",
        "endpoint_mmio_probe",
        "virtio_gpu_probe",
        "wayland_probe_xdg_toplevel",
        "storageos",
        "networkos",
        "diagnosticsos",
        "displayos",
        "orchestratoros",
    ];
    for program in programs {
        outputs.push(cargo_target_dir.join(program));
        outputs.push(kex_dir.join(format!("{program}.kex")));
    }
    // The dedicated relay is another binary in the already-built Wayland
    // probe package. Its KEX is a distinct integrity identity, not a probe mode.
    outputs.push(cargo_target_dir.join("linux_compat_guest"));
    if let Some(name) = kex::linux_hello_probe(arch) {
        outputs.push(kex_dir.join(name));
    }
    if matches!(arch, TargetArch::Aarch64) {
        outputs.push(kex_dir.join(kex::WAYLAND_PROBE_ELF));
    }
    outputs.push(kex_dir.join(format!("{ORCH_RECOVERY_KEX_NAME}.kex")));
    outputs
}

fn user_programs_input_roots() -> Vec<PathBuf> {
    vec![
        PathBuf::from("libraryOS"),
        PathBuf::from("apps"),
        PathBuf::from("abi"),
        PathBuf::from(".cargo/config.toml"),
        // Workspace dependencies compiled into guest programs live outside
        // libraryOS and apps. Their source can change without a lockfile edit.
        PathBuf::from("crates/kagiroi_improvement_trial"),
        PathBuf::from("crates/kagiroi_pkg_format"),
        PathBuf::from("crates/kagiroi_pqc"),
        PathBuf::from("crates/remoteops_auth_protocol"),
        PathBuf::from("gen"),
        PathBuf::from("kxps.toml"),
        PathBuf::from("Cargo.toml"),
        PathBuf::from("Cargo.lock"),
        PathBuf::from("rust-toolchain.toml"),
        PathBuf::from("xtask/src/env"),
        PathBuf::from("xtask/src/cmd/build.rs"),
        PathBuf::from("xtask/src/cmd/kex.rs"),
        PathBuf::from("xtask/src/cmd/kex/encoding.rs"),
        PathBuf::from("xtask/src/cmd/kex/adopted.rs"),
        PathBuf::from("xtask/src/paths/out_paths.rs"),
        PathBuf::from("xtask/src/cmd/wasm.rs"),
    ]
}

fn user_programs_fingerprint(arch: TargetArch, release: bool) -> Result<String> {
    let files = collect_files(&user_programs_input_roots())?;
    user_programs_fingerprint_with_source(arch, release, || {
        fingerprint_inputs("user_programs", &files)
    })
}

fn user_programs_fingerprint_with_source(
    arch: TargetArch,
    release: bool,
    source_fingerprint: impl FnOnce() -> Result<String>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    add_kv_fingerprint(&mut hasher, "arch", arch.user_target());
    add_kv_fingerprint(&mut hasher, "release", if release { "1" } else { "0" });
    add_kv_fingerprint(
        &mut hasher,
        "full_compile_public_input_digest_v1",
        &full_compile_env_fingerprint(),
    );
    for (key, program) in [
        ("ordinary_effective_rustflags", "hello_world"),
        ("storage_effective_rustflags", "storageos"),
        ("orchestrator_effective_rustflags", "orchestratoros"),
    ] {
        let effective =
            effective_freestanding_rustflags(arch, user_program_extra_rustflags(program, arch))?;
        add_kv_fingerprint(&mut hasher, key, &effective.cache_identity());
    }

    const USER_PROGRAM_COMPILE_ENVS: &[&str] = &[
        "HELLO_WORLD_FEATURES",
        "STORAGEOS_FEATURES",
        "DISPLAYOS_FEATURES",
        "DISPLAYOS_NO_DEFAULT_FEATURES",
        "NETWORKOS_FEATURES",
        "DIAGNOSTICSOS_FEATURES",
        "ORCHESTRATOROS_FEATURES",
        "KAGIROI_FAST_BOOT",
        "KAGIROI_DAWN_CODEX_WORKSPACE",
        "CARGO_PROFILE_DEV_FAST_DEBUG",
        "CARGO_PROFILE_DEV_DEBUG",
        "KAGIROI_FAST_BUILD",
        "KAGIROI_LINKER",
        "NET_SOCKET_V1_DEMO_EXPECT",
        "NET_SOCKET_V1_DEMO_NET_NS",
        "NET_SOCKET_V1_DEMO_REQUIRE_TCP_CLOSE",
        "NET_SOCKET_V1_DEMO_REQUIRE_NAMESPACE_DENY",
        "NET_SOCKET_V1_DEMO_REQUIRE_BACKPRESSURE",
        "DISPLAYOS_NET_DNS_NAME",
        "DISPLAYOS_NET_DNS_OVERRIDE_IP",
        "DISPLAYOS_NET_EXTERNAL_HOST",
        "DISPLAYOS_NET_EXTERNAL_PATH",
        "DISPLAYOS_NET_EXTERNAL_PAYLOAD",
        "DISPLAYOS_NET_TCP_PAYLOAD",
        "KAGIROI_AUTOSPAWN_NET",
        "KAGIROI_AUTO_FENCE_ROUTE",
        "KAGIROI_DBUS_ACTION_TRIGGER_WAIT_REPLY",
        "KAGIROI_DBUS_ACTIVATE_ACTIONS_LIST",
        "KAGIROI_DBUS_ACTIVATE_NO_REPLY",
        "KAGIROI_DBUS_ACTIVATE_REQUIRE_FOUND",
        "KAGIROI_DBUS_ACTIVATE_STRICT_REPLY_TRACKING",
        "KAGIROI_DBUS_ACTIVATION_INTROSPECT",
        "KAGIROI_DBUS_ACTIVATION_INTROSPECT_DISABLE",
        "KAGIROI_DBUS_AUTH_REJECT_UNIX_FD",
        "KAGIROI_DBUS_DEFAULT_EXPECTED_APP_ID",
        "KAGIROI_DBUS_SKIP_GRANT_EXPECTED_NAME_ON_HELLO",
        "KAGIROI_DBUS_SOCKET_PATH",
        "KAGIROI_WAYLAND_SOCKET_PATH",
        "KAGIROI_LINUX_COMPAT_SERVER_BIND",
        "KAGIROI_LINUX_COMPAT_SERVER_PID",
        "KAGIROI_DEBUG_ROUTE_SERIAL",
        "KAGIROI_DEFAULT_ROUTE_RING",
        "KAGIROI_DESKTOP_HOST_VIEW",
        "KAGIROI_DEV_ALLOW_V0_SPAWN",
        "KAGIROI_GSP_VERSION",
        "KAGIROI_IRQ_RING2",
        "KAGIROI_NET_INIT_PROBE_WINDOW_MS",
        "KAGIROI_RESUME_ROUTE_SERIAL",
        "KAGIROI_SESSION_SERVICES_EXTERNAL",
        "KAGIROI_SESSION_SERVICES_MODE",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL_DELAY_MS",
        "KAGIROI_VERIFY_ORCH_AUTO_FAIL_STAGE",
        "KAGIROI_SHELL_FAILOPEN",
        "KAGIROI_SURF2_FULLSCREEN",
        "KAGIROI_UI_COLORSPACE",
        "KAGIROI_UI_DEVPANELS",
        "KAGIROI_UI_DIRECT_SCANOUT_ALLOW_HUD",
        "KAGIROI_UI_DIRECT_SCANOUT_CURSOR_COMPAT",
        "KAGIROI_UI_DIRECT_SCANOUT_HUD_COMPAT",
        "KAGIROI_UI_EFFECTS",
        "KAGIROI_UI_FPS_FLOOR",
        "KAGIROI_UI_GPUFULL_LAYOUT",
        "KAGIROI_UI_HB_KEEPALIVE",
        "KAGIROI_UI_HDR",
        "KAGIROI_UI_IDLE_SMALL_PRESENT_DEFER",
        "KAGIROI_UI_IDLE_TICK",
        "KAGIROI_UI_INPUT_BURST_HZ",
        "KAGIROI_UI_INPUT_BURST_MS",
        "KAGIROI_UI_INPUT_PENDING_KEEPALIVE",
        "KAGIROI_UI_INPUT_RECENT_WAIT",
        "KAGIROI_UI_LIVENESS_STALE",
        "KAGIROI_UI_PRESENT_RATE_GUARD",
        "KAGIROI_UI_RENDERER",
        "KAGIROI_UI_SCALE_QUARTERS",
        "KAGIROI_UI_SCENE3D",
        "KAGIROI_UI_SCENE3D_NATIVE_UI",
        "KAGIROI_UI_STALL_RECOVERY",
        "KAGIROI_UI_TARGET_HZ",
        "KAGIROI_UI_UPLOAD_MIRROR",
        "KAGIROI_VIRTIO_GPU_PRESENT_FLUSH_ONLY",
        "KAGIROI_VIRTIO_GPU_PRESENT_SYNC",
        "KAGIROI_WASM_POLICY_PATH",
        "KAGIROI_BUILD_ID",
        "KAGIROI_NET_DEBUG_RING_WATCH",
        "KAGIROI_NET_LOG_ROUTE_SERIAL",
        "KAGIROI_NET_TRACE_PAYLOAD",
        "KAGIROI_NET_STREAM_OBSERVE",
        "KAGIROI_REMOTEOPS_IMPORT_SPAWN_ACK_WAIT_MS",
        "KAGIROI_REMOTEOPS_IMPORT_SYNC_LOGFS",
        "KAGIROI_REMOTEOPS_IMPORT_VISUAL_QUEUE",
        "KAGIROI_REMOTE_OPS_TRANSPORT_MODE",
        "KAGIROI_BOOTSTRAP_DIAGNOSTICS",
        "KAGIROI_INJECT_DBUS_SESSION_BUS_ADDRESS",
        "KAGIROI_KEX_CAS_BACKEND",
        "KAGIROI_REMOTEOPS_BOOST_DIAGNOSTICS",
        "KAGIROI_SCHED_RESERVATION_V1",
        "KEX_CAS_BACKEND",
        "SCHED_RESERVATION_V1",
        "KAGIROI_NETSOCK_V1_CORRUPT",
        "KAGIROI_NETSOCK_V1_MAP_UC",
        "KAGIROI_STORAGE_WAIT_NOTFOUND_RECOVERY_ROUNDS",
        "KAGIROI_STORAGE_WAIT_SCHED_DELAY_TOLERANT",
        "KAGIROI_STORAGE_WAIT_TIMEOUT_RESCUE_ROUNDS",
        "KAGIROI_WAITSET_V1",
    ];
    for key in USER_PROGRAM_COMPILE_ENVS
        .iter()
        .chain(USER_PROGRAM_COMPILE_PORT_ENVS.iter())
    {
        // The lists are allowlists, while this guard keeps secrets and envs
        // with a completed runtime migration out of cache keys in release too.
        if !is_runtime_or_secret_build_env(key) {
            add_env_fingerprint(&mut hasher, key);
        }
    }
    if arch == TargetArch::Aarch64 {
        // Orchestrator's option_env! consumers see the actual compiler env.
        // Do not equate an unset direct user-build input with explicit defaults.
        add_env_fingerprint(&mut hasher, "KAGIROI_FB_MIN_W");
        add_env_fingerprint(&mut hasher, "KAGIROI_FB_MIN_H");
    }
    let base = source_fingerprint()?;
    add_kv_fingerprint(&mut hasher, "files", &base);
    Ok(hex::encode(hasher.finalize()))
}

pub(super) fn kernel_output_path(arch: TargetArch, release: bool) -> PathBuf {
    let profile = cargo_profile_dir(release);
    out_paths::resolve_cargo_target_dir()
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel")
}

fn kernel_outputs(arch: TargetArch, release: bool) -> Vec<PathBuf> {
    vec![kernel_output_path(arch, release)]
}

fn kernel_output_fingerprint(arch: TargetArch, release: bool) -> Option<String> {
    let path = kernel_output_path(arch, release);
    fingerprint_file(&path).ok()
}

fn user_program_output_fingerprint(
    program: &str,
    arch: TargetArch,
    release: bool,
) -> Option<String> {
    let profile = cargo_profile_dir(release);
    let path = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(profile)
        .join(program);
    fingerprint_file(&path).ok()
}

#[derive(Clone, Debug)]
struct UserArtifactPaths {
    cargo_path: PathBuf,
    kex_path: PathBuf,
}

fn user_artifact_paths(program: &str, arch: TargetArch, release: bool) -> UserArtifactPaths {
    let profile = cargo_profile_dir(release);
    let cargo_path = out_paths::resolve_cargo_target_dir()
        .join(arch.user_target())
        .join(profile)
        .join(program);
    let kex_path = kex::kex_dir_for_build(arch, release).join(format!("{program}.kex"));
    UserArtifactPaths {
        cargo_path,
        kex_path,
    }
}

fn embeddable_artifact_fingerprint(paths: &UserArtifactPaths) -> Option<String> {
    fingerprint_file(&paths.cargo_path).ok()
}

fn artifact_state_signature(paths: &UserArtifactPaths) -> String {
    let cargo = fingerprint_file(&paths.cargo_path).unwrap_or_else(|_| "missing".to_string());
    let kex = fingerprint_file(&paths.kex_path).unwrap_or_else(|_| "missing".to_string());
    format!("cargo={cargo};kex={kex}")
}

fn hello_world_output_fingerprint(arch: TargetArch, release: bool) -> Option<String> {
    user_program_output_fingerprint("hello_world", arch, release)
}

fn displayos_output_fingerprint(arch: TargetArch, release: bool) -> Option<String> {
    user_program_output_fingerprint("displayos", arch, release)
}

fn orchestratoros_output_fingerprint(arch: TargetArch, release: bool) -> Option<String> {
    user_program_output_fingerprint("orchestratoros", arch, release)
}

fn kernel_fingerprint_input_files(root: &Path) -> Result<Vec<PathBuf>> {
    let roots = vec![
        PathBuf::from("kernel"),
        // kernel/build.rs includes the archive catalog and index producers by path. They can change without changing the native
        // LinuxCompat executable or the source CPIO's digest.
        PathBuf::from("libraryOS/linux_compat/build_support"),
        PathBuf::from("abi"),
        PathBuf::from("gen"),
        PathBuf::from(COMPAT_ROOTFS_CPIO),
        PathBuf::from(COMPAT_ROOTFS_SHA256),
        PathBuf::from(COMPAT_ROOTFS_BUILDER),
        PathBuf::from("kxps.toml"),
        PathBuf::from("Cargo.toml"),
        PathBuf::from("Cargo.lock"),
        PathBuf::from("rust-toolchain.toml"),
    ];
    collect_files_from_root(root, &roots)
}

fn kernel_fingerprint(
    arch: TargetArch,
    release: bool,
    linux_compat_guest_sha256: &str,
) -> Result<String> {
    let files = kernel_fingerprint_input_files(&workspace_root())?;
    let mut hasher = Sha256::new();
    add_kv_fingerprint(&mut hasher, "arch", arch.kernel_target());
    add_kv_fingerprint(&mut hasher, "release", if release { "1" } else { "0" });
    add_kv_fingerprint(
        &mut hasher,
        "full_compile_public_input_digest_v1",
        &full_compile_env_fingerprint(),
    );
    let effective_rustflags = effective_freestanding_rustflags(arch, kernel_extra_rustflags(arch))?;
    add_kv_fingerprint(
        &mut hasher,
        "effective_rustflags",
        &effective_rustflags.cache_identity(),
    );
    const KERNEL_ENVS: &[&str] = &[
        "KAGIROI_KERNEL_FEATURES",
        LOCK_WAIT_BOUND_TICKS_ENV,
        "KAGIROI_FEATURES",
        "KAGIROI_DAWN_CODEX_WORKSPACE",
        "CARGO_PROFILE_DEV_FAST_DEBUG",
        "CARGO_PROFILE_DEV_DEBUG",
        "KAGIROI_FAST_BUILD",
        "KAGIROI_FAST_BOOT",
        "KAGIROI_PERF_LOG_TICKS",
        "KAGIROI_FB_MIN_W",
        "KAGIROI_FB_MIN_H",
        "KAGIROI_AARCH64_RAM_MIB",
        "KAGIROI_WAITSET_V1",
        "KAGIROI_TRUST_BOOT_DTB",
        "KAGIROI_TRUST_BOOT_DTB_EFFECTIVE",
        "KAGIROI_SCHEDHINT_DEBUG",
        "KAGIROI_LINUX_APPTRACE",
        "KAGIROI_LINUX_SYSCALL_TRACE",
        "KAGIROI_LINUX_APP_CLONE_STACK_TRACE",
        "KAGIROI_LINUX_APP_CTX_TRACE",
        "KAGIROI_LINUX_APP_FD_FLOW_TRACE",
        "KAGIROI_LINUX_APP_FUTEX_PROBE",
        "KAGIROI_LINUX_APP_FUTEX_TRACE",
        "KAGIROI_LINUX_APP_IO_TRACE",
        "KAGIROI_LINUX_APP_MMAP_FILE_TRACE",
        "KAGIROI_LINUX_APP_PPOLL_ARG_TRACE",
        "KAGIROI_LINUX_APP_PPOLL_TRACE",
        "KAGIROI_LINUX_APP_SC_AUX_TRACE",
        "KAGIROI_LINUX_APP_SC_EXTRA_TRACE",
        "KAGIROI_LINUX_APP_SC_PROBE",
        "KAGIROI_LINUX_APP_SC_TRACE",
        "KAGIROI_LINUX_COOP_DISABLE_FORCED_DEADLINE",
        "KAGIROI_LINUX_WAYLAND_FOCUS_TRACE",
        "KAGIROI_LINUX_WAYLAND_PPOLL_TRACE",
        "KAGIROI_BOOTCHK_FAIL_CLOSED",
    ];
    for key in KERNEL_ENVS {
        add_env_fingerprint(&mut hasher, key);
    }
    // A selected archive must never reuse a Kernel cache entry made with
    // the default archive or a different public input digest.
    add_env_fingerprint(&mut hasher, BROKER_EXTERNAL_COMPILE_INPUT_PATH);
    add_env_fingerprint(&mut hasher, BROKER_EXTERNAL_COMPILE_INPUT_SHA256);
    let hello_fp =
        hello_world_output_fingerprint(arch, release).unwrap_or_else(|| "missing".to_string());
    add_kv_fingerprint(&mut hasher, "hello_world_fp", &hello_fp);
    let hello_artifacts = user_artifact_paths("hello_world", arch, release);
    add_kv_fingerprint(
        &mut hasher,
        "hello_world_artifacts",
        &artifact_state_signature(&hello_artifacts),
    );
    let displayos_fp =
        displayos_output_fingerprint(arch, release).unwrap_or_else(|| "missing".to_string());
    add_kv_fingerprint(&mut hasher, "displayos_fp", &displayos_fp);
    let displayos_artifacts = user_artifact_paths("displayos", arch, release);
    add_kv_fingerprint(
        &mut hasher,
        "displayos_artifacts",
        &artifact_state_signature(&displayos_artifacts),
    );
    let orchestrator_fp =
        orchestratoros_output_fingerprint(arch, release).unwrap_or_else(|| "missing".to_string());
    add_kv_fingerprint(&mut hasher, "orchestratoros_fp", &orchestrator_fp);
    let orchestrator_artifacts = user_artifact_paths("orchestratoros", arch, release);
    add_kv_fingerprint(
        &mut hasher,
        "orchestratoros_artifacts",
        &artifact_state_signature(&orchestrator_artifacts),
    );
    validate_prefixed_sha256(
        "linux_compat_guest producer digest",
        linux_compat_guest_sha256,
    )?;
    add_kv_fingerprint(
        &mut hasher,
        "linux_compat_guest_producer_sha256",
        linux_compat_guest_sha256,
    );
    let base = fingerprint_inputs("kernel", &files)?;
    add_kv_fingerprint(&mut hasher, "files", &base);
    Ok(hex::encode(hasher.finalize()))
}

fn boot_outputs(arch: TargetArch, release: bool) -> Vec<PathBuf> {
    let mut outputs = vec![
        out_paths::out_uefi_path(arch),
        kernel_output_path(arch, release),
    ];
    if matches!(arch, TargetArch::Aarch64) {
        // The raw HVF input is a first-class boot output. A legacy cache entry,
        // missing raw image, or content mutation must force a cache miss.
        outputs.push(out_paths::resolve_images_dir().join("uefi-aarch64.bin"));
    }
    outputs
}

fn boot_fingerprint(arch: TargetArch, release: bool) -> Result<String> {
    let mut hasher = Sha256::new();
    add_kv_fingerprint(&mut hasher, "arch", arch.kernel_target());
    add_kv_fingerprint(&mut hasher, "release", if release { "1" } else { "0" });
    add_kv_fingerprint(
        &mut hasher,
        "full_compile_public_input_digest_v1",
        &full_compile_env_fingerprint(),
    );
    let effective_rustflags = merge_rustflags_with_build_env_fingerprint(None);
    add_kv_fingerprint(&mut hasher, "effective_rustflags", &effective_rustflags);
    add_env_fingerprint(&mut hasher, "KAGIROI_LINKER");
    add_env_fingerprint(&mut hasher, "KAGIROI_FAST_BUILD");
    add_env_fingerprint(&mut hasher, "KAGIROI_RAMDISK_PATH");
    add_env_fingerprint(&mut hasher, "KAGIROI_FB_MIN_W");
    add_env_fingerprint(&mut hasher, "KAGIROI_FB_MIN_H");
    add_env_fingerprint(&mut hasher, "KAGIROI_AARCH64_RAM_MIB");
    add_env_fingerprint(&mut hasher, "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER");
    add_env_fingerprint(
        &mut hasher,
        "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS",
    );
    add_env_fingerprint(&mut hasher, CARGO_ENCODED_RUSTFLAGS_KEY);
    add_env_fingerprint(&mut hasher, "RUSTFLAGS");
    let kernel_fp =
        kernel_output_fingerprint(arch, release).unwrap_or_else(|| "missing".to_string());
    add_kv_fingerprint(&mut hasher, "kernel_fp", &kernel_fp);

    if matches!(arch, TargetArch::X86_64) {
        let roots = vec![
            PathBuf::from("boot"),
            PathBuf::from("abi"),
            PathBuf::from("Cargo.toml"),
            PathBuf::from("Cargo.lock"),
            PathBuf::from("rust-toolchain.toml"),
        ];
        let files = collect_files(&roots)?;
        let base = fingerprint_inputs("boot", &files)?;
        add_kv_fingerprint(&mut hasher, "files", &base);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub(super) fn kex_stack_pages_for(program: &str) -> usize {
    match program {
        "storageos" => 32,
        // DisplayOS は import/Wayland/portal などの制御パスでスタック消費が増えやすい。
        // 小さすぎると LR 破壊→スタック上実行(Instruction abort)の形で致命 fault になりやすい。
        "displayos" => 256,
        "networkos" | "diagnosticsos" | "orchestratoros" => 128,
        _ => 64,
    }
}

pub(super) const ORCH_RECOVERY_KEX_NAME: &str = "orchestratoros_recovery";
const CARGO_TARGET_DIR_ENV_KEY: &str = "CARGO_TARGET_DIR";
const ORCH_RECOVERY_TARGET_DIR_COMPONENT: &str = "cargo-recovery-orchestrator";

struct ScopedEnvVar {
    key: &'static str,
    prev: Option<OsString>,
}

impl ScopedEnvVar {
    fn set_path(key: &'static str, value: &Path) -> Self {
        let prev = env::var_os(key);
        crate::env::mutation::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for ScopedEnvVar {
    fn drop(&mut self) {
        if let Some(value) = &self.prev {
            crate::env::mutation::set_var(self.key, value);
        } else {
            crate::env::mutation::remove_var(self.key);
        }
    }
}

fn orchestrator_recovery_target_dir() -> PathBuf {
    let path = out_paths::resolve_out_dir().join(ORCH_RECOVERY_TARGET_DIR_COMPONENT);
    if path.is_absolute() {
        path
    } else {
        workspace_root().join(path)
    }
}

fn build_kex_for_program_from_target_dir(
    program: &str,
    output_name: &str,
    arch: TargetArch,
    release: bool,
    stack_pages: usize,
    cargo_target_dir: &Path,
) -> Result<kex::KexBuildResult> {
    let _guard = ScopedEnvVar::set_path(CARGO_TARGET_DIR_ENV_KEY, cargo_target_dir);
    kex::build_kex_for_program_with_output_name(program, output_name, arch, release, stack_pages)
}

async fn build_orchestrator_recovery_kex_async(arch: TargetArch, release: bool) -> Result<PathBuf> {
    let kex_dir = kex::kex_dir_for_build(arch, release);
    let recovery_target_dir = orchestrator_recovery_target_dir();
    let mut cmd = AsyncCommand::new("cargo");
    apply_compile_rustflags_async(&mut cmd);
    apply_freestanding_rustflags_async(&mut cmd, arch, None)?;
    cmd.env(CARGO_TARGET_DIR_ENV_KEY, &recovery_target_dir);
    cmd.args([
        "build",
        "--package",
        GUEST_ORCHESTRATOROS_PACKAGE,
        "--target",
        arch.user_target(),
        "--no-default-features",
        "--features",
        "standalone",
    ]);
    cmd.env("KAGIROI_USER_TARGET", arch.user_target());
    cmd.env("KAGIROI_KEX_DIR", &kex_dir);
    apply_fast_build_profile_async(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .await
        .context("orchestratoros recovery のビルドに失敗しました")?;
    if !status.success() {
        bail!("orchestratoros recovery のビルドが失敗しました");
    }
    let stack_pages = kex_stack_pages_for("orchestratoros");
    let result = build_kex_for_program_from_target_dir(
        "orchestratoros",
        ORCH_RECOVERY_KEX_NAME,
        arch,
        release,
        stack_pages,
        &recovery_target_dir,
    )?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={} elf_source={}",
        ORCH_RECOVERY_KEX_NAME,
        result.bytes,
        result.cas_hash,
        result.out_path.display(),
        recovery_target_dir.display()
    );
    Ok(result.out_path)
}

fn build_orchestrator_recovery_kex(arch: TargetArch, release: bool) -> Result<PathBuf> {
    let kex_dir = kex::kex_dir_for_build(arch, release);
    let recovery_target_dir = orchestrator_recovery_target_dir();
    let mut cmd = Command::new("cargo");
    apply_compile_rustflags(&mut cmd);
    apply_freestanding_rustflags(&mut cmd, arch, None)?;
    cmd.env(CARGO_TARGET_DIR_ENV_KEY, &recovery_target_dir);
    cmd.args([
        "build",
        "--package",
        GUEST_ORCHESTRATOROS_PACKAGE,
        "--target",
        arch.user_target(),
        "--no-default-features",
        "--features",
        "standalone",
    ]);
    cmd.env("KAGIROI_USER_TARGET", arch.user_target());
    cmd.env("KAGIROI_KEX_DIR", &kex_dir);
    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .context("orchestratoros recovery のビルドに失敗しました")?;
    if !status.success() {
        bail!("orchestratoros recovery のビルドが失敗しました");
    }
    let stack_pages = kex_stack_pages_for("orchestratoros");
    let result = build_kex_for_program_from_target_dir(
        "orchestratoros",
        ORCH_RECOVERY_KEX_NAME,
        arch,
        release,
        stack_pages,
        &recovery_target_dir,
    )?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={} elf_source={}",
        ORCH_RECOVERY_KEX_NAME,
        result.bytes,
        result.cas_hash,
        result.out_path.display(),
        recovery_target_dir.display()
    );
    Ok(result.out_path)
}

fn build_orchestrator_normal_sync(arch: TargetArch, release: bool, kex_dir: &Path) -> Result<()> {
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_freestanding_rustflags(&mut cmd, arch, None)?;
    cmd.args([
        "build",
        "--package",
        GUEST_ORCHESTRATOROS_PACKAGE,
        "--target",
        arch.user_target(),
    ]);
    cmd.env("KAGIROI_USER_TARGET", arch.user_target());
    cmd.env("KAGIROI_KEX_DIR", kex_dir);
    if dawn_browser_requested() {
        cmd.args(["--features", "dawn-browser-image"]);
    } else if env::var_os(CODEX_NATIVE_PACKAGE_ENV).is_some() {
        cmd.args(["--features", "codex-guest-image"]);
    }
    if let Ok(feats) = env::var("ORCHESTRATOROS_FEATURES") {
        let feats = feats.trim();
        if !feats.is_empty() {
            println!("✨ orchestratoros features: {feats}");
            cmd.args(["--features", feats]);
        }
    } else {
        println!(
            "✨ orchestratoros features: (none; peer KEX embed is opt-in via ORCHESTRATOROS_FEATURES)"
        );
    }
    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = storage_units::cargo_status(&mut cmd, "orchestratoros")
        .with_context(|| "orchestratorosのビルドに失敗しました")?;
    if !status.success() {
        bail!("orchestratorosのビルドが失敗しました");
    }
    Ok(())
}

fn linux_compat_guest_features() -> &'static str {
    if dawn_browser_requested() {
        return if full_guest_build_workspace() {
            "self-build-workspace,dawn-browser-image"
        } else {
            "dawn-browser-image"
        };
    }
    match (
        full_guest_build_workspace(),
        env::var_os(CODEX_NATIVE_PACKAGE_ENV).is_some(),
    ) {
        (true, true) => "self-build-workspace,codex-guest-image",
        (true, false) => "self-build-workspace",
        (false, true) => "codex-guest-image",
        (false, false) => "linux-compat-guest",
    }
}

async fn build_linux_compat_guest_async(
    arch: TargetArch,
    release: bool,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    if let Some(receipt) = current_linux_compat_guest_producer_receipt(arch, release)? {
        return Ok(receipt);
    }
    let identity = BuildBrokerFlightIdentityV1::from_env()?;
    if let Err(error) = remove_unproven_linux_compat_guest_artifact(arch, release) {
        publish_linux_compat_guest_producer_blocked(
            &identity,
            arch,
            release,
            "linux_compat_guest_unproven_artifact_rejected",
        );
        return Err(error);
    }
    let mut cmd = AsyncCommand::new("cargo");
    out_paths::apply_cargo_target_dir_async(&mut cmd);
    apply_compile_rustflags_async(&mut cmd);
    apply_freestanding_rustflags_async(
        &mut cmd,
        arch,
        user_program_extra_rustflags("linux_compat_guest", arch),
    )?;
    cmd.args([
        "build",
        "--package",
        GUEST_LINUX_COMPAT_PACKAGE,
        "--bin",
        "linux_compat_guest",
        "--features",
        linux_compat_guest_features(),
        "--target",
        arch.user_target(),
    ]);
    apply_fast_build_profile_async(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = match cmd.status().await {
        Ok(status) => status,
        Err(error) => {
            publish_linux_compat_guest_producer_blocked(
                &identity,
                arch,
                release,
                "linux_compat_guest_cargo_spawn_failed",
            );
            bail!("linux_compat_guestのビルドに失敗しました: {error}");
        }
    };
    if !status.success() {
        publish_linux_compat_guest_producer_blocked(
            &identity,
            arch,
            release,
            "linux_compat_guest_cargo_failed",
        );
        bail!("linux_compat_guestのビルドが失敗しました");
    }
    match finalize_linux_compat_guest_producer(&identity, arch, release) {
        Ok(receipt) => Ok(receipt),
        Err(error) => {
            publish_linux_compat_guest_producer_blocked(
                &identity,
                arch,
                release,
                "linux_compat_guest_artifact_invalid",
            );
            Err(error).context("linux_compat_guest producer receipt publication failed")
        }
    }
}

fn build_linux_compat_guest(
    arch: TargetArch,
    release: bool,
) -> Result<LinuxCompatGuestProducerHandleV1> {
    if let Some(receipt) = current_linux_compat_guest_producer_receipt(arch, release)? {
        return Ok(receipt);
    }
    let identity = BuildBrokerFlightIdentityV1::from_env()?;
    if let Err(error) = remove_unproven_linux_compat_guest_artifact(arch, release) {
        publish_linux_compat_guest_producer_blocked(
            &identity,
            arch,
            release,
            "linux_compat_guest_unproven_artifact_rejected",
        );
        return Err(error);
    }
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_freestanding_rustflags(
        &mut cmd,
        arch,
        user_program_extra_rustflags("linux_compat_guest", arch),
    )?;
    cmd.args([
        "build",
        "--package",
        GUEST_LINUX_COMPAT_PACKAGE,
        "--bin",
        "linux_compat_guest",
        "--features",
        linux_compat_guest_features(),
        "--target",
        arch.user_target(),
    ]);
    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = match cmd.status() {
        Ok(status) => status,
        Err(error) => {
            publish_linux_compat_guest_producer_blocked(
                &identity,
                arch,
                release,
                "linux_compat_guest_cargo_spawn_failed",
            );
            bail!("linux_compat_guestのビルドに失敗しました: {error}");
        }
    };
    if !status.success() {
        publish_linux_compat_guest_producer_blocked(
            &identity,
            arch,
            release,
            "linux_compat_guest_cargo_failed",
        );
        bail!("linux_compat_guestのビルドが失敗しました");
    }
    match finalize_linux_compat_guest_producer(&identity, arch, release) {
        Ok(receipt) => Ok(receipt),
        Err(error) => {
            publish_linux_compat_guest_producer_blocked(
                &identity,
                arch,
                release,
                "linux_compat_guest_artifact_invalid",
            );
            Err(error).context("linux_compat_guest producer receipt publication failed")
        }
    }
}

/// `cargo <verb>` for the Kernel, with its environment, features and profile.
/// Without a `producer` it is newer code for a Kernel that runs already: the
/// services that Kernel was started with are left out.
fn kernel_command(
    verb: &str,
    arch: TargetArch,
    release: bool,
    producer: Option<&LinuxCompatGuestProducerHandleV1>,
) -> Result<AsyncCommand> {
    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();
    let mut cmd = AsyncCommand::new("cargo");
    out_paths::apply_cargo_target_dir_async(&mut cmd);
    apply_compile_rustflags_async(&mut cmd);
    let linker_rustflags = kernel_extra_rustflags(arch);
    apply_freestanding_rustflags_async(&mut cmd, arch, linker_rustflags)?;
    cmd.env("KAGIROI_PROFILE_DIR", profile);
    cmd.args([
        verb,
        "--package",
        GUEST_KERNEL_PACKAGE,
        "--target",
        arch.kernel_target(),
    ]);
    // displayosが存在する場合はinclude-displayosフィーチャーを有効化
    let hello_path = cargo_target_dir
        .join(arch.user_target())
        .join(profile)
        .join("hello_world");
    if hello_path.exists() {
        let fp = fingerprint_file(&hello_path)?;
        cmd.env("KAGIROI_HELLO_WORLD_EMBED_FINGERPRINT", &fp);
    }

    let displayos_artifacts = user_artifact_paths("displayos", arch, release);
    if displayos_artifacts.cargo_path.exists() {
        cmd.args(["--features", "include-displayos"]);
        let fp = embeddable_artifact_fingerprint(&displayos_artifacts)
            .unwrap_or_else(|| "missing".to_string());
        cmd.env("KAGIROI_DISPLAYOS_EMBED_FINGERPRINT", &fp);
        let orchestrator_artifacts = user_artifact_paths("orchestratoros", arch, release);
        if orchestrator_artifacts.cargo_path.exists() {
            let fp = embeddable_artifact_fingerprint(&orchestrator_artifacts)
                .unwrap_or_else(|| "missing".to_string());
            cmd.env("KAGIROI_ORCHESTRATOROS_EMBED_FINGERPRINT", &fp);
        }
        println!("📦 displayos が見つかりました、埋め込みフィーチャーを有効化");
    } else if displayos_artifacts.kex_path.exists() {
        println!(
            "⚠️  displayos.kex はありますが埋め込み用 ELF が不足しています: {}",
            displayos_artifacts.cargo_path.display()
        );
    } else {
        println!("⚠️  displayos が見つかりません、ダミーデータを使用");
    }
    cmd.args(["--features", "include-linux-compat"]);
    if let Some(producer) = producer {
        cmd.env(
            "KAGIROI_LINUX_COMPAT_GUEST_EMBED_FINGERPRINT",
            &producer.artifact_sha256,
        );
        cmd.env(
            LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH,
            &producer.receipt_path,
        );
        cmd.env(
            LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256,
            &producer.receipt_sha256,
        );
        println!(
            "📦 same-flight producer receipt 付きで linux_compat_guest を D4 dual-image 起点へ埋め込み"
        );
    }

    if let Some(features) = guest_memory_features_from_env(arch) {
        cmd.args(["--features", features]);
    }
    // 任意のカーネルフィーチャーを環境変数から付与
    if let Some(feats) = kernel_features_from_env() {
        cmd.args(["--features", &feats]);
        println!("✨ 追加カーネルフィーチャー: {feats}");
    }

    apply_fast_build_profile_async(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    out_paths::apply_cargo_target_dir_async(&mut cmd);
    Ok(cmd)
}

/// What makes the build of newer code for a running image quick, beside the
/// flags of that image (`image` is its ELF): no second pass over the whole
/// crate (thin-local LTO), which changes no data, and an incremental cache of
/// its own. In the image's cache, other flags would throw away what the next
/// build needs.
fn live_codegen_args(cmd: &mut AsyncCommand, image: &Path) {
    cmd.args(["-C", "lto=off", "-C"]).arg(format!(
        "incremental={}",
        image.with_file_name("incremental").join("live").display()
    ));
}

/// The Kernel once more, linked with `script` to go on in the machine this
/// process started (`crate::cmd::live_core`). Everything else is as for its
/// image. `linker` leaves out the image's own script, which the shared build
/// flags name. Gives the ELF.
pub(crate) async fn build_kernel_live_async(
    arch: TargetArch,
    release: bool,
    script: &Path,
    linker: &Path,
    log: std::fs::File,
) -> Result<PathBuf> {
    let mut cmd = kernel_command("rustc", arch, release, None)?;
    cmd.env("KAGIROI_LIVE_KERNEL", "1")
        .args(["--bin", GUEST_KERNEL_PACKAGE, "--", "-C"])
        .arg(format!("linker={}", linker.display()))
        .arg("-C")
        .arg(format!("link-arg=-T{}", script.display()))
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    live_codegen_args(&mut cmd, &kernel_output_path(arch, release));
    let status = cmd.status().await?;
    ensure!(status.success(), "カーネルのビルドが失敗しました");
    Ok(kernel_output_path(arch, release))
}

pub async fn build_kernel_async(arch: TargetArch, release: bool) -> Result<()> {
    build_inspected_kernel_async(arch, release).await.map(drop)
}

async fn build_inspected_kernel_async(
    arch: TargetArch,
    release: bool,
) -> Result<kernel_elf::Inspected> {
    ensure_compat_rootfs_current()?;
    verify_compat_rootfs_broker_projection()?;
    let linux_compat_guest_producer = build_linux_compat_guest_async(arch, release).await?;
    let cache_state = if build_cache_enabled() {
        let fingerprint =
            kernel_fingerprint(arch, release, &linux_compat_guest_producer.artifact_sha256)?;
        let outputs = kernel_outputs(arch, release);
        if cache_hit("kernel", arch, release, &fingerprint, &outputs)? {
            revalidate_current_linux_compat_guest_producer_receipt(
                &linux_compat_guest_producer,
                arch,
                release,
            )?;
            let inspected = kernel_elf::inspect(arch, release, VerificationOriginV1::CacheHit)?;
            verify_compat_rootfs_broker_projection()?;
            println!("⏩ build cache hit: kernel");
            return Ok(inspected);
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    println!(
        "🔨 カーネルをビルドしています... (arch={})",
        arch.kernel_target()
    );

    let mut cmd = kernel_command("build", arch, release, Some(&linux_compat_guest_producer))?;
    let status = cmd
        .status()
        .await
        .context("カーネルのビルドに失敗しました")?;
    // ビルド完了
    if !status.success() {
        bail!("カーネルのビルドが失敗しました");
    }
    revalidate_current_linux_compat_guest_producer_receipt(
        &linux_compat_guest_producer,
        arch,
        release,
    )?;
    verify_compat_rootfs_broker_projection()?;
    let inspected = kernel_elf::inspect(arch, release, VerificationOriginV1::FreshBuild)?;
    println!("✅ カーネルのビルドが完了しました");
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("kernel", arch, release, fingerprint, &outputs)?;
    }
    Ok(inspected)
}

pub async fn build_user_program_async(
    program: &str,
    arch: TargetArch,
    release: bool,
) -> Result<()> {
    build_user_program_with_hello_features_async(program, arch, release, None).await
}

/// DisplayOS once more, linked with `script` to go on in the desktop this
/// process started (`crate::cmd::live_core`). Everything else is as for its
/// image: the two only fit when they were built the same way.
pub(crate) async fn build_displayos_live_async(
    arch: TargetArch,
    release: bool,
    script: &Path,
    log: std::fs::File,
) -> Result<()> {
    let mut cmd = user_program_command("displayos", "rustc", arch, release, None).await?;
    cmd.args(["--bin", "displayos", "--", "-C"])
        .arg(format!("link-arg=-T{}", script.display()))
        .args(["-C", "link-arg=-e", "-C", "link-arg=live_turn_v1"])
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    live_codegen_args(&mut cmd, &super::live_core::elf(arch, release));
    let status = cmd.status().await?;
    ensure!(status.success(), "displayos のビルドが失敗しました");
    Ok(())
}

/// The fixed hello-hotload producer builds its candidate without mutating process-global
/// environment shared with concurrent service builders.
pub(crate) async fn build_hello_hotload_candidate_async(arch: TargetArch) -> Result<()> {
    build_user_program_with_hello_features_async(
        "hello_world",
        arch,
        false,
        Some("hello-hotload-candidate"),
    )
    .await
}

async fn build_user_program_with_hello_features_async(
    program: &str,
    arch: TargetArch,
    release: bool,
    hello_features: Option<&str>,
) -> Result<()> {
    println!(
        "🔨 {program} をビルドしています... (arch={})",
        arch.user_target()
    );
    let mut cmd = user_program_command(program, "build", arch, release, hello_features).await?;
    let status = cmd
        .status()
        .await
        .with_context(|| format!("{program}のビルドに失敗しました"))?;
    // ビルド完了

    if !status.success() {
        bail!("{program}のビルドが失敗しました");
    }

    println!("✅ {program} のビルドが完了しました");
    Ok(())
}

/// `cargo <verb>` for one user program, with its environment, features and profile.
async fn user_program_command(
    program: &str,
    verb: &str,
    arch: TargetArch,
    release: bool,
    hello_features: Option<&str>,
) -> Result<AsyncCommand> {
    let mut cmd = AsyncCommand::new("cargo");
    out_paths::apply_cargo_target_dir_async(&mut cmd);
    apply_compile_rustflags_async(&mut cmd);
    let target_rustflags = user_program_extra_rustflags(program, arch);
    apply_freestanding_rustflags_async(&mut cmd, arch, target_rustflags)?;
    cmd.args([verb, "--package", program, "--target", arch.user_target()]);
    cmd.env("KAGIROI_USER_TARGET", arch.user_target());
    // Non-Orchestrator x86_64 KEX images remain non-PIE until runtime
    // relocation support is added; the shared selector composes that linker
    // constraint with the deterministic crypto backend.
    if program == "displayos" {
        cmd.env("KAGIROI_PROFILE_DIR", cargo_profile_dir(release));
    }
    if program == "displayos" || program == "orchestratoros" || program == "diagnosticsos" {
        let kex_dir = kex::kex_dir_for_build(arch, release);
        cmd.env("KAGIROI_KEX_DIR", &kex_dir);
    }
    if program == "hello_world" {
        if let Some(feats) = hello_features
            .map(str::to_owned)
            .or_else(|| env::var("HELLO_WORLD_FEATURES").ok())
        {
            let feats = feats.trim();
            if !feats.is_empty() {
                println!("✨ hello_world features: {feats}");
                cmd.args(["--features", feats]);
            }
        }
    }

    // storageos に対する任意のCargo featuresを環境変数から付与（async版）
    if program == "storageos" {
        if let Ok(feats) = env::var("STORAGEOS_FEATURES") {
            let feats = feats.trim();
            if !feats.is_empty() {
                println!("✨ storageos features: {feats}");
                cmd.args(["--features", feats]);
            } else {
                println!("✨ storageos features: (none)");
            }
        } else {
            println!("✨ storageos features: (none)");
        }
    }

    // displayos に対する任意のCargo features/flagsを環境変数から付与（async版）
    if program == "displayos" {
        // 高速起動モード（既定機能を外す）: DISPLAYOS_NO_DEFAULT_FEATURES=1 または KAGIROI_FAST_BOOT=1
        if env::var("DISPLAYOS_NO_DEFAULT_FEATURES")
            .map(|v| v == "1")
            .unwrap_or(false)
            || env::var("KAGIROI_FAST_BOOT")
                .map(|v| v == "1")
                .unwrap_or(false)
        {
            println!("⚡ displayos: --no-default-features (fast boot)");
            cmd.arg("--no-default-features");
        }
        if let Ok(feats) = env::var("DISPLAYOS_FEATURES") {
            let feats = feats.trim();
            if !feats.is_empty() {
                println!("✨ displayos features: {feats}");
                cmd.args(["--features", feats]);
            } else {
                println!(
                    "✨ displayos features: (none; peer KEX embed is opt-in via DISPLAYOS_FEATURES)"
                );
            }

            // kwasm-policy を有効化した場合は、埋め込み用 wasm を先に生成して
            // `include_bytes!(env!(\"KAGIROI_WASM_POLICY_PATH\"))` へ渡す。
            let wants_kwasm_policy = feats.split(',').any(|raw| {
                let f = raw.trim();
                f.eq_ignore_ascii_case("kwasm-policy")
                    || f.eq_ignore_ascii_case("verify-kwasm-policy")
            });
            if wants_kwasm_policy {
                let out_dir = out_paths::resolve_wasm_policy_dir();
                let artifacts = build_wasm_policy(arch, release, &out_dir).await?;
                let abs = fs::canonicalize(&artifacts.wasm_out).unwrap_or(artifacts.wasm_out);
                println!("📦 embed wasm policy: {}", abs.display());
                cmd.env("KAGIROI_WASM_POLICY_PATH", abs.as_os_str());
            }
        } else {
            println!(
                "✨ displayos features: (none; peer KEX embed is opt-in via DISPLAYOS_FEATURES)"
            );
        }
    } else if program == "networkos" {
        if let Ok(feats) = env::var("NETWORKOS_FEATURES") {
            if !feats.trim().is_empty() {
                println!("✨ networkos features: {feats}");
                cmd.args(["--features", &feats]);
            }
        } else {
            println!("✨ networkos features: (none)");
        }
    } else if program == "diagnosticsos" {
        if let Ok(feats) = env::var("DIAGNOSTICSOS_FEATURES") {
            let feats = feats.trim();
            if !feats.is_empty() {
                println!("✨ diagnosticsos features: {feats}");
                cmd.args(["--features", feats]);
            }
        } else {
            println!("✨ diagnosticsos features: (none)");
        }
    } else if program == "orchestratoros" {
        if dawn_browser_requested() {
            cmd.args(["--features", "dawn-browser-image"]);
        } else if env::var_os(CODEX_NATIVE_PACKAGE_ENV).is_some() {
            cmd.args(["--features", "codex-guest-image"]);
        }
        if let Ok(feats) = env::var("ORCHESTRATOROS_FEATURES") {
            let feats = feats.trim();
            if !feats.is_empty() {
                println!("✨ orchestratoros features: {feats}");
                cmd.args(["--features", feats]);
            }
        } else {
            println!(
                "✨ orchestratoros features: (none; peer KEX embed is opt-in via ORCHESTRATOROS_FEATURES)"
            );
        }
    }

    apply_fast_build_profile_async(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    Ok(cmd)
}

pub async fn build_user_programs_async(arch: TargetArch, release: bool) -> Result<()> {
    let cache_state = if build_cache_enabled() {
        let fingerprint = user_programs_fingerprint(arch, release)?;
        let outputs = user_programs_outputs(arch, release);
        if cache_hit("user-programs", arch, release, &fingerprint, &outputs)? {
            println!("⏩ build cache hit: user-programs");
            return Ok(());
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    println!(
        "🔨 ユーザープログラムをビルドしています (順次)… arch={}",
        arch.user_target()
    );
    // displayos が include_bytes! で各バイナリを参照するため、依存順にビルドする
    let base_programs = GUEST_BASE_PROGRAMS;
    for program in base_programs {
        build_user_program_async(program, arch, release).await?;
    }
    kex::ensure_kex_dir(arch, release);
    kex::publish_linux_hello_probe(arch, release)?;
    kex::publish_wayland_probe_elf(arch, release)?;
    let kex_results = base_programs
        .par_iter()
        .map(|program| {
            let stack_pages = kex_stack_pages_for(program);
            kex::build_kex_for_program(program, arch, release, stack_pages)
        })
        .collect::<Vec<_>>();
    let mut built = Vec::with_capacity(kex_results.len());
    for res in kex_results {
        built.push(res?);
    }
    built.sort_by(|a, b| a.program.cmp(&b.program));
    for result in built {
        println!(
            "🧩 kex built {} bytes={} cas={} path={}",
            result.program,
            result.bytes,
            result.cas_hash,
            result.out_path.display()
        );
    }
    build_orchestrator_recovery_kex_async(arch, release).await?;
    build_linux_compat_guest_async(arch, release).await?;
    build_user_program_async(GUEST_DISPLAYOS_PACKAGE, arch, release).await?;
    let stack_pages = kex_stack_pages_for("displayos");
    let result = kex::build_kex_for_program("displayos", arch, release, stack_pages)?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={}",
        result.program,
        result.bytes,
        result.cas_hash,
        result.out_path.display()
    );
    build_user_program_async(GUEST_ORCHESTRATOROS_PACKAGE, arch, release).await?;
    let stack_pages = kex_stack_pages_for("orchestratoros");
    let result = kex::build_kex_for_program("orchestratoros", arch, release, stack_pages)?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={}",
        result.program,
        result.bytes,
        result.cas_hash,
        result.out_path.display()
    );
    println!("✅ すべてのユーザープログラムのビルドが完了しました");
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("user-programs", arch, release, fingerprint, &outputs)?;
    }
    Ok(())
}

/// The boot crate targets the native host on macOS. Only the Linux host
/// build needs these defaults, and only in the child compiling that crate.
fn apply_boot_linker_env(cmd: &mut Command, target: &str) {
    if !cfg!(target_os = "linux") || target != "x86_64-unknown-linux-gnu" {
        return;
    }
    const LINKER: &str = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";
    const FLAGS: &str = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS";
    if env::var_os(LINKER).is_none() {
        cmd.env(LINKER, "clang");
    }
    if env::var_os(FLAGS).is_none()
        && env::var("KAGIROI_LINKER").map_or(true, |value| value.trim().is_empty())
    {
        cmd.env(FLAGS, "-C link-arg=-fuse-ld=lld");
    }
}

/// Typed record of the aarch64 raw Kernel projection step
/// (`out/images/uefi-aarch64.bin`). Every outcome names the resolved tool,
/// the exact argv and exit status, and a failure carries its cause chain.
pub(crate) const AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA: &str =
    "kagiroi.build.aarch64_raw_kernel_image_step.v1";
pub(crate) const AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE: &str =
    "AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE";
pub(crate) const AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED: &str =
    "AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED";
pub(crate) const AARCH64_RAW_KERNEL_IMAGE_PROJECTION_INVALID: &str =
    "AARCH64_RAW_KERNEL_IMAGE_PROJECTION_INVALID";
pub(crate) const AARCH64_RAW_KERNEL_IMAGE_OUTPUT_FAILED: &str =
    "AARCH64_RAW_KERNEL_IMAGE_OUTPUT_FAILED";
/// The selected toolchain is the one the build's `cargo` uses: the `rustc`
/// Rustup proxy queried from the checkout root with the inherited
/// `RUSTUP_TOOLCHAIN`, so `rust-toolchain.toml` (or the broker's pin) applies.
const RUST_TOOLCHAIN_QUERY_PROGRAM: &str = "rustc";
const RUST_TOOLCHAIN_QUERY_ARGS: [&str; 4] = ["--print", "sysroot", "--print", "host-tuple"];
/// `llvm-tools-preview` (pinned in `rust-toolchain.toml`) installs the same
/// LLVM objcopy under both names in `<sysroot>/lib/rustlib/<host>/bin`. Only
/// that directory is searched, in this order; PATH is never consulted.
const RUST_TOOLCHAIN_OBJCOPY_NAMES: [&str; 2] = ["llvm-objcopy", "rust-objcopy"];
const AARCH64_RAW_KERNEL_IMAGE_STEP_TEXT_LIMIT: usize = 4096;

/// A failed raw projection step. Callers read `reason` and `record` by typed
/// downcast through any context layers, never by matching the message.
#[derive(Debug)]
pub(crate) struct Aarch64RawKernelImageStepError {
    pub(crate) reason: &'static str,
    pub(crate) record: serde_json::Value,
    source: anyhow::Error,
}

impl std::fmt::Display for Aarch64RawKernelImageStepError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.reason)
    }
}

impl std::error::Error for Aarch64RawKernelImageStepError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

/// The raw projection step failure carried anywhere in `error`'s context chain.
pub(crate) fn aarch64_raw_kernel_image_step_failure(
    error: &anyhow::Error,
) -> Option<&Aarch64RawKernelImageStepError> {
    error.downcast_ref::<Aarch64RawKernelImageStepError>()
}

#[derive(Debug)]
struct RawImageToolResolutionFailure {
    failure: &'static str,
    detail: String,
}

fn raw_image_tool_resolution_failure(
    failure: &'static str,
    detail: impl Into<String>,
) -> RawImageToolResolutionFailure {
    RawImageToolResolutionFailure {
        failure,
        detail: detail.into(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RawImageToolIdentity {
    dev: u64,
    ino: u64,
    size: u64,
    mode: u32,
    uid: u32,
    mtime_ns: i128,
}

impl RawImageToolIdentity {
    fn of(metadata: &fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
            size: metadata.size(),
            mode: metadata.mode(),
            uid: metadata.uid(),
            mtime_ns: i128::from(metadata.mtime()) * 1_000_000_000
                + i128::from(metadata.mtime_nsec()),
        }
    }

    fn value(&self) -> serde_json::Value {
        serde_json::json!({
            "device": self.dev,
            "inode": self.ino,
            "size": self.size,
            "mode": format!("{:o}", self.mode & 0o7777),
            "uid": self.uid,
            "mtime_ns": self.mtime_ns.to_string(),
        })
    }
}

#[derive(Debug)]
struct ResolvedRawImageTool {
    path: PathBuf,
    identity: RawImageToolIdentity,
}

/// Owned by the build user or root and not writable by group or others, the
/// rule the repository applies to trusted tool and toolchain entries.
fn raw_image_tool_owner_and_mode_trusted(metadata: &fs::Metadata) -> bool {
    let uid = metadata.uid();
    (uid == unsafe { libc::geteuid() } || uid == 0) && metadata.mode() & 0o022 == 0
}

fn raw_image_step_text(bytes: &[u8]) -> String {
    let start = bytes
        .len()
        .saturating_sub(AARCH64_RAW_KERNEL_IMAGE_STEP_TEXT_LIMIT);
    String::from_utf8_lossy(&bytes[start..]).trim().to_string()
}

fn raw_image_step_exit_status(status: &std::process::ExitStatus) -> serde_json::Value {
    use std::os::unix::process::ExitStatusExt as _;
    serde_json::json!({
        "success": status.success(),
        "code": status.code(),
        "signal": status.signal(),
        "display": status.to_string(),
    })
}

/// Resolve the objcopy of the toolchain that builds the Kernel. The record is
/// complete for every outcome; a failure names what was looked for.
fn resolve_raw_kernel_image_objcopy(
    rustc: &std::ffi::OsStr,
    cwd: &Path,
) -> (
    serde_json::Value,
    std::result::Result<ResolvedRawImageTool, RawImageToolResolutionFailure>,
) {
    let mut resolution = serde_json::json!({
        "method": "selected_rust_toolchain_sysroot",
        "path_lookup": false,
        "query": {
            "argv": std::iter::once(rustc.to_string_lossy().to_string())
                .chain(RUST_TOOLCHAIN_QUERY_ARGS.iter().map(|arg| arg.to_string()))
                .collect::<Vec<_>>(),
            "cwd": cwd.display().to_string(),
            "rustup_toolchain_env": env::var("RUSTUP_TOOLCHAIN").ok(),
            "exit_status": null,
            "stdout": null,
            "stderr": null,
        },
        "sysroot": null,
        "host": null,
        "tool_dir": null,
        "candidate_names": RUST_TOOLCHAIN_OBJCOPY_NAMES,
        "candidates": [],
        "resolved": null,
        "identity": null,
        "failure": null,
        "detail": null,
    });
    let result = query_selected_rust_toolchain(rustc, cwd, &mut resolution["query"]).and_then(
        |(sysroot, host)| {
            resolution["sysroot"] = serde_json::json!(sysroot.display().to_string());
            resolution["host"] = serde_json::json!(host);
            resolve_objcopy_in_rust_sysroot(&sysroot, &host, &mut resolution)
        },
    );
    if let Err(failure) = &result {
        resolution["failure"] = serde_json::json!(failure.failure);
        resolution["detail"] = serde_json::json!(failure.detail);
    }
    (resolution, result)
}

fn query_selected_rust_toolchain(
    rustc: &std::ffi::OsStr,
    cwd: &Path,
    query: &mut serde_json::Value,
) -> std::result::Result<(PathBuf, String), RawImageToolResolutionFailure> {
    let output = Command::new(rustc)
        .args(RUST_TOOLCHAIN_QUERY_ARGS)
        .current_dir(cwd)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|error| {
            raw_image_tool_resolution_failure(
                "rust_toolchain_query_spawn_failed",
                format!("{}: {error}", rustc.to_string_lossy()),
            )
        })?;
    query["exit_status"] = raw_image_step_exit_status(&output.status);
    query["stdout"] = serde_json::json!(raw_image_step_text(&output.stdout));
    query["stderr"] = serde_json::json!(raw_image_step_text(&output.stderr));
    if !output.status.success() {
        return Err(raw_image_tool_resolution_failure(
            "rust_toolchain_query_failed",
            format!(
                "{} {} exited with {}",
                rustc.to_string_lossy(),
                RUST_TOOLCHAIN_QUERY_ARGS.join(" "),
                output.status
            ),
        ));
    }
    let stdout = std::str::from_utf8(&output.stdout).unwrap_or_default();
    let lines = stdout.lines().collect::<Vec<_>>();
    let [sysroot, host] = lines.as_slice() else {
        return Err(raw_image_tool_resolution_failure(
            "rust_toolchain_query_output_invalid",
            "expected exactly the sysroot and host-tuple lines",
        ));
    };
    if !Path::new(sysroot).is_absolute() {
        return Err(raw_image_tool_resolution_failure(
            "rust_toolchain_sysroot_invalid",
            format!("sysroot is not absolute: {sysroot}"),
        ));
    }
    if host.is_empty()
        || host.starts_with('.')
        || !host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    {
        return Err(raw_image_tool_resolution_failure(
            "rust_toolchain_host_invalid",
            format!("host tuple is not a plain name: {host}"),
        ));
    }
    let canonical = fs::canonicalize(sysroot).map_err(|error| {
        raw_image_tool_resolution_failure(
            "rust_toolchain_sysroot_invalid",
            format!("sysroot {sysroot} cannot be resolved: {error}"),
        )
    })?;
    Ok((canonical, (*host).to_string()))
}

fn resolve_objcopy_in_rust_sysroot(
    sysroot: &Path,
    host: &str,
    resolution: &mut serde_json::Value,
) -> std::result::Result<ResolvedRawImageTool, RawImageToolResolutionFailure> {
    let tool_dir = sysroot.join("lib").join("rustlib").join(host).join("bin");
    resolution["tool_dir"] = serde_json::json!(tool_dir.display().to_string());
    let mut directory = sysroot.to_path_buf();
    for component in [None, Some("lib"), Some("rustlib"), Some(host), Some("bin")] {
        if let Some(component) = component {
            directory.push(component);
        }
        match fs::symlink_metadata(&directory) {
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Err(raw_image_tool_resolution_failure(
                    "objcopy_missing",
                    format!(
                        "{} does not exist; looked for {} in {}",
                        directory.display(),
                        RUST_TOOLCHAIN_OBJCOPY_NAMES.join(" or "),
                        tool_dir.display()
                    ),
                ));
            }
            Err(error) => {
                return Err(raw_image_tool_resolution_failure(
                    "objcopy_directory_identity_invalid",
                    format!("{}: {error}", directory.display()),
                ));
            }
            Ok(metadata)
                if !metadata.file_type().is_dir()
                    || !raw_image_tool_owner_and_mode_trusted(&metadata) =>
            {
                return Err(raw_image_tool_resolution_failure(
                    "objcopy_directory_identity_invalid",
                    format!(
                        "{} must be a real directory owned by the build user or root and not group/world writable",
                        directory.display()
                    ),
                ));
            }
            Ok(_) => {}
        }
    }
    let mut candidates = Vec::new();
    for name in RUST_TOOLCHAIN_OBJCOPY_NAMES {
        let path = tool_dir.join(name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                candidates.push(serde_json::json!({
                    "path": path.display().to_string(),
                    "state": "missing",
                }));
                continue;
            }
            Err(error) => {
                candidates.push(serde_json::json!({
                    "path": path.display().to_string(),
                    "state": "unreadable",
                }));
                resolution["candidates"] = serde_json::json!(candidates);
                return Err(raw_image_tool_resolution_failure(
                    "objcopy_identity_invalid",
                    format!("{}: {error}", path.display()),
                ));
            }
        };
        let identity = RawImageToolIdentity::of(&metadata);
        let trusted = metadata.file_type().is_file()
            && raw_image_tool_owner_and_mode_trusted(&metadata)
            && metadata.mode() & 0o111 != 0;
        candidates.push(serde_json::json!({
            "path": path.display().to_string(),
            "state": if trusted { "selected" } else { "identity_invalid" },
            "identity": identity.value(),
        }));
        resolution["candidates"] = serde_json::json!(candidates);
        // A present but untrusted entry is refused, never skipped for the next name.
        if !trusted {
            return Err(raw_image_tool_resolution_failure(
                "objcopy_identity_invalid",
                format!(
                    "{} must be a regular executable file owned by the build user or root and not group/world writable",
                    path.display()
                ),
            ));
        }
        resolution["resolved"] = serde_json::json!(path.display().to_string());
        resolution["identity"] = identity.value();
        return Ok(ResolvedRawImageTool { path, identity });
    }
    resolution["candidates"] = serde_json::json!(candidates);
    Err(raw_image_tool_resolution_failure(
        "objcopy_missing",
        format!(
            "neither {} exists in {} (the llvm-tools-preview component of the selected toolchain)",
            RUST_TOOLCHAIN_OBJCOPY_NAMES.join(" nor "),
            tool_dir.display()
        ),
    ))
}

fn raw_image_tool_identity_now(path: &Path) -> Option<RawImageToolIdentity> {
    fs::symlink_metadata(path)
        .ok()
        .map(|metadata| RawImageToolIdentity::of(&metadata))
}

/// Run the resolved tool once with `args`, recording the exact argv, the exit
/// status and bounded output. The tool must keep its resolved identity.
fn execute_raw_image_tool(
    tool: &ResolvedRawImageTool,
    args: &[&std::ffi::OsStr],
) -> (serde_json::Value, Result<()>) {
    let argv = std::iter::once(tool.path.as_os_str())
        .chain(args.iter().copied())
        .map(|arg| arg.to_string_lossy().to_string())
        .collect::<Vec<_>>();
    let mut execution = serde_json::json!({
        "tool": tool.path.display().to_string(),
        "argv": argv,
        "exit_status": null,
        "stdout": null,
        "stderr": null,
        "spawn_error": null,
        "tool_identity_unchanged": null,
    });
    if raw_image_tool_identity_now(&tool.path) != Some(tool.identity) {
        execution["tool_identity_unchanged"] = serde_json::json!(false);
        let error = anyhow::anyhow!(
            "{} changed after resolution; it was not executed",
            tool.path.display()
        );
        return (execution, Err(error));
    }
    let output = Command::new(&tool.path)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output();
    let unchanged = raw_image_tool_identity_now(&tool.path) == Some(tool.identity);
    execution["tool_identity_unchanged"] = serde_json::json!(unchanged);
    let output = match output {
        Ok(output) => output,
        Err(error) => {
            execution["spawn_error"] = serde_json::json!(error.to_string());
            let error = anyhow::Error::new(error)
                .context(format!("failed to execute {}", tool.path.display()));
            return (execution, Err(error));
        }
    };
    execution["exit_status"] = raw_image_step_exit_status(&output.status);
    execution["stdout"] = serde_json::json!(raw_image_step_text(&output.stdout));
    let stderr = raw_image_step_text(&output.stderr);
    execution["stderr"] = serde_json::json!(stderr);
    let result = if !output.status.success() {
        Err(anyhow::anyhow!(
            "{} exited with {}{}",
            tool.path.display(),
            output.status,
            if stderr.is_empty() {
                String::new()
            } else {
                format!("; stderr: {stderr}")
            }
        ))
    } else if !unchanged {
        Err(anyhow::anyhow!(
            "{} changed while it ran",
            tool.path.display()
        ))
    } else {
        Ok(())
    };
    (execution, result)
}

fn prepare_aarch64_raw_image_staging(raw_path: &Path) -> Result<tempfile::NamedTempFile> {
    let parent = raw_path
        .parent()
        .context("aarch64 raw image path has no parent")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("ディレクトリ作成に失敗しました: {}", parent.display()))?;
    tempfile::Builder::new()
        .prefix(".uefi-aarch64.bin.")
        .tempfile_in(parent)
        .with_context(|| {
            format!(
                "aarch64 raw image staging file creation failed: {}",
                parent.display()
            )
        })
}

fn publish_aarch64_raw_image(staging: tempfile::NamedTempFile, raw_path: &Path) -> Result<PathBuf> {
    let staging_path = staging.path().to_path_buf();
    let metadata = fs::symlink_metadata(&staging_path).with_context(|| {
        format!(
            "aarch64 raw image staging metadata failed: {}",
            staging_path.display()
        )
    })?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        bail!(
            "aarch64 raw image staging output is empty or invalid: {}",
            staging_path.display()
        );
    }
    fs::File::open(&staging_path)
        .with_context(|| {
            format!(
                "aarch64 raw image staging open failed: {}",
                staging_path.display()
            )
        })?
        .sync_all()
        .with_context(|| {
            format!(
                "aarch64 raw image staging fsync failed: {}",
                staging_path.display()
            )
        })?;
    fs::rename(&staging_path, raw_path).with_context(|| {
        format!(
            "aarch64 raw image atomic publish failed: {} -> {}",
            staging_path.display(),
            raw_path.display()
        )
    })?;
    let parent = raw_path
        .parent()
        .context("aarch64 raw image path has no parent")?;
    fs::File::open(parent)
        .with_context(|| format!("aarch64 raw image parent open failed: {}", parent.display()))?
        .sync_all()
        .with_context(|| {
            format!(
                "aarch64 raw image parent fsync failed: {}",
                parent.display()
            )
        })?;
    drop(staging);
    Ok(raw_path.to_path_buf())
}

fn aarch64_raw_kernel_image_step_error(
    mut record: serde_json::Value,
    reason: &'static str,
    error: anyhow::Error,
) -> anyhow::Error {
    record["status"] = serde_json::json!("failed");
    record["blocking_reason"] = serde_json::json!(reason);
    record["error_chain"] =
        serde_json::json!(error.chain().map(ToString::to_string).collect::<Vec<_>>());
    anyhow::Error::new(Aarch64RawKernelImageStepError {
        reason,
        record,
        source: error,
    })
}

/// Project `src` into `raw_path` with an already resolved tool, verify the
/// exact projection and publish it atomically. Returns the step record.
fn run_aarch64_raw_kernel_image_step_with(
    src: &Path,
    raw_path: &Path,
    resolution: serde_json::Value,
    tool: std::result::Result<ResolvedRawImageTool, RawImageToolResolutionFailure>,
) -> Result<(PathBuf, serde_json::Value)> {
    let mut record = serde_json::json!({
        "schema": AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA,
        "step": "aarch64_raw_kernel_image",
        "source_elf": src.display().to_string(),
        "raw_image": raw_path.display().to_string(),
        "tool_resolution": resolution,
        "tool_execution": null,
        "status": "failed",
        "blocking_reason": null,
        "error_chain": [],
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let tool = match tool {
        Ok(tool) => tool,
        Err(failure) => {
            let error = anyhow::anyhow!("{}: {}", failure.failure, failure.detail);
            return Err(aarch64_raw_kernel_image_step_error(
                record,
                AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE,
                error,
            ));
        }
    };
    let staging = match prepare_aarch64_raw_image_staging(raw_path) {
        Ok(staging) => staging,
        Err(error) => {
            return Err(aarch64_raw_kernel_image_step_error(
                record,
                AARCH64_RAW_KERNEL_IMAGE_OUTPUT_FAILED,
                error,
            ));
        }
    };
    let args = [
        std::ffi::OsStr::new("-O"),
        std::ffi::OsStr::new("binary"),
        src.as_os_str(),
        staging.path().as_os_str(),
    ];
    let (execution, executed) = execute_raw_image_tool(&tool, &args);
    record["tool_execution"] = execution;
    if let Err(error) = executed {
        return Err(aarch64_raw_kernel_image_step_error(
            record,
            AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED,
            error,
        ));
    }
    let checked = (|| {
        if let Some(archive) = crate::util::boot_archive::from_path(src)? {
            let input = compat_rootfs_compile_input_path(
                &workspace_root(),
                env::var_os(BROKER_EXTERNAL_COMPILE_INPUT_PATH).as_deref(),
            )?;
            archive.stage(staging.path(), &input)?;
        }
        crate::qemu::run::verify_strict_no_build_aarch64_raw_projection(src, staging.path())
    })();
    let (elf_sha256, raw_sha256) =
        match checked.context("aarch64 raw image exact projection verification failed") {
            Ok(digests) => digests,
            Err(error) => {
                return Err(aarch64_raw_kernel_image_step_error(
                    record,
                    AARCH64_RAW_KERNEL_IMAGE_PROJECTION_INVALID,
                    error,
                ));
            }
        };
    let published = match publish_aarch64_raw_image(staging, raw_path) {
        Ok(published) => published,
        Err(error) => {
            return Err(aarch64_raw_kernel_image_step_error(
                record,
                AARCH64_RAW_KERNEL_IMAGE_OUTPUT_FAILED,
                error,
            ));
        }
    };
    record["kernel_elf_sha256"] = serde_json::json!(hex::encode(elf_sha256));
    record["raw_kernel_sha256"] = serde_json::json!(hex::encode(raw_sha256));
    record["status"] = serde_json::json!("succeeded");
    record["blocking_reason"] = serde_json::json!("not_applicable");
    Ok((published, record))
}

/// Project the aarch64 Kernel ELF `src` into `raw_path` with the objcopy of
/// the selected Rust toolchain. A failure is an `Aarch64RawKernelImageStepError`
/// whose record names the resolved tool, argv, exit status and cause chain.
pub(crate) fn run_aarch64_raw_kernel_image_step(
    src: &Path,
    raw_path: &Path,
) -> Result<(PathBuf, serde_json::Value)> {
    let (resolution, tool) = resolve_raw_kernel_image_objcopy(
        std::ffi::OsStr::new(RUST_TOOLCHAIN_QUERY_PROGRAM),
        &workspace_root(),
    );
    run_aarch64_raw_kernel_image_step_with(src, raw_path, resolution, tool)
}

/// A raw projection step that failed for want of a toolchain objcopy, for the
/// typed-failure tests of the step's callers.
#[cfg(test)]
pub(crate) fn aarch64_raw_kernel_image_step_unavailable_for_test(tool_dir: &Path) -> anyhow::Error {
    let failure = raw_image_tool_resolution_failure(
        "objcopy_missing",
        format!(
            "neither llvm-objcopy nor rust-objcopy exists in {}",
            tool_dir.display()
        ),
    );
    let resolution = serde_json::json!({
        "method": "selected_rust_toolchain_sysroot",
        "path_lookup": false,
        "tool_dir": tool_dir.display().to_string(),
        "failure": failure.failure,
        "detail": failure.detail,
    });
    match run_aarch64_raw_kernel_image_step_with(
        &tool_dir.join("uefi-aarch64.img"),
        &tool_dir.join("uefi-aarch64.bin"),
        resolution,
        Err(failure),
    ) {
        Ok(_) => unreachable!("an unavailable objcopy cannot project"),
        Err(error) => error,
    }
}

fn print_aarch64_raw_kernel_image_step(record: &serde_json::Value) {
    println!(
        "🧩 aarch64 raw image step: tool={} status={}",
        record
            .pointer("/tool_execution/tool")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("unresolved"),
        record
            .pointer("/tool_execution/exit_status/display")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("not_executed")
    );
}

/// Mutating build/non-strict preparation helper. Strict-no-build callers only
/// consume and revalidate the already-published projection.
pub(crate) fn build_aarch64_raw_kernel_image(src: &Path) -> Result<PathBuf> {
    let raw_path = out_paths::resolve_images_dir().join("uefi-aarch64.bin");
    let (published, record) = run_aarch64_raw_kernel_image_step(src, &raw_path)?;
    print_aarch64_raw_kernel_image_step(&record);
    Ok(published)
}

async fn build_aarch64_raw_kernel_image_async(src: &Path) -> Result<PathBuf> {
    let src = src.to_path_buf();
    tokio::task::spawn_blocking(move || build_aarch64_raw_kernel_image(&src))
        .await
        .context("aarch64 raw image step task did not complete")?
}

pub async fn build_boot_image_async(arch: TargetArch, release: bool) -> Result<()> {
    let cache_state = if build_cache_enabled() {
        let fingerprint = boot_fingerprint(arch, release)?;
        let outputs = boot_outputs(arch, release);
        if cache_hit("boot", arch, release, &fingerprint, &outputs)? {
            println!("⏩ build cache hit: boot");
            return Ok(());
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();

    if !matches!(arch, TargetArch::X86_64) {
        let kernel_elf = cargo_target_dir
            .join(arch.kernel_target())
            .join(profile)
            .join("kagiroi_kernel");
        if !kernel_elf.exists() {
            bail!(
                "aarch64 カーネル ELF が見つかりません: {}",
                kernel_elf.display()
            );
        }

        let uefi_path = out_paths::out_uefi_path(arch);
        crate::util::boot_image::publish_file(&kernel_elf, &uefi_path).with_context(|| {
            format!(
                "aarch64 カーネル ELF のコピーに失敗しました: {} -> {}",
                kernel_elf.display(),
                uefi_path.display()
            )
        })?;
        println!(
            "🧩 aarch64 ブートイメージを作成しました (ELF をそのまま使用): {}",
            uefi_path.display()
        );
        let raw_path = build_aarch64_raw_kernel_image_async(&uefi_path).await?;
        println!(
            "🧩 aarch64 raw ブートイメージを作成しました: {}",
            raw_path.display()
        );
        if let Some((fingerprint, outputs)) = cache_state {
            update_cache("boot", arch, release, fingerprint, &outputs)?;
        }
        return Ok(());
    }

    // プラットフォームに応じたターゲットを選択
    let target = arch
        .host_boot_target()
        .expect("x86_64 以外では boot ターゲットが存在しない想定");

    let _target_path_hint = cargo_target_dir.join(target).join(profile);

    println!("🔨 ブートイメージをビルドしています... (target: {target})");
    let mut cmd = AsyncCommand::new("cargo");
    out_paths::apply_cargo_target_dir_async(&mut cmd);
    apply_compile_rustflags_async(&mut cmd);
    cmd.env("KAGIROI_PROFILE_DIR", profile);
    cmd.args(["build", "--package", GUEST_BOOT_PACKAGE, "--target", target]);
    apply_boot_linker_env(cmd.as_std_mut(), target);
    apply_fast_linker_env_async(&mut cmd, LinkerTarget::Target(target));
    apply_fast_build_profile_async(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .await
        .context("ブートイメージのビルドに失敗しました")?;
    // ビルド完了
    if !status.success() {
        bail!("ブートイメージのビルドが失敗しました");
    }
    println!("✅ ブートイメージのビルドが完了しました");
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("boot", arch, release, fingerprint, &outputs)?;
    }
    Ok(())
}

pub fn build_kernel(arch: TargetArch, release: bool) -> Result<()> {
    build_inspected_kernel(arch, release).map(drop)
}

fn build_inspected_kernel(arch: TargetArch, release: bool) -> Result<kernel_elf::Inspected> {
    ensure_compat_rootfs_current()?;
    verify_compat_rootfs_broker_projection()?;
    let linux_compat_guest_producer = build_linux_compat_guest(arch, release)?;
    let cache_state = if build_cache_enabled() {
        let fingerprint =
            kernel_fingerprint(arch, release, &linux_compat_guest_producer.artifact_sha256)?;
        let outputs = kernel_outputs(arch, release);
        if cache_hit("kernel", arch, release, &fingerprint, &outputs)? {
            revalidate_current_linux_compat_guest_producer_receipt(
                &linux_compat_guest_producer,
                arch,
                release,
            )?;
            let inspected = kernel_elf::inspect(arch, release, VerificationOriginV1::CacheHit)?;
            verify_compat_rootfs_broker_projection()?;
            println!("⏩ build cache hit: kernel");
            return Ok(inspected);
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();

    println!(
        "🔨 カーネルをビルドしています... (arch={})",
        arch.kernel_target()
    );
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    let linker_rustflags = kernel_extra_rustflags(arch);
    apply_freestanding_rustflags(&mut cmd, arch, linker_rustflags)?;
    cmd.env("KAGIROI_PROFILE_DIR", profile);
    out_paths::apply_cargo_target_dir(&mut cmd);
    cmd.args([
        "build",
        "--package",
        GUEST_KERNEL_PACKAGE,
        "--target",
        arch.kernel_target(),
    ]);
    // displayosが存在する場合はinclude-displayosフィーチャーを有効化
    let hello_path = cargo_target_dir
        .join(arch.user_target())
        .join(profile)
        .join("hello_world");
    if hello_path.exists() {
        let fp = fingerprint_file(&hello_path)?;
        cmd.env("KAGIROI_HELLO_WORLD_EMBED_FINGERPRINT", &fp);
    }

    let displayos_artifacts = user_artifact_paths("displayos", arch, release);
    if displayos_artifacts.cargo_path.exists() {
        cmd.args(["--features", "include-displayos"]);
        let fp = embeddable_artifact_fingerprint(&displayos_artifacts)
            .unwrap_or_else(|| "missing".to_string());
        cmd.env("KAGIROI_DISPLAYOS_EMBED_FINGERPRINT", &fp);
        let orchestrator_artifacts = user_artifact_paths("orchestratoros", arch, release);
        if orchestrator_artifacts.cargo_path.exists() {
            let fp = embeddable_artifact_fingerprint(&orchestrator_artifacts)
                .unwrap_or_else(|| "missing".to_string());
            cmd.env("KAGIROI_ORCHESTRATOROS_EMBED_FINGERPRINT", &fp);
        }
        println!("📦 displayos が見つかりました、埋め込みフィーチャーを有効化");
    } else if displayos_artifacts.kex_path.exists() {
        println!(
            "⚠️  displayos.kex はありますが埋め込み用 ELF が不足しています: {}",
            displayos_artifacts.cargo_path.display()
        );
    } else {
        println!("⚠️  displayos が見つかりません、ダミーデータを使用");
    }
    cmd.args(["--features", "include-linux-compat"]);
    cmd.env(
        "KAGIROI_LINUX_COMPAT_GUEST_EMBED_FINGERPRINT",
        &linux_compat_guest_producer.artifact_sha256,
    );
    cmd.env(
        LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH,
        &linux_compat_guest_producer.receipt_path,
    );
    cmd.env(
        LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256,
        &linux_compat_guest_producer.receipt_sha256,
    );
    println!(
        "📦 same-flight producer receipt 付きで linux_compat_guest を D4 dual-image 起点へ埋め込み"
    );

    if let Some(features) = guest_memory_features_from_env(arch) {
        cmd.args(["--features", features]);
    }
    // 任意のカーネルフィーチャーを環境変数から付与
    if let Some(feats) = kernel_features_from_env() {
        cmd.args(["--features", &feats]);
        println!("✨ 追加カーネルフィーチャー: {feats}");
    }

    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = storage_units::cargo_status(&mut cmd, "kagiroi_kernel")
        .context("カーネルのビルドに失敗しました")?;
    if !status.success() {
        bail!("カーネルのビルドが失敗しました");
    }
    revalidate_current_linux_compat_guest_producer_receipt(
        &linux_compat_guest_producer,
        arch,
        release,
    )?;
    verify_compat_rootfs_broker_projection()?;
    let inspected = kernel_elf::inspect(arch, release, VerificationOriginV1::FreshBuild)?;
    println!("✅ カーネルのビルドが完了しました");
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("kernel", arch, release, fingerprint, &outputs)?;
    }
    Ok(inspected)
}

pub fn build_user_programs(arch: TargetArch, release: bool) -> Result<()> {
    build_user_programs_with_service(arch, release, None)
}

fn build_user_programs_with_service(
    arch: TargetArch,
    release: bool,
    service: Option<&service_trial::GuestService>,
) -> Result<()> {
    let cache_state = if build_cache_enabled() {
        let fingerprint = user_programs_fingerprint(arch, release)?;
        let outputs = user_programs_outputs(arch, release);
        if cache_hit("user-programs", arch, release, &fingerprint, &outputs)? {
            println!("⏩ build cache hit: user-programs");
            return Ok(());
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    println!(
        "🔨 ユーザープログラムをビルドしています... (arch={})",
        arch.user_target()
    );

    // displayos は include_bytes! で他バイナリを取り込むため、依存する順でビルドする
    let base_programs = GUEST_BASE_PROGRAMS;

    for program in base_programs {
        let mut cmd = Command::new("cargo");
        out_paths::apply_cargo_target_dir(&mut cmd);
        apply_compile_rustflags(&mut cmd);
        let target_rustflags = user_program_extra_rustflags(program, arch);
        apply_freestanding_rustflags(&mut cmd, arch, target_rustflags)?;
        cmd.args([
            "build",
            "--package",
            program,
            "--target",
            arch.user_target(),
        ]);
        cmd.env("KAGIROI_USER_TARGET", arch.user_target());
        if program == "displayos" {
            cmd.env("KAGIROI_PROFILE_DIR", cargo_profile_dir(release));
        }
        if program == "displayos" || program == "orchestratoros" || program == "diagnosticsos" {
            let kex_dir = kex::kex_dir_for_build(arch, release);
            cmd.env("KAGIROI_KEX_DIR", &kex_dir);
        }
        if program == "hello_world" {
            if let Ok(feats) = env::var("HELLO_WORLD_FEATURES") {
                let feats = feats.trim();
                if !feats.is_empty() {
                    println!("✨ hello_world features: {feats}");
                    cmd.args(["--features", feats]);
                }
            }
        }

        // storageos に対する任意のCargo featuresを環境変数から付与
        if program == "storageos" {
            if let Ok(feats) = env::var("STORAGEOS_FEATURES") {
                let feats = feats.trim();
                if !feats.is_empty() {
                    println!("✨ storageos features: {feats}");
                    cmd.args(["--features", feats]);
                }
            }
        }

        // displayos に対する任意のCargo features/flagsを環境変数から付与
        if program == "displayos" {
            // 高速起動モード（既定機能を外す）: DISPLAYOS_NO_DEFAULT_FEATURES=1 または KAGIROI_FAST_BOOT=1
            if env::var("DISPLAYOS_NO_DEFAULT_FEATURES")
                .map(|v| v == "1")
                .unwrap_or(false)
                || env::var("KAGIROI_FAST_BOOT")
                    .map(|v| v == "1")
                    .unwrap_or(false)
            {
                println!("⚡ displayos: --no-default-features (fast boot)");
                cmd.arg("--no-default-features");
            }
            if let Ok(feats) = env::var("DISPLAYOS_FEATURES") {
                let feats = feats.trim();
                if !feats.is_empty() {
                    println!("✨ displayos features: {feats}");
                    cmd.args(["--features", feats]);
                }
            }
        } else if program == "networkos" {
            if let Ok(feats) = env::var("NETWORKOS_FEATURES") {
                if !feats.trim().is_empty() {
                    println!("✨ networkos features: {feats}");
                    cmd.args(["--features", &feats]);
                }
            }
        } else if program == "diagnosticsos" {
            if let Ok(feats) = env::var("DIAGNOSTICSOS_FEATURES") {
                let feats = feats.trim();
                if !feats.is_empty() {
                    println!("✨ diagnosticsos features: {feats}");
                    cmd.args(["--features", feats]);
                }
            } else {
                println!("✨ diagnosticsos features: (none)");
            }
        }

        apply_fast_build_profile(&mut cmd, release);
        if release {
            cmd.arg("--release");
        }

        let status = storage_units::cargo_status(&mut cmd, program)
            .with_context(|| format!("{program}のビルドに失敗しました"))?;

        if !status.success() {
            bail!("{program}のビルドが失敗しました");
        }
    }

    kex::ensure_kex_dir(arch, release);
    kex::publish_linux_hello_probe(arch, release)?;
    kex::publish_wayland_probe_elf(arch, release)?;
    let kex_results = base_programs
        .par_iter()
        .map(|program| {
            let stack_pages = kex_stack_pages_for(program);
            kex::build_kex_for_program(program, arch, release, stack_pages)
        })
        .collect::<Vec<_>>();
    let mut built = Vec::with_capacity(kex_results.len());
    for res in kex_results {
        built.push(res?);
    }
    built.sort_by(|a, b| a.program.cmp(&b.program));
    for result in built {
        println!(
            "🧩 kex built {} bytes={} cas={} path={}",
            result.program,
            result.bytes,
            result.cas_hash,
            result.out_path.display()
        );
    }
    build_orchestrator_recovery_kex(arch, release)?;
    // Recovery has its own normal service. Only the active OrchestratorOS slot
    // below is permitted to use the ELF supplied by the completed guest task.
    if let Some(service) = service {
        kex::publish_program_kex(
            "diagnosticsos",
            &service.path,
            std::borrow::Cow::Borrowed(&service.bytes),
            arch,
            release,
            kex_stack_pages_for("diagnosticsos"),
        )?;
    }
    build_linux_compat_guest(arch, release)?;
    let kex_dir = kex::kex_dir_for_build(arch, release);

    // displayos は KEX を取り込むため最後にビルドする
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_freestanding_rustflags(
        &mut cmd,
        arch,
        user_program_extra_rustflags("displayos", arch),
    )?;
    cmd.args([
        "build",
        "--package",
        GUEST_DISPLAYOS_PACKAGE,
        "--target",
        arch.user_target(),
    ]);
    cmd.env("KAGIROI_USER_TARGET", arch.user_target());
    cmd.env("KAGIROI_PROFILE_DIR", cargo_profile_dir(release));
    cmd.env("KAGIROI_KEX_DIR", &kex_dir);
    // displayos に対する任意のCargo features/flagsを環境変数から付与
    // 高速起動モード（既定機能を外す）: DISPLAYOS_NO_DEFAULT_FEATURES=1 または KAGIROI_FAST_BOOT=1
    if env::var("DISPLAYOS_NO_DEFAULT_FEATURES")
        .map(|v| v == "1")
        .unwrap_or(false)
        || env::var("KAGIROI_FAST_BOOT")
            .map(|v| v == "1")
            .unwrap_or(false)
    {
        println!("⚡ displayos: --no-default-features (fast boot)");
        cmd.arg("--no-default-features");
    }
    if let Ok(feats) = env::var("DISPLAYOS_FEATURES") {
        let feats = feats.trim();
        if !feats.is_empty() {
            println!("✨ displayos features: {feats}");
            cmd.args(["--features", feats]);
        }

        let wants_kwasm_policy = feats.split(',').any(|raw| {
            let f = raw.trim();
            f.eq_ignore_ascii_case("kwasm-policy") || f.eq_ignore_ascii_case("verify-kwasm-policy")
        });
        if wants_kwasm_policy {
            let out_dir = out_paths::resolve_wasm_policy_dir();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("displayos 用 wasm policy ランタイム初期化に失敗しました")?;
            let artifacts = runtime.block_on(build_wasm_policy(arch, release, &out_dir))?;
            let abs = fs::canonicalize(&artifacts.wasm_out).unwrap_or(artifacts.wasm_out);
            println!("📦 embed wasm policy: {}", abs.display());
            cmd.env("KAGIROI_WASM_POLICY_PATH", abs.as_os_str());
        }
    }

    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }

    let status = storage_units::cargo_status(&mut cmd, "displayos")
        .with_context(|| "displayosのビルドに失敗しました")?;
    if !status.success() {
        bail!("displayosのビルドが失敗しました");
    }

    let stack_pages = kex_stack_pages_for("displayos");
    let result = kex::build_kex_for_program("displayos", arch, release, stack_pages)?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={}",
        result.program,
        result.bytes,
        result.cas_hash,
        result.out_path.display()
    );

    build_orchestrator_normal_sync(arch, release, &kex_dir)?;

    let stack_pages = kex_stack_pages_for("orchestratoros");
    let result = kex::build_kex_for_program("orchestratoros", arch, release, stack_pages)?;
    println!(
        "🧩 kex built {} bytes={} cas={} path={}",
        result.program,
        result.bytes,
        result.cas_hash,
        result.out_path.display()
    );

    println!("✅ ユーザープログラムのビルドが完了しました");
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("user-programs", arch, release, fingerprint, &outputs)?;
    }
    Ok(())
}

pub fn build_boot_image(arch: TargetArch, release: bool) -> Result<()> {
    let cache_state = if build_cache_enabled() {
        let fingerprint = boot_fingerprint(arch, release)?;
        let outputs = boot_outputs(arch, release);
        if cache_hit("boot", arch, release, &fingerprint, &outputs)? {
            println!("⏩ build cache hit: boot");
            return Ok(());
        }
        Some((fingerprint, outputs))
    } else {
        None
    };

    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();

    if !matches!(arch, TargetArch::X86_64) {
        let kernel_elf = cargo_target_dir
            .join(arch.kernel_target())
            .join(profile)
            .join("kagiroi_kernel");
        if !kernel_elf.exists() {
            bail!(
                "aarch64 カーネル ELF が見つかりません: {}",
                kernel_elf.display()
            );
        }

        let uefi_path = out_paths::out_uefi_path(arch);
        crate::util::boot_image::publish_file(&kernel_elf, &uefi_path).with_context(|| {
            format!(
                "aarch64 カーネル ELF のコピーに失敗しました: {} -> {}",
                kernel_elf.display(),
                uefi_path.display()
            )
        })?;
        println!(
            "🧩 aarch64 ブートイメージを生成しました: {}",
            uefi_path.display()
        );
        let raw_path = build_aarch64_raw_kernel_image(&uefi_path)?;
        println!(
            "🧩 aarch64 raw ブートイメージを生成しました: {}",
            raw_path.display()
        );
        if let Some((fingerprint, outputs)) = cache_state {
            update_cache("boot", arch, release, fingerprint, &outputs)?;
        }
        return Ok(());
    }

    // プラットフォームに応じたターゲットを選択
    let target = arch
        .host_boot_target()
        .expect("x86_64 以外では boot ターゲットが存在しない想定");

    println!("🔨 ブートイメージをビルドしています... (target: {target})");
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    cmd.env("KAGIROI_PROFILE_DIR", profile);
    cmd.args(["build", "--package", GUEST_BOOT_PACKAGE, "--target", target]);
    apply_boot_linker_env(&mut cmd, target);
    apply_fast_linker_env(&mut cmd, LinkerTarget::Target(target));
    apply_fast_build_profile(&mut cmd, release);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .context("ブートイメージのビルドに失敗しました")?;
    if !status.success() {
        bail!("ブートイメージのビルドが失敗しました");
    }
    if let Some((fingerprint, outputs)) = cache_state {
        update_cache("boot", arch, release, fingerprint, &outputs)?;
    }
    Ok(())
}

pub(crate) fn build_all_for_run(arch: TargetArch, release: bool) -> Result<()> {
    with_build_all_image_profile(arch, release, || {
        build_user_programs(arch, release)?;
        build_kernel(arch, release)?;
        build_boot_image(arch, release)
    })
}

/// Build with the standard image settings, then record the state that lets the
/// next `run` reuse the result. A failed build records nothing.
fn with_build_all_image_profile(
    arch: TargetArch,
    release: bool,
    build: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let profile = crate::env::image_build_profile::preparation_profile(arch);
    let _restore = profile.as_ref().map(|profile| {
        println!(
            "🧩 aarch64 image build framebuffer: {}x{}",
            profile.framebuffer.width, profile.framebuffer.height
        );
        crate::env::image_build_profile::ImageBuildEnvRestore::apply(&profile.overrides)
    });
    build()?;
    crate::cmd::run::record_completed_build_run_state(arch, release)
}

/// UEFIイメージの鮮度をチェックし、古ければ再生成する
pub fn ensure_fresh_uefi_image(arch: TargetArch, release: bool) -> Result<()> {
    let profile = cargo_profile_dir(release);
    let cargo_target_dir = out_paths::resolve_cargo_target_dir();
    let uefi_img = out_paths::out_uefi_path(arch);

    if !matches!(arch, TargetArch::X86_64) {
        let kernel_path = cargo_target_dir
            .join(arch.kernel_target())
            .join(profile)
            .join("kagiroi_kernel");
        let needs = match (fs::metadata(&uefi_img), fs::metadata(&kernel_path)) {
            (Ok(um), Ok(km)) => um.modified()? < km.modified()?,
            _ => true,
        };
        if needs {
            build_boot_image(arch, release)?;
        }
        return Ok(());
    }

    let kernel_path = cargo_target_dir
        .join(arch.kernel_target())
        .join(profile)
        .join("kagiroi_kernel");

    let uefi_meta = fs::metadata(&uefi_img);
    let kernel_meta = fs::metadata(&kernel_path);

    let mut needs = false;
    match (uefi_meta, kernel_meta) {
        (Ok(um), Ok(km)) => {
            let ut = um.modified()?;
            let kt = km.modified()?;
            if ut < kt {
                println!(
                    "♻️  UEFIイメージが古いようです（{} < {}）。再生成します…",
                    humantime::format_rfc3339(ut),
                    humantime::format_rfc3339(kt)
                );
                needs = true;
            }
        }
        (Err(_), Ok(_)) => {
            println!("♻️  UEFIイメージが見つかりません。生成します…");
            needs = true;
        }
        _ => {
            // kernel が無ければ上位のビルドでエラーになるはず
        }
    }

    if needs {
        build_boot_image(arch, release)?;
    }
    Ok(())
}

pub fn run_tests(
    arch: TargetArch,
    release: bool,
    force_full: bool,
    lane: Option<TestLane>,
) -> Result<()> {
    if let Some(lane) = lane {
        return run_tests_for_lane(arch, release, force_full, lane);
    }
    run_tests_default(arch, release, force_full)
}

fn run_tests_for_lane(
    arch: TargetArch,
    release: bool,
    force_full: bool,
    lane: TestLane,
) -> Result<()> {
    println!(
        "🧪 lane テストを実行します... (lane={}, arch={})",
        lane.as_str(),
        arch.kernel_target()
    );

    match lane {
        TestLane::Fullstack => run_tests_default(arch, release, force_full),
        TestLane::Core => {
            run_cargo_test_packages(
                &[
                    "abi",
                    "kagiroi_kernel",
                    "kagiroi_rt",
                    "kagiroi_test",
                    "property-tests",
                    "xtask",
                    "kagiroi_contract_checks",
                ],
                release,
            )?;
            Ok(())
        }
        TestLane::Service => {
            run_cargo_test_packages(
                &[
                    "abi",
                    "libos_common",
                    "property-tests",
                    "xtask",
                    "kagiroi_contract_checks",
                    "windows_compat",
                ],
                release,
            )?;
            Ok(())
        }
        TestLane::SemanticPr => {
            run_cargo_test_packages(
                &[
                    "property-tests",
                    "kagiroi_rt",
                    "xtask",
                    "kagiroi_contract_checks",
                ],
                release,
            )?;
            Ok(())
        }
        TestLane::SemanticNightly => {
            run_cargo_test_packages(
                &[
                    "abi",
                    "property-tests",
                    "kagiroi_rt",
                    "windows_compat",
                    "xtask",
                    "kagiroi_contract_checks",
                ],
                release,
            )?;
            Ok(())
        }
    }
    .map(|_| {
        println!("✅ lane テストが完了しました ({})", lane.as_str());
    })
}

fn run_tests_default(arch: TargetArch, release: bool, force_full: bool) -> Result<()> {
    println!("🧪 テストを実行します... (arch={})", arch.kernel_target());

    let is_arm64_host = cfg!(target_arch = "aarch64");

    println!("🔨 displayos をビルドしています...");
    build_user_programs(arch, release)?;

    println!("🔨 カーネルをビルドしています...");
    build_kernel(arch, release)?;

    if matches!(arch, TargetArch::X86_64) {
        if is_arm64_host && !force_full {
            println!("🔎 Arm64 のホスト: ブートイメージ生成をスキップします（--full で有効化）");
        } else {
            println!("🔨 ブートイメージ生成を準備します...");
            build_boot_image(arch, release)?;
        }
    }

    const HOST_EXCLUDES: &[&str] = &["boot", "wasm_policy_sched"];

    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_bounded_workspace_test_artifact_env(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_fast_linker_env(&mut cmd, LinkerTarget::Host);
    if is_arm64_host && !force_full {
        // Arm64 のホストでは、x86_64 専用依存（x86_64 crate 等）を持つパッケージが
        // `cargo test --workspace` に混ざるとホストビルドで落ちる。
        // そのため「ホストで成立する最小テスト集合」を明示して実行する。
        cmd.args([
            "test",
            "-p",
            "abi",
            "-p",
            "kagiroi_kernel",
            "-p",
            "libos_common",
            "-p",
            "kagiroi_test",
            "-p",
            "property-tests",
            "-p",
            "xtask",
            "-p",
            "kagiroi_contract_checks",
        ]);
    } else {
        cmd.args(["test", "--workspace"]);
        if !force_full {
            for pkg in HOST_EXCLUDES {
                cmd.args(["--exclude", pkg]);
            }
        }
    }
    if release {
        cmd.arg("--release");
    }

    if force_full {
        println!(
            "⚙️ --full 指定により除外なしでテストを実行します (カーネル/boot は手動ビルド済み)"
        );
    } else {
        if is_arm64_host {
            if matches!(arch, TargetArch::X86_64) {
                println!(
                    "🔎 Arm64 のホスト: ホスト限定テスト + x86_64 クロスビルドを実行します (除外: {})",
                    HOST_EXCLUDES.join(", ")
                );
            } else {
                println!(
                    "🔎 Arm64 のホスト: ホスト限定テストを実行します (除外: {})",
                    HOST_EXCLUDES.join(", ")
                );
            }
        } else {
            println!(
                "🧪 ホスト実行可能なワークスペーステストを実行します (除外: {})",
                HOST_EXCLUDES.join(", ")
            );
        }
    }

    let status = cmd
        .status()
        .context("ワークスペーステストの実行に失敗しました")?;
    if !status.success() {
        bail!("ワークスペーステストが失敗しました");
    }

    if is_arm64_host && !force_full {
        if matches!(arch, TargetArch::X86_64) {
            println!("✅ Arm64 のホスト向けのテストと x86_64 クロスビルドが完了しました");
        } else {
            println!("✅ Arm64 のホスト向けのテストが完了しました");
        }
    } else {
        println!("✅ テストが完了しました");
    }

    Ok(())
}

fn apply_bounded_workspace_test_artifact_env(cmd: &mut Command) {
    // The canonical workspace test repeatedly links the large xtask harness.
    // Incremental and unpacked debug state can exceed the repository-local
    // artifact budget without changing the test verdict.
    cmd.env("CARGO_INCREMENTAL", "0");
    cmd.env("CARGO_PROFILE_TEST_DEBUG", "0");
    cmd.env("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO", "off");
}

fn run_cargo_test_packages(packages: &[&str], release: bool) -> Result<()> {
    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_bounded_workspace_test_artifact_env(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_fast_linker_env(&mut cmd, LinkerTarget::Host);
    cmd.arg("test");
    for package in packages {
        cmd.args(["-p", package]);
    }
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .context("lane 向け cargo test の実行に失敗しました")?;
    if !status.success() {
        bail!("lane 向け cargo test が失敗しました");
    }
    Ok(())
}

pub fn run_clippy(
    arch: TargetArch,
    release: bool,
    all_targets: bool,
    all_features: bool,
    workspace: bool,
    force_full: bool,
) -> Result<()> {
    println!("🔍 Clippy実行の準備をしています...");

    println!("📦 必要な依存関係をビルド中...");
    build_user_programs(arch, release)?;
    build_kernel(arch, release)?;

    let is_arm64_host = cfg!(target_arch = "aarch64");
    if (is_arm64_host && matches!(arch, TargetArch::X86_64)) && !force_full {
        println!(
            "🔎 Arm64 のホスト: x86_64 依存の Clippy はホスト非対応のためスキップします (--full で強制実行できます)"
        );
        return Ok(());
    }

    println!("🔍 Clippyを実行しています...");

    let mut cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut cmd);
    apply_compile_rustflags(&mut cmd);
    apply_fast_linker_env(&mut cmd, LinkerTarget::Host);
    cmd.arg("clippy");
    if all_targets {
        cmd.arg("--all-targets");
    }
    if all_features {
        cmd.arg("--all-features");
    }
    if workspace {
        cmd.arg("--workspace").args(["--exclude", "kagiroi_kernel"]);
    }
    let status = cmd.status().context("Clippyの実行に失敗しました")?;
    if !status.success() {
        bail!("Clippyでエラーが検出されました");
    }

    let mut kernel_cmd = Command::new("cargo");
    out_paths::apply_cargo_target_dir(&mut kernel_cmd);
    apply_compile_rustflags(&mut kernel_cmd);
    apply_freestanding_rustflags(&mut kernel_cmd, arch, None)?;
    kernel_cmd.args([
        "clippy",
        "--package",
        GUEST_KERNEL_PACKAGE,
        "--target",
        arch.kernel_target(),
    ]);
    if all_targets {
        kernel_cmd.arg("--all-targets");
    }
    if all_features {
        kernel_cmd.arg("--all-features");
    }
    if release {
        kernel_cmd.arg("--release");
    }
    let status = kernel_cmd
        .status()
        .context("Kernel Clippyの実行に失敗しました")?;
    if !status.success() {
        bail!("Clippyでエラーが検出されました (kernel)");
    }

    println!("✅ Clippyが正常に完了しました");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED, AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE,
        AARCH64_RAW_KERNEL_IMAGE_PROJECTION_INVALID, AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA,
        BuildBrokerFlightIdentityV1, COMPAT_ROOTFS_AGENT_WORKSPACE_GIT_SEED_MARKER,
        COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER, COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER,
        COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER, COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER,
        COMPAT_ROOTFS_CA_CERTIFICATES_MARKER, COMPAT_ROOTFS_GIT_CLIENT_MARKER,
        COMPAT_ROOTFS_HOSTS_MARKER, COMPAT_ROOTFS_HOSTS_NODENAME_MARKER,
        COMPAT_ROOTFS_OPENSSL_CONFIG_MARKER, COMPAT_ROOTFS_PROBE_TOOLS_MARKER, CacheEntry,
        EffectiveFreestandingRustflags, LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_CONTRACT,
        LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SCHEMA, LinuxCompatGuestArtifactIdentityV1,
        LinuxCompatGuestProducerReceiptV1, aarch64_raw_kernel_image_step_failure,
        agent_workspace_git_remote_url_allowed, boot_outputs, cache_entry_matches_outputs,
        cargo_profile_dir, collect_files_from_root,
        compat_rootfs_manifest_has_agent_workspace_git_seed, compat_rootfs_manifest_has_ca_bundle,
        compat_rootfs_manifest_has_codex_payload, compat_rootfs_manifest_has_guest_git_client,
        compat_rootfs_manifest_has_guest_probe_tools, compat_rootfs_manifest_has_hosts,
        compat_rootfs_manifest_has_nsswitch, compat_rootfs_manifest_has_openssl_config,
        compose_freestanding_rustflags_from, feed_input_fingerprint, fingerprint_inputs,
        inspect_linux_compat_guest_artifact, inspect_linux_compat_guest_artifact_with_hook,
        kernel_extra_rustflags, output_fingerprints_for, prepare_aarch64_raw_image_staging,
        producer_receipt_for, publish_aarch64_raw_image,
        publish_linux_compat_guest_producer_receipt, resolve_raw_kernel_image_objcopy,
        run_aarch64_raw_kernel_image_step_with, sha256_prefixed, toolchain_identity,
        user_program_extra_rustflags, validate_external_compile_input_projection,
        validate_linux_compat_guest_producer_receipt_with_artifact_path, verify_kex_output_cas,
        workspace_root,
    };

    #[test]
    fn boot_linker_defaults_are_scoped_to_the_linux_child() {
        for target in [
            "aarch64-apple-darwin",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ] {
            let mut cmd = std::process::Command::new("cargo");
            super::apply_boot_linker_env(&mut cmd, target);
            assert_eq!(cmd.get_envs().count(), 0, "{target}");
        }
        let mut linux = std::process::Command::new("cargo");
        super::apply_boot_linker_env(&mut linux, "x86_64-unknown-linux-gnu");
        let linker = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER";
        let defaults = linux.get_envs().find(|(name, _)| *name == linker);
        if cfg!(target_os = "linux") && std::env::var_os(linker).is_none() {
            assert_eq!(defaults.unwrap().1.unwrap(), "clang");
        } else {
            assert!(defaults.is_none());
        }
    }

    #[test]
    fn build_volume_boot_selects_only_its_requested_compiler_seed() {
        assert_eq!(
            super::self_host_seed(None, Some("self-host-build-volume")),
            None
        );
        assert_eq!(
            super::self_host_seed(None, Some("self-host-seeded-build-volume")),
            Some("s2b")
        );
        assert_eq!(
            super::self_host_seed(Some("self-host-s2a-probe"), None),
            Some("s2a")
        );
    }

    #[test]
    fn lock_wait_bound_argv_selects_the_diagnostic_feature_and_bound_once() {
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let keys = [
            "KAGIROI_KERNEL_FEATURES",
            "KAGIROI_FEATURES",
            super::LOCK_WAIT_BOUND_TICKS_ENV,
        ];
        let saved: Vec<_> = keys
            .iter()
            .map(|key| (*key, std::env::var_os(key)))
            .collect();
        for key in keys {
            crate::env::mutation::remove_var(key);
        }
        crate::env::mutation::set_var(
            "KAGIROI_KERNEL_FEATURES",
            "aarch64-run-orchestrator,lock-wait-bound-diagnostic",
        );
        super::select_lock_wait_bound_diagnostic(240_000_000);
        assert_eq!(
            std::env::var("KAGIROI_KERNEL_FEATURES").unwrap(),
            "aarch64-run-orchestrator,lock-wait-bound-diagnostic"
        );
        assert_eq!(
            std::env::var(super::LOCK_WAIT_BOUND_TICKS_ENV).unwrap(),
            "240000000"
        );
        // The KAGIROI_FEATURES fallback keeps its features.
        crate::env::mutation::remove_var("KAGIROI_KERNEL_FEATURES");
        crate::env::mutation::set_var("KAGIROI_FEATURES", "aarch64-use-virtual-timer");
        super::select_lock_wait_bound_diagnostic(7);
        assert_eq!(
            std::env::var("KAGIROI_KERNEL_FEATURES").unwrap(),
            "aarch64-use-virtual-timer,lock-wait-bound-diagnostic"
        );
        for (key, value) in saved {
            match value {
                Some(value) => crate::env::mutation::set_var(key, value),
                None => crate::env::mutation::remove_var(key),
            }
        }
    }
    use crate::env::arch::TargetArch;
    use sha2::{Digest, Sha256};
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn build_all_profile_test_environment() -> crate::env::image_build_profile::ImageBuildEnvRestore
    {
        crate::env::image_build_profile::ImageBuildEnvRestore::apply(&[
            ("KAGIROI_KERNEL_FEATURES", "manual".into()),
            ("KAGIROI_FEATURES", "distinct-alias".into()),
            ("ORCHESTRATOROS_FEATURES", "custom".into()),
            ("KAGIROI_AARCH64_RUN_ORCHESTRATOR", "1".into()),
            ("KAGIROI_AARCH64_RUN_DISPLAYOS", "1".into()),
            ("KAGIROI_GIC_VERSION", "3".into()),
            ("KAGIROI_QEMU_ACCEL", "hvf".into()),
            ("KAGIROI_AARCH64_USE_VIRTUAL_TIMER", "1".into()),
            ("KAGIROI_AARCH64_SKIP_TIMER", "0".into()),
            ("KAGIROI_FB_MIN_W", "1600".into()),
            ("KAGIROI_FB_MIN_H", "900".into()),
        ])
    }

    #[test]
    fn image_build_profile_build_all_applies_before_build_and_restores_on_error() {
        use crate::env::image_build_profile::ImageBuildEnvironment;
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let _outer = build_all_profile_test_environment();
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_W");
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_H");
        let before = ImageBuildEnvironment::capture();
        let result = super::with_build_all_image_profile(TargetArch::Aarch64, false, || {
            let effective = ImageBuildEnvironment::capture();
            assert_eq!(
                effective.kernel_features.as_deref(),
                Some("manual,aarch64-run-orchestrator,aarch64-use-virtual-timer")
            );
            assert_eq!(effective.kernel_features_alias, effective.kernel_features);
            assert_eq!(
                effective.orchestratoros_features.as_deref(),
                Some("custom,embed-display-kex")
            );
            assert_eq!(effective.framebuffer_width.as_deref(), Some("1280"));
            assert_eq!(effective.framebuffer_height.as_deref(), Some("720"));
            anyhow::bail!("injected build failure")
        });
        assert!(result.is_err());
        assert_eq!(ImageBuildEnvironment::capture(), before);
    }

    #[test]
    fn image_build_profile_build_all_x86_plan_passes_through_without_default_overrides() {
        use crate::env::image_build_profile::ImageBuildEnvironment;
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let _outer = build_all_profile_test_environment();
        let temp = unique_temp_dir("build-all-x86");
        let _fixture = build_all_run_stamp_fixture(&temp);
        let before = ImageBuildEnvironment::capture();
        let mut invoked = false;
        super::with_build_all_image_profile(TargetArch::X86_64, false, || {
            invoked = true;
            assert_eq!(ImageBuildEnvironment::capture(), before);
            Ok(())
        })
        .expect("x86 operation");
        assert!(invoked);
        assert_eq!(ImageBuildEnvironment::capture(), before);
        fs::remove_dir_all(temp).unwrap();
    }

    fn build_all_run_stamp_fixture(
        temp: &Path,
    ) -> crate::env::image_build_profile::ImageBuildEnvRestore {
        let restore = crate::env::image_build_profile::ImageBuildEnvRestore::apply(&[
            ("KAGIROI_OUT_DIR", temp.join("out").display().to_string()),
            ("CARGO_TARGET_DIR", temp.join("cargo").display().to_string()),
            ("KAGIROI_FAST_BUILD", "1".into()),
            ("KAGIROI_DEV_SERVICE_HOTLOAD", String::new()),
        ]);
        let target = build_all_run_stamp_target(temp);
        fs::create_dir_all(&target).expect("target directory");
        fs::write(target.join("orchestratoros"), b"\x7fELF-orchestrator").unwrap();
        fs::write(
            target.join("kagiroi_kernel"),
            [b"\x7fELF-kernel".as_slice(), &[0x08, 0xe3, 0x1b, 0xd5]].concat(),
        )
        .unwrap();
        fs::create_dir_all(temp.join("out/images")).unwrap();
        fs::write(temp.join("out/images/uefi-aarch64.img"), b"image").unwrap();
        fs::create_dir_all(temp.join("out/cache")).unwrap();
        restore
    }

    fn build_all_run_stamp_target(temp: &Path) -> PathBuf {
        temp.join("cargo/aarch64-unknown-none")
            .join(super::cargo_profile_dir(false))
    }

    fn build_all_run_stamp_paths(temp: &Path) -> [PathBuf; 2] {
        let profile = super::cargo_profile_dir(false);
        ["user", "kernel"].map(|kind| {
            temp.join(format!(
                "out/cache/run-no-build-{kind}-aarch64-unknown-none-{profile}.stamp"
            ))
        })
    }

    #[test]
    fn image_build_profile_build_all_run_stamps_prevent_rebuild_but_preserve_invalidation() {
        use crate::env::image_build_profile::{ImageBuildEnvRestore, ImageBuildEnvironment};
        let _lock = crate::env::mutation::TestEnvLock::new().lock().unwrap();
        let _outer = build_all_profile_test_environment();
        let temp = unique_temp_dir("build-all-run-stamps");
        let _fixture = build_all_run_stamp_fixture(&temp);
        let paths = build_all_run_stamp_paths(&temp);
        for path in &paths {
            fs::write(path, "stale").unwrap();
        }
        let before = ImageBuildEnvironment::capture();
        // The old build-all path left these stale stamps untouched.
        assert!(
            crate::cmd::run::no_build_preflight_report(TargetArch::Aarch64, false)
                .unwrap()
                .needs_rebuild()
        );
        super::with_build_all_image_profile(TargetArch::Aarch64, false, || Ok(())).unwrap();
        assert_eq!(ImageBuildEnvironment::capture(), before);
        let profile = crate::env::image_build_profile::preparation_profile(TargetArch::Aarch64)
            .expect("AArch64 image profile");
        let _effective = ImageBuildEnvRestore::apply(&profile.overrides);
        let report =
            crate::cmd::run::no_build_preflight_report(TargetArch::Aarch64, false).unwrap();
        assert!(!report.needs_rebuild(), "{:?}", report.reasons);
        fs::write(
            build_all_run_stamp_target(&temp).join("kagiroi_kernel"),
            [
                b"\x7fELF-kernel-changed".as_slice(),
                &[0x08, 0xe3, 0x1b, 0xd5],
            ]
            .concat(),
        )
        .unwrap();
        let changed =
            crate::cmd::run::no_build_preflight_report(TargetArch::Aarch64, false).unwrap();
        assert!(changed.kernel_state_changed && changed.need_kernel_build);
        assert_eq!(
            changed.reasons,
            vec!["カーネル成果物の設定が前回ビルドと不一致"]
        );
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn image_build_profile_build_all_run_stamps_survive_a_failed_build() {
        use crate::env::image_build_profile::ImageBuildEnvironment;
        let _lock = crate::env::mutation::TestEnvLock::new().lock().unwrap();
        let _outer = build_all_profile_test_environment();
        let temp = unique_temp_dir("build-all-run-stamp-failures");
        let _fixture = build_all_run_stamp_fixture(&temp);
        let paths = build_all_run_stamp_paths(&temp);
        for path in &paths {
            fs::write(path, "unchanged").unwrap();
        }
        let before = ImageBuildEnvironment::capture();
        for fail_at in 0..3 {
            let result = super::with_build_all_image_profile(TargetArch::Aarch64, false, || {
                for stage in 0..3 {
                    if fail_at == stage {
                        anyhow::bail!("injected build stage {stage}");
                    }
                }
                Ok(())
            });
            assert!(result.is_err());
            assert_eq!(ImageBuildEnvironment::capture(), before);
            for path in &paths {
                assert_eq!(fs::read_to_string(path).unwrap(), "unchanged");
            }
        }
        fs::remove_dir_all(temp).unwrap();
    }

    #[test]
    fn image_build_profile_warm_user_cache_misses_on_actual_framebuffer_input_change() {
        let _lock = crate::env::mutation::TestEnvLock::new()
            .lock()
            .expect("env lock");
        let _outer = build_all_profile_test_environment();
        let _flags = crate::env::image_build_profile::ImageBuildEnvRestore::apply(&[
            ("RUSTFLAGS", String::new()),
            ("CARGO_ENCODED_RUSTFLAGS", String::new()),
            ("CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS", String::new()),
        ]);
        let source_identity = hex::encode(Sha256::digest(b"unchanged fixture source inputs"));
        let fingerprint =
            |arch| {
                super::user_programs_fingerprint_with_source(arch, false, || {
                    Ok(source_identity.clone())
                })
                .expect("user fingerprint")
            };
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_W");
        crate::env::mutation::remove_var("KAGIROI_FB_MIN_H");
        let unset = fingerprint(TargetArch::Aarch64);
        let x86 = fingerprint(TargetArch::X86_64);
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1280");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720");
        let baseline = fingerprint(TargetArch::Aarch64);
        assert_ne!(unset, baseline, "cache must bind raw option_env presence");
        assert_eq!(x86, fingerprint(TargetArch::X86_64));

        let temp = unique_temp_dir("warm-user-framebuffer-cache");
        let output = temp.join("orchestratoros");
        fs::write(&output, b"unchanged Orchestrator fixture bytes").expect("output fixture");
        let cache_path = temp.join("build-cache.json");
        let cache_key = super::build_cache_key("user-programs", TargetArch::Aarch64, false);
        let mut cache = super::BuildCache::load(&cache_path).expect("fresh cache");
        cache.update(
            cache_key.clone(),
            baseline.clone(),
            vec![output.display().to_string()],
            output_fingerprints_for(&[output.clone()]).expect("output fingerprints"),
        );
        cache.save(&cache_path).expect("persist warm cache");
        let warm = super::BuildCache::load(&cache_path).expect("load warm cache");
        let entry = warm.entry(&cache_key).expect("warm entry");
        assert!(
            cache_entry_matches_outputs(
                entry,
                "user-programs",
                TargetArch::Aarch64,
                &fingerprint(TargetArch::Aarch64),
                &[output.clone()]
            )
            .expect("warm hit")
        );
        for (width, height) in [("1600", "720"), ("1280", "900"), ("1600", "900")] {
            crate::env::mutation::set_var("KAGIROI_FB_MIN_W", width);
            crate::env::mutation::set_var("KAGIROI_FB_MIN_H", height);
            assert!(
                !cache_entry_matches_outputs(
                    entry,
                    "user-programs",
                    TargetArch::Aarch64,
                    &fingerprint(TargetArch::Aarch64),
                    &[output.clone()]
                )
                .expect("changed FB must miss")
            );
            assert_eq!(x86, fingerprint(TargetArch::X86_64));
        }
        crate::env::mutation::set_var("KAGIROI_FB_MIN_W", "1280");
        crate::env::mutation::set_var("KAGIROI_FB_MIN_H", "720");
        assert!(
            cache_entry_matches_outputs(
                entry,
                "user-programs",
                TargetArch::Aarch64,
                &fingerprint(TargetArch::Aarch64),
                &[output.clone()]
            )
            .expect("same FB remains a hit")
        );
        assert_eq!(
            fs::read(output).expect("preserved output"),
            b"unchanged Orchestrator fixture bytes"
        );
        fs::remove_dir_all(temp).expect("remove fixture");
    }

    #[test]
    fn output_fingerprints_keep_order_and_value_when_read_side_by_side() {
        let dir = unique_temp_dir("output-fingerprints-parallel");
        fs::create_dir_all(&dir).expect("create fingerprint directory");
        let outputs = (0..5u8)
            .map(|index| {
                let path = dir.join(format!("output-{index}"));
                // Larger than one read buffer, a different length each.
                let bytes = (0..200_000usize + index as usize * 4_099)
                    .map(|offset| (offset as u8).wrapping_mul(31).wrapping_add(index))
                    .collect::<Vec<_>>();
                fs::write(&path, bytes).expect("write fingerprint input");
                path
            })
            .collect::<Vec<_>>();
        let fingerprints = output_fingerprints_for(&outputs).expect("fingerprints");
        assert_eq!(fingerprints.len(), outputs.len());
        for (path, observed) in outputs.iter().zip(&fingerprints) {
            assert_eq!(observed.path, path.display().to_string());
            // FNV-1a 64 over the whole file, prefixed by its length.
            let bytes = fs::read(path).expect("read fingerprint input");
            let hash = bytes
                .iter()
                .fold(14_695_981_039_346_656_037u64, |hash, byte| {
                    (hash ^ u64::from(*byte)).wrapping_mul(1_099_511_628_211)
                });
            assert_eq!(observed.fingerprint, format!("{}:{hash:016x}", bytes.len()));
        }
        fs::remove_file(&outputs[2]).expect("remove earlier output");
        fs::remove_file(&outputs[4]).expect("remove later output");
        let error = output_fingerprints_for(&outputs).expect_err("a missing output fails");
        assert!(format!("{error:#}").contains("output-2"), "{error:#}");
        let _ = fs::remove_dir_all(dir);
    }

    fn unique_temp_dir(label: &str) -> PathBuf {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("unix epoch")
            .as_nanos();
        let pid = std::process::id();
        // Several rootfs checks start on the same clock tick. Never join
        // another fixture's directory, even after an interrupted test.
        loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("kagiroi-build-{label}-{pid}-{nonce}-{n}"));
            match fs::create_dir(&path) {
                Ok(()) => return path,
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create temp dir: {err}"),
            }
        }
    }

    fn write_executable_script(path: &Path, body: &str) {
        fs::write(path, body).expect("write executable fixture");
        let mut permissions = fs::metadata(path).expect("fixture metadata").permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions).expect("make fixture executable");
    }

    #[test]
    fn x86_freestanding_rustflags_preserve_ambient_fingerprint_and_non_pie() {
        let base = "-C target-feature=-avx";
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        let flags = compose_freestanding_rustflags_from(
            Some(base),
            None,
            None,
            fingerprint,
            TargetArch::X86_64,
            Some("-C link-arg=-no-pie"),
        )
        .expect("plain x86 flags");

        assert_eq!(
            flags,
            EffectiveFreestandingRustflags::Plain(
                concat!(
                    r#"-C target-feature=-avx --cfg kagiroi_build_env_fp="fixture" "#,
                    r#"--cfg curve25519_dalek_backend="serial" "#,
                    "--cfg polyval_force_soft --cfg aes_force_soft -C link-arg=-no-pie"
                )
                .to_string()
            )
        );
    }

    #[test]
    fn x86_freestanding_rustflags_preserve_target_specific_precedence() {
        let target_specific = "-C target-feature=-sse2";
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        let flags = compose_freestanding_rustflags_from(
            None,
            None,
            Some(target_specific),
            fingerprint,
            TargetArch::X86_64,
            None,
        )
        .expect("target-specific x86 flags");
        assert_eq!(
            flags,
            EffectiveFreestandingRustflags::Plain(
                concat!(
                    r#"-C target-feature=-sse2 --cfg kagiroi_build_env_fp="fixture" "#,
                    r#"--cfg curve25519_dalek_backend="serial" "#,
                    "--cfg polyval_force_soft --cfg aes_force_soft"
                )
                .to_string()
            )
        );

        let explicitly_empty_global = compose_freestanding_rustflags_from(
            Some(""),
            None,
            Some(target_specific),
            fingerprint,
            TargetArch::X86_64,
            None,
        )
        .expect("explicit global precedence");
        assert!(
            !explicitly_empty_global
                .cache_identity()
                .contains(target_specific)
        );
    }

    #[test]
    fn freestanding_rustflags_encoded_preserve_token_boundaries_and_own_x86_crypto_cfgs() {
        let base = "-C\u{1f}link-arg=/tmp/path with space";
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        let flags = compose_freestanding_rustflags_from(
            Some("-C ignored-by-cargo"),
            Some(base),
            Some("-C ignored-target-specific"),
            fingerprint,
            TargetArch::X86_64,
            Some("-C link-arg=-no-pie"),
        )
        .expect("encoded x86 flags");

        assert_eq!(
            flags,
            EffectiveFreestandingRustflags::Encoded(format!(
                concat!(
                    "{}\u{1f}--cfg\u{1f}",
                    r#"kagiroi_build_env_fp="fixture""#,
                    "\u{1f}--cfg\u{1f}",
                    r#"curve25519_dalek_backend="serial""#,
                    "\u{1f}--cfg\u{1f}polyval_force_soft",
                    "\u{1f}--cfg\u{1f}aes_force_soft",
                    "\u{1f}-C\u{1f}link-arg=-no-pie"
                ),
                base
            ))
        );
        assert_ne!(
            EffectiveFreestandingRustflags::Plain(base.to_string()).cache_identity(),
            EffectiveFreestandingRustflags::Encoded(base.to_string()).cache_identity()
        );
    }

    #[test]
    fn freestanding_rustflags_ambient_crypto_cfg_override_is_rejected_fail_closed() {
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        for (plain, encoded) in [
            (Some(r#"--cfg curve25519_dalek_backend="simd""#), None),
            (None, Some("--cfg\u{1f}curve25519_dalek_backend=\"fiat\"")),
            (Some(r#"--cfg=curve25519_dalek_backend="auto""#), None),
            (Some("--cfg polyval_force_soft"), None),
            (None, Some("--cfg\u{1f}aes_force_soft")),
        ] {
            assert!(
                compose_freestanding_rustflags_from(
                    plain,
                    encoded,
                    None,
                    fingerprint,
                    TargetArch::X86_64,
                    None,
                )
                .is_err()
            );
        }

        assert!(
            compose_freestanding_rustflags_from(
                Some("--remap-path-prefix=/tmp/curve25519_dalek_backend=/src"),
                None,
                None,
                fingerprint,
                TargetArch::X86_64,
                None,
            )
            .is_ok()
        );

        assert!(
            compose_freestanding_rustflags_from(
                None,
                None,
                Some("--cfg polyval_force_soft"),
                fingerprint,
                TargetArch::X86_64,
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn freestanding_rustflags_malformed_encoded_are_rejected_fail_closed() {
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        for encoded in ["\u{1f}-C", "-C\u{1f}", "-C\u{1f}\u{1f}opt-level=2"] {
            assert!(
                compose_freestanding_rustflags_from(
                    None,
                    Some(encoded),
                    None,
                    fingerprint,
                    TargetArch::X86_64,
                    None,
                )
                .is_err(),
                "encoded={encoded:?}"
            );
        }
    }

    #[test]
    fn aarch64_freestanding_rustflags_do_not_select_x86_crypto_backend() {
        let fingerprint = r#"--cfg kagiroi_build_env_fp="fixture""#;
        let with_linker = compose_freestanding_rustflags_from(
            None,
            None,
            None,
            fingerprint,
            TargetArch::Aarch64,
            Some("-C link-arg=-Tkernel/linker-aarch64.ld"),
        )
        .expect("aarch64 linker flags");
        assert_eq!(
            with_linker,
            EffectiveFreestandingRustflags::Plain(
                concat!(
                    r#"--cfg kagiroi_build_env_fp="fixture" "#,
                    "-C link-arg=-Tkernel/linker-aarch64.ld"
                )
                .to_string()
            )
        );
        assert!(
            !with_linker
                .cache_identity()
                .contains("curve25519_dalek_backend")
        );

        let caller_owned = compose_freestanding_rustflags_from(
            Some(r#"--cfg curve25519_dalek_backend="fiat""#),
            None,
            None,
            fingerprint,
            TargetArch::Aarch64,
            None,
        )
        .expect("aarch64 caller-owned backend override");
        assert!(
            caller_owned
                .cache_identity()
                .contains(r#"curve25519_dalek_backend="fiat""#)
        );
    }

    #[test]
    fn freestanding_rustflags_user_program_routing_is_shared_and_explicit() {
        assert_eq!(
            user_program_extra_rustflags("hello_world", TargetArch::X86_64),
            Some("-C link-arg=-no-pie")
        );
        assert_eq!(
            user_program_extra_rustflags("displayos", TargetArch::X86_64),
            Some("-C link-arg=-no-pie")
        );
        assert_eq!(
            user_program_extra_rustflags("orchestratoros", TargetArch::X86_64),
            None
        );
        assert_eq!(
            user_program_extra_rustflags("storageos", TargetArch::Aarch64),
            Some("-C link-arg=-TlibraryOS/storageos/linker-aarch64.ld")
        );
        assert_eq!(
            user_program_extra_rustflags("displayos", TargetArch::Aarch64),
            Some("-Zmerge-functions=disabled")
        );
        assert_eq!(
            user_program_extra_rustflags("hello_world", TargetArch::Aarch64),
            None
        );
        assert_eq!(
            kernel_extra_rustflags(TargetArch::Aarch64),
            Some("-C link-arg=-Tkernel/linker-aarch64.ld -C force-frame-pointers=yes")
        );
        assert_eq!(
            kernel_extra_rustflags(TargetArch::X86_64),
            Some("-C force-frame-pointers=yes")
        );
    }

    #[test]
    fn build_input_fingerprint_preserves_existing_sha256_framing() {
        let dir = unique_temp_dir("fingerprint-sha256-framing");
        let mut files = Vec::new();
        let mut expected = format!(
            "label=fixture\0toolchain={}\0",
            toolchain_identity().unwrap()
        )
        .into_bytes();
        for (index, len) in [0, 63, 64, 65, 1024 * 1024 + 1].into_iter().enumerate() {
            let path = dir.join(format!("input-{index}.bin"));
            let bytes = (0..len).map(|i| (i % 251) as u8).collect::<Vec<_>>();
            fs::write(&path, &bytes).expect("write fingerprint fixture");
            let root = workspace_root();
            let relative = path.strip_prefix(&root).unwrap_or(&path);
            expected.extend_from_slice(relative.to_string_lossy().replace('\\', "/").as_bytes());
            expected.push(0);
            expected.extend_from_slice(&(len as u64).to_le_bytes());
            expected.extend_from_slice(&bytes);
            files.push(path);
        }
        assert_eq!(
            fingerprint_inputs("fixture", &files).expect("host fingerprint"),
            hex::encode(Sha256::digest(&expected)),
            "host hashing must preserve every byte of the existing cache key"
        );
        fs::remove_dir_all(dir).expect("remove owned fixture");
    }

    #[test]
    fn build_input_fingerprint_propagates_hasher_failure() {
        let mut updates = 0;
        let result = feed_input_fingerprint("fixture", &[], |_| {
            updates += 1;
            anyhow::bail!("injected host hash failure")
        });
        assert_eq!(
            result.unwrap_err().to_string(),
            "injected host hash failure"
        );
        assert_eq!(updates, 1, "hash failure must not continue or fall back");
    }

    #[test]
    fn build_input_fingerprint_is_content_based_not_mtime_based() {
        let dir = unique_temp_dir("fingerprint-content");
        let input = dir.join("input.bin");
        fs::write(&input, b"same-content").expect("write input");
        let before = fingerprint_inputs("fixture", std::slice::from_ref(&input))
            .expect("fingerprint before");
        let status = std::process::Command::new("touch")
            .arg(&input)
            .status()
            .expect("touch input");
        assert!(status.success());
        let after =
            fingerprint_inputs("fixture", std::slice::from_ref(&input)).expect("fingerprint after");
        assert_eq!(
            before, after,
            "mtime-only changes must not invalidate cache"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn explicit_ignored_file_is_fingerprinted_without_enabling_dist_walks() {
        let dir = unique_temp_dir("explicit-ignored-input");
        let rootfs = dir.join("dist/compat/rootfs.cpio");
        fs::create_dir_all(rootfs.parent().expect("rootfs parent")).expect("create dist fixture");
        fs::write(&rootfs, b"rootfs-a").expect("write rootfs fixture");

        let explicit = collect_files_from_root(&dir, &[PathBuf::from("dist/compat/rootfs.cpio")])
            .expect("collect explicit ignored input");
        assert_eq!(explicit, vec![rootfs]);
        let before = fingerprint_inputs("kernel-fixture", &explicit).expect("fingerprint rootfs A");
        fs::write(&explicit[0], b"rootfs-b").expect("mutate rootfs fixture");
        let after = fingerprint_inputs("kernel-fixture", &explicit).expect("fingerprint rootfs B");
        assert_ne!(
            before, after,
            "same-size ignored rootfs bytes must invalidate the kernel cache"
        );

        let recursive = collect_files_from_root(&dir, &[PathBuf::from("dist")])
            .expect("collect excluded dist tree");
        assert!(
            recursive.is_empty(),
            "recursive dist discovery must remain excluded"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn broker_external_compile_input_projection_rejects_wrong_rootfs_bytes() {
        let dir = unique_temp_dir("external-input-projection");
        let rootfs = dir.join("rootfs.cpio");
        fs::write(&rootfs, b"rootfs-a").expect("write rootfs fixture");
        let expected = format!("sha256:{}", hex::encode(Sha256::digest(b"rootfs-a")));
        validate_external_compile_input_projection(&rootfs, &expected)
            .expect("matching projection");

        fs::write(&rootfs, b"rootfs-b").expect("mutate rootfs fixture");
        assert!(
            validate_external_compile_input_projection(&rootfs, &expected).is_err(),
            "same-size rootfs byte drift must fail closed"
        );
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn broker_external_compile_input_projection_uses_selected_path_and_preserves_default() {
        let dir = unique_temp_dir("external-input-selector");
        let base = dir.join("dist/compat/rootfs.cpio");
        fs::create_dir_all(base.parent().unwrap()).unwrap();
        fs::write(&base, b"base").unwrap();
        let derived = dir.join("derived.cpio");
        fs::write(&derived, b"base-plus-probe").unwrap();
        let selected = super::compat_rootfs_compile_input_path(&dir, Some(derived.as_os_str()))
            .expect("explicit opaque input");
        assert_eq!(selected, derived);
        let expected = format!("sha256:{}", hex::encode(Sha256::digest(b"base-plus-probe")));
        validate_external_compile_input_projection(&selected, &expected).unwrap();
        assert!(validate_external_compile_input_projection(&base, &expected).is_err());
        for absent in [None, Some(std::ffi::OsStr::new(""))] {
            assert_eq!(
                super::compat_rootfs_compile_input_path(&dir, absent).unwrap(),
                base
            );
        }
        assert!(
            super::compat_rootfs_compile_input_path(
                &dir,
                Some(std::ffi::OsStr::new("relative.cpio"))
            )
            .is_err()
        );
        let missing = dir.join("missing.cpio");
        let path =
            super::compat_rootfs_compile_input_path(&dir, Some(missing.as_os_str())).unwrap();
        assert!(validate_external_compile_input_projection(&path, &expected).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    fn producer_test_identity(seed: char) -> BuildBrokerFlightIdentityV1 {
        BuildBrokerFlightIdentityV1 {
            action_id: format!("sha256:{}", seed.to_string().repeat(64)),
            source_generation: format!("sha256:{}", "b".repeat(64)),
            semantic_env_digest: format!("sha256:{}", "c".repeat(64)),
            request_started_monotonic_ms: "12345".to_string(),
        }
    }

    fn producer_test_elf(label: u8) -> Vec<u8> {
        let mut bytes = vec![label; 128];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes
    }

    fn producer_test_receipt_for_arch(
        identity: &BuildBrokerFlightIdentityV1,
        arch: TargetArch,
        cargo_profile: &str,
        artifact_path: &Path,
        artifact: &LinuxCompatGuestArtifactIdentityV1,
    ) -> LinuxCompatGuestProducerReceiptV1 {
        LinuxCompatGuestProducerReceiptV1 {
            schema: LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SCHEMA.to_string(),
            contract: LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_CONTRACT.to_string(),
            role: "compile_input_producer".to_string(),
            status: "done".to_string(),
            blocked: false,
            blocking_reason: "not_applicable".to_string(),
            broker_action_id: identity.action_id.clone(),
            broker_source_generation: identity.source_generation.clone(),
            broker_semantic_env_digest: identity.semantic_env_digest.clone(),
            broker_request_started_monotonic_ms: identity.request_started_monotonic_ms.clone(),
            target_arch: arch.user_target().to_string(),
            cargo_profile: cargo_profile.to_string(),
            artifact_path: artifact_path.display().to_string(),
            artifact_sha256: artifact.sha256.clone(),
            artifact_byte_len: artifact.byte_len,
            producer_completed_unix_ms: 1,
            producer_completed: true,
            complete: true,
            acceptance_eligible: false,
            release_proof: false,
        }
    }

    fn producer_test_receipt(
        identity: &BuildBrokerFlightIdentityV1,
        artifact_path: &Path,
        artifact: &LinuxCompatGuestArtifactIdentityV1,
    ) -> LinuxCompatGuestProducerReceiptV1 {
        producer_test_receipt_for_arch(
            identity,
            TargetArch::X86_64,
            cargo_profile_dir(false),
            artifact_path,
            artifact,
        )
    }

    fn publish_producer_test_receipt(
        dir: &Path,
        identity: &BuildBrokerFlightIdentityV1,
        artifact_path: &Path,
        artifact: &LinuxCompatGuestArtifactIdentityV1,
    ) -> PathBuf {
        let receipt_path = dir.join("producer.json");
        let receipt = producer_test_receipt(identity, artifact_path, artifact);
        publish_linux_compat_guest_producer_receipt(&receipt_path, &receipt)
            .expect("publish producer receipt");
        receipt_path
    }

    fn kernel_build_script_fixture(case: &Path) -> Command {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        // Build the real script as a bin with its build-time dependencies.
        // Cargo must compile it without executing it as a build script.
        let manifest = format!(
            r#"[workspace]
[package]
name = "guest-kernel-build-check"
version = "0.0.0"
edition = "2024"
build = false

[[bin]]
name = "guest-kernel-build-check"
path = {script}
[features]
guest-native-input = []
[dependencies]
abi = {{ path = {abi} }}
sha2 = {{ version = "=0.10.8", default-features = false }}
[lints.rust]
dead_code = "deny"
unused_imports = "deny"
"#,
            script = serde_json::to_string(&root.join("kernel/build.rs")).unwrap(),
            abi = serde_json::to_string(&root.join("abi")).unwrap(),
        );
        std::fs::write(case.join("Cargo.toml"), manifest).unwrap();
        std::fs::copy(root.join("Cargo.lock"), case.join("Cargo.lock")).unwrap();
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .current_dir(case)
            .env("CARGO_TARGET_DIR", case.join("target"));
        cargo
    }

    fn compile_kernel_build_script(dir: &Path, features: &[&str]) -> PathBuf {
        let output = kernel_build_script_fixture(dir)
            .args(["build", "--offline"])
            .args(features)
            .output()
            .expect("compile kernel build script");
        assert!(
            output.status.success(),
            "kernel build script compile failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        dir.join("target/debug/guest-kernel-build-check")
    }

    fn kernel_build_script_command(
        binary: &Path,
        case_dir: &Path,
        identity: &BuildBrokerFlightIdentityV1,
        receipt: Option<(&Path, &str)>,
    ) -> Command {
        let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("xtask workspace parent")
            .to_path_buf();
        let out_dir = case_dir.join("out");
        fs::create_dir_all(&out_dir).expect("create build-script OUT_DIR");
        let mut command = Command::new(binary);
        command
            .env_clear()
            .env(
                "PATH",
                std::env::var_os("PATH").expect("PATH required for python3"),
            )
            .env("CARGO_MANIFEST_DIR", workspace.join("kernel"))
            .env("CARGO_CFG_TARGET_ARCH", "aarch64")
            .env("CARGO_CFG_TARGET_OS", "none")
            .env("CARGO_FEATURE_INCLUDE_LINUX_COMPAT", "1")
            .env("CARGO_TARGET_DIR", case_dir.join("cargo"))
            .env("KAGIROI_PROFILE_DIR", "debug")
            .env("OUT_DIR", out_dir)
            .env("PROFILE", "debug")
            .env("KAGIROI_BUILD_BROKER_ACTION_ID", &identity.action_id)
            .env(
                "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
                &identity.source_generation,
            )
            .env(
                "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
                &identity.semantic_env_digest,
            )
            .env(
                "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
                &identity.request_started_monotonic_ms,
            );
        if let Some((receipt_path, receipt_sha256)) = receipt {
            command
                .env(
                    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH",
                    receipt_path,
                )
                .env(
                    "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256",
                    receipt_sha256,
                );
        }
        command
    }

    fn publish_kernel_build_script_fixture(
        case_dir: &Path,
        identity: &BuildBrokerFlightIdentityV1,
        label: u8,
    ) -> (PathBuf, PathBuf, String, Vec<u8>) {
        let artifact_path = case_dir
            .join("cargo")
            .join(TargetArch::Aarch64.user_target())
            .join("debug")
            .join("linux_compat_guest");
        fs::create_dir_all(artifact_path.parent().expect("artifact parent"))
            .expect("create artifact parent");
        let artifact_bytes = producer_test_elf(label);
        fs::write(&artifact_path, &artifact_bytes).expect("write guest ELF");
        let artifact = inspect_linux_compat_guest_artifact(&artifact_path).expect("inspect guest");
        let receipt = producer_test_receipt_for_arch(
            identity,
            TargetArch::Aarch64,
            "debug",
            &artifact_path,
            &artifact,
        );
        let receipt_path = case_dir.join("producer.json");
        let receipt_sha256 = publish_linux_compat_guest_producer_receipt(&receipt_path, &receipt)
            .expect("publish kernel build-script receipt");
        (artifact_path, receipt_path, receipt_sha256, artifact_bytes)
    }

    /// Compiles the real build script once for every property of its guest input.
    #[test]
    fn kernel_build_script_binds_the_guest_producer_receipt() {
        let case = tempfile::tempdir().unwrap();
        let binary = compile_kernel_build_script(case.path(), &[]);
        kernel_build_script_rerun_inputs(&binary);
        kernel_build_script_linux_compat_guest_provenance_is_fail_closed(&binary);
        linux_compat_guest_receipt_consumers(&binary);
        compile_kernel_build_script(case.path(), &["--features", "guest-native-input"]);
    }

    fn kernel_build_script_rerun_inputs(binary: &Path) {
        const FLIGHT_INPUTS: [&str; 4] = [
            "KAGIROI_BUILD_BROKER_ACTION_ID",
            "KAGIROI_BUILD_BROKER_SOURCE_GENERATION",
            "KAGIROI_BUILD_BROKER_SEMANTIC_ENV_DIGEST",
            "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS",
        ];
        const RECEIPT_INPUTS: [&str; 2] = [
            "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH",
            "KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_SHA256",
        ];
        let dir = unique_temp_dir("kernel-build-script-rerun-consumer");
        let identity = producer_test_identity('a');
        let host_dir = dir.join("host");
        let host_command = || {
            let mut command = kernel_build_script_command(binary, &host_dir, &identity, None);
            command
                .env_remove("CARGO_FEATURE_INCLUDE_LINUX_COMPAT")
                .env("CARGO_CFG_TARGET_OS", "macos");
            command
        };
        let host = host_command().output().expect("run pure host build script");
        assert!(host.status.success());
        let host_stdout = std::str::from_utf8(&host.stdout).expect("host directives UTF-8");
        for key in FLIGHT_INPUTS {
            assert!(
                !host_stdout
                    .lines()
                    .any(|line| line == format!("cargo:rerun-if-env-changed={key}")),
                "pure host tests must not consume guest flight input {key}"
            );
        }
        for key in RECEIPT_INPUTS.into_iter().chain(["KAGIROI_TRUST_BOOT_DTB"]) {
            assert!(
                host_stdout
                    .lines()
                    .any(|line| line == format!("cargo:rerun-if-env-changed={key}"))
            );
        }
        // Neither a host test nor a standalone native image consumes the
        // distribution. A Rust source edit must not rebuild its boot catalog.
        let native = host_command()
            .env("CARGO_CFG_TARGET_OS", "none")
            .env("CARGO_FEATURE_KERNEL_BUILD", "1")
            .output()
            .expect("build the native kernel without a Linux guest");
        assert!(
            native.status.success(),
            "{}",
            String::from_utf8_lossy(&native.stderr)
        );
        let native_stdout = std::str::from_utf8(&native.stdout).unwrap();
        for output in [host_stdout, native_stdout] {
            assert!(!output.contains("cargo:rustc-cfg=kagiroi_linux_personality_active"));
            assert!(!output.contains("KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT"));
            assert!(!output.contains("rootfs.cpio"));
            assert!(
                !output
                    .lines()
                    .any(|line| line == "cargo:rerun-if-changed=src/")
            );
        }
        assert!(native_stdout.contains("cargo:rerun-if-changed=linker-aarch64.ld"));
        assert!(native_stdout.contains("cargo:rustc-link-arg-bin=kagiroi_kernel=-T"));
        assert!(!host_dir.join("out/embed").exists());
        let generated_path = host_dir.join("out/kagiroi_generated.rs");
        let generated = fs::read(&generated_path).expect("host generated inputs");
        assert!(!generated.is_empty());
        let foreign_digest = format!("sha256:{}", "e".repeat(64));
        for key in FLIGHT_INPUTS {
            let changed_value = if key == "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS" {
                "12346"
            } else {
                foreign_digest.as_str()
            };
            fs::remove_file(&generated_path).expect("remove this test's previous generated output");
            let changed = host_command()
                .env(key, changed_value)
                .output()
                .expect("run host build script with another flight identity");
            assert!(changed.status.success());
            assert_eq!(changed.stdout, host.stdout);
            assert_eq!(fs::read(&generated_path).unwrap(), generated);
            assert!(!host_dir.join("out/embed").exists());
        }
        for key in RECEIPT_INPUTS {
            let rejected = host_command()
                .env(key, "test-only-unexpected-projection")
                .output()
                .expect("run receipt projection into non-consumer");
            assert!(!rejected.status.success());
            assert!(
                String::from_utf8_lossy(&rejected.stderr)
                    .contains("producer receipt projected without include-linux-compat")
            );
        }

        let guest_dir = dir.join("guest");
        let (_, receipt, receipt_sha256, _) =
            publish_kernel_build_script_fixture(&guest_dir, &identity, 0x79);
        let guest_command = || {
            kernel_build_script_command(
                binary,
                &guest_dir,
                &identity,
                Some((&receipt, &receipt_sha256)),
            )
        };
        let guest = guest_command().output().expect("run exact guest producer");
        assert!(guest.status.success());
        let guest_stdout = std::str::from_utf8(&guest.stdout).expect("guest directives UTF-8");
        assert!(guest_stdout.contains("cargo:rustc-cfg=kagiroi_linux_personality_active"));
        assert!(guest_stdout.contains("KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256"));
        for key in FLIGHT_INPUTS.into_iter().chain(RECEIPT_INPUTS) {
            assert!(
                guest_stdout
                    .lines()
                    .any(|line| line == format!("cargo:rerun-if-env-changed={key}"))
            );
        }
        for key in FLIGHT_INPUTS {
            let changed_value = if key == "KAGIROI_BUILD_BROKER_REQUEST_STARTED_MONOTONIC_MS" {
                "12346"
            } else {
                foreign_digest.as_str()
            };
            let stale = guest_command()
                .env(key, changed_value)
                .output()
                .expect("run stale guest flight consumer");
            assert!(!stale.status.success(), "stale {key} must be rejected");
            assert!(
                String::from_utf8_lossy(&stale.stderr)
                    .contains("producer receipt is stale or foreign")
            );
        }
        let _ = fs::remove_dir_all(dir);
    }

    fn kernel_build_script_linux_compat_guest_provenance_is_fail_closed(binary: &Path) {
        let dir = unique_temp_dir("kernel-build-script-linux-compat-provenance");
        let identity = producer_test_identity('a');

        let missing_dir = dir.join("missing");
        let missing = kernel_build_script_command(binary, &missing_dir, &identity, None)
            .output()
            .expect("run missing-receipt build script");
        assert!(!missing.status.success());
        assert!(
            String::from_utf8_lossy(&missing.stderr)
                .contains("KAGIROI_LINUX_COMPAT_GUEST_PRODUCER_RECEIPT_PATH is required"),
            "raw include-linux-compat must fail before fallback: {}",
            String::from_utf8_lossy(&missing.stderr)
        );

        let valid_dir = dir.join("valid");
        let (_, valid_receipt, valid_receipt_sha256, valid_artifact_bytes) =
            publish_kernel_build_script_fixture(&valid_dir, &identity, 0x71);
        let valid = kernel_build_script_command(
            binary,
            &valid_dir,
            &identity,
            Some((&valid_receipt, &valid_receipt_sha256)),
        )
        .output()
        .expect("run valid producer build script");
        assert!(
            valid.status.success(),
            "valid producer receipt rejected: {}",
            String::from_utf8_lossy(&valid.stderr)
        );
        let snapshots = fs::read_dir(valid_dir.join("out/embed"))
            .expect("read private snapshot directory")
            .map(|entry| entry.expect("snapshot entry").path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with("linux_compat_guest.") && name.ends_with(".elf")
                    })
            })
            .collect::<Vec<_>>();
        assert_eq!(snapshots.len(), 1);
        assert_eq!(
            fs::read(&snapshots[0]).expect("read private digest snapshot"),
            valid_artifact_bytes
        );

        let foreign_dir = dir.join("foreign");
        let (_, foreign_receipt, foreign_receipt_sha256, _) =
            publish_kernel_build_script_fixture(&foreign_dir, &identity, 0x72);
        let foreign_identity = producer_test_identity('f');
        let foreign = kernel_build_script_command(
            binary,
            &foreign_dir,
            &foreign_identity,
            Some((&foreign_receipt, &foreign_receipt_sha256)),
        )
        .output()
        .expect("run foreign-receipt build script");
        assert!(!foreign.status.success());
        assert!(
            String::from_utf8_lossy(&foreign.stderr)
                .contains("producer receipt is stale or foreign")
        );

        let wrong_digest_dir = dir.join("wrong-receipt-digest");
        let (_, wrong_digest_receipt, _, _) =
            publish_kernel_build_script_fixture(&wrong_digest_dir, &identity, 0x76);
        let wrong_digest = kernel_build_script_command(
            binary,
            &wrong_digest_dir,
            &identity,
            Some((
                &wrong_digest_receipt,
                "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
            )),
        )
        .output()
        .expect("run wrong-receipt-digest build script");
        assert!(!wrong_digest.status.success());
        assert!(
            String::from_utf8_lossy(&wrong_digest.stderr)
                .contains("producer receipt digest mismatch")
        );

        let symlink_dir = dir.join("symlink");
        let (symlink_artifact, symlink_receipt, symlink_receipt_sha256, _) =
            publish_kernel_build_script_fixture(&symlink_dir, &identity, 0x73);
        let physical_artifact = symlink_artifact.with_extension("physical");
        fs::rename(&symlink_artifact, &physical_artifact).expect("retire physical artifact");
        symlink(&physical_artifact, &symlink_artifact).expect("symlink artifact");
        let symlink_output = kernel_build_script_command(
            binary,
            &symlink_dir,
            &identity,
            Some((&symlink_receipt, &symlink_receipt_sha256)),
        )
        .output()
        .expect("run symlink-artifact build script");
        assert!(!symlink_output.status.success());
        assert!(
            String::from_utf8_lossy(&symlink_output.stderr)
                .contains("producer artifact identity is invalid")
        );

        let mutated_dir = dir.join("mutated");
        let (mutated_artifact, mutated_receipt, mutated_receipt_sha256, _) =
            publish_kernel_build_script_fixture(&mutated_dir, &identity, 0x74);
        OpenOptions::new()
            .append(true)
            .open(&mutated_artifact)
            .expect("open artifact for post-receipt mutation")
            .write_all(b"foreign")
            .expect("mutate artifact after receipt");
        let mutated = kernel_build_script_command(
            binary,
            &mutated_dir,
            &identity,
            Some((&mutated_receipt, &mutated_receipt_sha256)),
        )
        .output()
        .expect("run mutated-artifact build script");
        assert!(!mutated.status.success());
        assert!(
            String::from_utf8_lossy(&mutated.stderr)
                .contains("producer artifact changed or failed digest validation")
        );

        let receipt_symlink_dir = dir.join("receipt-symlink");
        let (_, receipt_symlink, receipt_symlink_sha256, _) =
            publish_kernel_build_script_fixture(&receipt_symlink_dir, &identity, 0x75);
        let physical_receipt = receipt_symlink.with_extension("physical");
        fs::rename(&receipt_symlink, &physical_receipt).expect("retire physical receipt");
        symlink(&physical_receipt, &receipt_symlink).expect("symlink receipt");
        let receipt_symlink_output = kernel_build_script_command(
            binary,
            &receipt_symlink_dir,
            &identity,
            Some((&receipt_symlink, &receipt_symlink_sha256)),
        )
        .output()
        .expect("run symlink-receipt build script");
        assert!(!receipt_symlink_output.status.success());
        assert!(
            String::from_utf8_lossy(&receipt_symlink_output.stderr)
                .contains("producer receipt identity is invalid")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_compat_guest_blocked_producer_receipt_is_never_acceptance_evidence() {
        let identity = producer_test_identity('a');
        let receipt = producer_receipt_for(
            &identity,
            TargetArch::X86_64,
            false,
            None,
            "linux_compat_guest_cargo_failed",
        )
        .expect("blocked receipt");

        assert_eq!(receipt.status, "awaiting_review");
        assert!(receipt.blocked);
        assert_eq!(receipt.blocking_reason, "linux_compat_guest_cargo_failed");
        assert!(!receipt.producer_completed);
        assert!(receipt.complete);
        assert!(!receipt.acceptance_eligible);
        assert!(!receipt.release_proof);
        assert!(receipt.artifact_path.is_empty());
        assert!(receipt.artifact_sha256.is_empty());
        assert_eq!(receipt.artifact_byte_len, 0);
    }

    #[test]
    fn linux_compat_guest_producer_receipt_accepts_same_flight_artifact() {
        let dir = unique_temp_dir("linux-compat-producer-positive");
        let artifact_path = dir.join("linux_compat_guest");
        fs::write(&artifact_path, producer_test_elf(0x11)).expect("write guest ELF");
        let artifact = inspect_linux_compat_guest_artifact(&artifact_path).expect("inspect guest");
        let identity = producer_test_identity('a');
        let receipt_path =
            publish_producer_test_receipt(&dir, &identity, &artifact_path, &artifact);

        validate_linux_compat_guest_producer_receipt_with_artifact_path(
            &receipt_path,
            &identity,
            TargetArch::X86_64,
            false,
            &artifact_path,
        )
        .expect("same-flight receipt");
        let _ = fs::remove_dir_all(dir);
    }

    fn linux_compat_guest_receipt_consumers(binary: &Path) {
        let dir = unique_temp_dir("linux-compat-receipt-consumer-agreement");
        let identity = producer_test_identity('a');
        let profile = cargo_profile_dir(false);
        let mut mismatches = Vec::new();
        for (label, completed_unix_ms, mode, expected) in [
            ("completed", 1_u64, 0o600, true),
            ("nonzero-u64-boundary", u64::MAX, 0o600, true),
            ("uncompleted", 0, 0o600, false),
            ("setuid", 1, 0o4600, false),
            ("setgid", 1, 0o2600, false),
            ("sticky", 1, 0o1600, false),
        ] {
            let case_dir = dir.join(label);
            let artifact_path = case_dir
                .join("cargo")
                .join(TargetArch::Aarch64.user_target())
                .join(profile)
                .join("linux_compat_guest");
            fs::create_dir_all(artifact_path.parent().unwrap()).expect("create fixture directory");
            fs::write(&artifact_path, producer_test_elf(0x71)).expect("write test-only ELF");
            let artifact =
                inspect_linux_compat_guest_artifact(&artifact_path).expect("inspect ELF");
            let mut receipt = producer_test_receipt_for_arch(
                &identity,
                TargetArch::Aarch64,
                profile,
                &artifact_path,
                &artifact,
            );
            receipt.producer_completed_unix_ms = completed_unix_ms;
            let receipt_path = case_dir.join("producer.json");
            let receipt_sha256 =
                publish_linux_compat_guest_producer_receipt(&receipt_path, &receipt)
                    .expect("publish test-only receipt");
            fs::set_permissions(&receipt_path, fs::Permissions::from_mode(mode))
                .expect("set test receipt mode");

            let driver_accepts = validate_linux_compat_guest_producer_receipt_with_artifact_path(
                &receipt_path,
                &identity,
                TargetArch::Aarch64,
                false,
                &artifact_path,
            )
            .is_ok();
            let embed = kernel_build_script_command(
                &binary,
                &case_dir,
                &identity,
                Some((&receipt_path, &receipt_sha256)),
            )
            .env("KAGIROI_PROFILE_DIR", profile)
            .output()
            .expect("run production embed consumer");
            assert_eq!(
                embed.status.success(),
                expected,
                "production embed consumer disagrees for {label}: {}",
                String::from_utf8_lossy(&embed.stderr)
            );
            if driver_accepts != expected {
                mismatches.push(label);
            }
        }
        fs::remove_dir_all(&dir).expect("remove owned consumer agreement fixtures");
        assert!(
            mismatches.is_empty(),
            "driver accepted receipts rejected by the production embed consumer: {mismatches:?}"
        );
    }

    #[test]
    fn linux_compat_guest_producer_receipt_rejects_missing_artifact() {
        let dir = unique_temp_dir("linux-compat-producer-missing");
        let artifact_path = dir.join("linux_compat_guest");
        let artifact = LinuxCompatGuestArtifactIdentityV1 {
            sha256: format!("sha256:{}", "d".repeat(64)),
            byte_len: 128,
        };
        let identity = producer_test_identity('a');
        let receipt_path =
            publish_producer_test_receipt(&dir, &identity, &artifact_path, &artifact);

        let error = validate_linux_compat_guest_producer_receipt_with_artifact_path(
            &receipt_path,
            &identity,
            TargetArch::X86_64,
            false,
            &artifact_path,
        )
        .expect_err("missing artifact must fail closed");
        assert!(error.to_string().contains("artifact is missing"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_compat_guest_producer_receipt_rejects_stale_flight_identity() {
        let dir = unique_temp_dir("linux-compat-producer-stale");
        let artifact_path = dir.join("linux_compat_guest");
        fs::write(&artifact_path, producer_test_elf(0x22)).expect("write guest ELF");
        let artifact = inspect_linux_compat_guest_artifact(&artifact_path).expect("inspect guest");
        let producer_identity = producer_test_identity('a');
        let consumer_identity = producer_test_identity('f');
        let receipt_path =
            publish_producer_test_receipt(&dir, &producer_identity, &artifact_path, &artifact);

        let error = validate_linux_compat_guest_producer_receipt_with_artifact_path(
            &receipt_path,
            &consumer_identity,
            TargetArch::X86_64,
            false,
            &artifact_path,
        )
        .expect_err("stale flight must fail closed");
        assert!(error.to_string().contains("stale or foreign"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_compat_guest_producer_receipt_rejects_symlink_artifact() {
        let dir = unique_temp_dir("linux-compat-producer-symlink");
        let physical_path = dir.join("physical-linux_compat_guest");
        let artifact_path = dir.join("linux_compat_guest");
        fs::write(&physical_path, producer_test_elf(0x33)).expect("write guest ELF");
        let artifact = inspect_linux_compat_guest_artifact(&physical_path).expect("inspect guest");
        symlink(&physical_path, &artifact_path).expect("symlink guest artifact");
        let identity = producer_test_identity('a');
        let receipt_path =
            publish_producer_test_receipt(&dir, &identity, &artifact_path, &artifact);

        let error = validate_linux_compat_guest_producer_receipt_with_artifact_path(
            &receipt_path,
            &identity,
            TargetArch::X86_64,
            false,
            &artifact_path,
        )
        .expect_err("symlink artifact must fail closed");
        assert!(error.to_string().contains("identity is invalid"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_compat_guest_producer_receipt_rejects_post_receipt_mutation() {
        let dir = unique_temp_dir("linux-compat-producer-mutated");
        let artifact_path = dir.join("linux_compat_guest");
        fs::write(&artifact_path, producer_test_elf(0x44)).expect("write guest ELF");
        let artifact = inspect_linux_compat_guest_artifact(&artifact_path).expect("inspect guest");
        let identity = producer_test_identity('a');
        let receipt_path =
            publish_producer_test_receipt(&dir, &identity, &artifact_path, &artifact);
        OpenOptions::new()
            .append(true)
            .open(&artifact_path)
            .expect("open guest for mutation")
            .write_all(b"foreign")
            .expect("mutate guest");

        let error = validate_linux_compat_guest_producer_receipt_with_artifact_path(
            &receipt_path,
            &identity,
            TargetArch::X86_64,
            false,
            &artifact_path,
        )
        .expect_err("post-receipt mutation must fail closed");
        assert!(error.to_string().contains("no longer matches receipt"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn linux_compat_guest_artifact_replacement_during_read_is_rejected() {
        let dir = unique_temp_dir("linux-compat-producer-toctou");
        let artifact_path = dir.join("linux_compat_guest");
        let retired_path = dir.join("linux_compat_guest.retired");
        fs::write(&artifact_path, producer_test_elf(0x55)).expect("write guest ELF");

        let error = inspect_linux_compat_guest_artifact_with_hook(&artifact_path, |path| {
            fs::rename(path, &retired_path).expect("retire opened guest");
            fs::write(path, producer_test_elf(0x66)).expect("replace guest path");
        })
        .expect_err("artifact replacement during read must fail closed");
        assert!(error.to_string().contains("changed during read"));
        let _ = fs::remove_dir_all(dir);
    }

    fn write_compat_rootfs_manifest(root: &PathBuf, body: &str) {
        let manifest = root.join("dist/compat/rootfs.packages.txt");
        fs::create_dir_all(manifest.parent().expect("manifest parent"))
            .expect("create manifest dir");
        fs::write(manifest, body).expect("write manifest");
    }

    #[test]
    fn rootfs_cache_requires_complete_distribution_approval() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let key = root.join(super::DIST_KEY);
        let release = root.join(super::RELEASE_KEY);
        assert!(super::distribution_inputs(root).is_err());
        for slot in [&key, &release] {
            fs::create_dir_all(slot.parent().unwrap()).unwrap();
            fs::write(slot, []).unwrap();
        }
        assert_eq!(super::distribution_inputs(root).unwrap(), None);
        fs::write(&release, b"provisioned").unwrap();
        assert!(super::distribution_inputs(root).is_err());
        fs::write(&release, []).unwrap();
        let inputs = root.join("dist/compat/pqc-inputs");
        fs::create_dir_all(&inputs).unwrap();
        assert!(super::distribution_inputs(root).is_err());
        fs::write(&key, b"bad key").unwrap();
        fs::write(inputs.join("manifest.json"), b"{}").unwrap();
        fs::write(inputs.join("manifest.sig"), [0u8; 4627]).unwrap();
        let verifier = root.join(super::DIST_VERIFIER);
        fs::create_dir_all(verifier.parent().unwrap()).unwrap();
        fs::write(
            &verifier,
            include_bytes!("../../../scripts/kagiroi_distribution_inputs.py"),
        )
        .unwrap();
        assert!(
            super::distribution_inputs(root)
                .unwrap_err()
                .to_string()
                .contains("approval rejected")
        );
        fs::write(&verifier, b"print('{}')").unwrap();
        assert!(
            super::distribution_inputs(root)
                .unwrap_err()
                .to_string()
                .contains("changed during verification")
        );
    }

    #[test]
    fn rootfs_cache_cannot_reuse_a_different_approval_profile() {
        let root = pinned_mac_rootfs_fixture();
        let path = root.join(super::COMPAT_ROOTFS_INPUTS_STAMP);
        let mut stamp: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stamp["pqc_source_inputs"] = serde_json::json!({"previous": "digest"});
        fs::write(path, serde_json::to_vec(&stamp).unwrap()).unwrap();
        assert!(
            super::compat_rootfs_staleness(&root, None, None)
                .unwrap()
                .contains(&"pqc_source_inputs_changed")
        );
        fs::remove_dir_all(root).unwrap();
    }

    fn pinned_mac_rootfs_fixture() -> PathBuf {
        let dir = unique_temp_dir("pinned-mac-rootfs");
        fs::create_dir_all(dir.join("scripts")).unwrap();
        for slot in [super::DIST_KEY, super::RELEASE_KEY] {
            let key = dir.join(slot);
            fs::create_dir_all(key.parent().unwrap()).unwrap();
            fs::write(key, []).unwrap();
        }
        fs::write(dir.join(super::COMPAT_ROOTFS_BUILDER), b"must not execute").unwrap();
        for source in super::GUEST_SERVICE_SOURCES {
            let source = dir.join(source);
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(source, b"guest service fixture").unwrap();
        }
        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "codex_guest_git_client=true\ncodex_guest_probe_tools=true\nlinux_compat_hosts=true\nlinux_compat_hosts_nodename=kagiroi\nlinux_compat_nsswitch_hosts=files,dns\nlinux_compat_nsswitch_networks=files\nlinux_compat_openssl_config=true\nlinux_compat_ca_certificates=true\nlinux_compat_ca_bundle_path=/etc/ssl/certs/ca-certificates.crt\nlinux_compat_ca_bundle_release_proof=false\nlinux_compat_ca_bundle_direct_merge=false\nlinux_compat_ca_bundle_secret=false\nlinux_compat_ca_bundle_sha256={}\nlinux_compat_ca_bundle_source_count=1\n",
                "a".repeat(64),
            ),
        );
        fs::write(dir.join(super::COMPAT_ROOTFS_CPIO), b"rootfs fixture bytes").unwrap();
        write_current_rootfs_digest_and_stamp(&dir, None);
        dir
    }

    /// What the builder writes after a build from the fixture's own inputs.
    fn write_current_rootfs_digest_and_stamp(dir: &Path, remote_url: Option<&str>) {
        let keymap = dir.join("libraryOS/common/src/dawn-us.xkb");
        if !keymap.exists() {
            fs::create_dir_all(keymap.parent().unwrap()).unwrap();
            fs::write(keymap, b"test keymap").unwrap();
        }
        let digest = hex::encode(Sha256::digest(
            fs::read(dir.join(super::COMPAT_ROOTFS_CPIO)).unwrap(),
        ));
        fs::write(
            dir.join(super::COMPAT_ROOTFS_SHA256),
            format!("{digest}  rootfs.cpio\n"),
        )
        .unwrap();
        let mut stamp = super::compat_rootfs_expected_inputs(dir, None, remote_url).unwrap();
        stamp["rootfs_sha256"] = serde_json::json!(digest);
        fs::write(
            dir.join(super::COMPAT_ROOTFS_INPUTS_STAMP),
            serde_json::to_vec_pretty(&stamp).unwrap(),
        )
        .unwrap();
    }

    fn set_modified(path: &Path, seconds: u64) {
        fs::File::open(path)
            .unwrap()
            .set_times(
                fs::FileTimes::new()
                    .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds)),
            )
            .unwrap();
    }

    fn rootfs_bootstrap_inputs_fixture(dir: &Path, remote: Option<&str>) -> PathBuf {
        let path = dir.join(".git/kagiroi/parallel-workspace.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let digest = remote.map(|url| hex::encode(Sha256::digest(url.as_bytes())));
        fs::write(&path, serde_json::to_vec(&serde_json::json!({
            "schema": "kagiroi.parallel_workspace.v1", "complete": true,
            "workspace": fs::canonicalize(dir).unwrap(),
            "compat_rootfs": {"copied": true, "input_contract": {
                "schema": "kagiroi.compat_rootfs.bootstrap_inputs.v1",
                "agent_workspace_remote_url": remote, "agent_workspace_remote_url_sha256": digest,
                "acceptance_eligible": false, "release_proof": false,
            }},
        })).unwrap()).unwrap();
        path
    }

    #[test]
    fn compat_rootfs_inherits_explicit_bootstrap_input_without_relaxing_url_match() {
        let dir = pinned_mac_rootfs_fixture();
        let remote = "https://example.invalid/kagiroi.git";
        rootfs_bootstrap_inputs_fixture(&dir, Some(remote));
        assert_eq!(
            super::resolve_compat_rootfs_remote_url(&dir, None)
                .unwrap()
                .as_deref(),
            Some(remote)
        );
        assert!(super::resolve_compat_rootfs_remote_url(&dir, Some(remote.into())).is_ok());
        assert!(
            super::resolve_compat_rootfs_remote_url(
                &dir,
                Some("https://example.invalid/other.git".into())
            )
            .is_err()
        );
        // The stamp has no say in selecting the expected URL.
        let (report, code) =
            super::compat_rootfs_freshness_report(&dir, None, Some(remote), false).unwrap();
        assert_eq!(code, 3);
        assert!(
            report["reasons"]
                .as_array()
                .unwrap()
                .iter()
                .any(|reason| reason == "agent_workspace_remote_url_changed")
        );
        write_current_rootfs_digest_and_stamp(&dir, Some(remote));
        let manifest = dir.join("dist/compat/rootfs.packages.txt");
        let mut body = fs::read_to_string(&manifest).unwrap();
        body.push_str(&format!("agent_workspace_git_seed=true\nagent_workspace_git_seed_release_proof=false\nagent_workspace_git_seed_direct_merge=false\nagent_workspace_git_seed_path=/workspace/kagiroi/.git/config\nagent_workspace_git_remote_url_sha256=sha256:{}\n", hex::encode(Sha256::digest(remote.as_bytes()))));
        fs::write(&manifest, body).unwrap();
        let files = [
            super::COMPAT_ROOTFS_CPIO,
            super::COMPAT_ROOTFS_SHA256,
            super::COMPAT_ROOTFS_INPUTS_STAMP,
            "dist/compat/rootfs.packages.txt",
            super::COMPAT_ROOTFS_BUILDER,
        ];
        let snapshot = || {
            files.map(|name| {
                (
                    fs::read(dir.join(name)).unwrap(),
                    fs::metadata(dir.join(name)).unwrap().modified().unwrap(),
                )
            })
        };
        let before = snapshot();
        let (report, code) =
            super::compat_rootfs_freshness_report(&dir, None, Some(remote), true).unwrap();
        assert_eq!(code, 0);
        assert_eq!(report["state"], "fresh");
        assert_eq!(
            report["materialize_argv"],
            serde_json::json!([
                "python3",
                super::COMPAT_ROOTFS_BUILDER,
                "--keep-cache",
                "--agent-workspace-remote-url",
                remote
            ])
        );
        assert_eq!(report["acceptance_eligible"], false);
        assert_eq!(snapshot(), before);
        fs::write(dir.join(super::COMPAT_ROOTFS_BUILDER), b"changed builder").unwrap();
        let (report, code) =
            super::compat_rootfs_freshness_report(&dir, None, Some(remote), false).unwrap();
        assert_eq!(code, 3);
        assert_eq!(report["reasons"], serde_json::json!(["builder_changed"]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compat_rootfs_bootstrap_input_rejects_foreign_identity_and_bad_digest() {
        let dir = pinned_mac_rootfs_fixture();
        let path = rootfs_bootstrap_inputs_fixture(&dir, None);
        assert_eq!(
            super::resolve_compat_rootfs_remote_url(&dir, None).unwrap(),
            None
        );
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        for pointer in [
            "/workspace",
            "/compat_rootfs/input_contract/agent_workspace_remote_url_sha256",
            "/compat_rootfs/input_contract/schema",
        ] {
            let mut bad = original.clone();
            *bad.pointer_mut(pointer).unwrap() = serde_json::json!("foreign");
            fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert!(
                super::resolve_compat_rootfs_remote_url(&dir, None).is_err(),
                "{pointer}"
            );
        }
        fs::remove_file(&path).unwrap();
        // Without a creator's input record, the stamp must not invent one.
        write_current_rootfs_digest_and_stamp(&dir, Some("https://example.invalid/kagiroi.git"));
        assert_eq!(
            super::resolve_compat_rootfs_remote_url(&dir, None).unwrap(),
            None
        );
        assert!(
            super::resolve_compat_rootfs_remote_url(
                &dir,
                Some("https://user:secret@example.invalid/kagiroi.git".into())
            )
            .is_err()
        );
        fs::remove_dir_all(dir).unwrap();
    }

    /// A rootfs cloned with its digest file and stamp stays current whatever
    /// its modification times; changed bytes or inputs make it stale.
    #[test]
    fn compat_rootfs_freshness_is_content_based_not_mtime_based() {
        let dir = pinned_mac_rootfs_fixture();
        set_modified(&dir.join(super::COMPAT_ROOTFS_BUILDER), 4_000_000_000);
        set_modified(&dir.join(super::COMPAT_ROOTFS_CPIO), 100);
        set_modified(&dir.join(super::COMPAT_ROOTFS_SHA256), 50);
        assert_eq!(
            super::compat_rootfs_staleness(&dir, None, None).unwrap(),
            Vec::<&str>::new()
        );
        // The builder records the URL it was given; another URL is stale.
        let remote = "https://example.invalid/kagiroi.git";
        let reasons = super::compat_rootfs_staleness(&dir, None, Some(remote)).unwrap();
        assert!(
            reasons.contains(&"agent_workspace_remote_url_changed"),
            "{reasons:?}"
        );
        // Different rootfs bytes under the same digest file and stamp.
        let cpio = dir.join(super::COMPAT_ROOTFS_CPIO);
        fs::write(&cpio, b"regenerated rootfs bytes").unwrap();
        let reasons = super::compat_rootfs_staleness(&dir, None, None).unwrap();
        assert!(
            reasons.contains(&"rootfs_sha256_file_mismatch"),
            "{reasons:?}"
        );
        assert!(
            reasons.contains(&"inputs_stamp_rootfs_mismatch"),
            "{reasons:?}"
        );
        write_current_rootfs_digest_and_stamp(&dir, None);
        assert!(
            super::compat_rootfs_staleness(&dir, None, None)
                .unwrap()
                .is_empty()
        );
        // A changed builder, or no stamp at all, is stale.
        fs::write(dir.join(super::COMPAT_ROOTFS_BUILDER), b"changed builder").unwrap();
        assert_eq!(
            super::compat_rootfs_staleness(&dir, None, None).unwrap(),
            vec!["builder_changed"]
        );
        fs::remove_file(dir.join(super::COMPAT_ROOTFS_INPUTS_STAMP)).unwrap();
        assert_eq!(
            super::compat_rootfs_staleness(&dir, None, None).unwrap(),
            vec!["inputs_stamp_missing"]
        );
        fs::remove_file(&cpio).unwrap();
        assert!(
            super::compat_rootfs_staleness(&dir, None, None)
                .unwrap()
                .contains(&"rootfs_missing")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn browser_build_reserves_large_images_and_the_wide_private_window() {
        use super::guest_memory_features;
        let arm = TargetArch::Aarch64;
        for codex in [false, true] {
            for workspace in [false, true] {
                assert_eq!(
                    guest_memory_features(arm, true, codex, workspace),
                    Some("aarch64-large-user-images,aarch64-wide-private-mmap")
                );
                for browser in [false, true] {
                    assert_eq!(
                        guest_memory_features(TargetArch::X86_64, browser, codex, workspace),
                        None
                    );
                }
            }
        }
        assert_eq!(guest_memory_features(arm, false, false, false), None);
        assert_eq!(
            guest_memory_features(arm, false, false, true),
            Some("aarch64-heap-160m")
        );
        for workspace in [false, true] {
            assert_eq!(
                guest_memory_features(arm, false, true, workspace),
                Some("aarch64-large-user-images")
            );
        }
    }

    #[test]
    fn windows_layout_distinguishes_multiprocess_chrome_from_smaller_guests() {
        use super::{WindowsLayout, windows_layout};
        let mut runtime = serde_json::json!({
            "schema": "kagiroi.windows.chrome_arm64.v1",
            "archive_sha256": "a".repeat(64),
        });
        assert_eq!(windows_layout(&runtime), WindowsLayout::Arm64Browser);
        runtime["wine_arm64"] = serde_json::json!({"wine64-pie": "b".repeat(64)});
        assert_eq!(windows_layout(&runtime), WindowsLayout::Arm64Chrome);
        runtime["browser"] = "chromium_snapshot".into();
        assert_eq!(windows_layout(&runtime), WindowsLayout::Arm64Browser);
        runtime["browser"] = "none".into();
        runtime["archive_sha256"] = serde_json::Value::Null;
        assert_eq!(windows_layout(&runtime), WindowsLayout::Arm64Browser);
        runtime["schema"] = "other".into();
        assert_eq!(windows_layout(&runtime), WindowsLayout::Standard);
    }

    fn rootfs_native_package_stamp_fixture(root: &Path, package: &Path, digest: &str) {
        let stamp_path = root.join(super::COMPAT_ROOTFS_INPUTS_STAMP);
        let mut stamp: serde_json::Value =
            serde_json::from_slice(&fs::read(&stamp_path).unwrap()).unwrap();
        stamp["codex_native_package_sha256"] = serde_json::json!(digest);
        fs::write(stamp_path, serde_json::to_vec(&stamp).unwrap()).unwrap();
        let manifest = root.join("dist/compat/rootfs.packages.txt");
        let mut text = fs::read_to_string(&manifest).unwrap();
        text.push_str(&format!(
            "codex_native_package={}\ncodex_native_package_sha256={digest}\n",
            package.display()
        ));
        fs::write(manifest, text).unwrap();
    }

    #[test]
    fn ordinary_rootfs_rejects_every_other_guest_image() {
        let dir = pinned_mac_rootfs_fixture();
        let path = dir.join(super::COMPAT_ROOTFS_INPUTS_STAMP);
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(
            super::compat_rootfs_staleness(&dir, None, None)
                .unwrap()
                .is_empty()
        );
        for (guest, inputs) in [
            (
                "windows_guest",
                serde_json::json!({"bundle_sha256": "local application"}),
            ),
            (
                "cpp_guest",
                serde_json::json!({"dawn_cpp.py": "a".repeat(64)}),
            ),
            ("x64_guest", serde_json::json!({"label": "sample"})),
            (
                "package_cli",
                serde_json::json!({"usr/bin/pkg": "a".repeat(64)}),
            ),
        ] {
            let mut stamp = original.clone();
            assert!(stamp.get(guest).is_none());
            stamp[guest] = inputs;
            fs::write(&path, serde_json::to_vec(&stamp).unwrap()).unwrap();
            assert_eq!(
                super::compat_rootfs_staleness(&dir, None, None).unwrap(),
                vec![format!("{guest}_inputs_changed")]
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compat_rootfs_native_package_directory_is_never_reused_or_built_in_flight() {
        for change in ["unchanged", "changed", "removed"] {
            let dir = pinned_mac_rootfs_fixture();
            let package = dir.join("native-package");
            fs::create_dir(&package).unwrap();
            fs::write(package.join("codex"), b"original directory payload").unwrap();
            // The builder's previous directory contract recorded no content identity.
            rootfs_native_package_stamp_fixture(&dir, &package, "directory");
            match change {
                "changed" => fs::write(package.join("codex"), b"different payload").unwrap(),
                "removed" => fs::remove_dir_all(&package).unwrap(),
                _ => {}
            }
            let rootfs = dir.join(super::COMPAT_ROOTFS_CPIO);
            let before = (
                fs::read(&rootfs).unwrap(),
                fs::metadata(&rootfs).unwrap().modified().unwrap(),
            );
            let query = super::compat_rootfs_freshness_report(&dir, Some(&package), None, true);
            assert!(
                query.as_ref().map_or(true, |(report, code)| *code != 0
                    && report["state"] != "fresh"),
                "{change}: {query:?}"
            );
            assert!(
                !super::compat_rootfs_manifest_has_codex_payload(&dir, &package),
                "{change}"
            );
            let rebuilds = std::cell::Cell::new(0);
            assert!(
                super::ensure_compat_rootfs_current_at(&dir, Some(&package), None, true, || {
                    rebuilds.set(rebuilds.get() + 1);
                    Ok(())
                })
                .is_err(),
                "{change}"
            );
            assert_eq!(rebuilds.get(), 0, "{change}");
            assert_eq!(
                (
                    fs::read(&rootfs).unwrap(),
                    fs::metadata(&rootfs).unwrap().modified().unwrap()
                ),
                before
            );
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn compat_rootfs_native_package_file_reuse_is_content_based() {
        let dir = pinned_mac_rootfs_fixture();
        let package = dir.join("native-package.tar");
        fs::write(&package, b"same archive payload").unwrap();
        rootfs_native_package_stamp_fixture(
            &dir,
            &package,
            &super::sha256_file_hex(&package).unwrap(),
        );
        set_modified(&dir.join(super::COMPAT_ROOTFS_BUILDER), 4_000_000_000);
        set_modified(&dir.join(super::COMPAT_ROOTFS_CPIO), 100);
        set_modified(&package, 50);
        let (report, code) =
            super::compat_rootfs_freshness_report(&dir, Some(&package), None, true).unwrap();
        assert_eq!(code, 0);
        assert_eq!(report["state"], "fresh");
        super::ensure_compat_rootfs_current_at(&dir, Some(&package), None, true, || {
            panic!("fresh file input never rebuilds")
        })
        .unwrap();
        fs::remove_file(&package).unwrap();
        assert!(super::compat_rootfs_expected_inputs(&dir, Some(&package), None).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    /// Inside a bound broker flight a stale rootfs fails typed and is never
    /// rebuilt; outside one it is rebuilt once; a current one is left alone.
    #[test]
    fn changing_an_installed_guest_service_invalidates_the_compat_image() {
        let dir = pinned_mac_rootfs_fixture();
        for service in super::GUEST_SERVICE_SOURCES {
            fs::write(dir.join(service), b"new service code").unwrap();
            assert_eq!(
                super::compat_rootfs_staleness(&dir, None, None).unwrap(),
                ["guest_services_changed"]
            );
            write_current_rootfs_digest_and_stamp(&dir, None);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stale_compat_rootfs_is_never_rebuilt_inside_a_bound_flight() {
        let dir = pinned_mac_rootfs_fixture();
        let rebuilds = std::cell::Cell::new(0);
        let rebuild = || {
            rebuilds.set(rebuilds.get() + 1);
            Ok(())
        };
        super::ensure_compat_rootfs_current_at(&dir, None, None, true, rebuild).unwrap();
        assert_eq!(rebuilds.get(), 0);
        fs::write(dir.join(super::COMPAT_ROOTFS_BUILDER), b"changed builder").unwrap();
        let before = fs::read(dir.join(super::COMPAT_ROOTFS_CPIO)).unwrap();
        let error =
            super::ensure_compat_rootfs_current_at(&dir, None, None, true, rebuild).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("COMPAT_ROOTFS_STALE_IN_BOUND_FLIGHT:"),
            "{error}"
        );
        assert_eq!(rebuilds.get(), 0);
        assert_eq!(
            fs::read(dir.join(super::COMPAT_ROOTFS_CPIO)).unwrap(),
            before
        );
        super::ensure_compat_rootfs_current_at(&dir, None, None, false, rebuild).unwrap();
        assert_eq!(rebuilds.get(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pinned_mac_rootfs_stale_rejects_before_codegen_or_builder_effect() {
        let dir = pinned_mac_rootfs_fixture();
        let builder = dir.join(super::COMPAT_ROOTFS_BUILDER);
        fs::write(&builder, b"must not execute (edited)").unwrap();
        let rootfs = dir.join(super::COMPAT_ROOTFS_CPIO);
        let before = fs::read(&rootfs).unwrap();
        let modified = fs::metadata(&rootfs).unwrap().modified().unwrap();
        let build_calls = std::cell::Cell::new(0);
        let error = super::with_preprovisioned_compat_rootfs_at(&dir, None, None, || {
            build_calls.set(build_calls.get() + 1);
            panic!("stale rootfs must not enter codegen/build operation");
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "MAC_GRAPHICS_ROOTFS_REQUIRES_PRIOR_PROVISION"
        );
        assert_eq!(build_calls.get(), 0);
        assert_eq!(fs::read(&rootfs).unwrap(), before);
        assert_eq!(fs::metadata(&rootfs).unwrap().modified().unwrap(), modified);
        assert_eq!(fs::read(builder).unwrap(), b"must not execute (edited)");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updater_seed_rejects_a_foreign_inventory_even_when_the_rootfs_digest_matches() {
        let dir = pinned_mac_rootfs_fixture();
        let path = dir.join(super::COMPAT_ROOTFS_INPUTS_STAMP);
        let mut stamp: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        stamp["self_host_s3"] = serde_json::json!({"tools/kagiroi_broker/src/lanes.rs":"stale"});
        fs::write(&path, serde_json::to_vec(&stamp).unwrap()).unwrap();
        let reason = super::require_current_updater_seed_at(&dir, None).unwrap_err();
        assert_eq!(
            reason.to_string(),
            "GUEST_UPDATER_SEED_STALE: self_host_s3_inputs_changed"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pinned_mac_rootfs_current_enters_build_once_without_reprovision() {
        let dir = pinned_mac_rootfs_fixture();
        let rootfs = dir.join(super::COMPAT_ROOTFS_CPIO);
        let before = fs::read(&rootfs).unwrap();
        let modified = fs::metadata(&rootfs).unwrap().modified().unwrap();
        let build_calls = std::cell::Cell::new(0);
        super::with_preprovisioned_compat_rootfs_at(&dir, None, None, || {
            build_calls.set(build_calls.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(build_calls.get(), 1);
        assert_eq!(fs::read(&rootfs).unwrap(), before);
        assert_eq!(fs::metadata(&rootfs).unwrap().modified().unwrap(), modified);
        assert_eq!(
            fs::read(dir.join(super::COMPAT_ROOTFS_BUILDER)).unwrap(),
            b"must not execute"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compat_rootfs_manifest_requires_each_marker() {
        let dir = unique_temp_dir("compat-rootfs-markers");
        let has = |check: fn(&Path) -> bool, markers: &[&str]| {
            let extra = markers.join("\n");
            write_compat_rootfs_manifest(
                &dir,
                &format!("release=bookworm\narch=arm64\n\n[extra]\n{extra}\n"),
            );
            check(&dir)
        };
        type Case<'a> = (fn(&Path) -> bool, &'a [&'a str]);
        let cases: [Case; 5] = [
            (
                compat_rootfs_manifest_has_guest_git_client,
                &[COMPAT_ROOTFS_GIT_CLIENT_MARKER],
            ),
            (
                compat_rootfs_manifest_has_guest_probe_tools,
                &[COMPAT_ROOTFS_PROBE_TOOLS_MARKER],
            ),
            (
                compat_rootfs_manifest_has_hosts,
                &[
                    COMPAT_ROOTFS_HOSTS_MARKER,
                    COMPAT_ROOTFS_HOSTS_NODENAME_MARKER,
                ],
            ),
            (
                compat_rootfs_manifest_has_nsswitch,
                &[
                    "linux_compat_nsswitch_hosts=files,dns",
                    "linux_compat_nsswitch_networks=files",
                ],
            ),
            (
                compat_rootfs_manifest_has_openssl_config,
                &[COMPAT_ROOTFS_OPENSSL_CONFIG_MARKER],
            ),
        ];
        for (check, markers) in cases {
            for present in 0..markers.len() {
                assert!(!has(check, &markers[..present]), "{markers:?} {present}");
            }
            assert!(has(check, markers), "{markers:?}");
        }
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn compat_rootfs_manifest_requires_digest_bound_ca_bundle() {
        let dir = unique_temp_dir("compat-rootfs-ca-bundle-marker");
        write_compat_rootfs_manifest(&dir, "release=bookworm\narch=arm64\n");

        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=sha256:6521748d754db210eca060bd464c42e7c4d64a915381a7fd05088a118871bf4d\nlinux_compat_ca_bundle_source_count=140\n{COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\n"
            ),
        );
        assert!(compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=sha256:abcd\nlinux_compat_ca_bundle_source_count=140\n{COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=directory\nlinux_compat_ca_bundle_source_count=140\n{COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=sha256:abcd\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=sha256:abcd\nlinux_compat_ca_bundle_source_count=140\n{COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\nlinux_compat_ca_bundle_release_proof=true\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_CA_CERTIFICATES_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_PATH_MARKER}\nlinux_compat_ca_bundle_sha256=sha256:abcd\nlinux_compat_ca_bundle_source_count=0\n{COMPAT_ROOTFS_CA_BUNDLE_RELEASE_PROOF_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_DIRECT_MERGE_MARKER}\n{COMPAT_ROOTFS_CA_BUNDLE_SECRET_MARKER}\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_ca_bundle(&dir));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn compat_rootfs_manifest_requires_agent_workspace_git_seed_digest() {
        let dir = unique_temp_dir("compat-rootfs-agent-workspace-git-seed");
        let remote = "https://github.com/converghub/Kagiroi.git";
        let digest = sha256_prefixed(remote.as_bytes());
        write_compat_rootfs_manifest(&dir, "release=bookworm\narch=arm64\n");

        assert!(!compat_rootfs_manifest_has_agent_workspace_git_seed(
            &dir, remote
        ));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_AGENT_WORKSPACE_GIT_SEED_MARKER}\nagent_workspace_git_seed_path=/workspace/kagiroi/.git/config\nagent_workspace_git_remote_url={remote}\nagent_workspace_git_remote_url_sha256={digest}\nagent_workspace_git_seed_release_proof=false\nagent_workspace_git_seed_direct_merge=false\n"
            ),
        );
        assert!(compat_rootfs_manifest_has_agent_workspace_git_seed(
            &dir, remote
        ));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\n{COMPAT_ROOTFS_AGENT_WORKSPACE_GIT_SEED_MARKER}\nagent_workspace_git_seed_path=/workspace/kagiroi/.git/config\nagent_workspace_git_remote_url={remote}\nagent_workspace_git_remote_url_sha256=sha256:0000\nagent_workspace_git_seed_release_proof=false\nagent_workspace_git_seed_direct_merge=false\n"
            ),
        );
        assert!(!compat_rootfs_manifest_has_agent_workspace_git_seed(
            &dir, remote
        ));

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn self_build_does_not_inherit_a_workspaces_git_seed() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        for seed in ["s1a", "s1b", "s2a", "s2b", "s3"] {
            assert_eq!(
                super::profile_workspace_remote_url(
                    root,
                    Some(seed),
                    Err(std::env::VarError::NotPresent),
                )
                .unwrap(),
                None
            );
            let error = super::profile_workspace_remote_url(
                root,
                Some(seed),
                Ok("https://github.com/user/project.git".into()),
            )
            .unwrap_err();
            assert!(error.to_string().contains("SELF_HOST_REMOTE_CONFLICT"));
        }
    }

    /// The same cases as test_an_origin_is_read_like_the_canonical_reader_reads_it
    /// of scripts/tests/kagiroi_parallel_workspace_test.py.
    #[test]
    fn a_github_ssh_origin_is_read_as_https_and_the_rule_stays() {
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../support/compat-rootfs-origin-cases.v1.json"
        ))
        .unwrap();
        let read = |origin: &str| {
            let address = super::github_ssh_as_https(origin).unwrap_or_else(|| origin.into());
            agent_workspace_git_remote_url_allowed(&address).then_some(address)
        };
        for (origin, address) in cases["read_as"].as_object().unwrap() {
            assert_eq!(read(origin).as_deref(), address.as_str(), "{origin:?}");
        }
        for origin in cases["refused"].as_array().unwrap() {
            assert_eq!(read(origin.as_str().unwrap()), None, "{origin:?}");
        }
        // An address that is not https is accepted as an origin only.
        for ssh in ["git@github.com:a/b.git", "ssh://git@github.com/a/b.git"] {
            assert!(!agent_workspace_git_remote_url_allowed(ssh));
        }
    }

    #[test]
    fn the_image_records_the_https_address_of_an_ssh_clone_and_none_without_an_origin() {
        let dir = unique_temp_dir("compat-rootfs-origin");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&dir)
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "{args:?}");
        };
        let read = |explicit| super::profile_workspace_remote_url(&dir, None, explicit);
        let unset = || Err(std::env::VarError::NotPresent);
        git(&["init", "--quiet"]);
        // A checkout made from a source archive has no origin.
        assert_eq!(read(unset()).unwrap(), None);
        git(&["remote", "add", "origin", "git@github.com:a/b.git"]);
        let https = "https://github.com/a/b.git";
        assert_eq!(read(unset()).unwrap().as_deref(), Some(https));

        git(&[
            "remote",
            "set-url",
            "origin",
            "https://name:hidden@github.com/a/b.git",
        ]);
        for refused in [read(unset()), read(Ok("git@github.com:a/b.git".into()))] {
            let message = refused.unwrap_err().to_string();
            assert!(message.starts_with("COMPAT_ROOTFS_REMOTE_URL_INVALID: "));
            assert!(message.contains("Set KAGIROI_AGENT_WORKSPACE_REMOTE_URL to "));
            assert!(!message.contains("hidden"), "{message}");
        }
        assert_eq!(read(Ok(https.into())).unwrap().as_deref(), Some(https));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn compat_rootfs_manifest_codex_payload_checks_package_digest() {
        let dir = unique_temp_dir("compat-rootfs-codex-payload");
        let package = dir.join("openai-codex.tgz");
        fs::write(&package, b"codex-package").expect("write codex package");
        let digest = hex::encode(Sha256::digest(b"codex-package"));
        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\ncodex_native_package={}\ncodex_native_package_sha256={digest}\n",
                package.display()
            ),
        );

        assert!(compat_rootfs_manifest_has_codex_payload(&dir, &package));

        write_compat_rootfs_manifest(
            &dir,
            &format!(
                "release=bookworm\narch=arm64\n\n[extra]\ncodex_native_package={}\ncodex_native_package_sha256=0000\n",
                package.display()
            ),
        );
        assert!(!compat_rootfs_manifest_has_codex_payload(&dir, &package));

        let _ = fs::remove_dir_all(dir);
    }

    fn signed_cache_fixture(arch: TargetArch) -> (Vec<u8>, String) {
        let (mut elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        if arch == TargetArch::X86_64 {
            elf[18..20].copy_from_slice(&object::elf::EM_X86_64.to_le_bytes());
        }
        super::kex::signed_kex_projection(Path::new("demo"), &elf, arch, 1).unwrap()
    }

    #[test]
    fn verify_kex_output_cas_accepts_matching_cas_copy() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path().join("gen");
        let cas_dir = out_dir.join("cas");
        fs::create_dir_all(&cas_dir).expect("create cas dir");

        let path = out_dir.join("demo.kex");
        for (arch, other) in [
            (TargetArch::Aarch64, TargetArch::X86_64),
            (TargetArch::X86_64, TargetArch::Aarch64),
        ] {
            let (bytes, digest) = signed_cache_fixture(arch);
            fs::write(&path, &bytes).unwrap();
            let prefix = &bytes[..bytes.len() - abi::kex_wire::KEX_SIG_LEN_ML_DSA_87 as usize];
            assert_eq!(digest, hex::encode(Sha256::digest(prefix)));
            assert_ne!(digest, hex::encode(Sha256::digest(&bytes)));
            fs::write(cas_dir.join(format!("{digest}.kex")), &bytes).unwrap();
            assert!(verify_kex_output_cas(&path, arch).unwrap());
            assert!(!verify_kex_output_cas(&path, other).unwrap());
        }
    }

    #[test]
    fn verify_kex_output_cas_rejects_missing_or_mismatched_copy() {
        let dir = tempfile::tempdir().unwrap();
        let out_dir = dir.path().join("gen");
        let cas_dir = out_dir.join("cas");
        fs::create_dir_all(&cas_dir).expect("create cas dir");

        let arch = TargetArch::Aarch64;
        let (mut bytes, digest) = signed_cache_fixture(arch);
        let path = out_dir.join("demo.kex");
        fs::write(&path, &bytes).unwrap();
        let cas = cas_dir.join(format!("{digest}.kex"));
        let hit = || verify_kex_output_cas(&path, arch).unwrap();
        assert!(!hit());
        let wrong_key = hex::encode(Sha256::digest(&bytes));
        fs::write(cas_dir.join(format!("{wrong_key}.kex")), &bytes).unwrap();
        assert!(
            !hit(),
            "a whole-file alias must not hide a missing CAS object"
        );
        fs::write(&cas, &bytes[..bytes.len() - 1]).unwrap();
        assert!(!hit(), "short CAS object");
        let mut extra = bytes.clone();
        extra.push(1);
        fs::write(&cas, extra).unwrap();
        assert!(!hit(), "trailing CAS bytes");
        *bytes.last_mut().unwrap() ^= 1;
        fs::write(&cas, &bytes).unwrap();
        assert!(!hit(), "same CAS key, different signature");
        fs::write(&path, &bytes).unwrap();
        assert!(!hit(), "two identical but invalid signatures");
        fs::write(&path, b"KEX1").unwrap();
        assert!(!hit(), "truncated head");
    }

    #[test]
    fn user_program_cache_tracks_guest_crates_and_excludes_generated_kex() {
        let root = tempfile::tempdir().unwrap();
        let inputs = [
            "crates/kagiroi_improvement_trial/src/lib.rs",
            "crates/kagiroi_pkg_format/src/lib.rs",
            "crates/kagiroi_pqc/src/lib.rs",
            "abi/src/kex_dev_ml_dsa_87.pub",
            "abi/src/kex_release_ml_dsa_87.spki",
            "crates/remoteops_auth_protocol/src/lib.rs",
            ".cargo/config.toml",
        ];
        for name in inputs.into_iter().chain(["gen/kex/cas/retained.kex"]) {
            let path = root.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"original").unwrap();
        }
        let files =
            collect_files_from_root(root.path(), &super::user_programs_input_roots()).unwrap();
        assert_eq!(files.len(), inputs.len());
        let original = fingerprint_inputs("guest", &files).unwrap();
        for name in inputs {
            let path = root.path().join(name);
            fs::write(&path, b"modified").unwrap();
            assert_ne!(
                fingerprint_inputs("guest", &files).unwrap(),
                original,
                "{name}"
            );
            fs::write(&path, b"original").unwrap();
        }
    }

    #[test]
    fn kernel_build_cache_binds_linux_compat_boot_producer_inputs() {
        let scratch = tempfile::tempdir().expect("fixture directory");
        let producer = scratch.path().join("libraryOS/linux_compat/build_support");
        fs::create_dir_all(&producer).unwrap();
        let inputs = ["boot_store.rs", "boot_archive.rs", "boot_index.rs"];
        for name in inputs {
            fs::write(producer.join(name), b"immutable producer v1").unwrap();
        }
        let files = super::kernel_fingerprint_input_files(scratch.path()).unwrap();
        assert_eq!(files.len(), inputs.len());
        assert!(
            inputs
                .into_iter()
                .all(|name| files.contains(&producer.join(name)))
        );
        let prior = fingerprint_inputs("kernel", &files).unwrap();
        // The source archive, its digest and native service ELF are not changed.
        fs::write(producer.join("boot_store.rs"), b"immutable producer v2").unwrap();
        assert_ne!(fingerprint_inputs("kernel", &files).unwrap(), prior);
    }

    #[test]
    fn build_cache_legacy_entry_without_output_fingerprints_misses_kernel() {
        let dir = unique_temp_dir("legacy-miss");
        let output = dir.join("kagiroi_kernel");
        fs::write(&output, b"kernel-v1").expect("write output");
        let entry = CacheEntry {
            fingerprint: "input-fp".to_string(),
            outputs: vec![output.display().to_string()],
            output_fingerprints: None,
            updated_unix_ms: 1,
        };

        assert!(
            !cache_entry_matches_outputs(
                &entry,
                "kernel",
                TargetArch::Aarch64,
                "input-fp",
                &[output]
            )
            .expect("legacy cache entry check")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn build_cache_rejects_replaced_kernel_output() {
        let dir = unique_temp_dir("output-replaced");
        let output = dir.join("kagiroi_kernel");
        fs::write(&output, b"kernel-v1").expect("write original output");
        let entry = CacheEntry {
            fingerprint: "input-fp".to_string(),
            outputs: vec![output.display().to_string()],
            output_fingerprints: Some(
                output_fingerprints_for(&[output.clone()]).expect("fingerprint original output"),
            ),
            updated_unix_ms: 1,
        };
        fs::write(&output, b"kernel-v2").expect("replace output");

        assert!(
            !cache_entry_matches_outputs(
                &entry,
                "kernel",
                TargetArch::Aarch64,
                "input-fp",
                &[output]
            )
            .expect("replaced output cache entry check")
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn uefi_image_has_one_canonical_location_without_mirrors() {
        use crate::paths::out_paths;
        // Each mirror was a full ~420 MiB copy rewritten on every
        // `ensure_fresh_uefi_image`; readers use only `out/images`.
        for arch in [TargetArch::Aarch64, TargetArch::X86_64] {
            let canonical = out_paths::out_uefi_path(arch);
            assert_eq!(
                canonical.parent(),
                Some(out_paths::resolve_images_dir().as_path())
            );
            for output in boot_outputs(arch, false) {
                assert_ne!(
                    output.parent(),
                    Some(out_paths::resolve_out_dir().as_path()),
                    "boot output must not be mirrored into out/: {}",
                    output.display()
                );
            }
        }
    }

    #[test]
    fn aarch64_boot_cache_outputs_bind_raw_projection() {
        let outputs = boot_outputs(TargetArch::Aarch64, false);
        assert!(
            outputs
                .iter()
                .any(|path| path.ends_with("uefi-aarch64.bin"))
        );
        assert!(
            !boot_outputs(TargetArch::X86_64, false)
                .iter()
                .any(|path| path.ends_with("uefi-aarch64.bin"))
        );

        let dir = unique_temp_dir("aarch64-raw-cache-output");
        let kernel = dir.join("kagiroi_kernel");
        let uefi = dir.join("uefi-aarch64.img");
        let raw = dir.join("uefi-aarch64.bin");
        fs::write(&kernel, b"kernel").expect("write kernel cache fixture");
        fs::write(&uefi, b"kernel").expect("write UEFI cache fixture");
        fs::write(&raw, b"raw-v1").expect("write raw cache fixture");
        let cache_outputs = vec![uefi, kernel, raw.clone()];
        let entry = CacheEntry {
            fingerprint: "boot-input-fp".to_string(),
            outputs: cache_outputs
                .iter()
                .map(|path| path.display().to_string())
                .collect(),
            output_fingerprints: Some(
                output_fingerprints_for(&cache_outputs).expect("fingerprint boot outputs"),
            ),
            updated_unix_ms: 1,
        };

        fs::write(&raw, b"raw-v2").expect("replace raw projection");
        assert!(
            !cache_entry_matches_outputs(
                &entry,
                "boot",
                TargetArch::Aarch64,
                "boot-input-fp",
                &cache_outputs
            )
            .expect("mutated raw must miss boot cache")
        );
        fs::remove_file(&raw).expect("remove raw projection");
        assert!(
            !cache_entry_matches_outputs(
                &entry,
                "boot",
                TargetArch::Aarch64,
                "boot-input-fp",
                &cache_outputs
            )
            .expect("missing raw must miss boot cache")
        );

        let _ = fs::remove_dir_all(dir);
    }

    const RAW_IMAGE_TEST_HOST: &str = "test-host";

    /// A toolchain sysroot with `tools` in `lib/rustlib/<host>/bin` and a
    /// `rustc` that answers the selection query with that sysroot.
    fn raw_image_toolchain_fixture(dir: &Path, tools: &[&str]) -> (PathBuf, PathBuf) {
        let sysroot = dir.join("toolchain");
        let host = sysroot
            .join("lib")
            .join("rustlib")
            .join(RAW_IMAGE_TEST_HOST);
        let bin = host.join("bin");
        fs::create_dir_all(&bin).expect("create fixture toolchain");
        for directory in [
            sysroot.clone(),
            sysroot.join("lib"),
            sysroot.join("lib").join("rustlib"),
            host,
            bin.clone(),
        ] {
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o755))
                .expect("fixture toolchain directory mode");
        }
        for tool in tools {
            write_executable_script(&bin.join(tool), "#!/bin/sh\nexit 0\n");
        }
        let rustc = dir.join("rustc-fixture");
        write_executable_script(
            &rustc,
            &format!(
                "#!/bin/sh\n[ \"$*\" = \"--print sysroot --print host-tuple\" ] || exit 64\nprintf '%s\\n%s\\n' '{}' '{RAW_IMAGE_TEST_HOST}'\n",
                sysroot.display()
            ),
        );
        (rustc, bin)
    }

    #[test]
    fn raw_image_objcopy_resolves_only_from_the_selected_toolchain_sysroot() {
        let dir = unique_temp_dir("raw-objcopy-found");
        let (rustc, bin) = raw_image_toolchain_fixture(&dir, &["llvm-objcopy", "rust-objcopy"]);
        let bin = fs::canonicalize(&bin).expect("canonical fixture bin");

        let (resolution, tool) = resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir);
        let tool = tool.expect("the toolchain objcopy resolves");
        assert_eq!(tool.path, bin.join("llvm-objcopy"));
        assert_eq!(resolution["method"], "selected_rust_toolchain_sysroot");
        assert_eq!(resolution["path_lookup"], false);
        assert_eq!(
            resolution["query"]["argv"],
            serde_json::json!([
                rustc.display().to_string(),
                "--print",
                "sysroot",
                "--print",
                "host-tuple"
            ])
        );
        assert_eq!(resolution["query"]["exit_status"]["success"], true);
        assert_eq!(resolution["host"], RAW_IMAGE_TEST_HOST);
        assert_eq!(resolution["tool_dir"], bin.display().to_string());
        assert_eq!(
            resolution["resolved"],
            bin.join("llvm-objcopy").display().to_string()
        );
        assert_eq!(resolution["candidates"][0]["state"], "selected");
        assert_eq!(resolution["failure"], serde_json::Value::Null);

        // The other name the same component installs, in the same directory.
        fs::remove_file(bin.join("llvm-objcopy")).expect("remove llvm-objcopy");
        let (resolution, tool) = resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir);
        assert_eq!(
            tool.expect("rust-objcopy resolves").path,
            bin.join("rust-objcopy")
        );
        assert_eq!(resolution["candidates"][0]["state"], "missing");
        assert_eq!(resolution["candidates"][1]["state"], "selected");

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn raw_image_objcopy_absence_is_a_typed_failure_naming_what_was_looked_for() {
        let dir = unique_temp_dir("raw-objcopy-missing");
        let (rustc, bin) = raw_image_toolchain_fixture(&dir, &[]);
        let bin = fs::canonicalize(&bin).expect("canonical fixture bin");
        let (resolution, tool) = resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir);
        let failure = tool.expect_err("no objcopy in the toolchain");
        assert_eq!(failure.failure, "objcopy_missing");
        assert!(failure.detail.contains(&bin.display().to_string()));
        assert!(failure.detail.contains("llvm-objcopy"));
        assert!(failure.detail.contains("rust-objcopy"));
        assert_eq!(resolution["failure"], "objcopy_missing");
        assert_eq!(resolution["candidates"][0]["state"], "missing");
        assert_eq!(resolution["candidates"][1]["state"], "missing");

        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let source = dir.join("uefi-aarch64.img");
        fs::write(&source, elf).expect("write source ELF");
        let raw = dir.join("images").join("uefi-aarch64.bin");
        let error = run_aarch64_raw_kernel_image_step_with(&source, &raw, resolution, Err(failure))
            .expect_err("an unavailable objcopy fails the step");
        let step = aarch64_raw_kernel_image_step_failure(&error).expect("typed step failure");
        assert_eq!(step.reason, AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE);
        assert_eq!(step.record["schema"], AARCH64_RAW_KERNEL_IMAGE_STEP_SCHEMA);
        assert_eq!(step.record["status"], "failed");
        assert_eq!(
            step.record["blocking_reason"],
            AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_UNAVAILABLE
        );
        assert_eq!(step.record["tool_execution"], serde_json::Value::Null);
        assert_eq!(step.record["tool_resolution"]["failure"], "objcopy_missing");
        assert!(
            step.record["error_chain"][0]
                .as_str()
                .is_some_and(|cause| cause.starts_with("objcopy_missing: "))
        );
        assert!(!raw.exists());

        // A failing selection query names the query, its status and stderr.
        let failing_rustc = dir.join("rustc-failing");
        write_executable_script(
            &failing_rustc,
            "#!/bin/sh\necho 'toolchain not installed' >&2\nexit 3\n",
        );
        let (resolution, tool) = resolve_raw_kernel_image_objcopy(failing_rustc.as_os_str(), &dir);
        assert_eq!(
            tool.expect_err("the query fails").failure,
            "rust_toolchain_query_failed"
        );
        assert_eq!(resolution["query"]["exit_status"]["code"], 3);
        assert_eq!(resolution["query"]["stderr"], "toolchain not installed");
        assert_eq!(resolution["sysroot"], serde_json::Value::Null);

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn raw_image_objcopy_with_an_untrusted_identity_is_refused_not_skipped() {
        let dir = unique_temp_dir("raw-objcopy-identity");
        let (rustc, bin) = raw_image_toolchain_fixture(&dir, &["llvm-objcopy", "rust-objcopy"]);
        let llvm = bin.join("llvm-objcopy");
        let refused = || {
            resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir)
                .1
                .expect_err("an untrusted objcopy is refused")
                .failure
        };

        // The trusted second name never replaces a present but untrusted first one.
        fs::set_permissions(&llvm, fs::Permissions::from_mode(0o770)).expect("group writable");
        assert_eq!(refused(), "objcopy_identity_invalid");
        fs::set_permissions(&llvm, fs::Permissions::from_mode(0o600)).expect("not executable");
        assert_eq!(refused(), "objcopy_identity_invalid");
        fs::remove_file(&llvm).expect("remove llvm-objcopy");
        symlink(bin.join("rust-objcopy"), &llvm).expect("symlink objcopy");
        assert_eq!(refused(), "objcopy_identity_invalid");
        fs::remove_file(&llvm).expect("remove objcopy symlink");

        fs::set_permissions(&bin, fs::Permissions::from_mode(0o777)).expect("world writable");
        assert_eq!(refused(), "objcopy_directory_identity_invalid");
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).expect("restore mode");
        assert!(
            resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir)
                .1
                .is_ok()
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn failing_raw_image_step_records_tool_argv_exit_status_and_cause_chain() {
        let dir = unique_temp_dir("raw-objcopy-failing");
        let (rustc, bin) = raw_image_toolchain_fixture(&dir, &[]);
        write_executable_script(
            &bin.join("llvm-objcopy"),
            "#!/bin/sh\necho 'objcopy: input is truncated' >&2\nexit 9\n",
        );
        let (elf, _) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        let source = dir.join("uefi-aarch64.img");
        let raw = dir.join("uefi-aarch64.bin");
        fs::write(&source, elf).expect("write source ELF");
        fs::write(&raw, b"old-projection").expect("write old raw");

        let (resolution, tool) = resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir);
        let tool_path = tool.as_ref().expect("objcopy resolves").path.clone();
        let error = run_aarch64_raw_kernel_image_step_with(&source, &raw, resolution, tool)
            .expect_err("a failed objcopy must not publish")
            .context("build boot image for autogenesis profile qemu-aarch64-virt");
        let step = aarch64_raw_kernel_image_step_failure(&error)
            .expect("the typed step failure survives the caller's context");
        assert_eq!(step.reason, AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED);
        let execution = &step.record["tool_execution"];
        assert_eq!(execution["tool"], tool_path.display().to_string());
        let argv = execution["argv"].as_array().expect("argv");
        assert_eq!(argv.len(), 5);
        assert_eq!(
            argv[..4],
            [
                serde_json::json!(tool_path.display().to_string()),
                serde_json::json!("-O"),
                serde_json::json!("binary"),
                serde_json::json!(source.display().to_string()),
            ]
        );
        assert!(argv[4].as_str().is_some_and(|staging| {
            staging.starts_with(&dir.join(".uefi-aarch64.bin.").display().to_string())
        }));
        assert_eq!(execution["exit_status"]["code"], 9);
        assert_eq!(execution["exit_status"]["success"], false);
        assert_eq!(execution["stderr"], "objcopy: input is truncated");
        assert_eq!(execution["tool_identity_unchanged"], true);
        assert!(step.record["error_chain"][0].as_str().is_some_and(|cause| {
            cause.contains("exited with") && cause.contains("objcopy: input is truncated")
        }));
        let rendered = format!("{error:#}");
        assert!(rendered.starts_with(
            "build boot image for autogenesis profile qemu-aarch64-virt: AARCH64_RAW_KERNEL_IMAGE_OBJCOPY_FAILED: "
        ));
        assert!(rendered.contains("objcopy: input is truncated"));
        assert_eq!(
            fs::read(&raw).expect("read preserved raw"),
            b"old-projection"
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn aarch64_raw_projection_is_verified_before_atomic_publish() {
        let dir = unique_temp_dir("aarch64-raw-atomic");
        let (rustc, bin) = raw_image_toolchain_fixture(&dir, &[]);
        let tool = bin.join("llvm-objcopy");
        let source = dir.join("uefi-aarch64.img");
        let raw = dir.join("uefi-aarch64.bin");
        let expected = dir.join("expected-projection.bin");
        let (elf, projection) =
            crate::qemu::run::strict_no_build_raw_projection_tests::synthetic_aarch64_elf();
        fs::write(&source, &elf).expect("write valid source ELF");
        fs::write(&raw, b"old-projection").expect("write old raw");
        fs::write(&expected, &projection).expect("write expected projection");
        let step = || {
            let (resolution, tool) = resolve_raw_kernel_image_objcopy(rustc.as_os_str(), &dir);
            run_aarch64_raw_kernel_image_step_with(&source, &raw, resolution, tool)
        };

        write_executable_script(
            &tool,
            "#!/bin/sh\nset -eu\nprintf 'wrong-projection' > \"$4\"\n",
        );
        let invalid = step().expect_err("wrong projection must not publish");
        let failure = aarch64_raw_kernel_image_step_failure(&invalid).expect("typed step failure");
        assert_eq!(failure.reason, AARCH64_RAW_KERNEL_IMAGE_PROJECTION_INVALID);
        assert_eq!(
            failure.record["tool_execution"]["exit_status"]["success"],
            true
        );
        assert!(format!("{invalid:#}").contains("exact projection verification"));
        assert_eq!(
            fs::read(&raw).expect("read preserved raw"),
            b"old-projection"
        );

        write_executable_script(
            &tool,
            &format!(
                "#!/bin/sh\nset -eu\ncat '{}' > \"$4\"\n",
                expected.display()
            ),
        );
        let (published, record) = step().expect("the exact projection publishes");
        assert_eq!(published, raw);
        assert_eq!(fs::read(&raw).expect("read published raw"), projection);
        assert_eq!(
            record["kernel_elf_sha256"],
            hex::encode(Sha256::digest(&elf))
        );
        assert_eq!(
            record["raw_kernel_sha256"],
            hex::encode(Sha256::digest(&projection))
        );
        assert_eq!(record["status"], "succeeded");
        assert_eq!(record["blocking_reason"], "not_applicable");
        assert_eq!(
            record["tool_execution"]["tool"],
            fs::canonicalize(&tool)
                .expect("canonical tool")
                .display()
                .to_string()
        );
        assert_eq!(record["tool_execution"]["exit_status"]["code"], 0);
        assert_eq!(record["error_chain"], serde_json::json!([]));
        fs::write(&raw, b"old-projection").expect("restore old raw");

        let staging = prepare_aarch64_raw_image_staging(&raw).expect("prepare staging");
        fs::write(staging.path(), b"verified-projection").expect("write verified staging");
        publish_aarch64_raw_image(staging, &raw).expect("atomic publish");
        assert_eq!(
            fs::read(&raw).expect("read published raw"),
            b"verified-projection"
        );
        assert!(
            fs::read_dir(&dir)
                .expect("read temp dir")
                .filter_map(Result::ok)
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".uefi-aarch64.bin."))
        );

        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn build_cache_keeps_user_program_kex_cas_validation_on_digest_hit() {
        let dir = unique_temp_dir("digest-cas");
        let out_dir = dir.join("gen");
        let cas_dir = out_dir.join("cas");
        fs::create_dir_all(&cas_dir).expect("create cas dir");
        let arch = TargetArch::Aarch64;
        let (bytes, digest) = signed_cache_fixture(arch);
        let output = out_dir.join("demo.kex");
        fs::write(&output, &bytes).expect("write kex output");
        let cas_path = cas_dir.join(format!("{digest}.kex"));
        fs::write(&cas_path, bytes).expect("write cas kex");
        let entry = CacheEntry {
            fingerprint: "input-fp".to_string(),
            outputs: vec![output.display().to_string()],
            output_fingerprints: Some(
                output_fingerprints_for(&[output.clone()]).expect("fingerprint kex output"),
            ),
            updated_unix_ms: 1,
        };

        assert!(
            cache_entry_matches_outputs(
                &entry,
                "user-programs",
                arch,
                "input-fp",
                &[output.clone()]
            )
            .expect("matching digest and cas should hit")
        );

        fs::remove_file(cas_path).expect("remove cas kex");
        assert!(
            !cache_entry_matches_outputs(&entry, "user-programs", arch, "input-fp", &[output])
                .expect("missing cas should miss")
        );

        let _ = fs::remove_dir_all(dir);
    }
}

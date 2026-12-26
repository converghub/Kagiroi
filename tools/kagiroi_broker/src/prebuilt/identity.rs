//! PrebuiltXtaskInputIdentityV1 (Issue #195 PR2c review): what a prebuilt
//! xtask build actually read, as a checkout-relative manifest that another
//! checkout hashes in place.
//!
//! The producer derives the manifest after its successful build
//! ([`producer_manifest`]) from Cargo's own dep-info of the executable
//! (`out/cargo/<profile>/xtask.d`: every source and `include_*!` file of the
//! workspace packages in the graph and every `rerun-if-changed` path), plus
//! * `Cargo.lock` (registry packages are fixed by its checksums; Cargo does
//!   not list their files) and `rust-toolchain(.toml)`;
//! * the `Cargo.toml` of every package directory those files belong to and
//!   the workspace root's;
//! * every tracked file of a workspace package that has a build script (a
//!   build script may read files it does not declare);
//! * the names of the environment variables rustc recorded as read
//!   (`# env-dep:` in the units' dep-info), except those Cargo derives from
//!   the manifests; the location variables (`CARGO_MANIFEST_DIR`,
//!   `CARGO_MANIFEST_PATH`, `OUT_DIR`) are listed apart: the executable
//!   embeds the producer checkout's path through them. Only the units of
//!   this build are read ([`producer_units`]): the bin unit whose output is
//!   the executable and every unit its Cargo fingerprints depend on, never
//!   another unit that shares the target directory (a `cargo test` unit).
//!
//! [`digest`] hashes that manifest in a checkout: the content of each file
//! (absent is a value), the Cargo configuration files Cargo would read there
//! (`.cargo/config(.toml)` in the checkout and each ancestor, and
//! `$CARGO_HOME/config(.toml)`), and the digests of the listed variables'
//! values in the given environment. A configuration with `include` cannot be
//! observed exactly and makes the build unshareable. The digest, the toolchain
//! observation and the semantic env digest form the origin key: a consumer
//! at another commit whose checkout hashes to the same digest is a hit; any
//! listed difference is a miss. The conventional `build.rs` of every listed
//! package is hashed even where it is absent, so adding one is a miss. A
//! file the manifest does not list cannot
//! enter the build without changing a listed one (a `mod`, `#[path]` or
//! `include_*!` site, a manifest, a build script package), except an
//! undeclared read outside a package with a build script, which Cargo's own
//! freshness does not track either.
//!
//! Diagnostic records only: no acceptance, release proof or direct merge.

use super::{Profile, ToolKind};
use crate::envscan::{self, Env};
use crate::{fsio, gitio::Git, protected_data as data};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const CONTRACT: &str = "BuildFlightBrokerV1.PrebuiltXtaskInputIdentityV1";
pub const VERSION: u64 = 1;
const MAX_DEPINFO: usize = 16 << 20;
const MAX_FILES: usize = 50_000;
const MAX_CONFIG: usize = 1 << 20;
/// Per-unit variables Cargo sets from the manifests and the target.
const CARGO_UNIT_PREFIXES: &[&str] = &["CARGO_PKG_", "CARGO_CFG_", "CARGO_BIN_EXE_"];
const CARGO_UNIT: &[&str] = &[
    "CARGO",
    "CARGO_CRATE_NAME",
    "CARGO_BIN_NAME",
    "CARGO_PRIMARY_PACKAGE",
    "CARGO_TARGET_TMPDIR",
    "CARGO_RUSTC_CURRENT_DIR",
    "CARGO_MANIFEST_LINKS",
    "CARGO_ENCODED_RUSTFLAGS",
];
/// Per-unit variables whose value is a path in the producer checkout.
const LOCATION: &[&str] = &["CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH", "OUT_DIR"];
/// Location variables whose value code may use at run time to reach files
/// (`Path::new(env!("CARGO_MANIFEST_DIR"))`): a placed executable would reach
/// the producer checkout instead of its own. The real-Task e2e of the PR2c
/// review showed it: a placed xtask computed the producer lane's source
/// generation (DEVELOPMENT_CYCLE_BROKER_SOURCE_GENERATION_MISMATCH). `OUT_DIR`
/// is read at compile time by `include!` of generated sources and stays
/// recorded. A build that reads these is not shared.
const RUNTIME_LOCATION: &[&str] = &["CARGO_MANIFEST_DIR", "CARGO_MANIFEST_PATH"];
const FIXED_OPTIONAL: &[&str] = &["rust-toolchain.toml", "rust-toolchain"];
const MANIFEST_KEYS: &[&str] = &[
    "contract",
    "version",
    "profile",
    "depinfo",
    "depinfo_files",
    "package_manifests",
    "fixed_files",
    "build_script_packages",
    "env",
    "location_env",
];

/// A manifest and its digest in the checkout that computed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputIdentity {
    /// `sha256:` of the hashed manifest ([`digest`]).
    pub digest: String,
    pub manifest: Value,
}
impl InputIdentity {
    pub fn value(&self) -> Value {
        json!({"digest": self.digest, "manifest": self.manifest})
    }
    pub fn from_value(value: &Value) -> Result<Self, &'static str> {
        if !super::keys(value, &["digest", "manifest"]) {
            return Err("input_identity_fields");
        }
        let digest = value["digest"]
            .as_str()
            .filter(|d| super::inputs::digest_text(d))
            .ok_or("input_identity_digest")?;
        validate_manifest(&value["manifest"])?;
        Ok(Self {
            digest: digest.into(),
            manifest: value["manifest"].clone(),
        })
    }
}

fn manifest_version(profile: Profile) -> u64 {
    match profile.tool() {
        ToolKind::Xtask => VERSION,
        ToolKind::DevController => 2,
        ToolKind::BrokerEntry => 3,
    }
}

fn profile_name(profile: Profile) -> &'static str {
    profile.name()
}
/// The dep-info Cargo writes beside the profile's executable.
pub fn depinfo_path(profile: Profile) -> String {
    format!("{}.d", profile.binary())
}

/// A checkout-relative path: no empty, `.` or `..` component, no NUL.
pub(super) fn relative_text(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 4096
        && !text.starts_with('/')
        && !text.contains('\0')
        && text
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}
fn string_list(value: &Value, item: impl Fn(&str) -> bool) -> bool {
    value.as_array().is_some_and(|items| {
        let texts: Vec<&str> = items.iter().filter_map(Value::as_str).collect();
        texts.len() == items.len()
            && texts.iter().all(|t| item(t))
            && texts.windows(2).all(|w| w[0] < w[1])
    })
}
fn env_name(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 256
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub fn validate_manifest(manifest: &Value) -> Result<(), &'static str> {
    // The v1 xtask family remains in use by heavy workers. Controller
    // identity is explicit v2 and cannot consume a v1 xtask manifest.
    let tool = match manifest.get("tool_kind") {
        None => ToolKind::Xtask,
        Some(value) => match ToolKind::from_recorded(value) {
            Some(tool) if tool != ToolKind::Xtask => tool,
            _ => return Err("input_manifest_tool_kind"),
        },
    };
    let profile = Profile::from_parts(tool.name(), manifest["profile"].as_str().unwrap_or(""))
        .ok_or("input_manifest_profile")?;
    let keys = if profile.tool() != ToolKind::Xtask {
        [MANIFEST_KEYS, &["tool_kind"]].concat()
    } else {
        MANIFEST_KEYS.to_vec()
    };
    let ok = super::keys(manifest, &keys)
        && manifest["contract"] == CONTRACT
        && manifest["version"] == manifest_version(profile)
        && manifest["depinfo"] == depinfo_path(profile)
        && string_list(&manifest["depinfo_files"], relative_text)
        && string_list(&manifest["package_manifests"], |t| {
            relative_text(t) && (t == "Cargo.toml" || t.ends_with("/Cargo.toml"))
        })
        && string_list(&manifest["fixed_files"], relative_text)
        && string_list(&manifest["build_script_packages"], |t| {
            t.is_empty() || relative_text(t)
        })
        && string_list(&manifest["env"], env_name)
        && string_list(&manifest["location_env"], env_name)
        && manifest["depinfo_files"]
            .as_array()
            .is_some_and(|files| !files.is_empty() && files.len() <= MAX_FILES);
    if ok { Ok(()) } else { Err("input_manifest") }
}

/// The paths of the first rule of a Make-style dep-info (`target: deps...`),
/// with `\ ` unescaped.
fn depinfo_paths(bytes: &[u8]) -> Result<Vec<String>, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "depinfo_not_utf8".to_string())?;
    let line = text.lines().next().ok_or("depinfo_empty")?;
    let split = line.find(": ").ok_or("depinfo_rule")?;
    let mut paths = Vec::new();
    let mut current = String::new();
    let mut chars = line[split + 2..].chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&' ') => {
                current.push(' ');
                chars.next();
            }
            ' ' => {
                if !current.is_empty() {
                    paths.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        paths.push(current);
    }
    if paths.is_empty() {
        return Err("depinfo_no_inputs".into());
    }
    Ok(paths)
}

/// The checkout-relative files a dep-info names, each inside `root` after
/// resolving `..` and links. Any other path makes the build unshareable.
pub fn depinfo_files(root: &Path, bytes: &[u8]) -> Result<Vec<String>, String> {
    let mut files = BTreeSet::new();
    for raw in depinfo_paths(bytes)? {
        // Lexical only, so that the preserved dep-info gives the same list
        // after the producer checkout is gone; [`digest`] resolves links and
        // refuses one that leaves the checkout.
        let lexical =
            data::normalized(Path::new(&raw)).map_err(|_| format!("input_path_invalid:{raw}"))?;
        let relative = lexical
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|t| relative_text(t))
            .ok_or_else(|| format!("input_outside_checkout:{raw}"))?;
        files.insert(relative.to_string());
    }
    if files.len() > MAX_FILES {
        return Err("input_files_exceeded".into());
    }
    Ok(files.into_iter().collect())
}

/// One `O_NOFOLLOW | O_NONBLOCK` open of a regular file of this uid with one
/// link, read to at most `maximum` bytes (`fsio::stable_read`).
fn read_bounded(path: &Path, maximum: usize) -> Result<Vec<u8>, String> {
    fsio::stable_read(path, maximum, &[1], None)
        .map_err(|e| format!("input_unreadable:{}:{e}", path.display()))
}

/// The manifest a producer derives from its own successful build in `root`
/// (canonical). `Err` is a typed reason: the build is not shared.
pub fn producer_manifest(root: &Path, profile: Profile) -> Result<Value, String> {
    let depinfo = depinfo_path(profile);
    let bytes = read_bounded(&root.join(&depinfo), MAX_DEPINFO)?;
    let files = depinfo_files(root, &bytes)?;
    let mut manifests = BTreeSet::new();
    let mut packages = BTreeSet::new();
    for file in &files {
        let mut dir = Path::new(file).parent();
        while let Some(current) = dir {
            let candidate = current.join("Cargo.toml");
            if root.join(&candidate).is_file() {
                let text = candidate.to_str().unwrap_or_default().to_string();
                if manifests.insert(text) {
                    // A manifest that cannot be read is a refusal, not an
                    // empty manifest without a `build =` key.
                    let toml = read_bounded(&root.join(&candidate), MAX_CONFIG)?;
                    let toml = String::from_utf8(toml)
                        .map_err(|_| format!("input_not_utf8:{}", candidate.display()))?;
                    if root.join(current).join("build.rs").is_file()
                        || toml.lines().any(|l| l.trim_start().starts_with("build ="))
                        || toml.lines().any(|l| l.trim_start().starts_with("build="))
                    {
                        packages.insert(current.to_str().unwrap_or_default().to_string());
                    }
                }
                break;
            }
            dir = current.parent();
        }
    }
    manifests.insert("Cargo.toml".to_string());
    if !root.join("Cargo.lock").is_file() {
        return Err("input_cargo_lock_missing".into());
    }
    let mut fixed = vec!["Cargo.lock".to_string()];
    fixed.extend(
        FIXED_OPTIONAL
            .iter()
            .filter(|name| fsio::lexists(&root.join(name)))
            .map(|name| name.to_string()),
    );
    fixed.sort();
    let (env, location) = env_deps(root, profile)?;
    let mut manifest = json!({
        "contract": CONTRACT,
        "version": manifest_version(profile),
        "profile": profile_name(profile),
        "depinfo": depinfo,
        "depinfo_files": files,
        "package_manifests": manifests,
        "fixed_files": fixed,
        "build_script_packages": packages,
        "env": env,
        "location_env": location,
    });
    if profile.tool() != ToolKind::Xtask {
        manifest["tool_kind"] = json!(profile.tool().name());
    }
    validate_manifest(&manifest).map_err(String::from)?;
    Ok(manifest)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum UnitLayout {
    Legacy,
    PerUnit,
}

/// A record and its JSON companion. Cargo's `deps` references use the
/// fingerprint hash stored inside the record, not the unit directory hash.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Unit {
    /// The Cargo profile directory holding the unit's record and outputs:
    /// the executable's own, or (BrokerEntry, built with `--target`) the
    /// host directory of its build scripts and proc macros.
    base: PathBuf,
    dir: String,
    file: String,
    layout: UnitLayout,
}

impl Unit {
    fn fingerprint(&self) -> PathBuf {
        let directory = match self.layout {
            UnitLayout::Legacy => self.base.join(".fingerprint").join(&self.dir),
            UnitLayout::PerUnit => self.base.join("build").join(&self.dir).join("fingerprint"),
        };
        directory.join(format!("{}.json", self.file))
    }

    fn outputs(&self, name: &str, extension: &str) -> Result<Vec<PathBuf>, String> {
        let name = name.replace('-', "_");
        match self.layout {
            UnitLayout::Legacy => {
                let (_, hash) = self
                    .dir
                    .rsplit_once('-')
                    .ok_or_else(|| format!("input_unit_name_invalid:{}/{}", self.dir, self.file))?;
                Ok(vec![
                    self.base
                        .join("deps")
                        .join(format!("{name}-{hash}{extension}")),
                ])
            }
            UnitLayout::PerUnit => {
                let output = self.base.join("build").join(&self.dir).join("out");
                let (_, hash) = self.dir.split_once('/').ok_or("input_unit_name_invalid")?;
                Ok(vec![
                    output.join(format!("{name}{extension}")),
                    output.join(format!("{name}-{hash}{extension}")),
                ])
            }
        }
    }
}

fn unreadable_units(error: std::io::Error) -> String {
    format!("input_units_unreadable:{error}")
}

fn optional_directory(path: &Path) -> Result<Option<fs::ReadDir>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => fs::read_dir(path).map(Some).map_err(unreadable_units),
        Ok(_) => Err(format!("input_unit_directory_invalid:{}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(unreadable_units(error)),
    }
}

fn unit_entries(base: &Path) -> Result<Vec<(UnitLayout, String, PathBuf)>, String> {
    let mut directories = Vec::new();
    for entry in optional_directory(&base.join(".fingerprint"))?
        .into_iter()
        .flatten()
    {
        let entry = entry.map_err(unreadable_units)?;
        if !entry.file_type().map_err(unreadable_units)?.is_dir() {
            continue;
        }
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "input_unit_name_invalid")?;
        directories.push((UnitLayout::Legacy, name, entry.path()));
    }
    for package in optional_directory(&base.join("build"))?
        .into_iter()
        .flatten()
    {
        let package = package.map_err(unreadable_units)?;
        if !package.file_type().map_err(unreadable_units)?.is_dir() {
            continue;
        }
        let name = package
            .file_name()
            .into_string()
            .map_err(|_| "input_unit_name_invalid")?;
        for unit in fs::read_dir(package.path()).map_err(unreadable_units)? {
            let unit = unit.map_err(unreadable_units)?;
            let hash = unit
                .file_name()
                .into_string()
                .map_err(|_| "input_unit_name_invalid")?;
            if hash.len() != 16
                || !hash.bytes().all(|byte| byte.is_ascii_hexdigit())
                || !unit.file_type().map_err(unreadable_units)?.is_dir()
            {
                continue;
            }
            let path = unit.path().join("fingerprint");
            if optional_directory(&path)?.is_some() {
                directories.push((UnitLayout::PerUnit, format!("{name}/{hash}"), path));
            }
        }
    }
    if directories.len() > MAX_FILES {
        return Err("input_units_exceeded".into());
    }
    Ok(directories)
}

fn regular_output(path: &Path) -> Result<Option<fs::Metadata>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable_units(error)),
    };
    if !metadata.is_file() || fs::canonicalize(path).map_err(unreadable_units)? != path {
        return Err(format!("input_unit_output_invalid:{}", path.display()));
    }
    Ok(Some(metadata))
}

/// The rustc dep-info of every unit of the build that
/// produced the profile's executable (Cargo target directory `out/cargo`),
/// from Cargo's own unit records, bound to the executable actually produced:
/// * the bin unit is the one whose legacy or per-unit output has
///   exactly the bytes of the executable (exactly one such unit; never the
///   package name or a file time alone);
/// * every unit its fingerprint `deps` reach, by fingerprint hash (each
///   resolving to exactly one unit), transitively, build-script units
///   included. A unit Cargo found fresh and did not recompile is still a
///   dependency of the bin unit's fingerprint, so it is read like a rebuilt
///   one;
/// * a `lib-`/`bin-` unit's dep-info must exist; a build-script unit (its
///   compilation or its run) has none in `deps/` and is only traversed.
///
/// Anything else (an unreadable, unknown, ambiguous or missing unit, another
/// unit kind) is a typed reason and the build is not shared. Units that only
/// share the target directory (`cargo test` units, other features or
/// profiles, the records of an older build) are never read. The producer
/// argv is unchanged: no `--message-format` is needed.
pub fn producer_units(root: &Path, profile: Profile) -> Result<Vec<PathBuf>, String> {
    let binary = root.join(profile.binary());
    let host_profile =
        (profile.tool() == ToolKind::BrokerEntry).then(|| root.join(super::BROKER_ENTRY_HOST_DIR));
    producer_units_for_executable(&binary, host_profile.as_deref())
}

/// Walk the unit graph for the exact uplifted executable. Cargo's test
/// interface supplies this path even with a non-default target directory.
pub fn producer_units_for_executable(
    binary: &Path,
    host_profile: Option<&Path>,
) -> Result<Vec<PathBuf>, String> {
    let target = binary.parent().ok_or("input_deps_dir")?;
    let bin_name = binary
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("input_deps_dir")?;
    // Every unit by its fingerprint hash. A `--target` build (BrokerEntry)
    // records its host units in the profile directory without the triple;
    // both directories belong to the one build and nothing else is read.
    let bases = std::iter::once(target).chain(host_profile);
    let mut by_hash: BTreeMap<(UnitLayout, String), Vec<Unit>> = BTreeMap::new();
    let mut count = 0usize;
    for base in bases {
        for (layout, dir_name, dir) in unit_entries(base)? {
            for file in fs::read_dir(&dir).map_err(unreadable_units)? {
                let file = file.map_err(unreadable_units)?;
                let Ok(name) = file.file_name().into_string() else {
                    continue;
                };
                if name.ends_with(".json")
                    || name.starts_with("dep-")
                    || name.starts_with("output-")
                    || !fsio::lexists(&dir.join(format!("{name}.json")))
                {
                    continue;
                }
                let hash = read_bounded(&file.path(), 64)?;
                let hash = String::from_utf8(hash).unwrap_or_default();
                let hash = hash.trim_end();
                if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err(format!("input_unit_hash_invalid:{dir_name}/{name}"));
                }
                count += 1;
                if count > MAX_FILES {
                    return Err("input_units_exceeded".into());
                }
                by_hash
                    .entry((layout, hash.to_ascii_lowercase()))
                    .or_default()
                    .push(Unit {
                        base: base.to_path_buf(),
                        dir: dir_name.clone(),
                        file: name,
                        layout,
                    });
            }
        }
    }
    // The bin unit whose output is the executable.
    let bin_file = format!("bin-{bin_name}");
    let executable = regular_output(binary)?.ok_or("input_unit_unresolved:bin")?;
    let mut executable_digest = None;
    let mut starts = Vec::new();
    for unit in by_hash
        .values()
        .flatten()
        .filter(|u| u.file == bin_file && u.base == target)
    {
        for output in unit.outputs(bin_name, "")? {
            if !regular_output(&output)?.is_some_and(|m| m.len() == executable.len()) {
                continue;
            }
            if executable_digest.is_none() {
                executable_digest = Some(fsio::hash_file(binary).map_err(unreadable_units)?);
            }
            if Some(fsio::hash_file(&output).map_err(unreadable_units)?) == executable_digest {
                starts.push(unit.clone());
            }
        }
    }
    let start = match starts.as_slice() {
        [start] => start.clone(),
        [] => return Err("input_unit_unresolved:bin".into()),
        _ => return Err("input_unit_ambiguous:bin".into()),
    };
    // Every unit the bin unit's fingerprints reach.
    let mut seen = BTreeSet::new();
    let mut stack = vec![start];
    let mut depinfo = Vec::new();
    while let Some(unit) = stack.pop() {
        if !seen.insert(unit.clone()) {
            continue;
        }
        let label = format!("{}/{}", unit.dir, unit.file);
        let fingerprint = read_bounded(&unit.fingerprint(), MAX_CONFIG)?;
        let fingerprint: Value = serde_json::from_slice(&fingerprint)
            .map_err(|_| format!("input_unit_fingerprint_invalid:{label}"))?;
        let deps = fingerprint["deps"]
            .as_array()
            .ok_or_else(|| format!("input_unit_fingerprint_invalid:{label}"))?;
        for dep in deps {
            let hash = dep
                .as_array()
                .and_then(|fields| fields.last())
                .and_then(Value::as_u64)
                .ok_or_else(|| format!("input_unit_fingerprint_invalid:{label}"))?;
            let name = dep[1].as_str().unwrap_or("?");
            let hex: String = hash
                .to_le_bytes()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            match by_hash.get(&(unit.layout, hex)).map(Vec::as_slice) {
                Some([found]) => stack.push(found.clone()),
                Some([]) | None => return Err(format!("input_unit_unresolved:{label}:{name}")),
                Some(_) => return Err(format!("input_unit_ambiguous:{label}:{name}")),
            }
        }
        let (kind, target_name) = unit
            .file
            .split_once('-')
            .ok_or_else(|| format!("input_unit_kind_unexpected:{label}"))?;
        match kind {
            "lib" | "bin" => {
                let mut present = Vec::new();
                for path in unit.outputs(target_name, ".d")? {
                    if regular_output(&path)?.is_some() {
                        present.push(path);
                    }
                }
                match present.as_slice() {
                    [path] => depinfo.push(path.clone()),
                    [] => return Err(format!("input_unit_depinfo_missing:{label}")),
                    _ => return Err(format!("input_unit_depinfo_ambiguous:{label}")),
                }
            }
            _ if unit.file.starts_with("build-script-")
                || unit.file.starts_with("run-build-script-") => {}
            _ => return Err(format!("input_unit_kind_unexpected:{label}")),
        }
    }
    depinfo.sort();
    Ok(depinfo)
}

/// The variables rustc recorded as read by the build's units
/// ([`producer_units`]).
fn env_deps(root: &Path, profile: Profile) -> Result<(Vec<String>, Vec<String>), String> {
    let mut env = BTreeSet::new();
    let mut location = BTreeSet::new();
    for path in producer_units(root, profile)? {
        let bytes = read_bounded(&path, MAX_DEPINFO)?;
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Some(rest) = line.strip_prefix("# env-dep:") else {
                continue;
            };
            let name = rest.split('=').next().unwrap_or("");
            if !env_name(name) {
                return Err(format!("input_env_dep_invalid:{name}"));
            }
            if LOCATION.contains(&name) {
                location.insert(name.to_string());
            } else if !(CARGO_UNIT.contains(&name)
                || CARGO_UNIT_PREFIXES.iter().any(|p| name.starts_with(p)))
            {
                env.insert(name.to_string());
            }
        }
    }
    Ok((env.into_iter().collect(), location.into_iter().collect()))
}

pub(super) fn file_digest(root: &Path, relative: &str) -> Result<Value, String> {
    let path = root.join(relative);
    let lexical = match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Value::Null),
        Err(error) => return Err(format!("input_unreadable:{relative}:{error}")),
        Ok(metadata) => metadata,
    };
    let resolved =
        fs::canonicalize(&path).map_err(|e| format!("input_unreadable:{relative}:{e}"))?;
    if !resolved.starts_with(root) {
        return Err(format!("input_outside_checkout:{relative}"));
    }
    if lexical.file_type().is_symlink() {
        // A tracked link: its target text and the content it resolves to.
        let target =
            fs::read_link(&path).map_err(|e| format!("input_unreadable:{relative}:{e}"))?;
        let content =
            fsio::hash_file(&resolved).map_err(|e| format!("input_unreadable:{relative}:{e}"))?;
        return Ok(json!({"link": target.to_string_lossy(), "sha256": content}));
    }
    if !lexical.is_file() {
        return Err(format!("input_not_regular:{relative}"));
    }
    fsio::hash_file(&path)
        .map(|hex| json!(format!("sha256:{hex}")))
        .map_err(|e| format!("input_unreadable:{relative}:{e}"))
}

/// The Cargo configuration files Cargo reads for a build in `root`: the
/// checkout's and each ancestor's `.cargo/config(.toml)` and the Cargo home's,
/// with their content digests (absent ones are omitted). `include` is refused:
/// the included file would not be observed.
pub(super) fn cargo_configs(root: &Path, env: &Env) -> Result<Value, String> {
    let home = match envscan::lookup(env, "CARGO_HOME").filter(|v| !v.is_empty()) {
        Some(value) => PathBuf::from(String::from_utf8_lossy(value).into_owned()),
        None => envscan::lookup(env, "HOME")
            .filter(|v| !v.is_empty())
            .map(|v| PathBuf::from(String::from_utf8_lossy(v).into_owned()).join(".cargo"))
            .ok_or("input_cargo_home_unknown")?,
    };
    if !home.is_absolute() {
        return Err("input_cargo_home_unknown".into());
    }
    let mut found = Vec::new();
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for dir in root.ancestors() {
        for name in [".cargo/config", ".cargo/config.toml"] {
            let path = dir.join(name);
            let label = match path.strip_prefix(root) {
                Ok(relative) => format!("checkout:{}", relative.display()),
                Err(_) => format!("ancestor:{}", path.display()),
            };
            candidates.push((label, path));
        }
    }
    for name in ["config", "config.toml"] {
        candidates.push((format!("cargo_home:{name}"), home.join(name)));
    }
    for (label, path) in candidates {
        if !fsio::lexists(&path) {
            continue;
        }
        let bytes = read_bounded(&path, MAX_CONFIG)?;
        if bytes.windows(7).any(|w| w == b"include") {
            return Err(format!("cargo_config_include_unobserved:{label}"));
        }
        found.push(json!({"config": label, "sha256": fsio::sha256_label(&bytes)}));
    }
    Ok(json!(found))
}

/// The digest of `manifest` in the checkout `root` (canonical) with the
/// environment `env` the producer flight's child would get. `Err` is a typed
/// reason: nothing in this checkout can be compared, so nothing is shared.
pub fn digest(root: &Path, manifest: &Value, env: &Env, git: &Git) -> Result<String, String> {
    validate_manifest(manifest).map_err(String::from)?;
    let mut names: BTreeSet<String> = BTreeSet::new();
    for field in ["depinfo_files", "package_manifests", "fixed_files"] {
        for item in manifest[field].as_array().into_iter().flatten() {
            names.insert(item.as_str().unwrap_or_default().to_string());
        }
    }
    // Cargo builds `<package>/build.rs` when it exists, without a manifest
    // change. Every listed package's conventional build script is an input,
    // absent being a value, so a script added where the producer had none
    // changes the digest instead of placing the old executable.
    for item in manifest["package_manifests"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let text = item.as_str().unwrap_or_default();
        names.insert(match text.strip_suffix("/Cargo.toml") {
            Some(package) => format!("{package}/build.rs"),
            None => "build.rs".to_string(),
        });
    }
    let mut packages = Map::new();
    for package in manifest["build_script_packages"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let package = package.as_str().unwrap_or_default();
        let target = if package.is_empty() { "." } else { package };
        let listed = git
            .stdout(root, &["ls-files", "-z", "--full-name", "--", target])
            .ok_or_else(|| format!("input_package_unlisted:{package}"))?;
        let tracked: Vec<String> = listed
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect();
        if tracked.is_empty() || tracked.len() > MAX_FILES {
            return Err(format!("input_package_unlisted:{package}"));
        }
        packages.insert(package.to_string(), json!(tracked));
        names.extend(tracked);
    }
    if names.len() > MAX_FILES {
        return Err("input_files_exceeded".into());
    }
    let mut files = BTreeMap::new();
    for name in &names {
        files.insert(name.clone(), file_digest(root, name)?);
    }
    let env_values: Map<String, Value> = manifest["env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| {
            let value = envscan::lookup(env, name).map(fsio::sha256_label);
            (name.to_string(), json!(value))
        })
        .collect();
    let hashed = json!({
        "contract": CONTRACT,
        "version": VERSION,
        "manifest": manifest,
        "files": files,
        "build_script_package_files": packages,
        "cargo_configs": cargo_configs(root, env)?,
        "env": env_values,
    });
    Ok(fsio::sha256_label(fsio::canonical_json(&hashed).as_bytes()))
}

/// Whether a build with this manifest may be shared: `Err` names the
/// location variable that would make a placed executable reach the producer
/// checkout at run time.
pub fn shareable(manifest: &Value) -> Result<(), String> {
    for name in manifest["location_env"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        if RUNTIME_LOCATION.contains(&name) {
            return Err(format!("location_dependent_env:{name}"));
        }
    }
    Ok(())
}

/// The identity a producer computes for its own build in `root`.
pub fn producer(
    root: &Path,
    profile: Profile,
    env: &Env,
    git: &Git,
) -> Result<InputIdentity, String> {
    let manifest = producer_manifest(root, profile)?;
    let digest = digest(root, &manifest, env, git)?;
    Ok(InputIdentity { digest, manifest })
}

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;

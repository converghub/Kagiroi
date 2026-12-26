//! Trees of a gate target seed (#239 P4): the stub workspace a seed is built
//! from, the allowlist of what a seed keeps, its seal, and its placement.
//!
//! * The stub workspace is the base commit's Cargo inputs only, read from
//!   the objects (never the candidate's worktree, index or configuration):
//!   every `Cargo.toml`, `Cargo.lock`, `rust-toolchain(.toml)` and
//!   `.cargo/config(.toml)` as committed, and every `*.rs` file replaced by
//!   [`STUB`]. No workspace (path) package's code runs in a seed build.
//! * A seed keeps only units of crates.io packages ([`select_units`]): their
//!   fingerprint, `deps/` files and build-script directories. A base that
//!   patches or replaces a source is not supported (typed).
//! * The seal lists every file (size, executable bit, modification time,
//!   content digest) and directory. A placement re-hashes the published
//!   tree, clones it file by file into an empty target (a new inode each,
//!   with the sealed modification time, which Cargo's freshness compares)
//!   and hashes the placed files again.
use crate::TaskError;
use crate::domain::{git_command, rejected};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path};

/// What every `*.rs` file of the stub workspace holds.
pub(crate) const STUB: &str = "#![allow(dead_code)]\nfn main() {}\n";
pub(crate) const STUB_RULE: &str = "rs_to_allow_dead_code_main.v1";
// v2 binds the per-package layout and rejects ambiguous registry unit identities.
// A seed sealed under the previous selection rule occupies a different key.
pub(crate) const ALLOWLIST_RULE: &str = "crates_io_units.v2";
const CRATES_IO_ID: &str = "registry+https://github.com/rust-lang/crates.io-index#";
const MAX_MANIFEST: u64 = 4 << 20;
const MAX_FILES: usize = 200_000;

fn relative_ok(path: &str) -> bool {
    !path.is_empty()
        && !path.chars().any(char::is_control)
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

fn is_manifest(path: &str) -> bool {
    let p = Path::new(path);
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let parent = p
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    matches!(
        name,
        "Cargo.toml" | "Cargo.lock" | "rust-toolchain" | "rust-toolchain.toml"
    ) || (parent == ".cargo" && matches!(name, "config" | "config.toml"))
}

/// The base commit's Cargo inputs.
#[derive(Debug)]
pub(crate) struct BaseLayout {
    pub commit: String,
    /// `(path, bytes)` of every manifest, toolchain and Cargo configuration.
    pub manifests: Vec<(String, Vec<u8>)>,
    pub sources: Vec<String>,
    /// sha256 over every manifest's path and content and every source path.
    pub digest: String,
}

impl BaseLayout {
    pub(crate) fn file(&self, path: &str) -> Option<&[u8]> {
        self.manifests
            .iter()
            .find(|(p, _)| p == path)
            .map(|(_, b)| b.as_slice())
    }
    pub(crate) fn record(&self) -> Value {
        json!({"commit": self.commit, "manifests": self.manifests.len(),
               "sources": self.sources.len(), "digest": self.digest, "stub_rule": STUB_RULE})
    }
}

fn git_out(cwd: &Path, git_dir: &Path, args: &[&str]) -> Result<Vec<u8>, TaskError> {
    let git_dir = git_dir
        .to_str()
        .ok_or_else(|| rejected("gate_seed_input_unknown:git_dir"))?;
    let mut all = vec!["--git-dir", git_dir];
    all.extend_from_slice(args);
    let output = git_command(cwd, &all)
        .output()
        .map_err(|_| rejected("gate_seed_input_unknown:git_unavailable"))?;
    if !output.status.success() {
        return Err(rejected(format!(
            "gate_seed_input_unknown:git_{}",
            args.first().copied().unwrap_or("git")
        )));
    }
    Ok(output.stdout)
}

/// Reads the Cargo inputs of `commit` from the objects of `git_dir`.
pub(crate) fn base_layout(
    cwd: &Path,
    git_dir: &Path,
    commit: &str,
) -> Result<BaseLayout, TaskError> {
    if !(commit.len() == 40 || commit.len() == 64) || !commit.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(rejected("gate_seed_input_unknown:base_commit"));
    }
    let listing = git_out(
        cwd,
        git_dir,
        &["ls-tree", "-r", "-z", "--full-tree", commit],
    )?;
    let mut manifests = Vec::new();
    let mut sources = Vec::new();
    for entry in listing.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let text = std::str::from_utf8(entry)
            .map_err(|_| rejected("gate_seed_input_unknown:tree_listing"))?;
        let (meta, path) = text
            .split_once('\t')
            .ok_or_else(|| rejected("gate_seed_input_unknown:tree_listing"))?;
        let mut parts = meta.split(' ');
        let (Some(mode), Some(_kind), Some(oid)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(rejected("gate_seed_input_unknown:tree_listing"));
        };
        let wanted = is_manifest(path) || path.ends_with(".rs");
        if !wanted {
            continue;
        }
        if !relative_ok(path) || !matches!(mode, "100644" | "100755") {
            return Err(rejected(format!("gate_seed_input_unknown:entry:{path}")));
        }
        if manifests.len() + sources.len() >= MAX_FILES {
            return Err(rejected("gate_seed_input_unknown:too_many_files"));
        }
        if is_manifest(path) {
            let bytes = git_out(cwd, git_dir, &["cat-file", "blob", oid])?;
            if bytes.len() as u64 > MAX_MANIFEST {
                return Err(rejected("gate_seed_input_unknown:manifest_size"));
            }
            manifests.push((path.to_string(), bytes));
        } else {
            sources.push(path.to_string());
        }
    }
    if !manifests.iter().any(|(p, _)| p == "Cargo.toml") {
        return Err(rejected("gate_seed_input_unknown:no_workspace_manifest"));
    }
    // Only the workspace root's manifest and the root Cargo configuration
    // can patch, replace or override a source for the workspace's builds.
    for (path, bytes) in &manifests {
        if !matches!(
            path.as_str(),
            "Cargo.toml" | ".cargo/config" | ".cargo/config.toml"
        ) {
            continue;
        }
        let name = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        let text = std::str::from_utf8(bytes)
            .map_err(|_| rejected(format!("gate_seed_input_unknown:manifest:{path}")))?;
        let value: toml::Value = toml::from_str(text)
            .map_err(|_| rejected(format!("gate_seed_input_unknown:manifest:{path}")))?;
        let forbidden: &[&str] = if name == "Cargo.toml" {
            &["patch", "replace"]
        } else {
            &["patch", "paths"]
        };
        if forbidden.iter().any(|k| value.get(*k).is_some()) {
            return Err(rejected(format!(
                "gate_seed_input_unsupported:source_override:{path}"
            )));
        }
    }
    manifests.sort();
    sources.sort();
    let material = json!({
        "manifests": manifests.iter().map(|(p, b)| json!([p, crate::sha256(b)])).collect::<Vec<_>>(),
        "sources": sources, "stub": STUB, "stub_rule": STUB_RULE,
    });
    Ok(BaseLayout {
        commit: commit.to_string(),
        digest: crate::sha256(&kagiroi_broker::protected_data::encode(&material)),
        manifests,
        sources,
    })
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), TaskError> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(parent)?;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

/// Writes the stub workspace of `layout` into the empty directory `dest`.
pub(crate) fn write_stub_workspace(layout: &BaseLayout, dest: &Path) -> Result<Value, TaskError> {
    if fs::read_dir(dest)?.next().is_some() {
        return Err(rejected("gate_seed_stub_destination_not_empty"));
    }
    for (path, bytes) in &layout.manifests {
        write_file(&dest.join(path), bytes)?;
    }
    for path in &layout.sources {
        write_file(&dest.join(path), STUB.as_bytes())?;
    }
    Ok(json!({"manifests": layout.manifests.len(), "stubbed_sources": layout.sources.len()}))
}

/// The unit key of a path below `debug/`. Per-unit Cargo paths retain the
/// package component, so mixed layouts and equal hashes cannot alias.
fn unit_hash(relative: &str) -> Option<(&'static str, String)> {
    let mut parts = relative.split('/');
    if parts.next()? != "debug" {
        return None;
    }
    let area = parts.next()?;
    let name = parts.next()?;
    if area == "build" {
        let mut unit = parts.clone();
        if let Some(hash) = unit.next()
            && hash.len() == 16
            && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            let kind = match unit.next()? {
                "out" | "artifact" | "run" => "build",
                "fingerprint" => "fingerprint",
                _ => return None,
            };
            return Some((kind, format!("{name}/{hash}")));
        }
    }
    let (kind, stem) = match area {
        "deps" => ("deps", name.split('.').next()?),
        "build" => ("build", name),
        ".fingerprint" => ("fingerprint", name),
        _ => return None,
    };
    let hash = stem.rsplit_once('-')?.1;
    (!hash.is_empty() && hash.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| (kind, hash.to_string()))
}

/// What a seed keeps of a producer's target.
#[derive(Debug, Default)]
pub(crate) struct Selection {
    /// Relative paths (below the target) of every kept file.
    pub files: Vec<String>,
    /// Kept units: `(hash, package_id)`.
    pub units: BTreeMap<String, String>,
    pub path_units: usize,
    pub excluded_files: usize,
    pub excluded_bytes: u64,
}

impl Selection {
    pub(crate) fn record(&self) -> Value {
        json!({"rule": ALLOWLIST_RULE, "files": self.files.len(), "registry_units": self.units.len(),
               "path_units_excluded": self.path_units, "excluded_files": self.excluded_files,
               "excluded_bytes": self.excluded_bytes})
    }
}

fn walk_files(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, fs::Metadata)>,
    dirs: &mut Vec<String>,
) -> Result<(), TaskError> {
    let mut names: Vec<_> = fs::read_dir(dir)?
        .map(|e| e.map(|e| e.file_name()))
        .collect::<Result<_, _>>()?;
    names.sort();
    for name in names {
        let path = dir.join(&name);
        let relative = path
            .strip_prefix(root)
            .ok()
            .and_then(Path::to_str)
            .filter(|p| relative_ok(p))
            .ok_or_else(|| rejected("gate_seed_tree_path_invalid"))?
            .to_string();
        let meta = fs::symlink_metadata(&path)?;
        if meta.is_dir() {
            dirs.push(relative);
            walk_files(root, &path, out, dirs)?;
        } else if meta.is_file() {
            if out.len() >= MAX_FILES {
                return Err(rejected("gate_seed_tree_too_many_files"));
            }
            out.push((relative, meta));
        } else {
            return Err(rejected(format!(
                "gate_seed_tree_entry_not_permitted:{relative}"
            )));
        }
    }
    Ok(())
}

/// Chooses what a seed keeps of `target` from Cargo's JSON messages of the
/// producer build (`--message-format=json`).
pub(crate) fn select_units(target: &Path, messages: &[u8]) -> Result<Selection, TaskError> {
    let mut registry: BTreeMap<String, String> = BTreeMap::new();
    let mut path_hashes = BTreeSet::new();
    let mut add = |file: &str, package: &str| -> Result<(), TaskError> {
        let relative = Path::new(file)
            .strip_prefix(target)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| rejected("gate_seed_allowlist_artifact_outside_target"))?;
        let Some((_, hash)) = unit_hash(relative) else {
            // An uplifted copy (`debug/<name>`): only path units have one.
            if package.starts_with(CRATES_IO_ID) {
                return Err(rejected(format!(
                    "gate_seed_allowlist_unknown_layout:{relative}"
                )));
            }
            return Ok(());
        };
        if package.starts_with(CRATES_IO_ID) {
            if registry
                .insert(hash, package.to_string())
                .is_some_and(|old| old != package)
            {
                return Err(rejected("gate_seed_allowlist_unit_ambiguous"));
            }
        } else {
            path_hashes.insert(hash);
        }
        Ok(())
    };
    for line in messages.split(|b| *b == b'\n') {
        if !line.starts_with(b"{") {
            continue;
        }
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let package = message["package_id"].as_str().unwrap_or_default();
        match message["reason"].as_str() {
            Some("compiler-artifact") => {
                for file in message["filenames"].as_array().into_iter().flatten() {
                    add(file.as_str().unwrap_or_default(), package)?;
                }
            }
            Some("build-script-executed") => {
                if let Some(out) = message["out_dir"].as_str() {
                    add(out, package)?;
                }
            }
            _ => {}
        }
    }
    if registry.keys().any(|h| path_hashes.contains(h)) {
        return Err(rejected("gate_seed_allowlist_unit_ambiguous"));
    }
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk_files(target, target, &mut files, &mut dirs)?;
    let mut selection = Selection {
        path_units: path_hashes.len(),
        ..Selection::default()
    };
    let mut fingerprinted = BTreeSet::new();
    for (relative, meta) in files {
        match unit_hash(&relative) {
            Some((kind, hash)) if registry.contains_key(&hash) => {
                if kind == "fingerprint" {
                    fingerprinted.insert(hash);
                }
                selection.files.push(relative);
            }
            _ => {
                selection.excluded_files += 1;
                selection.excluded_bytes += meta.len();
            }
        }
    }
    if let Some(missing) = registry.keys().find(|h| !fingerprinted.contains(*h)) {
        return Err(rejected(format!(
            "gate_seed_allowlist_fingerprint_missing:{missing}"
        )));
    }
    selection.units = registry;
    Ok(selection)
}

fn set_mtime(path: &Path, mtime: (i64, i64)) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| "mtime_path_invalid".to_string())?;
    let time = libc::timespec {
        tv_sec: mtime.0,
        tv_nsec: mtime.1,
    };
    let times = [time, time];
    // SAFETY: a NUL-terminated path and two timespec values.
    if unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            name.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } != 0
    {
        return Err(format!("mtime:{}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn mtime_of(meta: &fs::Metadata) -> (i64, i64) {
    (meta.mtime(), meta.mtime_nsec())
}

/// Why a clone stopped: another volume or a filesystem without clones
/// (a typed miss), a target that is not empty (nothing placed), or
/// anything else.
#[derive(Debug)]
pub(crate) enum PlaceError {
    CrossDevice(String),
    TargetNotEmpty,
    Other(String),
}

impl PlaceError {
    pub(crate) fn of(reason: String) -> Self {
        if reason.contains("cross_device")
            || reason.contains("filesystem_without_clone")
            || reason.contains("platform_without_clone")
        {
            Self::CrossDevice(reason)
        } else {
            Self::Other(reason)
        }
    }
    pub(crate) fn reason(&self) -> &str {
        match self {
            Self::CrossDevice(r) | Self::Other(r) => r,
            Self::TargetNotEmpty => "gate_seed_target_not_empty",
        }
    }
}

/// Clones `files` (relative paths) from `from` to `to`, each with the
/// source's modification time.
fn clone_with_mtime(
    from: &Path,
    to: &Path,
    files: &[(String, bool, (i64, i64))],
    dirs: &[String],
) -> Result<u64, PlaceError> {
    for dir in dirs {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(to.join(dir))
            .map_err(|e| PlaceError::Other(format!("directory_create:{e}")))?;
    }
    let mut bytes = 0;
    for (relative, executable, mtime) in files {
        let target = to.join(relative);
        if let Some(parent) = target.parent() {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o755)
                .create(parent)
                .map_err(|e| PlaceError::Other(format!("directory_create:{e}")))?;
        }
        bytes += crate::tree_clone::clone_file(&from.join(relative), &target, *executable)
            .map_err(PlaceError::of)?;
        set_mtime(&target, *mtime).map_err(PlaceError::Other)?;
    }
    Ok(bytes)
}

/// What the selected files of a producer's `target` allocate
/// (`st_blocks * 512`, the census's measure; a clone allocates as much),
/// known before anything is staged.
pub(crate) fn allocated_bytes(target: &Path, selection: &Selection) -> Result<u64, TaskError> {
    let mut bytes = 0u64;
    for relative in &selection.files {
        let meta = fs::symlink_metadata(target.join(relative))
            .map_err(|e| rejected(format!("stage_source:{e}")))?;
        bytes = bytes.saturating_add(meta.blocks().saturating_mul(512));
    }
    Ok(bytes)
}

/// Clones the selected files of a producer's `target` into the empty
/// staging tree `tree`, each with its modification time.
pub(crate) fn stage(target: &Path, selection: &Selection, tree: &Path) -> Result<u64, PlaceError> {
    let mut files = Vec::new();
    for relative in &selection.files {
        let meta = fs::symlink_metadata(target.join(relative))
            .map_err(|e| PlaceError::Other(format!("stage_source:{e}")))?;
        files.push((relative.clone(), meta.mode() & 0o111 != 0, mtime_of(&meta)));
    }
    clone_with_mtime(target, tree, &files, &[])
}

fn file_digest(path: &Path) -> Result<String, TaskError> {
    use sha2_resume::Digest as _;
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let mut hasher = crate::deps::FastSha256::new();
    let mut buffer = vec![0u8; 256 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(crate::deps::hex(hasher.finalize().as_slice()))
}

/// The seal entries of `tree`: every file (path, bytes, executable,
/// modification time, sha256) and directory.
pub(crate) fn seal_entries(tree: &Path) -> Result<(Value, Value, String), TaskError> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    walk_files(tree, tree, &mut files, &mut dirs)?;
    let mut listed = Vec::new();
    for (relative, meta) in files {
        listed.push(json!({
            "path": relative, "bytes": meta.len(), "executable": meta.mode() & 0o111 != 0,
            "mtime": [meta.mtime(), meta.mtime_nsec()],
            "sha256": file_digest(&tree.join(&relative))?,
        }));
    }
    let files = json!(listed);
    let dirs = json!(dirs);
    let digest = crate::sha256(&kagiroi_broker::protected_data::encode(
        &json!({"files": files, "directories": dirs}),
    ));
    Ok((files, dirs, digest))
}

/// Checks a published tree against its seal: the same files and directories
/// (nothing more, nothing less), each file read-only with the sealed size,
/// executable bit, modification time and content. `Err` names the first
/// difference as Corrupt. An I/O error leaves the comparison unconfirmed.
pub(crate) fn verify(tree: &Path, seal: &Value) -> Result<(), TaskError> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    // The walk rejects observed invalid names, types and excessive entry counts.
    // It propagates failed filesystem observations separately as I/O errors.
    walk_files(tree, tree, &mut files, &mut dirs).map_err(|error| match error {
        TaskError::Rejected(reason) => TaskError::Corrupt(reason),
        other => other,
    })?;
    if json!(dirs) != seal["directories"] {
        return Err(TaskError::Corrupt("directories_differ".into()));
    }
    let sealed = seal["files"]
        .as_array()
        .ok_or_else(|| TaskError::Corrupt("seal_files_missing".into()))?;
    if sealed.len() != files.len() {
        return Err(TaskError::Corrupt("file_count_differs".into()));
    }
    for dir in std::iter::once(tree.to_path_buf()).chain(dirs.iter().map(|d| tree.join(d))) {
        let meta = fs::symlink_metadata(&dir)?;
        if meta.mode() & 0o222 != 0 {
            return Err(TaskError::Corrupt(format!(
                "directory_writable:{}",
                dir.display()
            )));
        }
    }
    for ((relative, meta), entry) in files.iter().zip(sealed) {
        if entry["path"] != relative.as_str()
            || entry["bytes"] != meta.len()
            || entry["executable"] != (meta.mode() & 0o111 != 0)
            || entry["mtime"] != json!([meta.mtime(), meta.mtime_nsec()])
        {
            return Err(TaskError::Corrupt(format!("metadata_differs:{relative}")));
        }
        if meta.mode() & 0o222 != 0 {
            return Err(TaskError::Corrupt(format!("file_writable:{relative}")));
        }
        let digest = file_digest(&tree.join(relative))?;
        if entry["sha256"] != digest.as_str() {
            return Err(TaskError::Corrupt(format!("content_differs:{relative}")));
        }
    }
    Ok(())
}

fn sealed_files(seal: &Value) -> Result<Vec<(String, bool, (i64, i64), u64, String)>, String> {
    seal["files"]
        .as_array()
        .ok_or_else(|| "seal_files_missing".to_string())?
        .iter()
        .map(|e| {
            Some((
                e["path"].as_str()?.to_string(),
                e["executable"].as_bool()?,
                (e["mtime"][0].as_i64()?, e["mtime"][1].as_i64()?),
                e["bytes"].as_u64()?,
                e["sha256"].as_str()?.to_string(),
            ))
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| "seal_files_invalid".to_string())
}

/// Places a verified published `tree` into the empty directory `target`:
/// clones with the sealed modification times, then hashes every placed file
/// against the seal. A clone the volume cannot make empties `target` again.
pub(crate) fn place(tree: &Path, seal: &Value, target: &Path) -> Result<Value, PlaceError> {
    if fs::read_dir(target)
        .map_err(|e| PlaceError::Other(format!("target_unreadable:{e}")))?
        .next()
        .is_some()
    {
        return Err(PlaceError::TargetNotEmpty);
    }
    let files = sealed_files(seal).map_err(PlaceError::Other)?;
    let dirs: Vec<String> = serde_json::from_value(seal["directories"].clone())
        .map_err(|_| PlaceError::Other("seal_directories_invalid".into()))?;
    let listed: Vec<_> = files.iter().map(|f| (f.0.clone(), f.1, f.2)).collect();
    let bytes = match clone_with_mtime(tree, target, &listed, &dirs) {
        Ok(bytes) => bytes,
        // A target that could not be emptied again is not a typed miss (the
        // gate would build over a partial placement): a block.
        Err(error) => return Err(empty(target).map_or_else(PlaceError::Other, |()| error)),
    };
    for (relative, _, mtime, size, digest) in &files {
        let path = target.join(relative);
        let meta =
            fs::symlink_metadata(&path).map_err(|e| PlaceError::Other(format!("placed:{e}")))?;
        let placed = file_digest(&path).map_err(|e| PlaceError::Other(e.to_string()))?;
        if meta.len() != *size || mtime_of(&meta) != *mtime || placed != *digest {
            let emptied = empty(target)
                .err()
                .map(|e| format!(";{e}"))
                .unwrap_or_default();
            return Err(PlaceError::Other(format!(
                "placed_file_differs:{relative}{emptied}"
            )));
        }
    }
    Ok(
        json!({"files": files.len(), "logical_bytes": bytes, "mechanism": "apfs_clone_sealed_mtime"}),
    )
}

/// Makes a staged seed durable before its publication (#239 P4, PR #259
/// review 2, P2-4): every file and directory under `root`, and `root`, is
/// fsynced (its data and entries leave the host's cache), then one barrier
/// on `root` ([`crate::durable::sync`]: on macOS `F_FULLFSYNC`, which
/// flushes the drive's cache with everything written to it before) makes
/// them durable together. One barrier, not one per file: `F_FULLFSYNC`
/// flushes the whole drive cache and is serialized over the host.
pub(crate) fn sync_tree(root: &Path) -> Result<Value, TaskError> {
    let started = std::time::Instant::now();
    let (mut files, mut dirs) = (0u64, 0u64);
    sync_entries(root, &mut files, &mut dirs)?;
    let barrier_started = std::time::Instant::now();
    if sync_fault(SyncEvent::Barrier, root) {
        return Err(rejected("gate_seed_tree_unsynced:barrier:injected"));
    }
    fs::File::open(root)
        .and_then(|dir| crate::durable::sync(&dir))
        .map_err(|e| rejected(format!("gate_seed_tree_unsynced:barrier:{e}")))?;
    Ok(json!({
        "files": files, "directories": dirs,
        "barrier_ms": barrier_started.elapsed().as_millis() as u64,
        "sync_ms": started.elapsed().as_millis() as u64,
    }))
}

fn sync_entries(dir: &Path, files: &mut u64, dirs: &mut u64) -> Result<(), TaskError> {
    let unsynced = |path: &Path, e: &dyn std::fmt::Display| {
        rejected(format!("gate_seed_tree_unsynced:{}:{e}", path.display()))
    };
    for entry in fs::read_dir(dir).map_err(|e| unsynced(dir, &e))? {
        let path = entry.map_err(|e| unsynced(dir, &e))?.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| unsynced(&path, &e))?;
        if meta.is_dir() {
            sync_entries(&path, files, dirs)?;
        } else if meta.is_file() {
            fsync_path(&path, SyncEvent::File)?;
            *files += 1;
        } else {
            return Err(unsynced(&path, &"not_a_file_or_directory"));
        }
    }
    fsync_path(dir, SyncEvent::Directory)?;
    *dirs += 1;
    Ok(())
}

/// One step of a staged tree's sync (PR #259 external review, P3-1: a test
/// observes each as its own event, [`on_tree_syncs`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SyncEvent {
    /// `fsync(2)` of a file.
    File,
    /// `fsync(2)` of a directory (its entries).
    Directory,
    /// The one final barrier ([`crate::durable::sync`]) on the root.
    Barrier,
}

/// Whether a test fails this sync step (never outside tests).
fn sync_fault(event: SyncEvent, path: &Path) -> bool {
    #[cfg(test)]
    if TREE_SYNC.with(|hook| {
        hook.borrow_mut()
            .as_mut()
            .is_some_and(|fail| fail(event, path))
    }) {
        return true;
    }
    let _ = (event, path);
    false
}

/// `fsync(2)` of one file or directory, opened without following a link.
fn fsync_path(path: &Path, event: SyncEvent) -> Result<(), TaskError> {
    use std::os::fd::AsRawFd;
    let unsynced = |e: &dyn std::fmt::Display| {
        rejected(format!("gate_seed_tree_unsynced:{}:{e}", path.display()))
    };
    if sync_fault(event, path) {
        return Err(unsynced(&"injected"));
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| unsynced(&e))?;
    // SAFETY: fsync on a descriptor owned by `file`.
    if unsafe { libc::fsync(file.as_raw_fd()) } != 0 {
        return Err(unsynced(&std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(test)]
type PathHook = Box<dyn FnMut(SyncEvent, &Path) -> bool>;

#[cfg(test)]
thread_local! {
    static TREE_SYNC: std::cell::RefCell<Option<PathHook>> =
        const { std::cell::RefCell::new(None) };
}

/// Test hook: on this thread, `hook` sees every step of a staged tree's
/// sync (a file, a directory, the final barrier), in order; a step for
/// which it returns true fails (`None` clears it).
#[cfg(test)]
pub(crate) fn on_tree_syncs(hook: Option<PathHook>) {
    TREE_SYNC.with(|slot| *slot.borrow_mut() = hook);
}

/// Empties a placement's target again; `Err` when it may not be empty.
fn empty(target: &Path) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("target_not_emptied:{e}");
    for entry in fs::read_dir(target).map_err(failed)? {
        let path = entry.map_err(failed)?.path();
        crate::deps::remove_tree(&path).map_err(failed)?;
    }
    Ok(())
}

/// Match a fingerprint unit reported by `after_run` to the package built by a test.
#[cfg(test)]
pub(crate) fn is_package_unit(unit: &str, package: &str) -> bool {
    unit.rsplit_once(['-', '/']).is_some_and(|(name, hash)| {
        name == package && hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// What a gate did with a placed seed: per sealed unit (its fingerprint
/// directory), whether Cargo left it as placed (`fresh`) or rewrote it
/// (`rebuilt`); the units it added (`new`); and the bytes of the target
/// that are not the placed seed (the candidate's private difference).
pub(crate) fn after_run(target: &Path, seal: &Value) -> Value {
    let result = (|| -> Result<Value, TaskError> {
        let sealed = sealed_files(seal).map_err(rejected)?;
        let by_path: BTreeMap<&str, &(String, bool, (i64, i64), u64, String)> =
            sealed.iter().map(|f| (f.0.as_str(), f)).collect();
        let unit_of = |path: &str| -> Option<String> {
            if let Some(rest) = path.strip_prefix("debug/.fingerprint/") {
                return Some(rest.split('/').next()?.to_string());
            }
            let (kind, key) = unit_hash(path)?;
            (kind == "fingerprint").then_some(key)
        };
        let mut sealed_units: BTreeSet<String> = BTreeSet::new();
        let mut rebuilt: BTreeSet<String> = BTreeSet::new();
        for (path, _, mtime, size, digest) in &sealed {
            let Some(unit) = unit_of(path) else { continue };
            sealed_units.insert(unit.clone());
            let current = target.join(path);
            let same = fs::symlink_metadata(&current).is_ok_and(|m| {
                m.len() == *size
                    && mtime_of(&m) == *mtime
                    && file_digest(&current).is_ok_and(|d| d == *digest)
            });
            if !same {
                rebuilt.insert(unit);
            }
        }
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        walk_files(target, target, &mut files, &mut dirs)?;
        let mut new_units = BTreeSet::new();
        let mut private_bytes = 0u64;
        let mut private_files = 0u64;
        for (relative, meta) in &files {
            if let Some(unit) = unit_of(relative)
                && !sealed_units.contains(&unit)
            {
                new_units.insert(unit);
            }
            let placed = by_path
                .get(relative.as_str())
                .is_some_and(|f| f.3 == meta.len() && f.2 == mtime_of(meta));
            if !placed {
                private_bytes += meta.len();
                private_files += 1;
            }
        }
        Ok(json!({
            "sealed_units": sealed_units.len(),
            "fresh_units": sealed_units.len() - rebuilt.len(),
            "rebuilt_units": rebuilt,
            "new_units": new_units,
            "private_files": private_files,
            "private_logical_bytes": private_bytes,
            "acceptance_eligible": false, "release_proof": false,
        }))
    })();
    result.unwrap_or_else(|e| json!({"error": e.to_string()}))
}

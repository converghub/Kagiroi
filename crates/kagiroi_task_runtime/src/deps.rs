//! Dependencies of an agent Task (#138 M2): only the crates the source
//! commit's Cargo.lock pins, without network.
//!
//! The trusted runtime reads, for each crates.io package in the lockfile, the
//! one file `registry/cache/<crates.io index>/<name>-<version>.crate` from the
//! host cargo home, and nothing else there (no credentials, configuration,
//! index or git checkouts). Each file must hash to its lockfile checksum. A
//! crate missing from the cache, or a source other than crates.io, stops the
//! Task before the agent starts. Adding or updating dependencies is not
//! supported.
//!
//! #195 W2b: the packages are unpacked once per exact package set into a
//! shared dependency area, `$HOME/.kagiroi/dependency-areas/<key>/vendor`
//! (a directory source). The key covers every package's name, version and
//! lockfile checksum, which packages are stubbed ([`stubbed`]) and the unpack
//! contract. An area is built in a private staging directory under the build
//! lock, its digest written to a seal beside it, its files and directories
//! made read-only, and then published by a rename that never replaces an
//! existing area; it is not changed afterwards. Staging directories are never
//! looked up as areas, and the next builder removes any that a stopped
//! builder left. Every consumer (the agent, the verification of the cargo-test
//! profile and the canonical cycle's isolated gate lane) reads the one area
//! through its own cargo home, whose configuration replaces crates.io with
//! it; it is read-only to each of them. Which Task-private Cargo areas (cargo
//! home, build output, temporary directory) a run creates is decided by its
//! [`AreaPlan`] (#148 W2a: none for the verification of the canonical
//! profile, whose gates use their lane's cargo home and bind the area's
//! digest after the cycle). Before each use the area's whole content is
//! hashed again and compared with the seal (a re-hash, not a check of file
//! identities: a few seconds per use).
//!
//! Only a caller that reserves what a build writes builds an area: the Task
//! runtime, through its storage ledger ([`prepare_for_consumer`]). The canonical cycle's
//! isolated gate lane holds no reservation and only opens a published area
//! ([`prepare_published`]); one that is not published is refused before
//! anything is written under the root.
//!
//! No Task or lane scratch holds these areas. The explicit lifecycle kind
//! `dependency_area_collect` requires cross-store reference closure plus the
//! separately verified entry cutover. Legacy/unknown consumers keep the root
//! ineligible for collection; the existing total cap still stops new growth.
use crate::TaskError;
use crate::domain::{regular, rejected, write_new};
use crate::model::sha256;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

pub(crate) const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
pub(crate) const SCHEMA: &str = "kagiroi.task.dependencies.v1";
const VENDOR_SOURCE: &str = "kagiroi-task-vendor";
/// Registry cache directories of crates.io: the sparse index (current cargo)
/// and the git index (older cargo).
const CRATES_IO_CACHE_PREFIXES: [&str; 2] = ["index.crates.io-", "github.com-"];
const CHECKSUM_FILE: &str = ".cargo-checksum.json";
pub(crate) const MAX_LOCK_BYTES: u64 = 16 << 20;
const MAX_PACKAGES: usize = 4096;
const MAX_CRATE_BYTES: u64 = 64 << 20;
const MAX_TOTAL_CRATE_BYTES: u64 = 2 << 30;
const MAX_CRATE_UNPACKED_BYTES: u64 = 512 << 20;
const MAX_AREA_BYTES: u64 = 4 << 30;
const MAX_CRATE_ENTRIES: usize = 65_536;
/// Entries listed in a receipt; the count is always recorded.
const LISTED: usize = 64;
/// The layout an area is unpacked to (a directory source with a
/// `.cargo-checksum.json` per package, the seal beside it); part of the key.
const AREA_CONTRACT: &str = "kagiroi.task.dependency_area.v1";
const SEAL_SCHEMA: &str = "kagiroi.task.dependency_area_seal.v1";
/// The rule of [`stubbed`]; part of the key.
const STUB_RULE: &str = "windows_target_only_families_v1";
const SEAL: &str = "seal.json";
const VENDOR: &str = "vendor";
const BUILD_LOCK: &str = ".build.lock";
const STAGING_PREFIX: &str = ".staging-";
/// How long a builder waits for the root's build lock.
const MAX_BUILD_WAIT: Duration = Duration::from_secs(20 * 60);
/// The most the whole areas root (every published area and any staging) may
/// hold, in allocated bytes, while no reclaimer of areas is wired (#195). A
/// build whose projected size would take the root past it is refused before
/// anything is written. Basis (measured on the real canonical Task, #210):
/// the Kagiroi lockfile's area is 348,921,856 allocated bytes (332.8 MiB,
/// 30,137 entries) with its Windows-only packages stubbed (627.4 MiB
/// before), so this holds 6 package sets of that size: the current one
/// while the next is built, and 4 more (other lockfiles of branches in use)
/// before an operator has to remove one. It is a quarter of one Task's
/// storage slot (8 GiB), and a single area larger than it (the per-area
/// limit is 4 GiB unpacked) cannot be built.
pub(crate) const STORE_CAP_BYTES: u64 = 2 << 30;
/// The library of a stubbed package: compiling it is an error.
const STUB_LIB: &str = "// Written by the Kagiroi Task runtime (#195): this package only has content\n\
     // for Windows targets and was not unpacked for this host.\n\
     compile_error!(\"kagiroi_dependency_stub: a Windows-only package stubbed in the Task \
     dependency area was compiled\");\n";

#[derive(Deserialize)]
struct LockFile {
    #[serde(default)]
    version: Option<i64>,
    #[serde(default)]
    package: Vec<LockPackage>,
}

#[derive(Deserialize)]
struct LockPackage {
    name: String,
    version: String,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    checksum: Option<String>,
}

/// A crates.io package pinned by the lockfile.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Pinned {
    pub name: String,
    pub version: String,
    pub checksum: String,
}

#[derive(Debug, Default)]
pub(crate) struct Lock {
    pub version: Option<i64>,
    pub registry: Vec<Pinned>,
    /// Workspace members and path dependencies (no source).
    pub local: Vec<(String, String)>,
    /// Packages this profile cannot provide, by kind only: a source URL is
    /// never recorded (it may carry credentials).
    pub unsupported: Vec<Value>,
}

fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn version_ok(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 128
        && version.as_bytes()[0].is_ascii_digit()
        && version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+'))
}

fn checksum_ok(checksum: &str) -> bool {
    checksum.len() == 64
        && checksum
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn euid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}

/// Packages whose content is only for Windows targets: the `windows-sys` and
/// `winapi` bindings and the import-library crates of each Windows target
/// (`windows_<arch>_<env>`, `winapi-<arch>-pc-windows-gnu`). In the area a
/// stubbed package keeps its manifest (cargo still resolves the lockfile
/// offline and `--locked`) and the lockfile checksum, and its library is a
/// `compile_error!`: a build that compiles one fails rather than passing on
/// an empty crate. Its build script, if any, is gone, which also fails a
/// build that needs it.
fn stubbed(name: &str) -> bool {
    matches!(name, "winapi" | "windows-sys")
        || name.starts_with("windows_")
        || (name.starts_with("winapi-") && name.ends_with("-pc-windows-gnu"))
}

fn listed(name: &str, version: &str, reason: &str) -> Value {
    let cut = |s: &str| s.chars().take(128).collect::<String>();
    json!({"name": cut(name), "version": cut(version), "reason": reason})
}

pub(crate) fn parse_lock(bytes: &[u8]) -> Result<Lock, TaskError> {
    let text = std::str::from_utf8(bytes).map_err(|_| rejected("dependency_lock_unreadable"))?;
    let file: LockFile =
        toml::from_str(text).map_err(|_| rejected("dependency_lock_unreadable"))?;
    if file.package.len() > MAX_PACKAGES {
        return Err(rejected("dependency_count_exceeded"));
    }
    let mut lock = Lock {
        version: file.version,
        ..Lock::default()
    };
    let mut seen = BTreeSet::new();
    for package in file.package {
        if !name_ok(&package.name) || !version_ok(&package.version) {
            lock.unsupported.push(listed(
                &package.name,
                &package.version,
                "invalid_name_or_version",
            ));
            continue;
        }
        match package.source.as_deref() {
            None => lock.local.push((package.name, package.version)),
            Some(CRATES_IO) => match package.checksum {
                Some(checksum) if checksum_ok(&checksum) => {
                    if !seen.insert((package.name.clone(), package.version.clone())) {
                        return Err(rejected("dependency_lock_unreadable"));
                    }
                    lock.registry.push(Pinned {
                        name: package.name,
                        version: package.version,
                        checksum,
                    });
                }
                // Lockfile v1 keeps checksums in [metadata]; not supported.
                _ => lock.unsupported.push(listed(
                    &package.name,
                    &package.version,
                    "checksum_missing",
                )),
            },
            Some(source) => {
                let kind = if source.starts_with("git+") {
                    "git_source"
                } else if source.starts_with("registry+") || source.starts_with("sparse+") {
                    "other_registry"
                } else {
                    "unknown_source"
                };
                lock.unsupported
                    .push(listed(&package.name, &package.version, kind));
            }
        }
    }
    Ok(lock)
}

/// The host cargo home as cargo itself resolves it: `CARGO_HOME`, else
/// `~/.cargo`.
pub(crate) fn host_cargo_home() -> Result<PathBuf, TaskError> {
    if let Some(dir) = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
    {
        return Ok(dir);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|home| home.join(".cargo"))
        .ok_or_else(|| rejected("home_directory_unavailable"))
}

/// crates.io cache directories under `<cargo home>/registry/cache`. Only the
/// directory listing is read; symlinked entries are skipped.
fn cache_dirs(cargo_home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(cargo_home.join("registry").join("cache")) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            CRATES_IO_CACHE_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs
}

/// Reads one pinned `.crate` file: a regular file (never through a symlink),
/// bounded, whose sha256 equals the lockfile checksum.
fn read_crate(dirs: &[PathBuf], pinned: &Pinned) -> Result<Vec<u8>, &'static str> {
    let file = format!("{}-{}.crate", pinned.name, pinned.version);
    let mut reason = "not_in_cache";
    for dir in dirs {
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(dir.join(&file));
        let handle = match opened {
            Ok(handle) => handle,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                reason = "not_a_regular_file";
                continue;
            }
        };
        let Ok(meta) = handle.metadata() else {
            reason = "not_a_regular_file";
            continue;
        };
        if !meta.is_file() {
            reason = "not_a_regular_file";
            continue;
        }
        if meta.len() > MAX_CRATE_BYTES {
            reason = "too_large";
            continue;
        }
        let mut bytes = Vec::new();
        if handle
            .take(MAX_CRATE_BYTES + 1)
            .read_to_end(&mut bytes)
            .is_err()
            || bytes.len() as u64 > MAX_CRATE_BYTES
        {
            reason = "unreadable";
            continue;
        }
        if sha256(&bytes) == pinned.checksum {
            return Ok(bytes);
        }
        reason = "checksum_mismatch";
    }
    Err(reason)
}

struct Entry {
    path: String,
    executable: bool,
    /// None for a directory.
    content: Option<Vec<u8>>,
}

fn archive_rejected() -> TaskError {
    rejected("dependency_archive_rejected")
}

/// The entries of a `.crate` (a gzip tar whose entries all lie under
/// `<name>-<version>/`): regular files and directories only, no path outside
/// the package, no two names differing only in case, bounded.
fn unpack_crate(pinned: &Pinned, bytes: &[u8]) -> Result<Vec<Entry>, TaskError> {
    let prefix = format!("{}-{}", pinned.name, pinned.version);
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    let mut entries = Vec::new();
    let mut aliases = crate::patch::CaseAliasGuard::default();
    let mut total = 0u64;
    let mut manifest = false;
    for entry in archive.entries().map_err(|_| archive_rejected())? {
        let mut entry = entry.map_err(|_| archive_rejected())?;
        let kind = entry.header().entry_type();
        // A pax global header describes the archive, not a file.
        if kind == tar::EntryType::XGlobalHeader {
            continue;
        }
        let raw = entry.path().map_err(|_| archive_rejected())?.into_owned();
        let mut parts = Vec::new();
        for component in raw.components() {
            let Component::Normal(part) = component else {
                return Err(archive_rejected());
            };
            let part = part.to_str().ok_or_else(archive_rejected)?;
            if part.is_empty() || part.chars().any(char::is_control) {
                return Err(archive_rejected());
            }
            parts.push(part);
        }
        if parts.first() != Some(&prefix.as_str()) {
            return Err(archive_rejected());
        }
        let path = parts[1..].join("/");
        if path.is_empty() {
            if kind.is_dir() {
                continue;
            }
            return Err(archive_rejected());
        }
        if path == CHECKSUM_FILE || !aliases.admit(&path) || entries.len() >= MAX_CRATE_ENTRIES {
            return Err(archive_rejected());
        }
        if kind.is_dir() {
            entries.push(Entry {
                path,
                executable: false,
                content: None,
            });
            continue;
        }
        if !kind.is_file() {
            return Err(archive_rejected());
        }
        let size = entry.size();
        total = total.saturating_add(size);
        if total > MAX_CRATE_UNPACKED_BYTES {
            return Err(rejected("dependency_size_limit_exceeded"));
        }
        let executable = entry.header().mode().map_err(|_| archive_rejected())? & 0o111 != 0;
        let mut content = Vec::new();
        (&mut entry)
            .take(size + 1)
            .read_to_end(&mut content)
            .map_err(|_| archive_rejected())?;
        if content.len() as u64 != size {
            return Err(archive_rejected());
        }
        manifest |= path == "Cargo.toml";
        entries.push(Entry {
            path,
            executable,
            content: Some(content),
        });
    }
    if !manifest {
        return Err(rejected("dependency_archive_manifest_missing"));
    }
    Ok(entries)
}

/// The entries of a stubbed package: its manifest and the stub library at the
/// manifest's `[lib] path` (default `src/lib.rs`).
fn stub_entries(entries: Vec<Entry>) -> Result<Vec<Entry>, TaskError> {
    let manifest = entries
        .into_iter()
        .find(|entry| entry.path == "Cargo.toml" && entry.content.is_some())
        .ok_or_else(|| rejected("dependency_archive_manifest_missing"))?;
    let text = std::str::from_utf8(manifest.content.as_deref().unwrap_or_default())
        .map_err(|_| archive_rejected())?;
    let parsed: toml::Value = toml::from_str(text).map_err(|_| archive_rejected())?;
    let lib = match parsed.get("lib").and_then(|lib| lib.get("path")) {
        None => "src/lib.rs",
        Some(path) => path
            .as_str()
            .filter(|path| {
                path.ends_with(".rs")
                    && path.len() <= 256
                    && Path::new(path).components().all(|part| {
                        matches!(part, Component::Normal(name)
                            if name.to_str().is_some_and(|name| !name.chars().any(char::is_control)))
                    })
            })
            .ok_or_else(archive_rejected)?,
    };
    Ok(vec![
        Entry {
            path: lib.to_string(),
            executable: false,
            content: Some(STUB_LIB.as_bytes().to_vec()),
        },
        manifest,
    ])
}

fn create_file(path: &Path, bytes: &[u8], executable: bool) -> Result<(), TaskError> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if executable { 0o755 } else { 0o644 })
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| archive_rejected())?;
    file.write_all(bytes).map_err(|e| rejected(e.to_string()))
}

/// #195 R2: files of an area made as APFS clones of the host registry's
/// unpacked sources (`registry/src/<crates.io index>/<name>-<version>/`, the
/// directory cargo itself unpacked the same `.crate` into). The content is
/// never taken from there: a clone is kept only when its bytes equal the
/// entry unpacked from the checked `.crate`; otherwise (and for a stubbed
/// package, a file the registry does not have, another volume) the file is
/// written from the archive as before. The counts go to the receipt.
#[derive(Default)]
struct VendorClones {
    /// `registry/src/<index>` directories, in the order of the cache ones.
    sources: Vec<PathBuf>,
    /// Set once cloning cannot work for any file (another volume, no clone
    /// support): every later file is written without trying.
    disabled: Option<String>,
    cloned_files: u64,
    cloned_bytes: u64,
    written_files: u64,
    /// Why a file was written instead (one count per reason).
    written_because: BTreeMap<String, u64>,
}

impl VendorClones {
    fn new(cache_dirs: &[PathBuf]) -> Self {
        let sources = cache_dirs
            .iter()
            .filter_map(|cache| {
                let name = cache.file_name()?;
                let registry = cache.parent()?.parent()?;
                Some(registry.join("src").join(name))
            })
            .collect();
        Self {
            sources,
            ..Self::default()
        }
    }

    fn written(&mut self, reason: &str) {
        self.written_files += 1;
        *self.written_because.entry(reason.to_string()).or_default() += 1;
    }

    /// Places one file: a checked clone when one can be made, else written.
    fn place(
        &mut self,
        package: Option<&str>,
        entry: &str,
        target: &Path,
        bytes: &[u8],
        executable: bool,
    ) -> Result<(), TaskError> {
        let reason = if let Some(reason) = &self.disabled {
            Some(reason.clone())
        } else if let Some(package) = package {
            self.try_clone(package, entry, target, bytes, executable)
        } else {
            Some("stubbed_package".to_string())
        };
        match reason {
            None => Ok(()),
            Some(reason) => {
                self.written(&reason);
                create_file(target, bytes, executable)
            }
        }
    }

    /// `None` when `target` is now a clone whose bytes equal `bytes`; else
    /// why not (and `target` does not exist).
    fn try_clone(
        &mut self,
        package: &str,
        entry: &str,
        target: &Path,
        bytes: &[u8],
        executable: bool,
    ) -> Option<String> {
        let mut last = "not_in_registry_sources".to_string();
        for source in &self.sources {
            let original = source.join(package).join(entry);
            match crate::tree_clone::clone_file(&original, target, executable) {
                Ok(_) => {
                    if same_content(target, bytes) {
                        self.cloned_files += 1;
                        self.cloned_bytes += bytes.len() as u64;
                        return None;
                    }
                    let _ = fs::remove_file(target);
                    last = "registry_source_differs".into();
                }
                Err(reason) => {
                    // A clone made but not finished (mode, flags) is removed.
                    if fs::symlink_metadata(target).is_ok() {
                        let _ = fs::remove_file(target);
                    }
                    if reason.contains("cross_device")
                        || reason.contains("filesystem_without_clone")
                        || reason == "platform_without_clone"
                    {
                        self.disabled = Some(reason.clone());
                        return Some(reason);
                    }
                    last = reason;
                }
            }
        }
        Some(last)
    }

    fn record(&self) -> Value {
        json!({
            "mechanism": "apfs_clone_of_registry_source_checked_against_archive_entry",
            "registry_sources": self.sources.iter()
                .filter_map(|dir| dir.file_name().and_then(|name| name.to_str()))
                .collect::<Vec<_>>(),
            "cloned_files": self.cloned_files,
            "cloned_logical_bytes": self.cloned_bytes,
            "written_files": self.written_files,
            "written_because": self.written_because,
            "disabled": self.disabled,
        })
    }
}

/// Whether the regular file at `path` holds exactly `bytes` (read without
/// following a symlink).
fn same_content(path: &Path, bytes: &[u8]) -> bool {
    let Ok(file) = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
    {
        return false;
    }
    let mut content = Vec::with_capacity(bytes.len());
    file.take(bytes.len() as u64 + 1)
        .read_to_end(&mut content)
        .is_ok()
        && content == bytes
}

/// Writes one package into a directory source: its files and the
/// `.cargo-checksum.json` cargo checks them against, whose `package` is the
/// lockfile checksum. Files are clones of the registry's unpacked source
/// when their bytes are the archive's ([`VendorClones`]).
fn write_package(
    vendor: &Path,
    pinned: &Pinned,
    entries: &[Entry],
    clones: &mut VendorClones,
) -> Result<(), TaskError> {
    let package = format!("{}-{}", pinned.name, pinned.version);
    let root = vendor.join(&package);
    fs::create_dir(&root).map_err(|_| archive_rejected())?;
    let from = (!stubbed(&pinned.name)).then_some(package.as_str());
    let mut files = BTreeMap::new();
    for entry in entries {
        let target = root.join(&entry.path);
        match &entry.content {
            None => fs::create_dir_all(&target).map_err(|_| archive_rejected())?,
            Some(bytes) => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(|_| archive_rejected())?;
                }
                clones.place(from, &entry.path, &target, bytes, entry.executable)?;
                files.insert(entry.path.clone(), sha256(bytes));
            }
        }
    }
    let checksums = json!({"files": files, "package": pinned.checksum});
    create_file(
        &root.join(CHECKSUM_FILE),
        checksums.to_string().as_bytes(),
        false,
    )
}

/// SHA-256 through sha2 0.11, which selects the CPU's SHA extensions at run
/// time. The workspace's sha2 0.10 is software-forced (`force-soft`, for the
/// freestanding x86 target); the digest function and every value are the
/// same, only the throughput differs (#195 C: the gate-reuse context and the
/// dependency-area recheck hash about 2 GB per use).
pub(crate) type FastSha256 = sha2_resume::Sha256;

/// Lowercase hex of a digest.
pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

/// A digest of a dependency area's directory source: every path, its kind
/// (directory, file, executable file) and content. Anything else (a symlink, a
/// FIFO) makes the area invalid.
pub(crate) fn vendor_digest(root: &Path) -> Result<String, TaskError> {
    use sha2_resume::Digest as _;
    fn walk(root: &Path, dir: &Path, hasher: &mut FastSha256) -> Result<(), TaskError> {
        let mut names = fs::read_dir(dir)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<Result<Vec<_>, _>>()?;
        names.sort();
        for name in names {
            let path = dir.join(&name);
            let relative = path
                .strip_prefix(root)
                .ok()
                .and_then(Path::to_str)
                .ok_or_else(|| rejected("dependency_area_entry_not_permitted"))?
                .to_string();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() {
                hasher.update(format!("d\0{relative}\0\n"));
                walk(root, &path, hasher)?;
            } else if meta.is_file() {
                let mut file = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
                    .open(&path)?;
                let mut content = FastSha256::new();
                let mut buffer = vec![0u8; 64 * 1024];
                loop {
                    let read = file.read(&mut buffer)?;
                    if read == 0 {
                        break;
                    }
                    content.update(&buffer[..read]);
                }
                let kind = if meta.mode() & 0o111 != 0 { "x" } else { "f" };
                hasher.update(format!(
                    "{kind}\0{relative}\0{}\n",
                    hex(content.finalize().as_slice())
                ));
            } else {
                return Err(rejected("dependency_area_entry_not_permitted"));
            }
        }
        Ok(())
    }
    let mut hasher = FastSha256::new();
    walk(root, root, &mut hasher)?;
    Ok(hex(hasher.finalize().as_slice()))
}

/// The cargo configuration of one area: crates.io is replaced by the area's
/// directory source and cargo stays offline.
pub(crate) fn cargo_config(vendor: &Path) -> Result<String, TaskError> {
    let text = vendor.to_str().ok_or_else(|| rejected("non_utf8_path"))?;
    if text
        .chars()
        .any(|c| c.is_control() || c == '"' || c == '\\')
    {
        return Err(rejected("dependency_path_not_representable"));
    }
    Ok(format!(
        "# Written by the Kagiroi Task runtime. Dependencies come only from the\n\
         # Task-private directory source below; there is no network.\n\
         [source.crates-io]\nreplace-with = \"{VENDOR_SOURCE}\"\n\n\
         [source.{VENDOR_SOURCE}]\ndirectory = \"{text}\"\n\n\
         [net]\noffline = true\n"
    ))
}

/// One consumer's view of the shared area: the area's directory source and
/// the consumer's own cargo home, whose configuration points at it.
#[derive(Clone, Copy)]
pub(crate) struct Area<'a> {
    pub vendor: &'a Path,
    pub cargo_home: &'a Path,
}

/// The names, under a Task's state directory, of one consumer's Cargo area:
/// its cargo home, build output and temporary directory. Its dependencies are
/// the shared area's (#195), never a Task directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CargoAreaNames {
    pub cargo_home: &'static str,
    pub target: &'static str,
    pub tmp: &'static str,
}

impl CargoAreaNames {
    pub(crate) fn all(&self) -> [&'static str; 3] {
        [self.cargo_home, self.target, self.tmp]
    }
}

/// The agent's Cargo area: the dependency check (`cargo metadata`) and the
/// agent use it, whatever the profile or adapter.
pub(crate) const AGENT_CARGO: CargoAreaNames = CargoAreaNames {
    cargo_home: "agent-cargo-home",
    target: "agent-target",
    tmp: "agent-tmp",
};

/// The verification's Cargo area: only the Task's own `cargo test` uses it.
pub(crate) const VERIFY_CARGO: CargoAreaNames = CargoAreaNames {
    cargo_home: "verify-cargo-home",
    target: "verify-target",
    tmp: "verify-tmp",
};

/// One consumer's Cargo area, created (each directory exists, private, empty).
pub(crate) struct CargoArea {
    pub cargo_home: PathBuf,
    pub target: PathBuf,
    pub tmp: PathBuf,
}

impl CargoArea {
    /// Creates the three directories with `create` (which makes one private
    /// directory under the Task's state directory and returns its path).
    pub(crate) fn create(
        names: &CargoAreaNames,
        create: &dyn Fn(&str) -> Result<PathBuf, TaskError>,
    ) -> Result<Self, TaskError> {
        Ok(Self {
            target: create(names.target)?,
            tmp: create(names.tmp)?,
            cargo_home: create(names.cargo_home)?,
        })
    }

    /// This consumer's view of the shared area `vendor`.
    pub(crate) fn dependencies<'a>(&'a self, vendor: &'a Path) -> Area<'a> {
        Area {
            vendor,
            cargo_home: &self.cargo_home,
        }
    }
}

/// Who consumes the dependencies of an agent Task's verification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum VerifyConsumer {
    /// `cargo test` in the verify copy, with the Task's verify Cargo area.
    TaskCargoTest,
    /// The canonical cycle's gates, in its isolated gate lane
    /// ([`crate::isolated::GateLane`]), which opens the shared area of the
    /// lane tree's Cargo.lock through its own cargo home. The Task creates no
    /// verify Cargo area and binds the gate lane's dependency digest after the
    /// cycle.
    CanonicalGateLane,
}

/// Which Task-private Cargo areas an agent run creates, derived from its
/// verification profile before anything is prepared (#148 W2a). The agent's
/// area is always created; the verification's only when the Task's own
/// `cargo test` consumes it. The verify copy of the source is not part of
/// this: every profile applies the recorded diff to its own copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct AreaPlan {
    pub verify: VerifyConsumer,
}

pub(crate) const AREA_PLAN_SCHEMA: &str = "kagiroi.task.area_plan.v2";

impl AreaPlan {
    pub(crate) fn for_profile(profile: &crate::VerificationProfileV1) -> Self {
        Self {
            verify: match profile {
                crate::VerificationProfileV1::RustCargoTest => VerifyConsumer::TaskCargoTest,
                crate::VerificationProfileV1::KagiroiDevelopmentCycle => {
                    VerifyConsumer::CanonicalGateLane
                }
            },
        }
    }

    /// The verification's Cargo area, when the Task itself consumes it.
    pub(crate) fn verify_cargo(&self) -> Option<&'static CargoAreaNames> {
        match self.verify {
            VerifyConsumer::TaskCargoTest => Some(&VERIFY_CARGO),
            VerifyConsumer::CanonicalGateLane => None,
        }
    }

    /// The scratch areas a run of this plan never creates.
    pub(crate) fn not_created(&self) -> Vec<&'static str> {
        match self.verify_cargo() {
            Some(_) => Vec::new(),
            None => VERIFY_CARGO.all().to_vec(),
        }
    }

    /// What the run records with its dependency preparation: each area it
    /// creates with its consumers, and the areas it does not create.
    pub(crate) fn record(&self) -> Value {
        let mut areas = serde_json::Map::new();
        for name in AGENT_CARGO.all() {
            areas.insert(name.into(), json!(["dependencies-check", "agent"]));
        }
        if let Some(verify) = self.verify_cargo() {
            for name in verify.all() {
                areas.insert(name.into(), json!(["verify"]));
            }
        }
        json!({
            "schema": AREA_PLAN_SCHEMA,
            "verification_consumer": match self.verify {
                VerifyConsumer::TaskCargoTest => "task_cargo_test",
                VerifyConsumer::CanonicalGateLane => "canonical_gate_lane",
            },
            "areas": areas,
            "not_created": self.not_created(),
            // Every consumer reads the one shared area of the package set
            // (#195); no plan creates a per-Task directory source.
            "dependencies": "shared_read_only_area",
        })
    }
}

pub(crate) struct Prepared {
    pub digest: String,
    pub lock: Lock,
    /// The shared area's directory source (canonical, read-only).
    pub vendor: PathBuf,
    /// Whether this preparation built (and published) the area.
    pub built: bool,
}

/// The shared dependency areas root under a home directory.
pub(crate) fn shared_root(home: &Path) -> PathBuf {
    home.join(".kagiroi").join("dependency-areas")
}

/// `path`, or its nearest ancestor that exists: the filesystem `path` is (or
/// will be, once created) on.
pub(crate) fn existing_ancestor(path: &Path) -> PathBuf {
    path.ancestors()
        .find(|ancestor| fs::symlink_metadata(ancestor).is_ok())
        .unwrap_or(Path::new("/"))
        .to_path_buf()
}

#[cfg(test)]
thread_local! {
    /// A test's own dependency areas root on this thread, in place of the
    /// home's: a unit test never writes the host's shared areas.
    static TEST_SHARED_ROOT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn use_shared_root_for_test(root: PathBuf) {
    TEST_SHARED_ROOT.with(|slot| *slot.borrow_mut() = Some(root));
}

/// The shared dependency areas root of this user (`$HOME`, not `CARGO_HOME`:
/// the area is the runtime's state, not cargo's).
pub(crate) fn host_shared_root() -> Result<PathBuf, TaskError> {
    #[cfg(test)]
    if let Some(root) = TEST_SHARED_ROOT.with(|slot| slot.borrow().clone()) {
        return Ok(root);
    }
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .map(|home| shared_root(&home))
        .ok_or_else(|| rejected("home_directory_unavailable"))
}

/// The reason an area that is not published is refused to a caller without a
/// reservation ([`prepare_published`]); nothing was written under the root.
pub(crate) const BUILD_UNRESERVED: &str = "dependency_area_build_unreserved";

/// Opens (building it first when it is not published yet) the shared area of
/// the lockfile's package set under `root` and writes each cargo home's
/// configuration. The receipt is always returned, with the reason when
/// preparation stopped.
#[cfg(test)]
pub(crate) fn prepare(
    lock: Option<&[u8]>,
    host_cargo_home: &Path,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    admit_build: AdmitBuild<'_>,
) -> (Value, Result<Prepared, TaskError>) {
    prepare_for_consumer(
        lock,
        host_cargo_home,
        root,
        cargo_homes,
        check_active,
        admit_build,
        crate::dependency_references::Consumer::Unregistered,
    )
}

/// The Task owner is registered before any cargo configuration points at
/// the area. The caller's existing reservation remains the primary owner.
pub(crate) fn prepare_for_consumer(
    lock: Option<&[u8]>,
    host_cargo_home: &Path,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    admit_build: AdmitBuild<'_>,
    consumer: crate::dependency_references::Consumer<'_>,
) -> (Value, Result<Prepared, TaskError>) {
    let build = Build {
        host_cargo_home,
        admit: admit_build,
        cap: STORE_CAP_BYTES,
    };
    prepare_with(
        lock,
        root,
        cargo_homes,
        check_active,
        Some(&build),
        consumer,
    )
}

/// What building an area will write, projected from the archives before
/// anything is written: logical bytes and entries as they will be, and
/// allocated bytes as each file's length rounded up to the filesystem's
/// block (directories hold no blocks on APFS).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Projection {
    pub allocated_bytes: u64,
    pub logical_bytes: u64,
    pub entries: u64,
}

/// Called under the build lock, once the projection fits the store's cap
/// and before the staging directory exists, with the area's path (where it
/// will be published): the builder reserves what it is about to write. An
/// error stops the build with nothing written.
pub(crate) type AdmitBuild<'a> = &'a dyn Fn(&Path, &Projection) -> Result<(), TaskError>;

/// Fixture preparation with the cap of the whole areas root given.
#[cfg(all(test, target_os = "macos"))]
pub(crate) fn prepare_capped(
    lock: Option<&[u8]>,
    host_cargo_home: &Path,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    admit_build: AdmitBuild<'_>,
    cap: u64,
) -> (Value, Result<Prepared, TaskError>) {
    let build = Build {
        host_cargo_home,
        admit: admit_build,
        cap,
    };
    prepare_with(
        lock,
        root,
        cargo_homes,
        check_active,
        Some(&build),
        crate::dependency_references::Consumer::Unregistered,
    )
}

/// For a caller that holds no reservation for a build (the
/// canonical cycle's isolated gate lane; #195): the area published under
/// the lockfile's key is opened and checked as [`prepare_for_consumer`] opens it, and an
/// area that is not published is refused ([`BUILD_UNRESERVED`]) before
/// anything is written under `root`: no root, build lock, staging directory
/// or area is created, and stale staging is left for the next builder.
#[cfg(test)]
pub(crate) fn prepare_published(
    lock: Option<&[u8]>,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
) -> (Value, Result<Prepared, TaskError>) {
    prepare_published_for_consumer(
        lock,
        root,
        cargo_homes,
        check_active,
        crate::dependency_references::Consumer::Unregistered,
    )
}

/// A gate borrows only an independently validated parent reference; an
/// invalid parent is an error, never an unregistered fallback.
pub(crate) fn prepare_published_for_consumer(
    lock: Option<&[u8]>,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    consumer: crate::dependency_references::Consumer<'_>,
) -> (Value, Result<Prepared, TaskError>) {
    prepare_with(lock, root, cargo_homes, check_active, None, consumer)
}

fn prepare_with(
    lock: Option<&[u8]>,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    build: Option<&Build<'_>>,
    consumer: crate::dependency_references::Consumer<'_>,
) -> (Value, Result<Prepared, TaskError>) {
    let mut receipt = json!({
        "schema": SCHEMA,
        "source": "host_registry_cache",
        "read_scope": "registry/cache/<crates.io index>/<name>-<version>.crate of each locked crates.io package; registry/src/<crates.io index>/<name>-<version>/<file> only as the original of an APFS clone, kept when its bytes equal the checked archive's entry (#195 R2)",
        "integrity": "sha256_equals_cargo_lock_checksum",
        "sharing": "one_read_only_area_per_package_set",
        "network": "not_used",
        // Who may build an area that is not published: a caller whose
        // reservation admits the build, or no one (only a published area is
        // opened).
        "build_admission": if build.is_some() { "caller_reservation" } else { "none_published_area_only" },
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let result = prepare_area(
        lock,
        root,
        cargo_homes,
        check_active,
        build,
        consumer,
        &mut receipt,
    );
    match &result {
        Ok(prepared) => {
            receipt["outcome"] = json!("prepared");
            receipt["vendor_sha256"] = json!(prepared.digest);
        }
        Err(error) => {
            receipt["outcome"] = json!("stopped");
            receipt["reason"] = json!(error.to_string());
        }
    }
    (receipt, result)
}

/// The key of a package set: each package's name, version, lockfile checksum
/// and whether it is stubbed, with the contract and the stub rule.
fn area_key(lock: &Lock) -> String {
    let mut packages: Vec<_> = lock
        .registry
        .iter()
        .map(|p| {
            (
                p.name.as_str(),
                p.version.as_str(),
                p.checksum.as_str(),
                stubbed(&p.name),
            )
        })
        .collect();
    packages.sort();
    let material = json!({"contract": AREA_CONTRACT, "stub_rule": STUB_RULE, "packages": packages});
    sha256(material.to_string().as_bytes())
}

/// How an area that is not published is built: from the host registry
/// cache, admitted by the caller's reservation, within the root's cap.
struct Build<'a> {
    host_cargo_home: &'a Path,
    admit: AdmitBuild<'a>,
    cap: u64,
}

/// Opens the lockfile's area under `root`, or builds it with `build`; with
/// no `build` an area that is not published is refused before anything is
/// written.
fn prepare_area(
    lock: Option<&[u8]>,
    root: &Path,
    cargo_homes: &[&Path],
    check_active: &dyn Fn() -> Result<(), TaskError>,
    build: Option<&Build<'_>>,
    consumer: crate::dependency_references::Consumer<'_>,
    receipt: &mut Value,
) -> Result<Prepared, TaskError> {
    let bytes = lock.ok_or_else(|| rejected("dependency_lock_missing"))?;
    receipt["lock_sha256"] = json!(sha256(bytes));
    let lock = parse_lock(bytes)?;
    receipt["lock_version"] = json!(lock.version);
    receipt["registry_packages"] = json!(lock.registry.len());
    receipt["local_packages"] = json!(lock.local.len());
    if !lock.unsupported.is_empty() {
        receipt["unsupported_count"] = json!(lock.unsupported.len());
        receipt["unsupported"] = json!(&lock.unsupported[..lock.unsupported.len().min(LISTED)]);
        return Err(rejected("dependency_source_unsupported"));
    }
    let key = area_key(&lock);
    let stubs: Vec<Value> = lock
        .registry
        .iter()
        .filter(|p| stubbed(&p.name))
        .map(|p| listed(&p.name, &p.version, "windows_target_only"))
        .collect();
    receipt["area"] = json!({
        "key": key, "contract": AREA_CONTRACT, "stub_rule": STUB_RULE,
        "stubbed_count": stubs.len(), "stubbed": &stubs[..stubs.len().min(LISTED)],
        "integrity_before_use": "full_content_rehash_equals_seal",
        // A stub that is compiled fails the build; that no required gate of
        // this repository compiles one is shown for every triple and feature
        // they build by deps::tests::no_stubbed_package_is_in_a_build_graph_of_a_required_gate.
        "stub_scope": {"compiled_stub": "compile_error",
            "proof": "deps::tests::no_stubbed_package_is_in_a_build_graph_of_a_required_gate"},
        "lifecycle": {"state": "retained", "reclaim": "explicit_dependency_area_collect",
            "reason": "complete_cross_store_capture_required"},
    });
    // A caller without a reservation creates nothing, the root included: no
    // area is published under a root that does not exist.
    if build.is_none() && fs::symlink_metadata(root).is_err() {
        receipt["area"]["path"] = json!(root.join(&key));
        receipt["area"]["built"] = json!(false);
        return Err(rejected(BUILD_UNRESERVED));
    }
    let root = ensure_root(root)?;
    let area = root.join(&key);
    receipt["area"]["path"] = json!(area);
    // The filesystem the areas live on: not necessarily the Task store's or
    // the lanes root's, so a builder's reservation names it as a root of its
    // own (the ledger keeps one share per filesystem).
    receipt["area"]["volume"] = match crate::storage::volume(&root) {
        Ok(volume) => json!({
            "root": root, "device": volume.device,
            "available_bytes": volume.available_bytes, "total_bytes": volume.total_bytes,
        }),
        Err(error) => json!({"root": root, "unavailable": error.to_string()}),
    };
    let started = Instant::now();
    let digest = match read_area_seal(&area, &key)? {
        Some(digest) => {
            receipt["area"]["built"] = json!(false);
            digest
        }
        None => {
            // Refused before the build lock (its file), the stale staging
            // removal and the projection: nothing under the root changes.
            let Some(build) = build else {
                receipt["area"]["built"] = json!(false);
                return Err(rejected(BUILD_UNRESERVED));
            };
            let guard = build_lock(&root, &area, check_active)?;
            match (guard, read_area_seal(&area, &key)?) {
                (_, Some(digest)) => {
                    receipt["area"]["built"] = json!(false);
                    digest
                }
                (Some(_guard), None) => {
                    let (digest, published) =
                        build_area(&root, &area, &key, &lock, check_active, build, receipt)?;
                    receipt["area"]["built"] = json!(true);
                    if !published {
                        // Another builder published the key first: its bytes
                        // must be the ones this builder made.
                        let theirs = read_area_seal(&area, &key)?
                            .ok_or_else(|| rejected("dependency_area_invalid"))?;
                        if theirs != digest {
                            return Err(rejected("dependency_area_digest_mismatch"));
                        }
                    }
                    digest
                }
                (None, None) => return Err(rejected("dependency_area_invalid")),
            }
        }
    };
    check_active()?;
    // Verify the published bytes while the reference lock excludes reclaim.
    // A failed check leaves both the reference index and Cargo homes untouched.
    let reference = crate::dependency_references::Guard::acquire(&root, check_active)?;
    if open_area(&area, &key)?.as_deref() != Some(digest.as_str()) {
        return Err(rejected("dependency_area_changed_before_reference"));
    }
    receipt["area"]["ready_ms"] = json!(started.elapsed().as_millis() as u64);
    check_active()?;
    let reference = crate::dependency_references::register(
        reference,
        &area,
        &key,
        receipt["area"]["built"] == true,
        consumer,
        cargo_homes,
        check_active,
    )?;
    receipt["area"]["reference"] = reference.receipt.clone();
    let vendor = area.join(VENDOR);
    reference.validate_configuration(cargo_homes)?;
    for home in cargo_homes {
        write_new(&home.join("config.toml"), cargo_config(&vendor)?.as_bytes())?;
    }
    reference.validate_configuration(cargo_homes)?;
    drop(reference);
    Ok(Prepared {
        digest,
        lock,
        vendor,
        built: receipt["area"]["built"] == true,
    })
}

/// The areas root, created private (0700) when missing: a real directory of
/// this user that no one else can write. Returned canonical (cargo and the
/// Seatbelt profile see canonical paths).
fn ensure_root(root: &Path) -> Result<PathBuf, TaskError> {
    let invalid = || rejected("dependency_area_root_invalid");
    if !root.is_absolute() {
        return Err(invalid());
    }
    if fs::symlink_metadata(root).is_err() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(root)
            .map_err(|e| rejected(format!("dependency_area_root_unavailable:{e}")))?;
    }
    let meta = fs::symlink_metadata(root).map_err(|_| invalid())?;
    if !meta.is_dir() || meta.uid() != euid() || meta.mode() & 0o022 != 0 {
        return Err(invalid());
    }
    fs::canonicalize(root).map_err(|_| invalid())
}

fn read_only_dir(meta: &fs::Metadata) -> bool {
    meta.is_dir() && meta.uid() == euid() && meta.mode() & 0o222 == 0
}

/// Observes an area's publication and expected digest. The caller must
/// compare the vendor bytes with the seal before handing the area to Cargo.
fn read_area_seal(area: &Path, key: &str) -> Result<Option<String>, TaskError> {
    let invalid = || rejected("dependency_area_invalid");
    let meta = match fs::symlink_metadata(area) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(invalid()),
    };
    let vendor = area.join(VENDOR);
    if !read_only_dir(&meta) || !fs::symlink_metadata(&vendor).is_ok_and(|m| read_only_dir(&m)) {
        return Err(invalid());
    }
    let seal: Value =
        serde_json::from_slice(&regular(&area.join(SEAL), 64 << 10)?).map_err(|_| invalid())?;
    let digest = seal["vendor_sha256"]
        .as_str()
        .filter(|digest| checksum_ok(digest))
        .ok_or_else(invalid)?
        .to_string();
    if seal["schema"] != SEAL_SCHEMA
        || seal["key"] != key
        || seal["contract"] != AREA_CONTRACT
        || seal["stub_rule"] != STUB_RULE
    {
        return Err(invalid());
    }
    Ok(Some(digest))
}

/// Checks the area against its seal before use. A mismatching tree is
/// corrupt even if its directory and seal are still read-only.
fn open_area(area: &Path, key: &str) -> Result<Option<String>, TaskError> {
    let Some(digest) = read_area_seal(area, key)? else {
        return Ok(None);
    };
    if vendor_digest(&area.join(VENDOR)).ok().as_deref() != Some(digest.as_str()) {
        return Err(rejected("dependency_area_invalid"));
    }
    Ok(Some(digest))
}

/// The root's build lock: one builder at a time. It is taken without blocking
/// and retried while the run is active; an area published meanwhile under
/// the key ends the wait (`None`).
fn build_lock(
    root: &Path,
    area: &Path,
    check_active: &dyn Fn() -> Result<(), TaskError>,
) -> Result<Option<File>, TaskError> {
    use std::os::fd::AsRawFd;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(root.join(BUILD_LOCK))
        .map_err(|e| rejected(format!("dependency_area_lock_unavailable:{e}")))?;
    let started = Instant::now();
    loop {
        // SAFETY: flock on a descriptor this function owns.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(Some(file));
        }
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(rejected(format!(
                "dependency_area_lock_unavailable:{error}"
            )));
        }
        check_active()?;
        if fs::symlink_metadata(area).is_ok() {
            return Ok(None);
        }
        if started.elapsed() > MAX_BUILD_WAIT {
            return Err(rejected("dependency_area_build_busy"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Removes a tree this module staged (read-only once sealed): directories are
/// made writable first; a symlink is removed, never followed.
pub(crate) fn remove_tree(path: &Path) -> std::io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return fs::remove_file(path);
    }
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                stack.push(entry.path());
            }
        }
    }
    fs::remove_dir_all(path)
}

/// Makes a staged tree read-only: files keep only their read and execute
/// bits, directories become 0555 (each after its children).
pub(crate) fn make_read_only(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let (kind, path) = (entry.file_type()?, entry.path());
        if kind.is_dir() {
            make_read_only(&path)?;
        } else if kind.is_file() {
            let executable = fs::symlink_metadata(&path)?.mode() & 0o111 != 0;
            let mode = if executable { 0o555 } else { 0o444 };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode))?;
        }
    }
    fs::set_permissions(dir, fs::Permissions::from_mode(0o555))
}

/// Renames `staging` to `area` unless `area` exists (never replaces it).
#[cfg(target_os = "macos")]
pub(crate) fn publish(staging: &Path, area: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(staging.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(area.as_os_str().as_bytes())?;
    // SAFETY: two NUL-terminated paths; RENAME_EXCL fails with EEXIST instead
    // of replacing `area`.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn publish(staging: &Path, area: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let from = std::ffi::CString::new(staging.as_os_str().as_bytes())?;
    let to = std::ffi::CString::new(area.as_os_str().as_bytes())?;
    // SAFETY: two NUL-terminated paths; RENAME_NOREPLACE fails with EEXIST
    // instead of replacing `area`.
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn publish(_staging: &Path, _area: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Builds the area under the build lock in a private staging directory and
/// publishes it. Returns its digest and whether this builder published it
/// (false: the key was published by another builder first).
fn build_area(
    root: &Path,
    area: &Path,
    key: &str,
    lock: &Lock,
    check_active: &dyn Fn() -> Result<(), TaskError>,
    build: &Build<'_>,
    receipt: &mut Value,
) -> Result<(String, bool), TaskError> {
    let host_cargo_home = build.host_cargo_home;
    static STAGED: AtomicU64 = AtomicU64::new(0);
    // Under the lock no other builder runs: a staging directory here was left
    // by one that stopped, and was never an area.
    let mut stale = 0u64;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX)
        {
            remove_tree(&entry.path())
                .map_err(|e| rejected(format!("dependency_area_staging_unremovable:{e}")))?;
            stale += 1;
        }
    }
    receipt["area"]["stale_staging_removed"] = json!(stale);
    // Before anything is written: what the build will write (every archive
    // is read, checked and unpacked in memory once for this), whether the
    // whole root stays within its cap with it, and the caller's reservation.
    let started = Instant::now();
    let block = fs::metadata(root).map_or(4096, |meta| meta.blksize().max(512));
    let projection = project(lock, host_cargo_home, block, check_active, receipt)?;
    receipt["area"]["projection"] = json!({
        "allocated_bytes": projection.allocated_bytes, "logical_bytes": projection.logical_bytes,
        "entries": projection.entries, "block_bytes": block,
        "projection_ms": started.elapsed().as_millis() as u64,
    });
    let held = crate::storage::usage(root, crate::storage::MAX_WALK_ENTRIES);
    receipt["area"]["store"] = json!({
        "allocated_bytes": held.allocated_bytes, "entries": held.entries,
        "complete": held.complete, "cap_bytes": build.cap,
        "after_build_bytes": held.allocated_bytes.saturating_add(projection.allocated_bytes),
        "scope": "every published area and staging directory under the root",
    });
    if !held.complete {
        return Err(rejected("dependency_area_store_unmeasured"));
    }
    if held
        .allocated_bytes
        .saturating_add(projection.allocated_bytes)
        > build.cap
    {
        return Err(rejected("dependency_area_store_capacity_exceeded"));
    }
    (build.admit)(area, &projection)?;
    receipt["area"]["build_admitted"] = json!(true);
    let staging = root.join(format!(
        "{STAGING_PREFIX}{key}-{}-{}",
        std::process::id(),
        STAGED.fetch_add(1, Ordering::SeqCst)
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&staging)
        .map_err(|e| rejected(format!("dependency_area_staging_unavailable:{e}")))?;
    let started = Instant::now();
    let result = (|| {
        let vendor = staging.join(VENDOR);
        fs::DirBuilder::new().mode(0o700).create(&vendor)?;
        let digest = unpack_into(lock, host_cargo_home, &vendor, check_active, receipt)?;
        let seal = json!({
            "schema": SEAL_SCHEMA, "key": key, "contract": AREA_CONTRACT, "stub_rule": STUB_RULE,
            "vendor_sha256": digest, "registry_packages": lock.registry.len(),
            "stubbed": receipt["area"]["stubbed"], "unpacked_bytes": receipt["unpacked_bytes"],
            "acceptance_eligible": false, "release_proof": false,
        });
        write_new(&staging.join(SEAL), seal.to_string().as_bytes())?;
        let built = crate::storage::usage(&staging, crate::storage::MAX_WALK_ENTRIES);
        receipt["area"]["built_allocated_bytes"] = json!(built.allocated_bytes);
        receipt["area"]["built_entries"] = json!(built.entries);
        make_read_only(&staging)?;
        check_active()?;
        match publish(&staging, area) {
            Ok(()) => Ok((digest, true)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok((digest, false)),
            Err(error) => Err(rejected(format!("dependency_area_publish_failed:{error}"))),
        }
    })();
    receipt["area"]["build_ms"] = json!(started.elapsed().as_millis() as u64);
    if !matches!(result, Ok((_, true))) {
        let _ = remove_tree(&staging);
    }
    result
}

/// Reads, checks and unpacks (in memory; stubbed ones as stubs) every
/// locked package from the host registry cache and hands each one's entries
/// to `each`. Every package is looked up even after one is missing, so the
/// receipt lists every missing package; none is handed over then. Returns
/// the unpacked bytes.
fn for_each_package(
    lock: &Lock,
    host_cargo_home: &Path,
    check_active: &dyn Fn() -> Result<(), TaskError>,
    receipt: &mut Value,
    each: &mut dyn FnMut(&Pinned, &[Entry]) -> Result<(), TaskError>,
) -> Result<u64, TaskError> {
    let dirs = cache_dirs(host_cargo_home);
    receipt["cache_directories"] = json!(
        dirs.iter()
            .filter_map(|dir| dir.file_name().and_then(|name| name.to_str()))
            .collect::<Vec<_>>()
    );
    let mut missing = Vec::new();
    let mut read = 0u64;
    let mut unpacked = 0u64;
    for pinned in &lock.registry {
        check_active()?;
        let bytes = match read_crate(&dirs, pinned) {
            Ok(bytes) => bytes,
            Err(reason) => {
                missing.push(listed(&pinned.name, &pinned.version, reason));
                continue;
            }
        };
        read += bytes.len() as u64;
        if read > MAX_TOTAL_CRATE_BYTES {
            return Err(rejected("dependency_size_limit_exceeded"));
        }
        // Once one is missing nothing more is unpacked; the rest are still
        // looked up so the receipt lists every missing package.
        if !missing.is_empty() {
            continue;
        }
        // A stubbed package's archive is checked like any other first.
        let mut entries = unpack_crate(pinned, &bytes).inspect_err(|_| {
            receipt["rejected_package"] = listed(&pinned.name, &pinned.version, "archive");
        })?;
        if stubbed(&pinned.name) {
            entries = stub_entries(entries)?;
        }
        unpacked += entries
            .iter()
            .filter_map(|entry| entry.content.as_ref())
            .map(|content| content.len() as u64)
            .sum::<u64>();
        if unpacked > MAX_AREA_BYTES {
            return Err(rejected("dependency_size_limit_exceeded"));
        }
        each(pinned, &entries)?;
    }
    if !missing.is_empty() {
        receipt["missing_count"] = json!(missing.len());
        receipt["missing"] = json!(&missing[..missing.len().min(LISTED)]);
        return Err(rejected("dependency_cache_missing"));
    }
    check_active()?;
    Ok(unpacked)
}

/// What unpacking every locked package will write under the area (see
/// [`Projection`]): each package's directory, its directories and files,
/// and its `.cargo-checksum.json` (of the exact length it will have, every
/// hash being 64 hex digits), plus the area, `vendor` and the seal.
fn project(
    lock: &Lock,
    host_cargo_home: &Path,
    block: u64,
    check_active: &dyn Fn() -> Result<(), TaskError>,
    receipt: &mut Value,
) -> Result<Projection, TaskError> {
    let blocks = |bytes: u64| bytes.div_ceil(block).saturating_mul(block);
    // The area and `vendor` directories, and the seal (one block).
    let mut projection = Projection {
        allocated_bytes: block,
        logical_bytes: 0,
        entries: 3,
    };
    for_each_package(
        lock,
        host_cargo_home,
        check_active,
        receipt,
        &mut |pinned, entries| {
            let mut dirs = BTreeSet::new();
            let mut files = BTreeMap::new();
            for entry in entries {
                let mut parent = Path::new(&entry.path).parent();
                while let Some(dir) = parent.filter(|dir| !dir.as_os_str().is_empty()) {
                    dirs.insert(dir.to_path_buf());
                    parent = dir.parent();
                }
                match &entry.content {
                    None => {
                        dirs.insert(PathBuf::from(&entry.path));
                    }
                    Some(bytes) => {
                        let length = bytes.len() as u64;
                        projection.allocated_bytes += blocks(length);
                        projection.logical_bytes += length;
                        files.insert(entry.path.clone(), "0".repeat(64));
                    }
                }
            }
            let checksums = json!({"files": files, "package": pinned.checksum})
                .to_string()
                .len() as u64;
            projection.allocated_bytes += blocks(checksums);
            projection.logical_bytes += checksums;
            // The package directory, its directories, its files, the checksums.
            projection.entries += 1 + dirs.len() as u64 + files.len() as u64 + 1;
            Ok(())
        },
    )?;
    Ok(projection)
}

/// Unpacks every locked package (stubbed ones as stubs) from the host
/// registry cache into `vendor` and returns its digest.
fn unpack_into(
    lock: &Lock,
    host_cargo_home: &Path,
    vendor: &Path,
    check_active: &dyn Fn() -> Result<(), TaskError>,
    receipt: &mut Value,
) -> Result<String, TaskError> {
    let mut clones = VendorClones::new(&cache_dirs(host_cargo_home));
    let unpacked = for_each_package(
        lock,
        host_cargo_home,
        check_active,
        receipt,
        &mut |pinned, entries| write_package(vendor, pinned, entries, &mut clones),
    )?;
    receipt["unpacked_bytes"] = json!(unpacked);
    receipt["vendor_files"] = clones.record();
    vendor_digest(vendor)
}

/// Checks, right before a consumer uses it, that an area still has the
/// prepared directory source and (when `with_config`) the written cargo
/// configuration. `who` names the consumer in the reason.
pub(crate) fn check_area(
    area: &Area<'_>,
    expected: &str,
    with_config: bool,
    who: &str,
) -> (Value, Result<(), TaskError>) {
    let actual = vendor_digest(area.vendor).ok();
    let mut receipt = json!({
        "schema": SCHEMA,
        "expected_vendor_sha256": expected,
        "vendor_sha256": actual,
        "acceptance_eligible": false,
        "release_proof": false,
    });
    let mut result = if actual.as_deref() == Some(expected) {
        Ok(())
    } else {
        Err(rejected(format!("{who}_dependency_area_modified")))
    };
    if with_config {
        let config_ok = cargo_config(area.vendor).ok().is_some_and(|text| {
            crate::domain::regular(&area.cargo_home.join("config.toml"), 64 * 1024)
                .is_ok_and(|bytes| bytes == text.as_bytes())
        });
        receipt["cargo_config"] = json!(if config_ok { "matched" } else { "changed" });
        if result.is_ok() && !config_ok {
            result = Err(rejected(format!("{who}_dependency_config_modified")));
        }
    }
    receipt["outcome"] = json!(if result.is_ok() { "matched" } else { "stopped" });
    if let Err(error) = &result {
        receipt["reason"] = json!(error.to_string());
    }
    (receipt, result)
}

/// Every package `cargo metadata --locked` resolved must be one the lockfile
/// pins, from crates.io or local. The metadata lists only feature-enabled
/// dependencies while the lockfile also pins optional ones that are disabled,
/// so a locked package may be absent from the metadata; `--locked` itself
/// refuses any resolution that would change the lockfile.
pub(crate) fn check_resolution(stdout: &[u8], lock: &Lock) -> Result<usize, TaskError> {
    let metadata: Value =
        serde_json::from_slice(stdout).map_err(|_| rejected("dependency_resolution_unreadable"))?;
    let packages = metadata["packages"]
        .as_array()
        .filter(|_| metadata["resolve"].is_object())
        .ok_or_else(|| rejected("dependency_resolution_unreadable"))?;
    let locked: BTreeSet<_> = lock
        .registry
        .iter()
        .map(|p| ("crates-io", p.name.as_str(), p.version.as_str()))
        .chain(
            lock.local
                .iter()
                .map(|(name, version)| ("local", name.as_str(), version.as_str())),
        )
        .collect();
    let mut resolved = BTreeSet::new();
    for package in packages {
        let (Some(name), Some(version)) = (package["name"].as_str(), package["version"].as_str())
        else {
            return Err(rejected("dependency_resolution_unreadable"));
        };
        let kind = match package["source"].as_str() {
            None => "local",
            Some(CRATES_IO) => "crates-io",
            Some(_) => return Err(rejected("dependency_resolution_differs_from_lock")),
        };
        if !locked.contains(&(kind, name, version)) {
            return Err(rejected("dependency_resolution_differs_from_lock"));
        }
        resolved.insert((kind, name, version));
    }
    Ok(resolved.len())
}

#[cfg(all(test, target_os = "macos"))]
#[path = "deps_tests.rs"]
mod tests;

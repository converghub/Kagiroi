//! The code the flight-end storage maintenance runs (StorageLifecycleV1
//! `maintain --trigger flight-end`).
//!
//! The broker runs that helper with the host python after the owner's
//! terminal, outside every candidate isolation. The working tree and the
//! index of a checkout can hold code that must not run on the host: the Task
//! runtime applies a candidate diff with `git apply --index` and then runs its
//! canonical cycle as a broker flight in that lane. So the helper runs only
//! when every file of its closure is a regular file committed at HEAD and the
//! index and the working tree hold exactly those bytes, and it runs from a
//! freshly created private copy of the HEAD blobs: nothing written to the
//! checkout afterwards (nor a planted `__pycache__`) changes the code that
//! runs. Whatever cannot be established skips the maintenance with a typed
//! reason; the flight's terminal and exit status are not touched.

use crate::fsio;
use crate::gitio::Git;
use crate::hostproc;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The helper the maintenance runs.
pub(crate) const HELPER: &str = "scripts/kagiroi_storage_lifecycle.py";
/// Every file the helper's code is read from. The helper loads
/// `kagiroi_parallel_workspace.py` from its own directory (`__file__`), and
/// `python3 -I -S` puts neither the script directory nor the cwd on
/// `sys.path`, so every other import is the OS standard library.
pub(crate) const CLOSURE: [&str; 2] = [HELPER, "scripts/kagiroi_parallel_workspace.py"];
/// Upper bound of one closure file (the helper is about 160 KiB).
pub(crate) const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Name prefix of the private copy's directory.
pub(crate) const COPY_PREFIX: &str = "kagiroi-flight-end-helper.";
/// The stderr diagnostic of a skipped maintenance.
pub(crate) const SKIPPED: &str = "storage_lifecycle_flight_end_skipped";

pub(crate) const HEAD_UNREADABLE: &str = "flight_end_helper_head_unreadable";
pub(crate) const MISSING_AT_HEAD: &str = "flight_end_helper_missing_at_head";
pub(crate) const NOT_REGULAR_AT_HEAD: &str = "flight_end_helper_not_regular_at_head";
pub(crate) const SIZE_CAP_EXCEEDED: &str = "flight_end_helper_size_cap_exceeded";
pub(crate) const BLOB_UNREADABLE: &str = "flight_end_helper_blob_unreadable";
pub(crate) const INDEX_UNREADABLE: &str = "flight_end_helper_index_unreadable";
pub(crate) const INDEX_DIFFERS: &str = "flight_end_helper_index_differs_from_head";
pub(crate) const NOT_REGULAR_FILE: &str = "flight_end_helper_not_regular_file";
pub(crate) const WORKING_TREE_DIFFERS: &str = "flight_end_helper_working_tree_differs_from_head";
pub(crate) const PRIVATE_COPY_FAILED: &str = "flight_end_helper_private_copy_failed";

/// Why the maintenance was skipped, and for which closure file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub reason: &'static str,
    pub member: Option<&'static str>,
}

impl Refusal {
    fn of(reason: &'static str, member: &'static str) -> Self {
        Refusal {
            reason,
            member: Some(member),
        }
    }

    fn plain(reason: &'static str) -> Self {
        Refusal {
            reason,
            member: None,
        }
    }

    /// `storage_lifecycle_flight_end_skipped=<reason>[ member=<path>]`: fixed
    /// tokens and repository-relative paths only.
    pub(crate) fn diagnostic(&self) -> String {
        match self.member {
            Some(member) => format!("{SKIPPED}={} member={member}", self.reason),
            None => format!("{SKIPPED}={}", self.reason),
        }
    }
}

/// The verified closure, copied into a private directory that is removed
/// when this value is dropped.
pub(crate) struct PrivateCopy {
    directory: PathBuf,
}

impl PrivateCopy {
    pub(crate) fn helper(&self) -> PathBuf {
        self.directory.join(file_name(HELPER))
    }

    #[cfg(test)]
    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
}

impl Drop for PrivateCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

fn file_name(member: &str) -> &str {
    member.rsplit('/').next().unwrap_or(member)
}

/// One closure file as HEAD holds it.
struct Committed {
    member: &'static str,
    mode: Vec<u8>,
    oid: String,
    bytes: Vec<u8>,
}

fn nul_records(payload: &[u8]) -> Option<Vec<&[u8]>> {
    if payload.is_empty() {
        return Some(Vec::new());
    }
    if payload.last() != Some(&0) {
        return None;
    }
    Some(
        payload[..payload.len() - 1]
            .split(|byte| *byte == 0)
            .collect(),
    )
}

/// `<header>\t<path>` records, the header split on spaces.
fn split_records(payload: &[u8]) -> Option<Vec<(Vec<&[u8]>, &[u8])>> {
    nul_records(payload)?
        .into_iter()
        .map(|record| {
            let tab = record.iter().position(|byte| *byte == b'\t')?;
            let header = record[..tab]
                .split(|byte| *byte == b' ')
                .filter(|field| !field.is_empty())
                .collect();
            Some((header, &record[tab + 1..]))
        })
        .collect()
}

fn object_id(field: &[u8]) -> Option<String> {
    let valid = matches!(field.len(), 40 | 64)
        && field
            .iter()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte));
    valid.then(|| String::from_utf8_lossy(field).into_owned())
}

/// Each closure file at HEAD: a regular blob within the size bound.
fn committed(git: &Git, repo_root: &Path) -> Result<Vec<Committed>, Refusal> {
    let mut args = vec!["ls-tree", "-z", "-l", "--full-tree", "HEAD", "--"];
    args.extend(CLOSURE);
    let listing = git
        .stdout(repo_root, &args)
        .ok_or(Refusal::plain(HEAD_UNREADABLE))?;
    let records = split_records(&listing).ok_or(Refusal::plain(HEAD_UNREADABLE))?;
    let mut files = Vec::with_capacity(CLOSURE.len());
    for member in CLOSURE {
        let mut matching = records
            .iter()
            .filter(|(_, path)| *path == member.as_bytes());
        let (Some((header, _)), None) = (matching.next(), matching.next()) else {
            return Err(Refusal::of(MISSING_AT_HEAD, member));
        };
        let [mode, kind, oid, size] = header.as_slice() else {
            return Err(Refusal::of(NOT_REGULAR_AT_HEAD, member));
        };
        if !matches!(*mode, b"100644" | b"100755") || *kind != b"blob" {
            return Err(Refusal::of(NOT_REGULAR_AT_HEAD, member));
        }
        let oid = object_id(oid).ok_or(Refusal::of(HEAD_UNREADABLE, member))?;
        let size: u64 = std::str::from_utf8(size)
            .ok()
            .and_then(|text| text.parse().ok())
            .ok_or(Refusal::of(HEAD_UNREADABLE, member))?;
        if size > MAX_FILE_BYTES {
            return Err(Refusal::of(SIZE_CAP_EXCEEDED, member));
        }
        let bytes = git
            .stdout(repo_root, &["cat-file", "blob", &oid])
            .filter(|bytes| bytes.len() as u64 == size)
            .ok_or(Refusal::of(BLOB_UNREADABLE, member))?;
        files.push(Committed {
            member,
            mode: mode.to_vec(),
            oid,
            bytes,
        });
    }
    Ok(files)
}

/// The index holds each file at stage 0 with HEAD's mode and object: no
/// staged change, no conflict, no intent-to-add entry.
fn index_matches(git: &Git, repo_root: &Path, files: &[Committed]) -> Result<(), Refusal> {
    let mut args = vec!["ls-files", "--stage", "-z", "--"];
    args.extend(CLOSURE);
    let listing = git
        .stdout(repo_root, &args)
        .ok_or(Refusal::plain(INDEX_UNREADABLE))?;
    let records = split_records(&listing).ok_or(Refusal::plain(INDEX_UNREADABLE))?;
    for file in files {
        let mut matching = records
            .iter()
            .filter(|(_, path)| *path == file.member.as_bytes());
        let exact = match (matching.next(), matching.next()) {
            (Some((header, _)), None) => match header.as_slice() {
                [mode, oid, stage] => {
                    *mode == file.mode.as_slice() && *oid == file.oid.as_bytes() && *stage == b"0"
                }
                _ => false,
            },
            _ => false,
        };
        if !exact {
            return Err(Refusal::of(INDEX_DIFFERS, file.member));
        }
    }
    Ok(())
}

/// The working tree holds each file as a regular file (no symlink, also not
/// for `scripts/`) with exactly HEAD's bytes.
fn working_tree_matches(repo_root: &Path, files: &[Committed]) -> Result<(), Refusal> {
    for file in files {
        let path = repo_root.join(file.member);
        let parent_is_directory = path
            .parent()
            .and_then(|parent| fs::symlink_metadata(parent).ok())
            .is_some_and(|metadata| metadata.file_type().is_dir());
        if !parent_is_directory {
            return Err(Refusal::of(NOT_REGULAR_FILE, file.member));
        }
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|_| Refusal::of(NOT_REGULAR_FILE, file.member))?;
        let metadata = handle
            .metadata()
            .map_err(|_| Refusal::of(NOT_REGULAR_FILE, file.member))?;
        if !metadata.is_file() {
            return Err(Refusal::of(NOT_REGULAR_FILE, file.member));
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(Refusal::of(SIZE_CAP_EXCEEDED, file.member));
        }
        let mut bytes = Vec::new();
        handle
            .take(MAX_FILE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Refusal::of(NOT_REGULAR_FILE, file.member))?;
        if bytes != file.bytes {
            return Err(Refusal::of(WORKING_TREE_DIFFERS, file.member));
        }
    }
    Ok(())
}

/// Whether no user other than `caller` and root can rename or replace the
/// entries of a directory with this owner and mode: owned by the caller or
/// root (an owner can always rename its entries, sticky or not), and either
/// not group/other writable or sticky.
pub(crate) fn keeps_entries(owner: u32, mode: u32, caller: u32) -> bool {
    (owner == caller || owner == 0) && (mode & 0o022 == 0 || mode & 0o1000 != 0)
}

/// The canonical `parent` when it and every directory above it keep their
/// entries (`keeps_entries`), so no other user can move the private copy.
fn trusted_parent(parent: &Path) -> Option<PathBuf> {
    let parent = fs::canonicalize(parent).ok()?;
    let caller = fsio::uid();
    parent
        .ancestors()
        .all(|directory| {
            fs::symlink_metadata(directory).is_ok_and(|metadata| {
                metadata.is_dir() && keeps_entries(metadata.uid(), metadata.mode(), caller)
            })
        })
        .then_some(parent)
}

/// A fresh directory with mode 0700 below `parent` holding the closure
/// files, each created exclusively (no symlink is followed) from HEAD's bytes.
fn private_copy(parent: &Path, files: &[Committed]) -> Option<PrivateCopy> {
    let parent = trusted_parent(parent)?;
    let mut created = None;
    for _ in 0..16 {
        let candidate = parent.join(format!("{COPY_PREFIX}{}", hostproc::random_hex(16)?));
        match fs::DirBuilder::new().mode(0o700).create(&candidate) {
            Ok(()) => {
                created = Some(candidate);
                break;
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    let copy = PrivateCopy {
        directory: created?,
    };
    let directory = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&copy.directory)
        .ok()?;
    directory
        .set_permissions(fs::Permissions::from_mode(0o700))
        .ok()?;
    let opened = directory.metadata().ok()?;
    if !fsio::private_dir(&copy.directory)
        || fsio::device_inode(&copy.directory).ok()? != (opened.dev(), opened.ino())
    {
        return None;
    }
    for file in files {
        let path = copy.directory.join(file_name(file.member));
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .mode(0o600)
            .open(&path)
            .ok()?;
        output.write_all(&file.bytes).ok()?;
        let written = output.metadata().ok()?;
        if !written.is_file() || written.nlink() != 1 || written.len() != file.bytes.len() as u64 {
            return None;
        }
    }
    Some(copy)
}

/// Verifies the helper closure of `repo_root` and copies it below `parent`.
pub(crate) fn prepare(git: &Git, repo_root: &Path, parent: &Path) -> Result<PrivateCopy, Refusal> {
    let files = committed(git, repo_root)?;
    index_matches(git, repo_root, &files)?;
    working_tree_matches(repo_root, &files)?;
    private_copy(parent, &files).ok_or(Refusal::plain(PRIVATE_COPY_FAILED))
}

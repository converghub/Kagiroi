//! The gate seed's one place for file system changes (#239 P4, PR #259
//! external review 8).
//!
//! Every change the gate seed makes to its store (the store root and
//! policy, the lane notes, pending records, intents, reservations, staging
//! directories, pins, quarantine and oversize records, the reclaim) and to
//! a lane's retention pin and opt-in goes through a function of this
//! module.
//!
//! The contract of every function is *synced against the state, not
//! against what this call did*. A directory or record that was already in
//! the wanted state (made, renamed or removed by an earlier call whose sync
//! failed, or by a process that stopped before its sync) is never a reason
//! to skip a sync: what a later decision is based on was made durable in
//! the call that returns `Ok`. External reviews 6 to 8 found the same
//! defect four times (a terminal marker, a reclaim's rename, a store's
//! absence, a directory made earlier) because individual call sites
//! skipped the sync when nothing was left to do.
//!
//! - [`ensure_dir`]: the directory exists (made now or before) and its
//!   parent was synced in this call. It returns a [`DurableDir`], and the
//!   functions that write a record into a directory take one: a record can
//!   only be written into a directory whose own entry was made durable.
//! - [`write_new`], [`replace`], [`touch`]: the file is synced, then its
//!   directory.
//! - [`remove_file`], [`remove_empty_dir`], [`remove_tree`]: removed, or
//!   already gone, and the parent synced either way.
//! - [`rename`], [`publish_rename`]: renamed, and both parents synced.
//! - [`sync_dir`], [`durable_basis`]: a directory's entries made durable
//!   before something is based on them.
//!
//! Every directory sync goes through [`sync_dir_io`], so a test can make
//! chosen ones fail ([`fail_dir_syncs`]).
use crate::TaskError;
use crate::domain::rejected;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// A directory whose entry in its parent was synced by the call that
/// returned it ([`ensure_dir`], [`ensure_private_dir`], [`existing_dir`]).
/// Records are written only into one of these.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DurableDir(PathBuf);

impl DurableDir {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }

    pub(crate) fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

/// What an observation could tell.
enum Seen {
    Dir,
    Other,
    Absent,
    Unconfirmed(String),
}

fn seen(path: &Path) -> Seen {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Seen::Dir,
        Ok(_) => Seen::Other,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Seen::Absent,
        Err(error) => Seen::Unconfirmed(error.to_string()),
    }
}

/// Syncs the directory `path` (its entries become durable). Every gate seed
/// directory sync goes through here, so a test can make chosen ones fail
/// ([`fail_dir_syncs`]).
pub(crate) fn sync_dir_io(path: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if SYNC_FAULT.with(|fault| fault.borrow_mut().as_mut().is_some_and(|fail| fail(path))) {
        return Err(std::io::Error::other("injected_directory_sync_failure"));
    }
    File::open(path).and_then(|dir| crate::durable::sync(&dir))
}

/// [`sync_dir_io`], typed.
pub(crate) fn sync_dir(path: &Path) -> Result<(), TaskError> {
    sync_dir_io(path).map_err(|e| rejected(format!("gate_seed_store_unsynced:{e}")))
}

#[cfg(test)]
pub(crate) type SyncFault = Box<dyn FnMut(&Path) -> bool>;

#[cfg(test)]
thread_local! {
    static SYNC_FAULT: std::cell::RefCell<Option<SyncFault>> =
        const { std::cell::RefCell::new(None) };
}

/// Test fault injection: on this thread, every directory sync for which
/// `fail` returns true fails (`None` clears it).
#[cfg(test)]
pub(crate) fn fail_dir_syncs(fail: Option<SyncFault>) {
    SYNC_FAULT.with(|fault| *fault.borrow_mut() = fail);
}

/// The directory `path` exists, made now (mode 0700) or before, and its
/// parent was synced in this call, whichever it was. A path that is not a
/// directory, cannot be looked up, or a sync that fails is a typed error.
pub(crate) fn ensure_dir(path: &Path) -> Result<DurableDir, TaskError> {
    make_dir_io(path).map_err(|error| rejected(format!("gate_seed_store_uncreatable:{error}")))?;
    existing_dir(path)
}

/// The creation step of [`ensure_dir`] alone (mode 0700; already there is
/// fine), with the I/O error kept for a caller that classifies it (a full
/// or read-only volume). Its parent is not synced here: the caller goes on
/// to [`existing_dir`] before anything is based on it.
pub(crate) fn make_dir_io(path: &Path) -> std::io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

/// The directory `path` exists already (absent is an error: nothing is
/// made) and its parent was synced in this call.
pub(crate) fn existing_dir(path: &Path) -> Result<DurableDir, TaskError> {
    match seen(path) {
        Seen::Dir => {}
        Seen::Other => {
            return Err(rejected(format!(
                "gate_seed_store_not_a_directory:{}",
                path.display()
            )));
        }
        Seen::Absent => {
            return Err(rejected(format!(
                "gate_seed_store_absent:{}",
                path.display()
            )));
        }
        Seen::Unconfirmed(detail) => {
            return Err(rejected(format!("gate_seed_store_unconfirmed:{detail}")));
        }
    }
    let parent = path
        .parent()
        .ok_or_else(|| rejected("gate_seed_store_dir_without_parent"))?;
    sync_dir(parent)?;
    Ok(DurableDir(path.to_path_buf()))
}

/// [`ensure_dir`] for a lane's private settings directory (`.git/kagiroi`):
/// it must also be this user's with mode 0700. Errors carry `prefix`.
pub(crate) fn ensure_private_dir(path: &Path, prefix: &str) -> Result<DurableDir, TaskError> {
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(rejected(format!("{prefix}_uncreatable:{error}"))),
    }
    match fs::symlink_metadata(path) {
        // SAFETY: geteuid has no preconditions.
        Ok(meta)
            if meta.is_dir()
                && meta.uid() == unsafe { libc::geteuid() }
                && meta.mode() & 0o7777 == 0o700 => {}
        Ok(_) => return Err(rejected(format!("{prefix}_directory_not_private"))),
        Err(error) => return Err(rejected(format!("{prefix}_uncreatable:{error}"))),
    }
    let parent = path
        .parent()
        .ok_or_else(|| rejected(format!("{prefix}_path")))?;
    sync_dir_io(parent).map_err(|e| rejected(format!("{prefix}_unsynced:{e}")))?;
    Ok(DurableDir(path.to_path_buf()))
}

/// Writes the new file `name` in `dir` (mode 0600, never through a link,
/// never over an existing file), syncs it, then syncs `dir`. A file left
/// by an earlier write that failed is an error (`File exists`): the caller
/// decides what it is.
pub(crate) fn write_new(dir: &DurableDir, name: &str, bytes: &[u8]) -> Result<PathBuf, TaskError> {
    write_new_io(dir, name, bytes).map_err(|e| rejected(e.to_string()))
}

/// [`write_new`] with the I/O error kept (a caller that classifies it).
pub(crate) fn write_new_io(dir: &DurableDir, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    let path = dir.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)?;
    file.write_all(bytes)
        .and_then(|()| crate::durable::sync(&file))?;
    sync_dir_io(dir.path())?;
    Ok(path)
}

/// [`write_new`] with the errors of a lane's private setting (`prefix`).
pub(crate) fn write_new_private(
    dir: &DurableDir,
    name: &str,
    bytes: &[u8],
    prefix: &str,
) -> Result<PathBuf, TaskError> {
    let path = dir.join(name);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| rejected(format!("{prefix}_uncreatable:{e}")))?;
    file.write_all(bytes)
        .and_then(|()| crate::durable::sync(&file))
        .map_err(|e| rejected(format!("{prefix}_unwritten:{e}")))?;
    sync_dir_io(dir.path()).map_err(|e| rejected(format!("{prefix}_unsynced:{e}")))?;
    Ok(path)
}

/// The temporary file a replacement of `name` goes through.
pub(crate) fn next_name(name: &str) -> String {
    format!(".next.{name}")
}

/// Replaces the record `name` in `dir` with `bytes`: written to its
/// temporary file ([`next_name`]) and synced, renamed over the record, and
/// `dir` synced. A temporary file a stopped replacement left is replaced.
pub(crate) fn replace(dir: &DurableDir, name: &str, bytes: &[u8]) -> Result<(), TaskError> {
    let next = dir.join(&next_name(name));
    match fs::remove_file(&next) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(rejected(format!(
                "gate_seed_store_record_unwritable:{error}"
            )));
        }
    }
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(&next)
        .and_then(|mut file| {
            file.write_all(bytes)
                .and_then(|()| crate::durable::sync(&file))
        })
        .and_then(|()| fs::rename(&next, dir.join(name)))
        .map_err(|e| rejected(format!("gate_seed_store_record_unwritable:{e}")))?;
    sync_dir(dir.path())
}

/// The empty file `name` exists in `dir` (made now or before; never
/// through a link) and `dir` was synced in this call.
pub(crate) fn touch(dir: &DurableDir, name: &str) -> Result<(), TaskError> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir.join(name))
        .map_err(|e| rejected(format!("gate_seed_store_note_uncreatable:{e}")))?;
    sync_dir(dir.path())
}

/// Syncs the parent of `path` after a removal: an absent parent has
/// nothing to sync; one that cannot be looked up is an error.
fn sync_parent(path: &Path) -> Result<(), TaskError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    match seen(parent) {
        Seen::Absent => Ok(()),
        Seen::Dir | Seen::Other => sync_dir(parent),
        Seen::Unconfirmed(detail) => Err(rejected(format!("gate_seed_store_unsynced:{detail}"))),
    }
}

/// Removes the file `path` (already gone is fine) and syncs its parent
/// either way, so an earlier unlink whose sync did not happen is made
/// durable too.
pub(crate) fn remove_file(path: &Path) -> Result<(), TaskError> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(rejected(format!(
                "gate_seed_store_record_unremovable:{error}"
            )));
        }
    }
    sync_parent(path)
}

/// Removes the directory `path` when it is empty (already gone, or not
/// empty, is fine: it stays) and syncs its parent either way. `Ok(true)`:
/// it is gone.
pub(crate) fn remove_empty_dir(path: &Path) -> Result<bool, TaskError> {
    let gone = match fs::remove_dir(path) {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    sync_parent(path)?;
    Ok(gone)
}

/// Removes the tree `path` (a reclaim's renamed key or staging; already gone
/// is fine) and syncs its parent either way.
pub(crate) fn remove_tree(path: &Path) -> Result<(), TaskError> {
    match crate::deps::remove_tree(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(rejected(format!(
                "gate_seed_store_tree_unremovable:{error}"
            )));
        }
    }
    sync_parent(path)
}

/// Renames `from` to `to` and syncs both parents (once when they are the
/// same directory).
pub(crate) fn rename(from: &Path, to: &Path) -> Result<(), TaskError> {
    fs::rename(from, to).map_err(|e| rejected(format!("gate_seed_store_unrenamed:{e}")))?;
    sync_parent(to)?;
    if from.parent() != to.parent() {
        sync_parent(from)?;
    }
    Ok(())
}

/// Publishes the sealed `staging` as `key_dir` (never replacing an existing
/// key: `RENAME_EXCL`) and syncs both parents.
pub(crate) fn publish_rename(staging: &Path, key_dir: &Path) -> Result<(), TaskError> {
    crate::deps::publish(staging, key_dir)
        .map_err(|e| rejected(format!("gate_seed_publish_failed:{e}")))?;
    sync_parent(key_dir)?;
    if staging.parent() != key_dir.parent() {
        sync_parent(staging)?;
    }
    Ok(())
}

/// Makes a sealed staging read-only (its files and directories); the
/// staging is then synced as a whole (`gate_seed_tree::sync_tree`) before
/// it is published.
pub(crate) fn make_read_only(dir: &Path) -> Result<(), TaskError> {
    crate::deps::make_read_only(dir).map_err(|e| rejected(e.to_string()))
}

/// The directory `dir` (one a decision is based on: a marker's, a published
/// key's rename, a store's removal) has its entries synced now (PR #259
/// external review 6), so a basis an earlier call renamed or removed but
/// could not sync is never taken as durable because it can be read. `Err`
/// (typed) when `dir` is not a directory, absent, cannot be looked up or
/// cannot be synced: the caller keeps what depends on it.
pub(crate) fn durable_basis(dir: &Path) -> Result<(), TaskError> {
    match seen(dir) {
        Seen::Dir => sync_dir_io(dir)
            .map_err(|e| rejected(format!("gate_seed_basis_unsynced:{}:{e}", dir.display()))),
        Seen::Other => Err(rejected(format!(
            "gate_seed_basis_not_a_directory:{}",
            dir.display()
        ))),
        Seen::Absent => Err(rejected(format!(
            "gate_seed_basis_absent:{}",
            dir.display()
        ))),
        Seen::Unconfirmed(detail) => Err(rejected(format!(
            "gate_seed_basis_unconfirmed:{}:{detail}",
            dir.display()
        ))),
    }
}

/// Opens (makes when absent) the store's lock file. Not a record: its
/// existence and bytes are never a basis of anything, only its `flock`.
pub(crate) fn open_lock_file(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
}

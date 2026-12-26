//! Storage accounting for Task runs (#148 stage 0, #160 E10).
//!
//! A run creates large areas (copies, dependency areas, build output, a lane)
//! only after admission: every filesystem those areas live on must keep
//! `min_free_bytes` free after the run's `slot_scratch_bytes` and after what
//! other runs have reserved. Admission and the reservation are one step of
//! the ledger in `reservation`; this module holds the budget, the filesystem
//! observation and the bounded walk both use. While the run goes on, bounded
//! observations record what the Task's own roots hold at each phase, so peaks
//! and what stays behind are measured rather than assumed.
//!
//! None of this is a quota: it cannot stop a run (or anything else on the
//! machine) from writing past its budget once started.

use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub const SCHEMA: &str = "kagiroi.task.storage.v1";

const GIB: u64 = 1 << 30;

/// The finite budget a run is admitted against. The initial values come from
/// the 2026-11-09 measurement of one canonical agent Task: its state held
/// about 1.7 GB and its lane about 3.6 GB (allocated-block sums, which can
/// count shared APFS extents more than once).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct StorageBudget {
    /// Free space each filesystem keeps for everything else on the machine
    /// and for reading, approving and recording Tasks already made.
    pub min_free_bytes: u64,
    /// What one run may need on each filesystem it uses.
    pub slot_scratch_bytes: u64,
}

impl Default for StorageBudget {
    fn default() -> Self {
        Self {
            min_free_bytes: 4 * GIB,
            slot_scratch_bytes: 8 * GIB,
        }
    }
}

impl StorageBudget {
    /// Finite, non-zero values that add up without overflow.
    pub fn validate(&self) -> Result<(), &'static str> {
        let finite = |value: u64| (1..=1 << 50).contains(&value);
        if !finite(self.min_free_bytes) || !finite(self.slot_scratch_bytes) {
            return Err("storage_budget_invalid");
        }
        Ok(())
    }

    pub fn record(&self) -> Value {
        json!({
            "min_free_bytes": self.min_free_bytes,
            "slot_scratch_bytes": self.slot_scratch_bytes,
            "required_free_bytes_per_filesystem": self.min_free_bytes + self.slot_scratch_bytes,
            "kind": "atomic_reservation_against_filesystem_free_space_not_a_quota",
        })
    }
}

/// One filesystem as `statvfs` reports it to this user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Volume {
    pub device: u64,
    pub available_bytes: u64,
    pub total_bytes: u64,
}

pub fn volume(path: &Path) -> std::io::Result<Volume> {
    let device = std::fs::metadata(path)?.dev();
    let text = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `text` is a valid C string and `stat` is written by statvfs on success.
    if unsafe { libc::statvfs(text.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: statvfs returned 0, so the structure is initialised.
    let stat = unsafe { stat.assume_init() };
    let fragment = stat.f_frsize as u64;
    Ok(Volume {
        device,
        available_bytes: (stat.f_bavail as u64).saturating_mul(fragment),
        total_bytes: (stat.f_blocks as u64).saturating_mul(fragment),
    })
}

/// What one root holds: allocated blocks and logical bytes of everything
/// under it on its own filesystem, without following symbolic links.
///
/// The three byte counts answer different questions and are never mixed:
/// `logical_bytes` is file length; `allocated_bytes` is the blocks each path
/// holds, so extents shared by APFS clones (and files with several links) are
/// counted once per path and the sum can exceed what the filesystem lost;
/// `owned_bytes` counts only what is certainly this tree's alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub allocated_bytes: u64,
    pub logical_bytes: u64,
    /// Bytes no other file shares: the filesystem's private size of each
    /// single-link file. Counted only where the filesystem reports it; a file
    /// whose private size is not known adds nothing, because a clone has one
    /// link too and its blocks are not its own. A lower bound, at the time of
    /// the walk, of what the tree costs the filesystem; the difference to
    /// `allocated_bytes` is shared, or not known to be private.
    pub owned_bytes: u64,
    pub entries: u64,
    /// False when the walk stopped at its entry bound or met an entry it
    /// could not read: the numbers are then a lower bound.
    pub complete: bool,
    /// Whether every single-link file's private size was known, so that
    /// `owned_bytes` is all of the tree's own bytes and not only some.
    pub clone_aware: bool,
}

pub const MAX_WALK_ENTRIES: u64 = 4_000_000;

pub fn usage(root: &Path, max_entries: u64) -> Usage {
    #[cfg(target_os = "macos")]
    if let Some(usage) = bulk::usage(root, max_entries) {
        return usage;
    }
    walk_usage(root, max_entries)
}

/// One `lstat` per entry. Used where the filesystem has no bulk attribute
/// read; it cannot tell a clone from a copy, so it owns nothing for certain.
fn walk_usage(root: &Path, max_entries: u64) -> Usage {
    let mut usage = Usage {
        complete: true,
        ..Usage::default()
    };
    let Ok(top) = std::fs::symlink_metadata(root) else {
        usage.complete = false;
        return usage;
    };
    let device = top.dev();
    let mut pending = vec![root.to_path_buf()];
    let add = |usage: &mut Usage, metadata: &std::fs::Metadata| {
        let allocated = metadata.blocks().saturating_mul(512);
        usage.allocated_bytes = usage.allocated_bytes.saturating_add(allocated);
        usage.logical_bytes = usage.logical_bytes.saturating_add(metadata.len());
        usage.entries += 1;
    };
    add(&mut usage, &top);
    if !top.is_dir() {
        return usage;
    }
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            usage.complete = false;
            continue;
        };
        for entry in entries {
            if usage.entries >= max_entries {
                usage.complete = false;
                return usage;
            }
            let Ok(entry) = entry else {
                usage.complete = false;
                continue;
            };
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                usage.complete = false;
                continue;
            };
            if metadata.dev() != device {
                continue;
            }
            add(&mut usage, &metadata);
            if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    usage
}

/// The same walk with one bulk attribute read per directory instead of one
/// `lstat` per entry, and with the filesystem's private size of each file.
#[cfg(target_os = "macos")]
mod bulk {
    use super::Usage;
    use std::ffi::{CStr, CString};
    use std::fs::File;
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    /// Not in the `libc` crate. Packed directly after the returned set.
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const BUFFER: usize = 64 * 1024;

    fn open_dir(parent: Option<&File>, name: &CStr) -> Option<File> {
        let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
        // SAFETY: `name` is a valid C string; the descriptor is owned by the File.
        let fd = unsafe {
            match parent {
                Some(parent) => libc::openat(parent.as_raw_fd(), name.as_ptr(), flags),
                None => libc::open(name.as_ptr(), flags),
            }
        };
        (fd >= 0).then(|| unsafe { File::from_raw_fd(fd) })
    }

    struct Reader<'a> {
        bytes: &'a [u8],
        at: usize,
    }

    impl Reader<'_> {
        fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
            let end = self.at.checked_add(N)?;
            let slice = self.bytes.get(self.at..end)?;
            self.at = end;
            slice.try_into().ok()
        }
        fn u32(&mut self) -> Option<u32> {
            self.take::<4>().map(u32::from_ne_bytes)
        }
        fn i32(&mut self) -> Option<i32> {
            self.take::<4>().map(i32::from_ne_bytes)
        }
        fn u64(&mut self) -> Option<u64> {
            self.take::<8>().map(u64::from_ne_bytes)
        }
    }

    struct Entry {
        name: CString,
        device: Option<i32>,
        kind: u32,
        links: Option<u32>,
        logical: u64,
        allocated: u64,
        private: Option<u64>,
        unreadable: bool,
    }

    /// One packed record. Attributes are present only when the returned set
    /// names them, in the order of their bits within each group.
    fn parse(record: &[u8]) -> Option<Entry> {
        let mut reader = Reader {
            bytes: record,
            at: 4,
        };
        let common = reader.u32()?;
        let _volume = reader.u32()?;
        let _directory = reader.u32()?;
        let file = reader.u32()?;
        let extended = reader.u32()?;
        let error = if common & ATTR_CMN_ERROR != 0 {
            reader.u32()?
        } else {
            0
        };
        if common & libc::ATTR_CMN_NAME == 0 {
            return None;
        }
        let reference = reader.at;
        let offset = reader.i32()?;
        let length = reader.u32()? as usize;
        let start = reference.checked_add_signed(offset as isize)?;
        let raw = record.get(start..start.checked_add(length)?)?;
        let name = CStr::from_bytes_until_nul(raw).ok()?.to_owned();
        let device = if common & libc::ATTR_CMN_DEVID != 0 {
            Some(reader.i32()?)
        } else {
            None
        };
        let kind = if common & libc::ATTR_CMN_OBJTYPE != 0 {
            reader.u32()?
        } else {
            0
        };
        let links = if file & libc::ATTR_FILE_LINKCOUNT != 0 {
            Some(reader.u32()?)
        } else {
            None
        };
        let logical = if file & libc::ATTR_FILE_TOTALSIZE != 0 {
            reader.u64()?
        } else {
            0
        };
        let allocated = if file & libc::ATTR_FILE_ALLOCSIZE != 0 {
            reader.u64()?
        } else {
            0
        };
        let private = if extended & libc::ATTR_CMNEXT_PRIVATESIZE != 0 {
            Some(reader.u64()?)
        } else {
            None
        };
        Some(Entry {
            name,
            device,
            kind,
            links,
            logical,
            allocated,
            private,
            unreadable: error != 0,
        })
    }

    struct Walk {
        usage: Usage,
        device: i32,
        max_entries: u64,
        buffer: Vec<u8>,
        /// Set when a regular file came back without a private size: what
        /// it owns is not known, and it is not counted as owned.
        without_private: bool,
    }

    impl Walk {
        /// Reads one directory, then its subdirectories, holding one
        /// descriptor per level. `None`: the bulk read is not available here.
        fn directory(&mut self, directory: &File) -> Option<()> {
            let mut list = libc::attrlist {
                bitmapcount: libc::ATTR_BIT_MAP_COUNT,
                reserved: 0,
                commonattr: libc::ATTR_CMN_RETURNED_ATTRS
                    | libc::ATTR_CMN_NAME
                    | libc::ATTR_CMN_DEVID
                    | libc::ATTR_CMN_OBJTYPE
                    | ATTR_CMN_ERROR,
                volattr: 0,
                dirattr: 0,
                fileattr: libc::ATTR_FILE_LINKCOUNT
                    | libc::ATTR_FILE_TOTALSIZE
                    | libc::ATTR_FILE_ALLOCSIZE,
                forkattr: libc::ATTR_CMNEXT_PRIVATESIZE,
            };
            let mut below = Vec::new();
            loop {
                // SAFETY: the list and the buffer are valid for the call and
                // the kernel writes at most `buffer.len()` bytes.
                let count = unsafe {
                    libc::getattrlistbulk(
                        directory.as_raw_fd(),
                        (&raw mut list).cast(),
                        self.buffer.as_mut_ptr().cast(),
                        self.buffer.len(),
                        u64::from(libc::FSOPT_ATTR_CMN_EXTENDED),
                    )
                };
                if count < 0 {
                    return None;
                }
                if count == 0 {
                    break;
                }
                let mut at = 0usize;
                for _ in 0..count {
                    if self.usage.entries >= self.max_entries {
                        self.usage.complete = false;
                        return Some(());
                    }
                    let length = self
                        .buffer
                        .get(at..at + 4)
                        .and_then(|bytes| bytes.try_into().ok())
                        .map(u32::from_ne_bytes)? as usize;
                    let record = self.buffer.get(at..at.checked_add(length)?)?;
                    at += length;
                    let Some(entry) = parse(record) else {
                        self.usage.complete = false;
                        continue;
                    };
                    if entry.unreadable {
                        self.usage.complete = false;
                        continue;
                    }
                    if entry.device.is_some_and(|device| device != self.device) {
                        continue;
                    }
                    self.usage.entries += 1;
                    self.usage.allocated_bytes =
                        self.usage.allocated_bytes.saturating_add(entry.allocated);
                    self.usage.logical_bytes =
                        self.usage.logical_bytes.saturating_add(entry.logical);
                    if entry.kind == VREG && entry.links == Some(1) {
                        let own = match entry.private {
                            Some(private) => private.min(entry.allocated),
                            None => {
                                self.without_private = true;
                                0
                            }
                        };
                        self.usage.owned_bytes = self.usage.owned_bytes.saturating_add(own);
                    }
                    if entry.kind == VDIR {
                        below.push(entry.name);
                    }
                }
            }
            for name in below {
                if self.usage.entries >= self.max_entries {
                    self.usage.complete = false;
                    return Some(());
                }
                match open_dir(Some(directory), &name) {
                    // A directory that cannot be opened, or that stops
                    // answering, leaves a lower bound.
                    Some(child) => {
                        if self.directory(&child).is_none() {
                            self.usage.complete = false;
                        }
                    }
                    None => self.usage.complete = false,
                }
            }
            Some(())
        }
    }

    pub(super) fn usage(root: &Path, max_entries: u64) -> Option<Usage> {
        let top = std::fs::symlink_metadata(root).ok()?;
        if !top.is_dir() {
            return None;
        }
        let name = CString::new(root.as_os_str().as_bytes()).ok()?;
        let directory = open_dir(None, &name)?;
        let opened = directory.metadata().ok()?;
        if (opened.dev(), opened.ino()) != (top.dev(), top.ino()) {
            return None;
        }
        let mut walk = Walk {
            usage: Usage {
                complete: true,
                entries: 1,
                allocated_bytes: top.blocks().saturating_mul(512),
                logical_bytes: top.len(),
                ..Usage::default()
            },
            device: top.dev() as i32,
            max_entries,
            buffer: vec![0u8; BUFFER],
            without_private: false,
        };
        walk.directory(&directory)?;
        walk.usage.clone_aware = !walk.without_private;
        Some(walk.usage)
    }
}

/// One phase's observation of the Task's roots and the filesystems they are
/// on, with what each present root measured. Roots that do not exist yet are
/// recorded as absent.
pub fn observe_measured<'a>(
    phase: &str,
    roots: &[(&'a str, &'a Path)],
) -> (Value, Vec<(&'a str, &'a Path, Usage)>) {
    let at_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let mut shown = serde_json::Map::new();
    let mut measured = Vec::new();
    let mut volumes: BTreeMap<u64, Volume> = BTreeMap::new();
    for (name, root) in roots {
        if std::fs::symlink_metadata(root).is_err() {
            shown.insert((*name).into(), json!({"present": false}));
            continue;
        }
        let seen = usage(root, MAX_WALK_ENTRIES);
        shown.insert(
            (*name).into(),
            json!({
                "present": true, "allocated_bytes": seen.allocated_bytes,
                "logical_bytes": seen.logical_bytes, "owned_bytes": seen.owned_bytes,
                "clone_aware": seen.clone_aware, "entries": seen.entries, "complete": seen.complete,
            }),
        );
        measured.push((*name, *root, seen));
        if let Ok(volume) = volume(root) {
            volumes.insert(volume.device, volume);
        }
    }
    let record = json!({
        "phase": phase, "at_unix_ms": at_unix_ms, "roots": shown,
        "filesystem_available_bytes": volumes.values().map(|volume| volume.available_bytes).collect::<Vec<_>>(),
    });
    (record, measured)
}

pub fn observe(phase: &str, roots: &[(&str, &Path)]) -> Value {
    observe_measured(phase, roots).0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn usage_counts_what_a_root_holds_without_following_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("task");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/one"), vec![1u8; 10_000]).unwrap();
        fs::write(root.join("a/b/two"), vec![2u8; 5_000]).unwrap();
        let outside = dir.path().join("outside");
        fs::write(&outside, vec![3u8; 50_000]).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link")).unwrap();
        let seen = usage(&root, MAX_WALK_ENTRIES);
        assert!(seen.complete);
        assert_eq!(seen.entries, 6, "root, a, b, one, two, link");
        assert!(
            seen.logical_bytes >= 15_000 && seen.logical_bytes < 50_000,
            "{seen:?}"
        );
        assert!(seen.allocated_bytes >= 15_000, "{seen:?}");
        let bounded = usage(&root, 3);
        assert!(
            !bounded.complete,
            "stopping at the bound marks a lower bound"
        );
        let observed = observe(
            "agent",
            &[
                ("task_state", &root),
                ("task_lane", &dir.path().join("none")),
            ],
        );
        assert_eq!(observed["phase"], "agent");
        assert_eq!(observed["roots"]["task_state"]["entries"], 6);
        assert_eq!(observed["roots"]["task_lane"], json!({"present": false}));
        assert_eq!(
            observed["filesystem_available_bytes"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    /// A clone shares its extents: neither file owns them, and a file with
    /// two links is not owned by either name.
    #[test]
    fn owned_bytes_leave_out_what_is_shared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("task");
        fs::create_dir(&root).unwrap();
        let write = |name: &str, bytes: usize| {
            use std::io::Write;
            let mut file = fs::File::create(root.join(name)).unwrap();
            file.write_all(&vec![7u8; bytes]).unwrap();
            file.sync_all().unwrap();
        };
        write("solo", 1 << 20);
        write("linked", 1 << 20);
        fs::hard_link(root.join("linked"), root.join("linked-again")).unwrap();
        let before = usage(&root, MAX_WALK_ENTRIES);
        assert!(before.complete, "{before:?}");
        assert!(before.allocated_bytes >= 3 << 20, "{before:?}");
        if before.clone_aware {
            assert!(
                before.owned_bytes >= 1 << 20 && before.owned_bytes < 2 << 20,
                "only the single-link file is owned: {before:?}"
            );
        } else {
            assert_eq!(before.owned_bytes, 0, "nothing is known to be private");
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::ffi::OsStrExt;
            write("original", 4 << 20);
            let c = |name: &str| {
                std::ffi::CString::new(root.join(name).as_os_str().as_bytes()).unwrap()
            };
            // SAFETY: both arguments are valid C strings.
            let cloned = unsafe { libc::clonefile(c("original").as_ptr(), c("clone").as_ptr(), 0) };
            if cloned != 0 {
                // Not a filesystem with clones: nothing more to tell apart.
                return;
            }
            let after = usage(&root, MAX_WALK_ENTRIES);
            assert!(after.clone_aware, "{after:?}");
            assert!(
                after.allocated_bytes >= before.allocated_bytes + (8 << 20),
                "each path counts the shared extents: {after:?}"
            );
            assert!(
                after.owned_bytes < before.owned_bytes + (1 << 20),
                "the shared extents are nobody's own: {after:?} after {before:?}"
            );
        }
    }
}

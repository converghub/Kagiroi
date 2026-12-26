//! POSIX nonblocking advisory byte-range locks on workspace files, held by
//! thread-group owners. This is the server-side form of the Kernel's table
//! (kernel/src/storage/byte_range_lock.rs) with the same meaning: the same
//! conflicts, the same splitting and merging, the same F_GETLK report. Locks
//! are grouped by file, so a request only scans the locks of its own file.
//!
//! Stage 5c-4: the live table of the workspaces' record locks
//! (`direct_read`, `abi::compat_connection::OP_LOCK_V1`); the Kernel keeps
//! none for them any more.
#![cfg_attr(not(test), allow(dead_code))]

use super::token_map::{FlatKey, FlatMap, mix};
use abi::linux_workspace::WorkspaceIdentity;
use alloc::vec::Vec;

/// One past the last representable offset; a zero length reaches it.
pub(crate) const EOF: u64 = i64::MAX as u64 + 1;
const MAX_LOCKED_FILES: usize = 4096;
// Release a normal exiting owner's locks without needing a new allocation.
// Keep the scratch small even if the owner holds locks on many files.
const EXIT_BATCH_FILES: usize = 32;
/// Linux ENOLCK: the lock table is full.
const ENOLCK: isize = 37;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    pub(crate) fn from_flock(base: u64, start: i64, length: i64) -> Option<Self> {
        let point = i128::from(base) + i128::from(start);
        let (a, b) = match length.cmp(&0) {
            core::cmp::Ordering::Equal => (point, i128::from(EOF)),
            core::cmp::Ordering::Greater => (point, point + i128::from(length)),
            core::cmp::Ordering::Less => (point + i128::from(length), point),
        };
        (a >= 0 && b <= i128::from(EOF) && a < b).then_some(Self {
            start: a as u64,
            end: b as u64,
        })
    }

    pub(crate) fn length(self) -> u64 {
        if self.end == EOF {
            0
        } else {
            self.end - self.start
        }
    }

    fn intersects(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

/// A workspace file: the inode of one mounted generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileKey {
    pub workspace: WorkspaceIdentity,
    pub inode: u64,
}

impl FlatKey for FileKey {
    fn spread(self) -> u64 {
        mix(self.inode ^ mix(self.workspace.generation))
            ^ u64::from(self.workspace.root_pid)
            ^ (u64::from(self.workspace.fs_namespace) << 32)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lock {
    pub owner: u32,
    pub write: bool,
    pub range: Range,
}

pub(crate) struct RecordLocks {
    files: FlatMap<FileKey, Vec<Lock>>,
}

impl RecordLocks {
    pub(crate) const fn new() -> Self {
        Self {
            files: FlatMap::new(MAX_LOCKED_FILES),
        }
    }

    /// The first conflicting lock with the lowest start, in table order.
    pub(crate) fn conflict(&self, file: FileKey, want: Lock) -> Option<Lock> {
        self.files
            .get(file)?
            .iter()
            .copied()
            .filter(|held| {
                held.owner != want.owner
                    && (held.write || want.write)
                    && held.range.intersects(want.range)
            })
            .min_by_key(|held| held.range.start)
    }

    pub(crate) fn set(&mut self, file: FileKey, want: Lock, unlock: bool) -> Result<(), isize> {
        if !unlock && self.conflict(file, want).is_some() {
            return Err(-abi::errno::EAGAIN);
        }
        let empty = Vec::new();
        let old = self.files.get(file).unwrap_or(&empty);
        // Reserving all split pieces before publication leaves the old locks
        // untouched if allocation fails.
        let mut next = Vec::new();
        next.try_reserve_exact(old.len().checked_add(2).ok_or(-abi::errno::ENOMEM)?)
            .map_err(|_| -abi::errno::ENOMEM)?;
        for &held in old {
            if held.owner != want.owner || !held.range.intersects(want.range) {
                next.push(held);
                continue;
            }
            if held.range.start < want.range.start {
                next.push(Lock {
                    range: Range {
                        start: held.range.start,
                        end: want.range.start,
                    },
                    ..held
                });
            }
            if held.range.end > want.range.end {
                next.push(Lock {
                    range: Range {
                        start: want.range.end,
                        end: held.range.end,
                    },
                    ..held
                });
            }
        }
        if !unlock {
            let mut merged = want;
            next.retain(|held| {
                if held.owner == want.owner
                    && held.write == want.write
                    && (held.range.end == want.range.start || held.range.start == want.range.end)
                {
                    merged.range.start = merged.range.start.min(held.range.start);
                    merged.range.end = merged.range.end.max(held.range.end);
                    false
                } else {
                    true
                }
            });
            next.push(merged);
        }
        if next.is_empty() {
            self.files.remove(file);
        } else {
            self.files.insert(file, next).map_err(|_| -ENOLCK)?;
        }
        Ok(())
    }

    /// Closing any descriptor of a file drops all of its owner's locks there.
    /// Whether `owner` holds a lock on any file.
    pub(crate) fn holds(&self, owner: u32) -> bool {
        self.files
            .iter()
            .any(|(_, locks)| locks.iter().any(|held| held.owner == owner))
    }

    pub(crate) fn close(&mut self, file: FileKey, owner: u32) {
        let now_empty = self.files.get_mut(file).is_some_and(|locks| {
            locks.retain(|held| held.owner != owner);
            locks.is_empty()
        });
        if now_empty {
            self.files.remove(file);
        }
    }

    pub(crate) fn exit(&mut self, owner: u32) {
        loop {
            // The map may move entries on removal. Take a bounded batch of
            // keys, finish those files, then scan the remaining entries.
            // Every processed file loses all of this owner's locks, so each
            // full batch makes progress without any allocation or new state.
            let mut files = [None; EXIT_BATCH_FILES];
            let mut count = 0;
            for (file, locks) in self.files.iter() {
                if locks.iter().any(|held| held.owner == owner) {
                    files[count] = Some(file);
                    count += 1;
                    if count == files.len() {
                        break;
                    }
                }
            }
            for file in files[..count].iter().flatten() {
                self.close(*file, owner);
            }
            if count < EXIT_BATCH_FILES {
                return;
            }
        }
    }

    /// Every workspace generation has its own inode numbers.
    pub(crate) fn retire_workspace(&mut self, workspace: WorkspaceIdentity) {
        self.files
            .drain_where(|file, _| file.workspace != workspace, |_, _| {});
    }
}

/// The Linux AArch64 struct flock of a nonblocking POSIX F_GETLK or F_SETLK.
#[derive(Clone, Copy)]
pub(crate) struct Request {
    wire: [u8; 32],
    command: u32,
    kind: i16,
    pub whence: u32,
}

impl Request {
    pub(crate) fn parse(command: u32, wire: [u8; 32]) -> Result<Self, isize> {
        let kind = i16::from_le_bytes([wire[0], wire[1]]);
        let whence = i16::from_le_bytes([wire[2], wire[3]]);
        if !matches!(command, 5 | 6)
            || !(0..=2).contains(&kind)
            || !(0..=2).contains(&whence)
            || command == 5 && kind == 2
        {
            return Err(-abi::errno::EINVAL);
        }
        Ok(Self {
            wire,
            command,
            kind,
            whence: whence as u32,
        })
    }

    pub(crate) fn reports(self) -> bool {
        self.command == 5
    }

    /// `base` is the SEEK_* origin the mount reports for the description;
    /// `readable` and `writable` are the rights of the caller's reference.
    pub(crate) fn apply(
        self,
        table: &mut RecordLocks,
        file: FileKey,
        owner: u32,
        base: u64,
        readable: bool,
        writable: bool,
    ) -> Result<Option<[u8; 32]>, isize> {
        if !self.reports() && ((self.kind == 0 && !readable) || (self.kind == 1 && !writable)) {
            return Err(-abi::errno::EBADF);
        }
        let mut wire = self.wire;
        let start = i64::from_le_bytes([
            wire[8], wire[9], wire[10], wire[11], wire[12], wire[13], wire[14], wire[15],
        ]);
        let length = i64::from_le_bytes([
            wire[16], wire[17], wire[18], wire[19], wire[20], wire[21], wire[22], wire[23],
        ]);
        let range = Range::from_flock(base, start, length).ok_or(-abi::errno::EINVAL)?;
        let requested = Lock {
            owner,
            write: self.kind == 1,
            range,
        };
        if !self.reports() {
            table.set(file, requested, self.kind == 2)?;
            return Ok(None);
        }
        if let Some(lock) = table.conflict(file, requested) {
            wire[..2].copy_from_slice(&i16::from(lock.write).to_le_bytes());
            wire[2..4].fill(0);
            wire[8..16].copy_from_slice(&lock.range.start.to_le_bytes());
            wire[16..24].copy_from_slice(&lock.range.length().to_le_bytes());
            wire[24..28].copy_from_slice(&lock.owner.to_le_bytes());
        } else {
            wire[..2].copy_from_slice(&2i16.to_le_bytes());
        }
        Ok(Some(wire))
    }
}

/// The Kernel's table, compiled from its own source for comparison only.
#[cfg(test)]
#[path = "../../../../kernel/src/storage/byte_range_lock.rs"]
mod kernel_table;

#[cfg(test)]
mod tests {
    use super::kernel_table as kernel;
    use super::*;

    const SCOPE: WorkspaceIdentity = WorkspaceIdentity {
        root_pid: 4103,
        fs_namespace: 7,
        generation: 2,
    };

    fn wire(kind: i16, whence: i16, start: i64, length: i64) -> [u8; 32] {
        let mut wire = [0; 32];
        wire[..2].copy_from_slice(&kind.to_le_bytes());
        wire[2..4].copy_from_slice(&whence.to_le_bytes());
        wire[8..16].copy_from_slice(&start.to_le_bytes());
        wire[16..24].copy_from_slice(&length.to_le_bytes());
        wire[24..28].copy_from_slice(&0xdead_beefu32.to_le_bytes());
        wire
    }

    // Feed the native table the same bounded operation as the client libOS.
    // Compare the full Linux reply, including the untouched caller fields.
    fn native(
        table: &mut kernel::Table,
        file: kernel::File,
        owner: u32,
        base: u64,
        access: (bool, bool),
        command: u32,
        mut flock: [u8; 32],
    ) -> Result<Option<[u8; 32]>, isize> {
        let mut op = abi::linux_descriptor::range_request(command.into(), &flock)
            .ok_or(-abi::errno::EINVAL)?;
        let conflict = table.apply(file, owner, base, access.0, access.1, &mut op)?;
        if command != 5 {
            return Ok(None);
        }
        abi::linux_descriptor::range_reply(&mut flock, conflict.then_some(&op));
        Ok(Some(flock))
    }

    fn next(seed: &mut u64) -> u64 {
        *seed = mix(*seed);
        *seed
    }

    /// Both tables receive the same F_SETLK, F_GETLK, close and exit
    /// sequence; every answer, including the reported lock, must match.
    #[test]
    fn server_table_answers_exactly_as_the_kernel_table() {
        let inodes = [8u64, 9];
        let owners = [4103u32, 4104, 4105];
        let bases = [0u64, 3, 40];
        for round in 0..64u64 {
            let mut seed = round + 1;
            let mut server = RecordLocks::new();
            let mut theirs = kernel::Table::new();
            for _ in 0..400 {
                let inode = inodes[(next(&mut seed) % 2) as usize];
                let file = FileKey {
                    workspace: SCOPE,
                    inode,
                };
                // One workspace here: the Kernel's table keys its own files
                // by inode alone (it keeps no workspace's locks).
                let kernel_file = kernel::File::Kernel(inode);
                let owner = owners[(next(&mut seed) % 3) as usize];
                match next(&mut seed) % 10 {
                    0 => {
                        server.close(file, owner);
                        theirs.close(kernel_file, owner);
                    }
                    1 => {
                        server.exit(owner);
                        theirs.exit(owner);
                    }
                    _ => {
                        let command = 5 + (next(&mut seed) % 2) as u32;
                        let kind = (next(&mut seed) % 3) as i16;
                        let whence = (next(&mut seed) % 3) as i16;
                        let start = (next(&mut seed) % 48) as i64 - 8;
                        let length = match next(&mut seed) % 6 {
                            0 => 0,
                            1 => -((next(&mut seed) % 8) as i64) - 1,
                            _ => (next(&mut seed) % 16) as i64 + 1,
                        };
                        let base = bases[(next(&mut seed) % 3) as usize];
                        let readable = next(&mut seed) % 4 != 0;
                        let writable = next(&mut seed) % 4 != 0;
                        let flock = wire(kind, whence, start, length);
                        let ours = Request::parse(command, flock).and_then(|request| {
                            request.apply(&mut server, file, owner, base, readable, writable)
                        });
                        let expected = native(
                            &mut theirs,
                            kernel_file,
                            owner,
                            base,
                            (readable, writable),
                            command,
                            flock,
                        );
                        assert_eq!(ours, expected);
                    }
                }
                for probe in 0..20u64 {
                    let want = |write| Lock {
                        owner: 4110,
                        write,
                        range: Range::from_flock(0, probe as i64 * 3, 2).unwrap(),
                    };
                    for write in [false, true] {
                        let theirs = theirs.conflict(kernel::Lock {
                            file: kernel_file,
                            owner: 4110,
                            write,
                            range: kernel::resolve(0, probe as i64 * 3, 2).unwrap(),
                        });
                        let ours = server.conflict(file, want(write));
                        assert_eq!(
                            ours.map(|l| (l.owner, l.write, l.range.start, l.range.end)),
                            theirs.map(|l| (l.owner, l.write, l.range.start, l.range.end))
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn generations_and_files_keep_independent_locks() {
        let mut table = RecordLocks::new();
        let first = FileKey {
            workspace: SCOPE,
            inode: 8,
        };
        let later = FileKey {
            workspace: WorkspaceIdentity {
                generation: 3,
                ..SCOPE
            },
            ..first
        };
        let held = Lock {
            owner: 4103,
            write: true,
            range: Range::from_flock(0, 1, 1).unwrap(),
        };
        table.set(first, held, false).unwrap();
        table.set(later, held, false).unwrap();
        let rival = Lock {
            owner: 4104,
            ..held
        };
        assert_eq!(table.set(first, rival, false), Err(-abi::errno::EAGAIN));
        table.retire_workspace(SCOPE);
        table.set(first, rival, false).unwrap();
        assert_eq!(table.conflict(later, rival), Some(held));
        table.exit(4103);
        assert_eq!(table.conflict(later, rival), None);
        table.close(first, 4104);
        assert_eq!(table.files.len(), 0);
    }

    #[test]
    fn rights_of_the_reference_gate_shared_and_exclusive_locks() {
        let mut table = RecordLocks::new();
        let file = FileKey {
            workspace: SCOPE,
            inode: 8,
        };
        let read = Request::parse(6, wire(0, 0, 0, 4)).unwrap();
        let write = Request::parse(6, wire(1, 0, 0, 4)).unwrap();
        assert_eq!(Request::parse(6, wire(1, 2, 0, 4)).unwrap().whence, 2);
        assert_eq!(
            read.apply(&mut table, file, 4103, 0, false, true),
            Err(-abi::errno::EBADF)
        );
        assert_eq!(
            write.apply(&mut table, file, 4103, 0, true, false),
            Err(-abi::errno::EBADF)
        );
        assert_eq!(write.apply(&mut table, file, 4103, 0, true, true), Ok(None));
        let probe = Request::parse(5, wire(0, 0, 2, 0)).unwrap();
        let report = probe
            .apply(&mut table, file, 4104, 0, false, false)
            .unwrap()
            .unwrap();
        assert_eq!(i16::from_le_bytes([report[0], report[1]]), 1);
        assert_eq!(&report[8..16], &0u64.to_le_bytes());
        assert_eq!(&report[16..24], &4u64.to_le_bytes());
        assert_eq!(&report[24..28], &4103u32.to_le_bytes());
    }

    /// A normal owner may lock multiple files and close any one of its
    /// descriptions independently. The other owner's disjoint file ranges
    /// remain untouched after close and after normal group exit.
    #[test]
    fn ordinary_lock_reports_split_ranges_and_close_releases_only_that_file() {
        const A: u32 = 4103;
        const B: u32 = 4104;
        const C: u32 = 4105;
        let first = FileKey {
            workspace: SCOPE,
            inode: 8,
        };
        let second = FileKey { inode: 9, ..first };
        let mut table = RecordLocks::new();
        let apply = |table: &mut RecordLocks, file, owner, command, flock, base| {
            Request::parse(command, flock)
                .unwrap()
                .apply(table, file, owner, base, true, true)
                .unwrap()
        };
        let report = |kind, start: u64, length: u64, owner: u32| {
            let mut bytes = wire(kind, 0, start as i64, length as i64);
            bytes[24..28].copy_from_slice(&owner.to_le_bytes());
            bytes
        };

        // SEEK_CUR from 4 with start -2, length 6: a shared lock [2,8).
        assert_eq!(apply(&mut table, first, A, 6, wire(0, 1, -2, 6), 4), None);
        let all = wire(1, 0, 0, 0);
        assert_eq!(
            apply(&mut table, first, B, 5, all, 0),
            Some(report(0, 2, 6, A))
        );

        // The same owner takes an exclusive subsection, then unlocks
        // its right half: shared [2,4), exclusive [4,5), shared [6,8).
        assert_eq!(apply(&mut table, first, A, 6, wire(1, 0, 4, 2), 0), None);
        assert_eq!(apply(&mut table, first, A, 6, wire(2, 0, 5, 1), 0), None);
        assert_eq!(
            apply(&mut table, first, B, 5, wire(0, 0, 0, 10), 0),
            Some(report(1, 4, 1, A))
        );

        let ask_hole = wire(0, 0, 5, 1);
        let mut free_hole = ask_hole;
        free_hole[..2].copy_from_slice(&2i16.to_le_bytes());
        assert_eq!(apply(&mut table, first, B, 5, ask_hole, 0), Some(free_hole));

        // Ordinary disjoint locks by B and an unrelated file held by A.
        assert_eq!(apply(&mut table, first, B, 6, wire(1, 0, 20, 4), 0), None);
        assert_eq!(apply(&mut table, second, A, 6, wire(1, 2, -2, 2), 12), None);
        table.close(first, A);

        assert_eq!(
            apply(&mut table, first, C, 5, all, 0),
            Some(report(1, 20, 4, B))
        );
        assert_eq!(
            apply(&mut table, second, C, 5, all, 0),
            Some(report(1, 10, 2, A))
        );
        table.exit(A);
        let mut free = all;
        free[..2].copy_from_slice(&2i16.to_le_bytes());
        assert_eq!(apply(&mut table, second, C, 5, all, 0), Some(free));
        assert_eq!(
            apply(&mut table, first, C, 5, all, 0),
            Some(report(1, 20, 4, B))
        );
        table.close(first, B);
        assert_eq!(table.files.len(), 0);
    }

    /// Normal exit visits every file even when more than one small batch
    /// is needed. Files with another owner's nonoverlapping ranges remain.
    #[test]
    fn normal_exit_finishes_every_batch_of_files_and_preserves_other_owners() {
        let mut table = RecordLocks::new();
        let count = 2 * EXIT_BATCH_FILES + 7;
        let file = |n: usize| FileKey {
            workspace: SCOPE,
            inode: 8 + n as u64,
        };
        let held = Lock {
            owner: 4103,
            write: true,
            range: Range::from_flock(0, 0, 4).unwrap(),
        };
        let other = Lock {
            owner: 4104,
            range: Range::from_flock(0, 8, 4).unwrap(),
            ..held
        };
        for n in 0..count {
            table.set(file(n), held, false).unwrap();
            if n % 2 == 0 {
                table.set(file(n), other, false).unwrap();
            }
        }
        table.exit(held.owner);
        // A repeated normal cleanup has no additional effects.
        table.exit(held.owner);
        assert_eq!(table.files.len(), count.div_ceil(2));
        for n in 0..count {
            assert_eq!(
                table.conflict(
                    file(n),
                    Lock {
                        owner: 4105,
                        ..held
                    }
                ),
                None
            );
            assert_eq!(
                table.conflict(
                    file(n),
                    Lock {
                        owner: 4105,
                        ..other
                    }
                ),
                (n % 2 == 0).then_some(other)
            );
        }
        table.exit(other.owner);
        assert_eq!(table.files.len(), 0);
    }

    /// Both current mounts already supply a normal regular file's inode and
    /// seek origin. Exercise that real operation, and feed its ordinary
    /// result to the two pure lock tables in the host test only. This is
    /// deliberately not a new request handler or a live lock-table owner.
    #[test]
    fn existing_mount_origins_feed_the_same_normal_lock_model() {
        use crate::server::{private_workspace::mount::WorkspaceMount, vfs_mount::BackendMount};
        use abi::linux_workspace::{VERSION, WorkspaceOperation as Op, WorkspaceRequestHeader};
        use kagiroi_vfs::{
            Timestamp,
            volume::{RamDevice, Volume},
        };

        enum Mount {
            Temp(WorkspaceMount),
            Home(BackendMount),
        }

        fn clock() -> Timestamp {
            Timestamp(1_700_000_000_123_456_789)
        }

        for home in [false, true] {
            let mut mount = if home {
                let volume = Volume::format(RamDevice::new(256), [7; 16], clock()).unwrap();
                Mount::Home(
                    BackendMount::new(SCOPE, 1, "/home", alloc::boxed::Box::new(volume), clock, 8)
                        .unwrap(),
                )
            } else {
                Mount::Temp(WorkspaceMount::new(SCOPE, 32, 16384, 8).unwrap())
            };
            let root = if home {
                abi::vfs_mount::mount_root_token(1)
            } else {
                0
            };
            let mut call = |op: Op,
                            handle: u64,
                            flags: u32,
                            offset: u64,
                            name: &[u8],
                            input: &[u8],
                            out: &mut [u8]| {
                let mut body = name.to_vec();
                body.extend_from_slice(input);
                let h = WorkspaceRequestHeader {
                    version: VERSION,
                    operation: op as u16,
                    subject_pid: SCOPE.root_pid,
                    workspace: SCOPE,
                    request_id: 1,
                    handle,
                    offset,
                    flags,
                    first_len: name.len() as u16,
                    second_len: 0,
                    input_len: input.len() as u32,
                    output_limit: out.len() as u32,
                    directory: if op == Op::Open { root } else { 0 },
                    other_directory: 0,
                };
                let parsed = h.parse(&body).unwrap();
                match &mut mount {
                    Mount::Temp(mount) => mount.dispatch(parsed, out),
                    Mount::Home(mount) => mount.dispatch(parsed, out),
                }
            };

            let mut inode_bytes = [0u8; 8];
            let handle = call(
                Op::Open,
                0,
                0o102,
                0o600,
                b"ordinary-file",
                b"",
                &mut inode_bytes,
            )
            .unwrap() as u64;
            let inode = u64::from_le_bytes(inode_bytes);
            assert_ne!(inode, 0);
            assert_eq!(
                call(Op::Write, handle, 0, 0, b"", b"0123456789", &mut []),
                Ok(10)
            );
            assert_eq!(call(Op::Seek, handle, 0, 4, b"", b"", &mut []), Ok(4));

            let file = FileKey {
                workspace: SCOPE,
                inode,
            };
            let kernel_file = kernel::File::Kernel(inode);
            for (whence, base, start, expected) in [(0, 0, 1, 1), (1, 4, 1, 5), (2, 10, -3, 7)] {
                let mut bytes = [0u8; 8];
                assert_eq!(
                    call(
                        Op::RecordLockOrigin,
                        handle,
                        whence,
                        0,
                        b"",
                        b"",
                        &mut bytes,
                    ),
                    Ok(8)
                );
                let origin = u64::from_le_bytes(bytes);
                assert_eq!(origin, base);
                // The origin query is not itself a seek.
                assert_eq!(call(Op::Seek, handle, 1, 0, b"", b"", &mut []), Ok(4));

                let held = wire(1, whence as i16, start, 2);
                let mut ours = RecordLocks::new();
                let mut theirs = kernel::Table::new();
                assert_eq!(
                    Request::parse(6, held)
                        .unwrap()
                        .apply(&mut ours, file, 4103, origin, true, true),
                    Ok(None)
                );
                assert_eq!(
                    native(
                        &mut theirs,
                        kernel_file,
                        4103,
                        origin,
                        (true, true),
                        6,
                        held
                    ),
                    Ok(None)
                );
                let query = wire(0, 0, 0, 0);
                let ours = Request::parse(5, query)
                    .unwrap()
                    .apply(&mut ours, file, 4104, 0, true, true)
                    .unwrap()
                    .unwrap();
                let theirs = native(&mut theirs, kernel_file, 4104, 0, (true, true), 5, query)
                    .unwrap()
                    .unwrap();
                assert_eq!(ours, theirs);
                assert_eq!(i16::from_le_bytes(ours[..2].try_into().unwrap()), 1);
                assert_eq!(
                    u64::from_le_bytes(ours[8..16].try_into().unwrap()),
                    expected
                );
                assert_eq!(u64::from_le_bytes(ours[16..24].try_into().unwrap()), 2);
                assert_eq!(u32::from_le_bytes(ours[24..28].try_into().unwrap()), 4103);
            }
            assert_eq!(call(Op::Close, handle, 0, 0, b"", b"", &mut []), Ok(0));
        }
    }
}

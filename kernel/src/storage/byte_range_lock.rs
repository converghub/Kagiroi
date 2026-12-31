//! Nonblocking file range ownership, keyed by retained object identity.
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    pub start: u64,
    pub end: u64,
}
impl Range {
    fn intersects(self, r: Self) -> bool {
        self.start < r.end && r.start < self.end
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum File {
    Kernel(u64),
    /// A single byte stream. Its endpoints share the number, not the rights.
    Channel(u64),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Lock {
    pub file: File,
    pub owner: u32,
    pub write: bool,
    pub range: Range,
}
#[derive(Default)]
pub(crate) struct Table(Vec<Lock>);
impl Table {
    pub const fn new() -> Self {
        Self(Vec::new())
    }
    pub fn conflict(&self, want: Lock) -> Option<Lock> {
        self.0
            .iter()
            .copied()
            .filter(|l| {
                l.file == want.file
                    && l.owner != want.owner
                    && (l.write || want.write)
                    && l.range.intersects(want.range)
            })
            .min_by_key(|l| l.range.start)
    }
    pub fn set(&mut self, want: Lock, unlock: bool) -> Result<(), isize> {
        if !unlock && self.conflict(want).is_some() {
            return Err(-abi::errno::EAGAIN);
        }
        // Reserving all split pieces before publication leaves the old locks
        // untouched if allocation fails.
        let mut next = Vec::new();
        next.try_reserve_exact(self.0.len().checked_add(2).ok_or(-abi::errno::ENOMEM)?)
            .map_err(|_| -abi::errno::ENOMEM)?;
        for &old in &self.0 {
            if old.file != want.file || old.owner != want.owner || !old.range.intersects(want.range)
            {
                next.push(old);
                continue;
            }
            if old.range.start < want.range.start {
                next.push(Lock {
                    range: Range {
                        start: old.range.start,
                        end: want.range.start,
                    },
                    ..old
                });
            }
            if old.range.end > want.range.end {
                next.push(Lock {
                    range: Range {
                        start: want.range.end,
                        end: old.range.end,
                    },
                    ..old
                });
            }
        }
        if !unlock {
            let mut merged = want;
            next.retain(|l| {
                if l.file == want.file
                    && l.owner == want.owner
                    && l.write == want.write
                    && (l.range.end == want.range.start || l.range.start == want.range.end)
                {
                    merged.range.start = merged.range.start.min(l.range.start);
                    merged.range.end = merged.range.end.max(l.range.end);
                    false
                } else {
                    true
                }
            });
            next.push(merged);
        }
        self.0 = next;
        Ok(())
    }
    pub fn close(&mut self, file: File, owner: u32) {
        self.0.retain(|l| l.file != file || l.owner != owner);
    }
    pub fn exit(&mut self, owner: u32) {
        self.0.retain(|l| l.owner != owner);
    }
}
#[cfg(not(test))]
pub(crate) static FILE_LOCKS: crate::sync::Mutex<Table> = crate::sync::Mutex::new(Table::new());

#[cfg(test)]
mod tests {
    use super::*;
    fn lock(owner: u32, start: u64, length: u64, write: bool) -> Lock {
        Lock {
            file: File::Kernel(1),
            owner,
            write,
            range: Range {
                start,
                end: if length == 0 {
                    u64::MAX
                } else {
                    start + length
                },
            },
        }
    }
    #[test]
    fn equal_numbers_in_independent_object_namespaces_never_share_locks() {
        let mut t = Table::new();
        let stream = Lock {
            file: File::Channel(1),
            ..lock(1, 0, 0, true)
        };
        t.set(stream, false).unwrap();
        t.set(lock(2, 0, 0, true), false).unwrap();
        let peer = Lock { owner: 2, ..stream };
        t.close(File::Kernel(1), 1);
        assert_eq!(t.conflict(peer).unwrap().owner, 1);
        t.close(stream.file, 1);
        assert!(t.conflict(peer).is_none());
        assert_eq!(t.conflict(lock(1, 0, 0, true)).unwrap().owner, 2);
    }
    #[test]
    fn sqlite_pending_byte_and_shared_range_have_distinct_owners() {
        let mut t = Table::new();
        let shared = lock(1, 0x40000002, 510, false);
        t.set(shared, false).unwrap();
        t.set(Lock { owner: 2, ..shared }, false).unwrap();
        let exclusive = Lock {
            write: true,
            ..shared
        };
        assert!(t.set(exclusive, false).is_err());
        t.close(File::Kernel(1), 2);
        t.set(exclusive, false).unwrap();
        t.set(lock(1, 0x40000010, 4, false), true).unwrap();
        assert!(t.conflict(lock(2, 0x40000010, 4, true)).is_none());
        assert!(t.conflict(lock(2, 0x40000014, 2, false)).is_some());
        t.exit(1);
        assert!(t.conflict(lock(2, 0, 0, true)).is_none());
    }
}

const EOF: u64 = i64::MAX as u64 + 1;

pub(crate) fn resolve(base: u64, start: i64, length: i64) -> Option<Range> {
    let point = i128::from(base) + i128::from(start);
    let (a, b) = match length.cmp(&0) {
        core::cmp::Ordering::Equal => (point, i128::from(EOF)),
        core::cmp::Ordering::Greater => (point, point + i128::from(length)),
        core::cmp::Ordering::Less => (point + i128::from(length), point),
    };
    (a >= 0 && b <= i128::from(EOF) && a < b).then_some(Range {
        start: a as u64,
        end: b as u64,
    })
}
pub(crate) fn length(range: Range) -> u64 {
    if range.end == EOF {
        0
    } else {
        range.end - range.start
    }
}

impl Table {
    /// Validate and apply a single nonblocking operation under the file lock.
    pub(crate) fn apply(
        &mut self,
        file: File,
        owner: u32,
        base: u64,
        readable: bool,
        writable: bool,
        raw: &mut [u8; abi::proc_self::RANGE_BYTES_V1],
    ) -> Result<bool, isize> {
        use abi::proc_self as wire;
        if !wire::range_form_v1(raw) {
            return Err(-abi::errno::EINVAL);
        }
        let write = raw[2] == 1;
        if raw[0] == wire::RANGE_RESERVE_V1 && if write { !writable } else { !readable } {
            return Err(-abi::errno::EBADF);
        }
        let start = i64::from_le_bytes(raw[8..16].try_into().unwrap());
        let extent = i64::from_le_bytes(raw[16..24].try_into().unwrap());
        let range = resolve(base, start, extent).ok_or(-abi::errno::EINVAL)?;
        let requested = Lock {
            file,
            owner,
            write,
            range,
        };
        if raw[0] != wire::RANGE_QUERY_V1 {
            self.set(requested, raw[0] == wire::RANGE_RELEASE_V1)?;
            return Ok(false);
        }
        let Some(conflict) = self.conflict(requested) else {
            return Ok(false);
        };
        raw.fill(0);
        raw[..4].copy_from_slice(&conflict.owner.to_le_bytes());
        raw[4] = u8::from(conflict.write);
        raw[8..16].copy_from_slice(&conflict.range.start.to_le_bytes());
        raw[16..24].copy_from_slice(&length(conflict.range).to_le_bytes());
        Ok(true)
    }
}

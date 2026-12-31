//! File mapping and sync in the libOS. The original descriptor number can be
//! closed and reused. Keep the mount's reference on that exact connection,
//! never a file name, spare descriptor or raw workspace token.
use crate::vma::{self, PAGE};
use abi::errno::{EINVAL, ENOMEM};

pub const NR_MSYNC: u64 = 227;
const ASYNC: u32 = 1;
const INVALIDATE: u32 = 2;
const SYNC: u32 = 4;

pub fn request(start: u64, len: u64, flags: u64) -> Result<(u64, bool), i64> {
    let flags = flags as u32;
    if !start.is_multiple_of(PAGE)
        || flags & !(ASYNC | INVALIDATE | SYNC) != 0
        || flags & (ASYNC | SYNC) == (ASYNC | SYNC)
    {
        return Err(-(EINVAL as i64));
    }
    let end = vma::align_up(len, PAGE)
        .and_then(|size| start.checked_add(size))
        .ok_or(-(ENOMEM as i64))?;
    Ok((end, flags & SYNC != 0))
}

/// Whether a shared mapping of a file whose pages were not lent may be a copy
/// taken now. Not where the program could write through it, now or after an
/// mprotect: only a description opened to read (`status`: its F_GETFL) never
/// lets it, and Linux refuses it the change of protection too.
pub const fn copy_serves(prot: u64, status: i64) -> bool {
    const PROT_WRITE: u64 = 2;
    const O_ACCMODE: i64 = 3;
    prot & PROT_WRITE == 0
        && status >= 0
        && status & (O_ACCMODE | abi::boot_view::O_PATH as i64) == 0
}

/// Finish a newly mapped anonymous copy. Only EOF leaves a zero-filled
/// tail. On failure undo the entire mapping through the placement tracker,
/// keeping the original error even when cleanup itself fails.
pub fn finish_copy(
    start: u64,
    len: u64,
    offset: u64,
    mut pread: impl FnMut(u64, u64, u64) -> Option<i64>,
    protect: impl FnOnce(u64, u64) -> i64,
    unmap: impl FnOnce(u64, u64) -> i64,
) -> i64 {
    let io = -(abi::errno::EIO as i64);
    let mut done = 0;
    let error = loop {
        if done < len {
            let Some(from) = offset.checked_add(done) else {
                break -(EINVAL as i64);
            };
            let left = len - done;
            let read = pread(start + done, left, from).unwrap_or(io);
            if read < 0 {
                break read;
            }
            if read as u64 > left {
                break io;
            }
            if read != 0 {
                done += read as u64;
                continue;
            }
        }
        match protect(start, len) {
            0 => return start as i64,
            rc if rc < 0 => break rc,
            _ => break io,
        }
    };
    unmap(start, len);
    error
}

/// Stay within the primary address window, on one side of the as yet
/// uncommitted fixed mapping. Do not change the caller's placement cursor.
pub fn book_address<const N: usize>(
    space: &vma::Space<N>,
    start: u64,
    end: u64,
    len: u64,
) -> Option<u64> {
    use vma::{MMAP_BASE, PRIMARY_END};
    space
        .first_fit(end.max(MMAP_BASE), len, PRIMARY_END, PAGE)
        .or_else(|| space.first_fit(MMAP_BASE, len, start.min(PRIMARY_END), PAGE))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Binding {
    pub connection: u64,
    pub reference: u64,
}

#[derive(Clone, Copy)]
struct Span {
    start: u64,
    end: u64,
    file: Binding,
}
const EMPTY: Span = Span {
    start: 0,
    end: 0,
    file: Binding {
        connection: 0,
        reference: 0,
    },
};

/// Entries never overlap. Unlike the address-placement hint this set
/// must not coalesce unrelated regions or silently lose a split.
pub struct Files<const N: usize> {
    spans: [Span; N],
    count: usize,
}
impl<const N: usize> Default for Files<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> Files<N> {
    pub const fn new() -> Self {
        Self {
            spans: [EMPTY; N],
            count: 0,
        }
    }
    fn entries(&self) -> &[Span] {
        &self.spans[..self.count]
    }
    pub fn meeting(&self, start: u64, end: u64) -> impl Iterator<Item = Binding> + '_ {
        self.entries()
            .iter()
            .filter(move |r| start < end && r.end > start && r.start < end)
            .map(|r| r.file)
    }
    /// Reserve enough space before a successful system call can require a split.
    pub fn room(&self, start: u64, end: u64, extra: usize) -> bool {
        if self.count + extra < N {
            return true;
        }
        let split = self
            .entries()
            .iter()
            .any(|r| r.start < start && end < r.end);
        let gone = self
            .entries()
            .iter()
            .filter(|r| start <= r.start && r.end <= end)
            .count();
        self.count - gone + extra + usize::from(split) <= N
    }
    /// A disjoint move may split both its source and destination. Reserve
    /// the source split as well as the new destination entry when needed.
    pub fn room_to_move(
        &self,
        old: u64,
        old_end: u64,
        to: u64,
        end: u64,
        keep_old: bool,
        file: Option<Binding>,
    ) -> bool {
        let split = !keep_old
            && self
                .entries()
                .iter()
                .any(|r| r.start < old && old_end < r.end);
        self.room(to, end, usize::from(file.is_some()) + usize::from(split))
    }
    /// The caller checked room before committing the change. A subrange
    /// may split one existing span in two.
    pub fn replace(&mut self, start: u64, end: u64, file: Option<Binding>) {
        if end <= start {
            return;
        }
        let mut i = 0;
        while i < self.count {
            let r = self.spans[i];
            if r.end <= start || r.start >= end {
                i += 1;
                continue;
            }
            if r.start < start {
                self.spans[i].end = start;
                if r.end > end {
                    self.spans[self.count] = Span { start: end, ..r };
                    self.count += 1;
                }
            } else if end < r.end {
                self.spans[i].start = end;
            } else {
                self.count -= 1;
                self.spans[i] = self.spans[self.count];
                continue;
            }
            i += 1;
        }
        if let Some(file) = file {
            self.spans[self.count] = Span { start, end, file };
            self.count += 1;
        }
    }
    /// A shared remap can move at most one retained description.
    pub fn source(&self, start: u64, end: u64) -> Result<Option<Binding>, i64> {
        let Some(r) = self
            .entries()
            .iter()
            .find(|r| r.end > start && r.start < end)
        else {
            return Ok(None);
        };
        if r.start > start || r.end < end {
            return Err(-(EINVAL as i64));
        }
        Ok(Some(r.file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;
    const A: Binding = Binding {
        connection: 17,
        reference: 22,
    };
    const B: Binding = Binding {
        connection: 18,
        reference: 22,
    };

    #[test]
    fn book_excludes_pending_and_existing_maps_on_both_sides() {
        let mut runs = vma::Space::<8>::new();
        let lo = vma::MMAP_BASE;
        let hi = vma::PRIMARY_END;
        let size = 8 * PAGE;
        assert_eq!(
            book_address(&runs, lo, lo + 2 * PAGE, size),
            Some(lo + 2 * PAGE)
        );
        runs.occupy(lo + 2 * size, hi);
        assert_eq!(
            book_address(&runs, lo + size, lo + 2 * size, size),
            Some(lo)
        );
        runs.occupy(lo, lo + PAGE);
        assert_eq!(book_address(&runs, lo + size, lo + 2 * size, size), None);
        assert_eq!(book_address(&runs, 0, u64::MAX, size), None);
        assert_eq!(book_address(&runs, hi, hi + PAGE, size), Some(lo + PAGE));
    }

    #[test]
    fn a_copy_never_stands_in_for_pages_a_program_could_write_to() {
        let (none, read, write, exec) = (0, 1, 3, 5);
        let (rdonly, wronly, rdwr, append, large) = (0, 1, 2, 0x400, 0x2_0000);
        for prot in [none, read, exec] {
            assert!(copy_serves(prot, rdonly | large));
            // An mprotect may follow.
            assert!(!copy_serves(prot, rdwr | append));
            assert!(!copy_serves(prot, wronly));
            assert!(!copy_serves(prot, abi::boot_view::O_PATH as i64));
            assert!(!copy_serves(prot, -9));
        }
        assert!(!copy_serves(write, rdonly));
    }

    #[test]
    fn a_private_copy_keeps_the_zero_tail_only_at_eof() {
        let start = 2 * PAGE;
        for count in [0, 37, PAGE] {
            let mut reads = Vec::new();
            let mut protected = None;
            let result = finish_copy(
                start,
                PAGE,
                PAGE,
                |at, len, from| {
                    reads.push((at, len, from));
                    Some(if at == start { count as i64 } else { 0 })
                },
                |at, len| {
                    protected = Some((at, len));
                    0
                },
                |_, _| panic!(),
            );
            assert_eq!(result, start as i64);
            assert_eq!(protected, Some((start, PAGE)));
            let mut expected = vec![(start, PAGE, PAGE)];
            if count > 0 && count < PAGE {
                expected.push((start + count, PAGE - count, PAGE + count));
            }
            assert_eq!(reads, expected);
        }
    }

    #[test]
    fn a_failed_read_releases_the_full_copy_before_returning_the_error() {
        use abi::errno::{EACCES, EIO};
        let io = -(EIO as i64);
        let denied = -(EACCES as i64);
        let start = vma::MMAP_BASE;
        let len = PAGE + 7;
        for (failure, errno) in [
            (Some(io), io),
            (Some(denied), denied),
            (None, io),
            (Some(8), io),
        ] {
            let mut space = vma::Space::<4>::new();
            space.occupy(start, start + 2 * PAGE);
            let mut reads = [Some(PAGE as i64), failure].into_iter();
            let result = finish_copy(
                start,
                len,
                0,
                |_, _, _| reads.next().unwrap(),
                |_, _| panic!(),
                |at, bytes| {
                    assert_eq!((at, bytes), (start, len));
                    space.release(at, at + vma::align_up(bytes, PAGE).unwrap());
                    0
                },
            );
            assert_eq!(result, errno);
            assert_eq!(reads.len(), 0);
            assert_eq!(
                space.first_fit(start, 2 * PAGE, start + 2 * PAGE, PAGE),
                Some(start)
            );
        }
    }

    #[test]
    fn a_copy_never_publishes_an_initial_read_error_or_a_wrapped_offset() {
        let fault = -(abi::errno::EFAULT as i64);
        for (first, errno) in [(fault, fault), (1, -(EINVAL as i64))] {
            let mut calls = 0;
            let mut unmapped = false;
            let result = finish_copy(
                PAGE,
                PAGE,
                u64::MAX,
                |_, _, offset| {
                    assert_eq!(offset, u64::MAX);
                    calls += 1;
                    Some(first)
                },
                |_, _| panic!(),
                |_, _| {
                    unmapped = true;
                    0
                },
            );
            assert_eq!((result, calls, unmapped), (errno, 1, true));
        }
    }

    #[test]
    fn failed_protection_undoes_even_a_complete_copy_and_keeps_its_errno() {
        let denied = -(abi::errno::EACCES as i64);
        for count in [0, PAGE as i64] {
            let mut unmapped = None;
            let result = finish_copy(
                PAGE,
                PAGE,
                0,
                |_, _, _| Some(count),
                |_, _| denied,
                |at, len| {
                    unmapped = Some((at, len));
                    -(ENOMEM as i64)
                },
            );
            assert_eq!(result, denied);
            assert_eq!(unmapped, Some((PAGE, PAGE)));
        }
    }

    #[test]
    fn page_coverage_and_flags_are_checked_before_any_effect() {
        assert_eq!(request(PAGE, 1, 4), Ok((PAGE * 2, true)));
        assert_eq!(request(PAGE, 0, 6), Ok((PAGE, true)));
        for flags in 0..=3 {
            assert_eq!(request(0, PAGE + 1, flags), Ok((PAGE * 2, false)));
        }
        for flags in [5, 7, 8, 0xffff_ffff] {
            assert_eq!(request(0, 1, flags), Err(-(EINVAL as i64)));
        }
        assert_eq!(request(1, 0, 4), Err(-(EINVAL as i64)));
        assert_eq!(request(PAGE, u64::MAX, 4), Err(-(ENOMEM as i64)));
        assert_eq!(request(u64::MAX - PAGE + 1, 1, 4), Err(-(ENOMEM as i64)));
    }

    #[test]
    fn partial_unmap_replacement_and_move_keep_only_exact_bindings() {
        let mut t = Files::<4>::new();
        t.replace(1, 6, Some(A));
        assert!(t.room(2, 4, 1));
        t.replace(2, 4, Some(B));
        assert_eq!(t.meeting(1, 2).collect::<Vec<_>>(), [A]);
        assert_eq!(t.meeting(2, 4).collect::<Vec<_>>(), [B]);
        assert_eq!(t.meeting(4, 5).collect::<Vec<_>>(), [A]);
        assert_eq!(t.meeting(2, 2).count(), 0);
        assert!(t.source(1, 3).is_err());
        let held = t.source(2, 4).unwrap();
        t.replace(2, 4, None);
        t.replace(7, 11, held);
        assert_eq!(t.source(2, 4), Ok(None));
        assert_eq!(t.source(8, 10), Ok(Some(B)));
        t.replace(4, 9, None);
        assert_eq!(t.meeting(2, 9).count(), 0);
        assert_eq!(t.meeting(9, 11).collect::<Vec<_>>(), [B]);
        t.replace(0, 12, None);
        assert_eq!(t.count, 0);
    }

    #[test]
    fn two_split_move_must_fit_before_either_end_changes() {
        let mut t = Files::<4>::new();
        t.replace(1, 6, Some(A));
        t.replace(7, 12, Some(B));
        assert!(!t.room_to_move(2, 4, 8, 10, false, Some(A)));
        assert!(t.room_to_move(2, 4, 8, 10, true, Some(A)));
        assert!(t.room_to_move(2, 4, 7, 12, false, Some(A)));
        t.replace(7, 12, None);
        t.replace(2, 4, None);
        t.replace(7, 12, Some(A));
        assert_eq!(t.meeting(0, 12).count(), 3);
        assert_eq!(t.source(3, 4), Ok(None));
        assert_eq!(t.source(10, 11), Ok(Some(A)));
    }

    #[test]
    fn repeated_splits_and_overwrites_match_a_page_table() {
        let mut t = Files::<6>::new();
        let mut truth = [None; 16];
        let mut seed = 927364u32;
        for _ in 0..1000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let start = seed as usize >> 28;
            let end = (start + 1 + ((seed >> 16) as usize % 6)).min(truth.len());
            let file = match seed % 3 {
                0 => Some(A),
                1 => Some(B),
                _ => None,
            };
            if t.room(start as u64, end as u64, usize::from(file.is_some())) {
                t.replace(start as u64, end as u64, file);
                truth[start..end].fill(file);
            }
            for (i, &expected) in truth.iter().enumerate() {
                let mut at = t.meeting(i as u64, i as u64 + 1);
                assert_eq!(at.next(), expected);
                assert_eq!(at.next(), None);
            }
        }
    }

    #[test]
    fn capacity_never_allows_a_lost_split_or_overlapping_descriptions() {
        let mut t = Files::<2>::new();
        t.replace(0, 5, Some(A));
        assert!(!t.room(1, 4, 1));
        assert!(t.room(1, 4, 0));
        t.replace(1, 4, None);
        assert!(!t.room(2, 3, 1));
        assert!(t.room(0, 5, 0));
        assert!(t.room(0, 5, 1));
        t.replace(0, 5, None);
        assert!(t.room(0, 5, 1));
    }
}

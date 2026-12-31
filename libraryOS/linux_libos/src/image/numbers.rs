//! Sparse descriptor metadata above the image's fast table. An application
//! may raise its soft bound and choose a single high number. No allocation
//! is proportional to that number. A clone has an independent table.
//!
//! Pages are private to the address space, zero-filled and never reclaimed
//! while the image lives. They are reused across close and reallocation,
//! including a suspended parent's next child. Only a losing allocation
//! that was never published is unmapped immediately.

use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, Ordering};

#[cfg(test)]
use crate::linux_values::NOFILE_LIMIT;
#[cfg(not(test))]
use linux_libos::linux_values::NOFILE_LIMIT;

const WIDTH: usize = 1024;
const COUNT: usize = NOFILE_LIMIT as usize / WIDTH;
type Page = [AtomicU32; WIDTH];
type Directory = [AtomicU64; COUNT];
const _: () = assert!(core::mem::size_of::<Page>() == 4096);
const _: () = assert!(WIDTH * COUNT == NOFILE_LIMIT as usize);
const _: () = assert!(COUNT.is_multiple_of(512));

#[cfg(not(test))]
fn allocate(size: usize) -> u64 {
    // Private anonymous pages, readable and writable like the child view.
    super::memory::own_map(size as u64, 3, 0x22, u64::MAX, 0).max(0) as u64
}

#[cfg(not(test))]
fn discard(base: u64, size: usize) {
    super::memory::own_unmap(base, size as u64);
}

#[cfg(test)]
fn allocate(size: usize) -> u64 {
    let layout = std::alloc::Layout::from_size_align(size, 4096).unwrap();
    // SAFETY: non-empty arrays of atomics admit an all-zero state.
    unsafe { std::alloc::alloc_zeroed(layout) as u64 }
}

#[cfg(test)]
fn discard(base: u64, size: usize) {
    let layout = std::alloc::Layout::from_size_align(size, 4096).unwrap();
    // SAFETY: an unpublished allocation or the last test owner.
    unsafe { std::alloc::dealloc(base as *mut u8, layout) }
}

fn ensure(ptr: &AtomicU64, size: usize) -> bool {
    if ptr.load(Ordering::Acquire) != 0 {
        return true;
    }
    let base = allocate(size);
    if base == 0 {
        return ptr.load(Ordering::Acquire) != 0;
    }
    if ptr
        .compare_exchange(0, base, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        discard(base, size);
    }
    true
}

fn page(ptr: &AtomicU64) -> Option<&Page> {
    let p = ptr.load(Ordering::Acquire);
    // SAFETY: a non-null pointer is published once for an initialized
    // page. It stays mapped throughout the lifetime of this table.
    (p != 0).then(|| unsafe { &*(p as *const Page) })
}

/// Extended vfork aliases preserve the original binding even if a
/// received right later occupies the very same descriptor number.
/// Zero and one retain their existing unchanged and gone meanings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChildSource {
    Inherited(u64),
    Received(u16),
    Device(u32),
}

impl ChildSource {
    const RECEIVED: u32 = NOFILE_LIMIT as u32 + 2;

    pub(super) fn encode(self) -> u32 {
        match self {
            Self::Inherited(n) => n as u32 + 2,
            Self::Received(i) => Self::RECEIVED + u32::from(i),
            // marker_word checks the presence bit before publication.
            Self::Device(word) => word,
        }
    }

    pub(super) fn decode(n: u64, word: u32) -> Option<Self> {
        match word {
            0 => (n < NOFILE_LIMIT).then_some(Self::Inherited(n)),
            1 => None,
            w if w >= 1 << 31 => Some(Self::Device(w)),
            w if w >= Self::RECEIVED => u16::try_from(w - Self::RECEIVED).ok().map(Self::Received),
            w => Some(Self::Inherited(u64::from(w - 2))),
        }
    }

    pub(super) fn original(self) -> Option<u64> {
        match self {
            Self::Inherited(n) => Some(n),
            _ => None,
        }
    }
}

pub(super) struct Numbers(AtomicU64);

impl Numbers {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    fn directory(&self) -> Option<&Directory> {
        let p = self.0.load(Ordering::Acquire);
        // SAFETY: the zero-filled, aligned directory is installed once
        // and never unmapped while a caller can hold a reference.
        (p != 0).then(|| unsafe { &*(p as *const Directory) })
    }

    /// Call before installing a new entry. No mapping operation may be
    /// attempted while holding a descriptor table lock.
    pub(super) fn reserve(&self, n: u64) -> bool {
        n < NOFILE_LIMIT
            && ensure(&self.0, core::mem::size_of::<Directory>())
            && self
                .directory()
                .is_some_and(|d| ensure(&d[n as usize / WIDTH], core::mem::size_of::<Page>()))
    }

    pub(super) fn slot(&self, n: u64) -> Option<&AtomicU32> {
        let block = self.directory()?.get(n as usize / WIDTH)?;
        Some(&page(block)?[n as usize % WIDTH])
    }

    pub(super) fn get(&self, n: u64) -> u32 {
        self.slot(n).map_or(0, |cell| cell.load(Ordering::Acquire))
    }

    /// Iterate only allocated pages, always in increasing number order.
    pub(super) fn each(&self, first: u64, last: u64, mut visit: impl FnMut(u64, &AtomicU32)) {
        let last = last.min(NOFILE_LIMIT - 1);
        if first > last {
            return;
        }
        let Some(dir) = self.directory() else { return };
        for index in first as usize / WIDTH..=last as usize / WIDTH {
            let Some(block) = page(&dir[index]) else {
                continue;
            };
            let base = (index * WIDTH) as u64;
            let start = first.saturating_sub(base) as usize;
            let end = (last - base).min(WIDTH as u64 - 1) as usize;
            for (offset, cell) in block[start..=end].iter().enumerate() {
                visit(base + (start + offset) as u64, cell);
            }
        }
    }

    /// Prepare all destination pages before locking for a snapshot.
    pub(super) fn cover(&self, source: &Self) -> bool {
        self.cover_from(source, 0)
    }

    pub(super) fn cover_from(&self, source: &Self, first: u64) -> bool {
        let Some(dir) = source.directory() else {
            return true;
        };
        dir.iter()
            .enumerate()
            .skip(first as usize / WIDTH)
            .all(|(i, p)| p.load(Ordering::Acquire) == 0 || self.reserve((i * WIDTH) as u64))
    }

    pub(super) fn clear(&self) {
        self.each(0, NOFILE_LIMIT - 1, |_, slot| {
            slot.store(0, Ordering::Relaxed)
        });
    }

    /// The caller owns the inactive destination. An allocation racing
    /// with cover must not publish a partial child view.
    pub(super) fn capture(&self, source: &Self) -> bool {
        let Some(src) = source.directory() else {
            self.clear();
            return true;
        };
        let dst = self.directory();
        for (i, pointer) in src.iter().enumerate() {
            let incoming = page(pointer);
            let Some(out) = dst.and_then(|d| page(&d[i])) else {
                if incoming.is_some() {
                    return false;
                }
                continue;
            };
            for (j, slot) in out.iter().enumerate() {
                slot.store(
                    incoming.map_or(0, |row| row[j].load(Ordering::Acquire)),
                    Ordering::Relaxed,
                );
            }
        }
        true
    }
}

/// Local epoll set slots, encoded as index + 1. Keep one byte per common
/// number. Both the fast table and the sparse extension can be captured
/// in one child-private map without raising the fixed vfork view budget.
pub(super) struct SetNumbers<const LOW: usize> {
    low: [AtomicU8; LOW],
    pub(super) high: Numbers,
}

impl<const LOW: usize> SetNumbers<LOW> {
    pub(super) const fn new() -> Self {
        assert!(LOW.is_multiple_of(WIDTH));
        Self {
            low: [const { AtomicU8::new(0) }; LOW],
            high: Numbers::new(),
        }
    }

    pub(super) fn reserve(&self, n: u64) -> bool {
        n < LOW as u64 || self.high.reserve(n)
    }

    pub(super) fn get(&self, n: u64) -> u8 {
        self.low.get(n as usize).map_or_else(
            || self.high.get(n) as u8,
            |slot| slot.load(Ordering::Acquire),
        )
    }

    /// Nonzero writes always follow a successful reservation. Empty
    /// numbers can be forgotten without allocating an extension page.
    pub(super) fn replace(&self, n: u64, value: u8) -> u8 {
        if let Some(slot) = self.low.get(n as usize) {
            return slot.swap(value, Ordering::AcqRel);
        }
        let Some(slot) = self.high.slot(n) else {
            debug_assert_eq!(value, 0);
            return 0;
        };
        slot.swap(u32::from(value), Ordering::AcqRel) as u8
    }

    /// Never allocate under the set lock. If a new page was populated
    /// between this pass and capture, the capture will refuse the copy.
    pub(super) fn prepare_copy(&self, child: &Numbers) -> bool {
        child.cover(&self.high)
            && self.low.chunks_exact(WIDTH).enumerate().all(|(i, page)| {
                page.iter().all(|v| v.load(Ordering::Acquire) == 0)
                    || child.reserve((i * WIDTH) as u64)
            })
    }

    /// Called with the set lock held. Capturing the disjoint upper
    /// pages also clears the old lower slots of a reused child view.
    pub(super) fn capture_into(&self, child: &Numbers) -> bool {
        if !child.capture(&self.high) {
            return false;
        }
        for (n, slot) in self.low.iter().enumerate() {
            let value = slot.load(Ordering::Acquire);
            if value != 0 {
                let Some(dest) = child.slot(n as u64) else {
                    return false;
                };
                dest.store(u32::from(value), Ordering::Relaxed);
            }
        }
        true
    }
}

/// A 16-byte entry in the opaque image record. For a public event or
/// device number, bit k of pad (1..31) denotes an additional surviving
/// number at r+k. Bit zero stays free for the distinct hidden-handle tag.
/// Other record kinds have their own interpretation of pad.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Handed {
    pub(super) r: i32,
    pub(super) w: i32,
    pub(super) m: i32,
    pub(super) pad: i32,
}

impl Handed {
    /// Only used during the two ascending public-number passes. Identical
    /// (w,m) means the same event object or exactly the same device tag.
    /// No kernel open descriptions are merged, nor are any holes filled.
    pub(super) fn note(entries: &mut [Self], count: &mut usize, r: i32, w: i32, m: i32) -> bool {
        if r < 0 || r as u64 >= NOFILE_LIMIT {
            return false;
        }
        for previous in entries[..*count].iter_mut().rev().take(32) {
            if previous.w != w || previous.m != m || previous.pad & 1 != 0 {
                continue;
            }
            let delta = r - previous.r;
            if (1..32).contains(&delta) {
                previous.pad |= 1_i32 << delta;
                return true;
            }
        }
        let Some(slot) = entries.get_mut(*count) else {
            return false;
        };
        *slot = Self { r, w, m, pad: 0 };
        *count += 1;
        true
    }

    /// Validate the complete window, including bit 31, before yielding
    /// any numbers. Malformed handles cannot be read as alias sets.
    pub(super) fn numbers(self) -> Option<impl Iterator<Item = i32>> {
        let mut mask = self.pad as u32 | 1;
        let last = 31 - mask.leading_zeros();
        if self.pad & 1 != 0 || self.r < 0 || self.r as u64 + u64::from(last) >= NOFILE_LIMIT {
            return None;
        }
        Some(core::iter::from_fn(move || {
            if mask == 0 {
                return None;
            }
            let bit = mask.trailing_zeros();
            mask &= mask - 1;
            Some(self.r + bit as i32)
        }))
    }
}

#[cfg(test)]
impl Drop for Numbers {
    fn drop(&mut self) {
        if let Some(dir) = self.directory() {
            for ptr in dir {
                let p = ptr.load(Ordering::Relaxed);
                if p != 0 {
                    discard(p, core::mem::size_of::<Page>());
                }
            }
            discard(
                self.0.load(Ordering::Relaxed),
                core::mem::size_of::<Directory>(),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMPTY: Handed = Handed {
        r: 0,
        w: 0,
        m: 0,
        pad: 0,
    };

    #[test]
    fn windows_preserve_exact_numbers_even_with_interleaved_objects_and_holes() {
        let mut entries = [EMPTY; 6];
        let mut count = 0;
        for (n, w, m) in [
            (5000, 19, 31),
            (5001, 19, 32),
            (5003, 19, 31),
            (5031, 19, 31),
            (5032, 19, 31),
            (5033, 19, 32),
            (5034, 19, 31),
            (5035, 20, 31),
        ] {
            assert!(Handed::note(&mut entries, &mut count, n, w, m));
        }
        assert_eq!(count, 5);
        assert_eq!(entries[0].pad as u32, 0x8000_0008);
        assert!(entries[0].numbers().unwrap().eq([5000, 5003, 5031]));
        assert!(entries[1].numbers().unwrap().eq([5001]));
        assert!(entries[2].numbers().unwrap().eq([5032, 5034]));
        assert!(entries[3].numbers().unwrap().eq([5033]));
        assert!(entries[4].numbers().unwrap().eq([5035]));
    }

    #[test]
    fn full_record_accepts_complete_windows_but_no_partial_new_window() {
        let mut entries = [EMPTY; 9];
        let mut count = 0;
        for n in 64..352 {
            assert!(Handed::note(&mut entries, &mut count, n, -2, 7));
        }
        assert_eq!(count, entries.len());
        assert!(!Handed::note(&mut entries, &mut count, 352, -2, 7));
        assert_eq!(count, entries.len());
        assert!(
            entries
                .into_iter()
                .flat_map(|e| e.numbers().unwrap())
                .eq(64..352)
        );
    }

    #[test]
    fn invalid_windows_have_no_prefix() {
        let last = NOFILE_LIMIT as i32 - 1;
        for (r, pad) in [
            (-1, 0),
            (0, 1),
            (0, 3),
            (1, i32::MAX),
            (last, 2),
            (last - 30, i32::MIN),
            (last + 1, 0),
            (i32::MAX, i32::MIN),
        ] {
            assert!(Handed { r, pad, ..EMPTY }.numbers().is_none());
        }
        assert!(
            Handed {
                r: last - 31,
                pad: i32::MIN,
                ..EMPTY
            }
            .numbers()
            .unwrap()
            .eq([last - 31, last])
        );
    }

    #[test]
    fn a_high_number_costs_one_leaf_and_one_directory_and_never_wraps() {
        let table = Numbers::new();
        assert!(table.directory().is_none());
        assert_eq!(table.get(u64::MAX), 0);
        assert!(!table.reserve(NOFILE_LIMIT));
        assert!(!table.reserve(u64::MAX));
        assert!(table.directory().is_none());
        assert!(table.reserve(NOFILE_LIMIT - 1));
        assert_eq!(table.get(NOFILE_LIMIT - 1), 0);
        assert_eq!(
            table
                .directory()
                .unwrap()
                .iter()
                .filter(|p| page(p).is_some())
                .count(),
            1
        );
        assert!(table.slot(NOFILE_LIMIT).is_none());
        assert!(table.slot(0).is_none());
    }

    #[test]
    fn partial_ranges_include_their_endpoints_and_leave_unmapped_holes_alone() {
        let table = Numbers::new();
        let base = 4 * WIDTH as u64;
        for n in [base - 1, base, base + 1, base * 4, base * 4 + 1] {
            assert!(table.reserve(n));
            table.slot(n).unwrap().store(3, Ordering::Release);
        }
        table.each(39, 2, |_, _| panic!());
        let mut count = 0;
        table.each(base, base * 4, |n, cell| {
            if cell.swap(0, Ordering::AcqRel) != 0 {
                assert!((base..=base * 4).contains(&n));
                count += 1;
            }
        });
        assert_eq!(count, 3);
        assert!(table.slot(2 * base).is_none());
        assert_eq!(table.get(base - 1), 3);
        assert_eq!(table.get(base * 4 + 1), 3);
    }

    #[test]
    fn snapshot_detects_growth_and_reuse_drops_prior_and_other_child_values() {
        let (parent, child, sibling) = (Numbers::new(), Numbers::new(), Numbers::new());
        assert!(child.cover(&parent));
        assert!(parent.reserve(7000));
        parent.slot(7000).unwrap().store(41, Ordering::Release);
        assert!(!child.capture(&parent));
        assert!(child.cover(&parent));
        assert!(child.capture(&parent));
        parent.slot(7000).unwrap().store(42, Ordering::Release);
        assert_eq!(child.get(7000), 41);
        assert!(sibling.cover(&parent));
        assert!(sibling.capture(&parent));
        assert_eq!(sibling.get(7000), 42);
        child.slot(7000).unwrap().store(17, Ordering::Release);
        assert_eq!(parent.get(7000), 42);
        assert!(child.capture(&Numbers::new()));
        assert_eq!(child.get(7000), 0);
        assert_eq!(sibling.get(7000), 42);
        sibling.clear();
        assert_eq!(sibling.get(7000), 0);
    }

    #[test]
    fn set_aliases_remain_independent_across_close_reuse_and_capture() {
        let parent = SetNumbers::<4096>::new();
        let child = Numbers::new();
        for fd in [5, 4095, 4096, 8191, NOFILE_LIMIT - 1] {
            assert!(parent.reserve(fd));
            assert_eq!(parent.replace(fd, 64), 0);
            assert_eq!(parent.get(fd), 64);
        }
        assert!(!parent.reserve(NOFILE_LIMIT));
        assert_eq!(parent.replace(u64::MAX, 0), 0);
        assert!(parent.prepare_copy(&child));
        assert!(parent.capture_into(&child));
        assert_eq!(parent.replace(5, 0), 64);
        assert_eq!(parent.replace(8191, 0), 64);
        assert_eq!(parent.replace(8191, 2), 0);
        assert_eq!(child.get(5), 64);
        assert_eq!(child.get(8191), 64);
        assert_eq!(parent.get(8191), 2);
        assert_eq!(parent.get(5), 0);
        assert_eq!(child.get(8190), 0);
        assert!(parent.capture_into(&child));
        assert_eq!(child.get(5), 0);
        assert_eq!(child.get(8191), 2);
        assert_eq!(child.get(4095), 64);
        assert_eq!(child.get(4096), 64);
        assert_eq!(child.get(NOFILE_LIMIT - 1), 64);
        let aliases = Numbers::new();
        assert!(aliases.cover_from(&child, 4096));
        assert!(aliases.slot(5).is_none());
        assert!(aliases.slot(4095).is_none());
        assert!(aliases.slot(4096).is_some());
        assert!(aliases.slot(8191).is_some());
        assert!(aliases.slot(NOFILE_LIMIT - 1).is_some());
        assert_eq!(aliases.get(8191), 0);
    }

    #[test]
    fn a_set_added_on_a_new_page_during_child_preparation_requires_a_retry() {
        let parent = SetNumbers::<4096>::new();
        let child = Numbers::new();
        for fd in [4095, 4096, NOFILE_LIMIT - 1] {
            assert!(parent.prepare_copy(&child));
            assert!(parent.reserve(fd));
            assert_eq!(parent.replace(fd, 1), 0);
            assert!(!parent.capture_into(&child));
            assert!(parent.prepare_copy(&child));
            assert!(parent.capture_into(&child));
            assert_eq!(child.get(fd), 1);
        }
    }

    #[test]
    fn received_child_bindings_cannot_alias_a_reused_original_number() {
        use ChildSource::*;
        for n in [0, 4095, 4096, NOFILE_LIMIT - 1] {
            assert_eq!(ChildSource::decode(n, 0), Some(Inherited(n)));
            assert_eq!(ChildSource::decode(n, 1), None);
            for source in [
                Inherited(0),
                Inherited(NOFILE_LIMIT - 1),
                Received(0),
                Received(511),
                Device(0x8500_0802),
                Device(0xffff_fffe),
            ] {
                let decoded = ChildSource::decode(n, source.encode()).unwrap();
                assert_eq!(decoded, source);
                assert_eq!(decoded.original().is_some(), matches!(source, Inherited(_)));
            }
        }
        assert_eq!(ChildSource::decode(NOFILE_LIMIT, 0), None);
        assert_eq!(ChildSource::decode(u64::MAX, 0), None);
        assert_eq!(ChildSource::decode(0, 0x7fff_ffff), None);
    }

    #[test]
    fn concurrent_initial_reservations_share_one_published_leaf() {
        let table = Numbers::new();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    assert!(table.reserve(9762));
                    table.slot(9762).unwrap().fetch_add(1, Ordering::AcqRel);
                });
            }
        });
        assert_eq!(table.get(9762), 8);
        assert!(table.reserve(9762));
        assert_eq!(table.get(9762), 8);
    }
}

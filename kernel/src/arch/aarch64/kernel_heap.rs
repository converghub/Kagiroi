//! The Kernel's own heap. It begins with the extent reserved at boot and takes
//! fresh RAM when that is used up: what the Kernel keeps grows with the pages
//! its programs map, not with a size chosen at build time.

use core::{alloc::Layout, ptr::NonNull};
use rlsf::Tlsf;

/// 24 first-level classes at 32-byte granularity: blocks up to 512 MiB.
type Index = Tlsf<'static, u32, u16, 24, 16>;
pub(crate) const BLOCK_MAX: usize = 32 << 24;

const EXTENTS_MAX: usize = 64;
const EXTENT_STEP: usize = 2 << 20;
/// Taken at a time, while there is that much.
const EXTENT_BYTES: usize = 16 << 20;

pub(crate) struct KernelHeap {
    index: Index,
    /// Start and length of each extent, in the order they came.
    extents: [(usize, usize); EXTENTS_MAX],
    count: usize,
}

impl KernelHeap {
    pub(crate) const fn new() -> Self {
        Self {
            index: Index::new(),
            extents: [(0, 0); EXTENTS_MAX],
            count: 0,
        }
    }

    /// # Safety
    /// The extent is RAM that is mapped, written by nobody else and never
    /// taken back.
    pub(crate) unsafe fn add(&mut self, start: NonNull<u8>, bytes: usize) -> bool {
        if self.count == EXTENTS_MAX {
            return false;
        }
        let pool = NonNull::slice_from_raw_parts(start, bytes);
        let Some(used) = (unsafe { self.index.insert_free_block_ptr(pool) }) else {
            return false;
        };
        self.extents[self.count] = (start.as_ptr() as usize, used.get());
        self.count += 1;
        true
    }

    /// `fresh` hands out an extent of that many bytes for good, or none.
    pub(crate) fn allocate(
        &mut self,
        layout: Layout,
        mut fresh: impl FnMut(usize) -> Option<NonNull<u8>>,
    ) -> Option<NonNull<u8>> {
        if let Some(found) = self.index.allocate(layout) {
            return Some(found);
        }
        // Before the boot extent there is nothing to grow.
        if self.count == 0 || self.count == EXTENTS_MAX {
            return None;
        }
        let least = extent_for(layout)?;
        for bytes in [least.max(EXTENT_BYTES), least] {
            if let Some(start) = fresh(bytes) {
                // SAFETY: `fresh` gave the extent to this heap for good.
                return (unsafe { self.add(start, bytes) })
                    .then(|| self.index.allocate(layout))
                    .flatten();
            }
        }
        None
    }

    /// # Safety
    /// `ptr` came from [`Self::allocate`] with this alignment and is live.
    pub(crate) unsafe fn deallocate(&mut self, ptr: NonNull<u8>, align: usize) {
        unsafe { self.index.deallocate(ptr, align) }
    }

    /// Bytes in all, in use and free.
    pub(crate) fn stats(&self) -> (usize, usize, usize) {
        let (mut all, mut free) = (0, 0);
        for &(start, len) in &self.extents[..self.count] {
            let Some(start) = NonNull::new(start as *mut u8) else {
                continue;
            };
            let pool = NonNull::slice_from_raw_parts(start, len);
            // SAFETY: an extent as it was inserted, under the heap's lock.
            let blocks = unsafe { self.index.iter_blocks(pool) };
            free += blocks
                .filter(|b| !b.is_occupied())
                .map(|b| b.size())
                .sum::<usize>();
            all += len;
        }
        (all, all - free, free)
    }
}

/// The smallest extent that is sure to hold `layout`: the index looks for a
/// block one class above the size, and keeps its own words at both ends.
fn extent_for(layout: Layout) -> Option<usize> {
    let bytes = layout
        .size()
        .checked_add(layout.size() / 8)?
        .checked_add(layout.align())?
        .checked_add(256)?
        .checked_next_multiple_of(EXTENT_STEP)?;
    (bytes < BLOCK_MAX).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn ram(bytes: usize) -> NonNull<u8> {
        let layout = Layout::from_size_align(bytes, EXTENT_STEP).unwrap();
        NonNull::new(unsafe { std::alloc::alloc(layout) }).unwrap()
    }

    fn one(bytes: usize) -> Layout {
        Layout::from_size_align(bytes, 16).unwrap()
    }

    #[test]
    fn a_full_heap_takes_fresh_ram_and_uses_freed_blocks_first() {
        let mut heap = KernelHeap::new();
        let mut asked = Vec::new();
        assert!(heap.allocate(one(64), |_| panic!("before boot")).is_none());
        assert!(unsafe { heap.add(ram(EXTENT_STEP), EXTENT_STEP) });
        let mut held = Vec::new();
        while asked.len() < 2 {
            let got = heap.allocate(one(4096), |bytes| {
                asked.push(bytes);
                Some(ram(bytes))
            });
            held.push(got.unwrap());
        }
        assert_eq!(asked, [EXTENT_BYTES, EXTENT_BYTES]);
        // Every block is its own.
        for (number, block) in held.iter().enumerate() {
            unsafe { block.as_ptr().write_bytes(number as u8, 4096) };
        }
        for (number, block) in held.iter().enumerate() {
            let bytes = unsafe { core::slice::from_raw_parts(block.as_ptr(), 4096) };
            assert!(bytes.iter().all(|byte| *byte == number as u8));
        }
        let (all, used, free) = heap.stats();
        assert!(all > EXTENT_STEP + 2 * EXTENT_BYTES - 4096 && used + free == all);
        assert!(used >= held.len() * 4096);
        for block in held.drain(..) {
            unsafe { heap.deallocate(block, 16) };
        }
        assert_eq!(heap.stats().0, all);
        assert!(heap.stats().1 < 4096);
        for _ in 0..all / 4096 * 9 / 10 {
            assert!(heap.allocate(one(4096), |_| panic!("freed")).is_some());
        }
    }

    #[test]
    fn a_large_request_gets_an_extent_that_holds_it_and_a_short_one_what_is_left() {
        for bytes in [EXTENT_STEP, 17 << 20, 40 << 20, 100 << 20] {
            let mut heap = KernelHeap::new();
            assert!(unsafe { heap.add(ram(EXTENT_STEP), EXTENT_STEP) });
            let got = heap.allocate(one(bytes), |extent| Some(ram(extent)));
            assert!(got.is_some(), "{bytes}");
        }
        // Not a whole step left: the least that holds the request.
        let mut heap = KernelHeap::new();
        assert!(unsafe { heap.add(ram(EXTENT_STEP), EXTENT_STEP) });
        let mut asked = Vec::new();
        let got = heap.allocate(one(EXTENT_STEP), |extent| {
            asked.push(extent);
            (extent < EXTENT_BYTES).then(|| ram(extent))
        });
        assert!(got.is_some());
        assert_eq!(asked, [EXTENT_BYTES, 2 * EXTENT_STEP]);
        // Nothing left, and what no extent can hold: refused, still usable.
        assert!(heap.allocate(one(EXTENT_STEP), |_| None).is_none());
        assert!(
            heap.allocate(one(BLOCK_MAX), |_| panic!("too large"))
                .is_none()
        );
        assert!(heap.allocate(one(64), |_| panic!("room")).is_some());
    }
}

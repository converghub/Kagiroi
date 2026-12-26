//! Bounded native-service heap policy. Page ownership stays with the Kernel.
//!
//! Only the committed, writable prefix is exposed to the allocator. Mapping
//! failure is terminal for growth; existing blocks retain their backing.

use abi::native_heap_failure as failure;
use core::alloc::{GlobalAlloc, Layout};
use core::cell::UnsafeCell;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use linked_list_allocator::Heap;
use spin::Mutex;

const PAGE: usize = 4096;
const CHUNK: usize = 64 * 1024;
pub const NATIVE_SERVICE_HEAP_BASE: usize = 0x0000_0003_1800_0000;
pub const NATIVE_SERVICE_HEAP_MAX: usize = 64 * 1024 * 1024;
// Private to the native LinuxCompat server in the self-build VM. It has no
// interpreter or PCI/GPU mapping here. Both ends are inside user slot 13.
pub const BUILD_SERVICE_HEAP_BASE: usize = 0x0000_0003_4200_0000;
pub const BUILD_SERVICE_HEAP_BYTES: usize = 192 * 1024 * 1024;
// The Codex guest's LinuxCompat instance uses the same private user slot.
// Pages are mapped on demand; this budget includes the retained ELF and interpreter.
pub const CODEX_SERVICE_HEAP_BYTES: usize = 224 * 1024 * 1024;
// A browser ELF is 270 MiB before the interpreter and loader metadata.
// This private window starts above the GPU RAM window and ends below input mailboxes.
pub const BROWSER_SERVICE_HEAP_BASE: usize = 0x0000_0003_5500_0000;
pub const BROWSER_SERVICE_HEAP_BYTES: usize = 320 * 1024 * 1024;
// DisplayOS keeps several whole-display pixel buffers at once: 32 MiB each at
// 3840x2160, which the 64 MiB native window cannot hold. Its private window
// starts above its GPU DMA window (128 MiB from 0x3_4000_0000) and ends below
// the input mailboxes. Pages are mapped on demand.
pub const DISPLAY_DMA_BASE: usize = 0x0000_0003_4000_0000;
pub const DISPLAY_SERVICE_HEAP_BASE: usize =
    DISPLAY_DMA_BASE + abi::syscall::EXO_ALLOC_UNMAPPED_RAM_MAX_PAGES_V1 * PAGE;
pub const DISPLAY_SERVICE_HEAP_BYTES: usize = 384 * 1024 * 1024;
const _: () = assert!(DISPLAY_SERVICE_HEAP_BASE + DISPLAY_SERVICE_HEAP_BYTES <= 0x3_7000_0000);

/// Publish the two native windows to the service's mmap allocator before its
/// first automatic mapping. The reservation consumes addresses only. Native
/// capabilities supply the actual DMA and heap pages for the process lifetime.
pub fn reserve_display_native_window(reserve: impl FnOnce(usize, usize) -> Option<usize>) -> bool {
    let len = DISPLAY_SERVICE_HEAP_BASE + DISPLAY_SERVICE_HEAP_BYTES - DISPLAY_DMA_BASE;
    reserve(DISPLAY_DMA_BASE, len) == Some(DISPLAY_DMA_BASE)
}
const _: () = assert!(BROWSER_SERVICE_HEAP_BASE >= 0x3_5000_0000 + 1024 * PAGE);
const _: () = assert!(BROWSER_SERVICE_HEAP_BASE + BROWSER_SERVICE_HEAP_BYTES < 0x3_7200_0000);
const _: () = assert!(BUILD_SERVICE_HEAP_BASE + CODEX_SERVICE_HEAP_BYTES <= 0x3_5000_0000);
const _: () = assert!(BUILD_SERVICE_HEAP_BASE + BUILD_SERVICE_HEAP_BYTES <= 0x3_5000_0000);

struct HeapState {
    heap: Heap,
    mapped: usize,
    growth_failed: bool,
    failure_site: failure::Site,
    map_failure: Option<failure::MapFailure>,
}

/// Only the first NULL return is published. This does not count allocation
/// attempts, and it never changes the allocator's return or recovery policy.
#[repr(C, align(4096))]
struct HeapFailureMirror {
    publication: AtomicU64,
    bytes: UnsafeCell<[u8; failure::BYTES - 8]>,
}

unsafe impl Sync for HeapFailureMirror {}

impl HeapFailureMirror {
    const fn new() -> Self {
        let header = failure::initial_record();
        let mut bytes = [0; failure::BYTES - 8];
        let mut n = 8;
        while n < failure::RECORD_BYTES {
            bytes[n - 8] = header[n];
            n += 1;
        }
        Self {
            publication: AtomicU64::new(0),
            bytes: UnsafeCell::new(bytes),
        }
    }

    fn publish(&self, record: failure::Record) {
        if self
            .publication
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let bytes = record.encode();
        // The successful claim is the only writer. A stopped reader accepts
        // only publication 2; publication 1 is never retried or treated empty.
        unsafe {
            core::ptr::copy_nonoverlapping(
                bytes.as_ptr().add(8),
                (*self.bytes.get()).as_mut_ptr(),
                failure::RECORD_BYTES - 8,
            );
        }
        self.publication.store(2, Ordering::Release);
    }
}

const _: () = {
    assert!(core::mem::size_of::<HeapFailureMirror>() == failure::BYTES);
    assert!(core::mem::align_of::<HeapFailureMirror>() == 4096);
    assert!(core::mem::offset_of!(HeapFailureMirror, publication) == 0);
    assert!(core::mem::offset_of!(HeapFailureMirror, bytes) == 8);
};

#[used]
#[unsafe(no_mangle)]
static KAGIROI_NATIVE_HEAP_FAILURE_V1: HeapFailureMirror = HeapFailureMirror::new();

impl HeapState {
    const fn new() -> Self {
        Self {
            heap: Heap::empty(),
            mapped: 0,
            growth_failed: false,
            failure_site: failure::Site::InvalidGeometry,
            map_failure: None,
        }
    }

    fn deny(&mut self, site: failure::Site) -> *mut u8 {
        self.failure_site = site;
        core::ptr::null_mut()
    }

    fn failure_record(&self, base: usize, limit: usize, layout: Layout) -> failure::Record {
        failure::Record {
            request_size: layout.size() as u64,
            request_align: layout.align() as u64,
            base: base as u64,
            limit: limit as u64,
            mapped: self.mapped as u64,
            heap_used: self.heap.used() as u64,
            heap_free: self.heap.free() as u64,
            heap_size: self.heap.size() as u64,
            site: self.failure_site,
            growth_failed: self.growth_failed,
            map: self.map_failure.map(|mut map| {
                map.attempted_in_this_allocation =
                    matches!(self.failure_site, failure::Site::Mapping);
                map
            }),
        }
    }

    // Every successful callback must establish a private writable page at
    // exactly the supplied VA and preserve all earlier pages. The caller owns
    // this window exclusively and keeps it mapped for this allocator's life.
    unsafe fn grow_with(
        &mut self,
        base: usize,
        limit: usize,
        minimum: usize,
        mut map: impl FnMut(usize) -> Result<(), failure::MapFailure>,
    ) -> Result<(), ()> {
        if self.growth_failed {
            self.failure_site = failure::Site::PreviousMapping;
            return Err(());
        }
        if base == 0
            || base % PAGE != 0
            || limit == 0
            || limit % PAGE != 0
            || self.mapped > limit
            || base.checked_add(limit).is_none()
        {
            self.failure_site = failure::Site::InvalidGeometry;
            return Err(());
        }
        let Some(minimum) = minimum.checked_add(PAGE - 1).map(|n| n & !(PAGE - 1)) else {
            self.failure_site = failure::Site::RequestOverflow;
            return Err(());
        };
        let remaining = limit - self.mapped;
        if minimum == 0 || minimum > remaining {
            self.failure_site = failure::Site::GrowthCapacity;
            return Err(());
        }
        let grow = minimum.max(CHUNK).min(remaining);
        let before = self.mapped;
        let target = before + grow;
        while self.mapped < target {
            if let Err(error) = map(base + self.mapped) {
                self.growth_failed = true;
                self.failure_site = failure::Site::Mapping;
                self.map_failure = Some(error);
                break;
            }
            self.mapped += PAGE;
        }
        let added = self.mapped - before;
        if added != 0 {
            // A denied page is never included, including after a partial grow.
            unsafe {
                if before == 0 {
                    self.heap.init(base as *mut u8, added);
                } else {
                    self.heap.extend(added);
                }
            }
        }
        if self.growth_failed { Err(()) } else { Ok(()) }
    }

    unsafe fn allocate_with(
        &mut self,
        base: usize,
        limit: usize,
        layout: Layout,
        mut map: impl FnMut(usize) -> Result<(), failure::MapFailure>,
    ) -> *mut u8 {
        let Some(end) = base.checked_add(limit) else {
            return self.deny(failure::Site::InvalidGeometry);
        };
        let Some(first_aligned) = base
            .checked_add(layout.align() - 1)
            .map(|value| value & !(layout.align() - 1))
        else {
            return self.deny(failure::Site::RequestOverflow);
        };
        if first_aligned
            .checked_add(layout.size().max(1))
            .is_none_or(|last| last > end)
        {
            return self.deny(failure::Site::RequestOutsideWindow);
        }
        if self.mapped != 0 {
            if let Ok(block) = self.heap.allocate_first_fit(layout) {
                return block.as_ptr();
            }
        }
        let Some(minimum) = layout
            .size()
            .max(1)
            .checked_add(layout.align())
            .and_then(|n| n.checked_add(2 * core::mem::size_of::<usize>()))
        else {
            return self.deny(failure::Site::RequestOverflow);
        };
        // Alignment slack estimates growth, not a smaller usable capacity.
        let minimum = minimum.min(limit.saturating_sub(self.mapped));
        if unsafe { self.grow_with(base, limit, minimum, &mut map) }.is_err() {
            return core::ptr::null_mut();
        }
        match self.heap.allocate_first_fit(layout) {
            Ok(block) => block.as_ptr(),
            Err(_) => self.deny(failure::Site::NoFitAfterGrowth),
        }
    }
}

/// One allocator per native service address space, in the fixed private heap
/// window. LIMIT is the existing service capacity, never a permission grant.
pub struct NativeServiceHeap<const LIMIT: usize, const BASE: usize = NATIVE_SERVICE_HEAP_BASE> {
    state: Mutex<HeapState>,
    /// Of LIMIT, what is not given out for now.
    kept_back: AtomicUsize,
}

impl<const LIMIT: usize, const BASE: usize> NativeServiceHeap<LIMIT, BASE> {
    pub const fn new() -> Self {
        assert!(LIMIT > 0 && LIMIT % PAGE == 0);
        assert!(
            (BASE == NATIVE_SERVICE_HEAP_BASE && LIMIT <= NATIVE_SERVICE_HEAP_MAX)
                || (BASE == BROWSER_SERVICE_HEAP_BASE && LIMIT == BROWSER_SERVICE_HEAP_BYTES)
                || (BASE == DISPLAY_SERVICE_HEAP_BASE && LIMIT == DISPLAY_SERVICE_HEAP_BYTES)
                || (BASE == BUILD_SERVICE_HEAP_BASE
                    && matches!(LIMIT, BUILD_SERVICE_HEAP_BYTES | CODEX_SERVICE_HEAP_BYTES))
        );
        Self {
            state: Mutex::new(HeapState::new()),
            kept_back: AtomicUsize::new(0),
        }
    }

    /// Refuses to grow into the last `bytes` of the capacity until told
    /// otherwise. What is there already stays. Takes no lock.
    pub fn keep_back(&self, bytes: usize) {
        self.kept_back.store(bytes & !(PAGE - 1), Ordering::Relaxed);
    }

    /// Whether a change to the heap is under way.
    pub fn taken(&self) -> bool {
        self.state.is_locked()
    }

    pub fn initialize(&self) -> Result<(), ()> {
        let mut state = self.state.lock();
        if state.mapped != 0 && !state.growth_failed {
            return Ok(());
        }
        unsafe { state.grow_with(BASE, LIMIT, PAGE, map_native_page) }
    }
}

impl<const LIMIT: usize, const BASE: usize> Default for NativeServiceHeap<LIMIT, BASE> {
    fn default() -> Self {
        Self::new()
    }
}

unsafe impl<const LIMIT: usize, const BASE: usize> GlobalAlloc for NativeServiceHeap<LIMIT, BASE> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut state = self.state.lock();
        let limit = LIMIT
            .saturating_sub(self.kept_back.load(Ordering::Relaxed))
            .max(state.mapped);
        let result = unsafe { state.allocate_with(BASE, limit, layout, map_native_page) };
        if result.is_null() {
            KAGIROI_NATIVE_HEAP_FAILURE_V1.publish(state.failure_record(BASE, LIMIT, layout));
        }
        result
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if let Some(ptr) = NonNull::new(ptr) {
            unsafe {
                self.state.lock().heap.deallocate(ptr, layout);
            }
        }
    }
}

fn map_native_page(address: usize) -> Result<(), failure::MapFailure> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        const READ_WRITE: usize = 0b011;
        // One refused page ends the heap's growth for good, so a refusal that
        // only means "not this instant" must not reach it.
        let raw = crate::sys::ask_again(|| unsafe {
            crate::sys::raw_syscall3(abi::syscall::SYS_EXO_ALLOC_AND_MAP, 0, address, READ_WRITE)
        });
        match crate::sys::status_from_ret(raw, crate::trace::next_trace_id()) {
            Ok(0) => Ok(()),
            Ok(value) => Err(failure::MapFailure {
                attempted_in_this_allocation: true,
                address: address as u64,
                kind: failure::MapResultKind::UnexpectedSuccess,
                unexpected_success: value as u64,
                errno: 0,
                flags: 0,
                trace_id: 0,
            }),
            Err(status) => Err(failure::MapFailure {
                attempted_in_this_allocation: true,
                address: address as u64,
                kind: failure::MapResultKind::RtStatus,
                unexpected_success: 0,
                errno: i64::from(status.errno),
                flags: u64::from(status.flags),
                trace_id: status.trace_id,
            }),
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        Err(failure::MapFailure {
            attempted_in_this_allocation: true,
            address: address as u64,
            kind: failure::MapResultKind::UnsupportedPlatform,
            unexpected_success: 0,
            errno: 0,
            flags: 0,
            trace_id: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use std::alloc::{alloc_zeroed, dealloc};
    use std::sync::Arc;
    use std::vec::Vec;

    fn denied_map(address: usize) -> failure::MapFailure {
        failure::MapFailure {
            attempted_in_this_allocation: true,
            address: address as u64,
            kind: failure::MapResultKind::RtStatus,
            unexpected_success: 0,
            errno: 12,
            flags: 1,
            trace_id: 91,
        }
    }

    fn mirror_bytes(mirror: &HeapFailureMirror) -> [u8; failure::BYTES] {
        let mut bytes = [0; failure::BYTES];
        bytes[..8].copy_from_slice(&mirror.publication.load(Ordering::Acquire).to_le_bytes());
        // Tests hold an unpublished or completed object with no concurrent writer.
        bytes[8..].copy_from_slice(unsafe { &*mirror.bytes.get() });
        bytes
    }

    #[test]
    fn null_map_failure_retains_exact_partial_prefix_status_and_first_request() {
        let arena = Arena::new(2 * CHUNK);
        let mut state = HeapState::new();
        let layout = Layout::from_size_align(CHUNK, PAGE).unwrap();
        let failed_address = arena.base() + 3 * PAGE;
        let ptr = unsafe {
            state.allocate_with(arena.base(), arena.layout.size(), layout, |va| {
                if va == failed_address {
                    Err(denied_map(va))
                } else {
                    Ok(())
                }
            })
        };
        assert!(ptr.is_null());
        assert_eq!(state.mapped, 3 * PAGE);
        let record = state.failure_record(arena.base(), arena.layout.size(), layout);
        assert_eq!(record.site, failure::Site::Mapping);
        assert_eq!(record.map, Some(denied_map(failed_address)));
        assert_eq!(record.heap_free + record.heap_used, record.heap_size);
        let mirror = HeapFailureMirror::new();
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Empty)
        );
        mirror.publish(record);
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Complete(record))
        );
        let later = Layout::from_size_align(2 * CHUNK, PAGE).unwrap();
        assert!(
            unsafe {
                state.allocate_with(arena.base(), arena.layout.size(), later, |_| {
                    panic!("no mapping retry")
                })
            }
            .is_null()
        );
        mirror.publish(state.failure_record(arena.base(), arena.layout.size(), later));
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Complete(record))
        );
    }

    #[test]
    fn no_contiguous_fit_preserves_free_bytes_and_never_maps_beyond_capacity() {
        let arena = Arena::new(CHUNK);
        let mut state = HeapState::new();
        let layout = Layout::from_size_align(PAGE, PAGE).unwrap();
        let mut blocks = Vec::new();
        for _ in 0..CHUNK / PAGE {
            let block = unsafe { state.allocate_with(arena.base(), CHUNK, layout, |_| Ok(())) };
            assert!(!block.is_null());
            blocks.push(block);
        }
        for (index, block) in blocks.iter().enumerate() {
            if index % 2 == 0 {
                unsafe { state.heap.deallocate(NonNull::new(*block).unwrap(), layout) }
            }
        }
        let large = Layout::from_size_align(2 * PAGE, PAGE).unwrap();
        assert!(
            unsafe {
                state.allocate_with(arena.base(), CHUNK, large, |_| panic!("capacity exhausted"))
            }
            .is_null()
        );
        let record = state.failure_record(arena.base(), CHUNK, large);
        assert_eq!(record.site, failure::Site::GrowthCapacity);
        assert!(record.heap_free >= large.size() as u64);
        assert!(!record.growth_failed);
        assert_eq!(record.map, None);
        let mirror = HeapFailureMirror::new();
        mirror.publish(record);
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Complete(record))
        );
        for (index, block) in blocks.into_iter().enumerate() {
            if index % 2 != 0 {
                unsafe { state.heap.deallocate(NonNull::new(block).unwrap(), layout) }
            }
        }
        assert!(
            !unsafe {
                state.allocate_with(arena.base(), CHUNK, large, |_| panic!("coalesced reuse"))
            }
            .is_null()
        );
    }

    #[test]
    fn writing_or_claimed_first_failure_is_not_overwritten_or_completed() {
        let mirror = HeapFailureMirror::new();
        mirror.publication.store(1, Ordering::Release);
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Writing)
        );
        let arena = Arena::new(CHUNK);
        let mut state = HeapState::new();
        let layout = Layout::from_size_align(2 * CHUNK, PAGE).unwrap();
        assert!(
            unsafe {
                state.allocate_with(arena.base(), CHUNK, layout, |_| panic!("out of window"))
            }
            .is_null()
        );
        mirror.publish(state.failure_record(arena.base(), CHUNK, layout));
        assert_eq!(
            failure::decode(&mirror_bytes(&mirror)),
            Ok(failure::Observation::Writing)
        );
    }

    struct Arena {
        ptr: *mut u8,
        layout: Layout,
    }
    impl Arena {
        fn new(bytes: usize) -> Self {
            let layout = Layout::from_size_align(bytes, PAGE).unwrap();
            let ptr = unsafe { alloc_zeroed(layout) };
            assert!(!ptr.is_null());
            Self { ptr, layout }
        }
        fn base(&self) -> usize {
            self.ptr as usize
        }
    }
    impl Drop for Arena {
        fn drop(&mut self) {
            unsafe {
                dealloc(self.ptr, self.layout);
            }
        }
    }

    #[test]
    fn demand_growth_alignment_preserved_bytes_and_free_reuse() {
        let arena = Arena::new(4 * CHUNK);
        let mut state = HeapState::new();
        let calls = Cell::new(0);
        assert_eq!(state.mapped, 0);
        let mut allocations = Vec::new();
        for (size, align) in [(123, 64), (CHUNK + 13, PAGE), (9000, 256)] {
            let layout = Layout::from_size_align(size, align).unwrap();
            let ptr = unsafe {
                state.allocate_with(arena.base(), arena.layout.size(), layout, |va| {
                    assert_eq!(va, arena.base() + calls.get() * PAGE);
                    calls.set(calls.get() + 1);
                    Ok(())
                })
            };
            assert!(!ptr.is_null());
            assert_eq!(ptr as usize % align, 0);
            assert!(ptr as usize + size <= arena.base() + state.mapped);
            unsafe {
                core::ptr::write_bytes(ptr, 0x5a, size);
            }
            allocations.push((ptr, layout));
        }
        assert!(state.mapped < arena.layout.size());
        for (ptr, layout) in allocations {
            assert!(
                unsafe { core::slice::from_raw_parts(ptr, layout.size()) }
                    .iter()
                    .all(|v| *v == 0x5a)
            );
            unsafe {
                state.heap.deallocate(NonNull::new(ptr).unwrap(), layout);
            }
        }
        let before = calls.get();
        let layout = Layout::from_size_align(4096, 16).unwrap();
        let ptr = unsafe {
            state.allocate_with(arena.base(), arena.layout.size(), layout, |_| {
                panic!("reuse must not map")
            })
        };
        assert!(!ptr.is_null());
        assert_eq!(calls.get(), before);
    }

    #[test]
    fn each_mapping_failure_keeps_exact_prefix_and_never_retries() {
        for failed_page in 0..CHUNK / PAGE {
            let arena = Arena::new(2 * CHUNK);
            let mut state = HeapState::new();
            let mut calls = 0;
            let result = unsafe {
                state.grow_with(arena.base(), arena.layout.size(), CHUNK, |va| {
                    assert_eq!(va, arena.base() + calls * PAGE);
                    let fail = calls == failed_page;
                    calls += 1;
                    if fail { Err(denied_map(va)) } else { Ok(()) }
                })
            };
            assert_eq!(result, Err(()));
            assert_eq!(calls, failed_page + 1);
            assert_eq!(state.mapped, failed_page * PAGE);
            assert!(state.growth_failed);
            assert_eq!(
                unsafe {
                    state.grow_with(arena.base(), arena.layout.size(), PAGE, |_| {
                        panic!("terminal mapping failure")
                    })
                },
                Err(())
            );
            assert_eq!(state.mapped, failed_page * PAGE);
        }
    }

    #[test]
    fn later_mapping_failure_preserves_allocated_bytes_and_committed_tail() {
        let arena = Arena::new(3 * CHUNK);
        let mut state = HeapState::new();
        let layout = Layout::from_size_align(8192, PAGE).unwrap();
        let ptr =
            unsafe { state.allocate_with(arena.base(), arena.layout.size(), layout, |_| Ok(())) };
        assert!(!ptr.is_null());
        unsafe {
            core::ptr::write_bytes(ptr, 0xa6, layout.size());
        }
        let before = state.mapped;
        let mut count = 0;
        assert_eq!(
            unsafe {
                state.grow_with(arena.base(), arena.layout.size(), CHUNK, |va| {
                    count += 1;
                    if count == 4 {
                        Err(denied_map(va))
                    } else {
                        Ok(())
                    }
                })
            },
            Err(())
        );
        assert_eq!(state.mapped, before + 3 * PAGE);
        assert!(
            unsafe { core::slice::from_raw_parts(ptr, layout.size()) }
                .iter()
                .all(|v| *v == 0xa6)
        );
        unsafe {
            state.heap.deallocate(NonNull::new(ptr).unwrap(), layout);
        }
    }

    #[test]
    fn invalid_geometry_overflow_and_exhaustion_have_no_mapping_effect() {
        let arena = Arena::new(CHUNK);
        for (base, limit, size) in [
            (1, CHUNK, PAGE),
            (arena.base(), 0, PAGE),
            (arena.base(), CHUNK, usize::MAX),
            (usize::MAX & !(PAGE - 1), CHUNK, PAGE),
            (arena.base(), CHUNK, CHUNK + PAGE),
        ] {
            let mut state = HeapState::new();
            assert_eq!(
                unsafe { state.grow_with(base, limit, size, |_| panic!("invalid request")) },
                Err(())
            );
            assert_eq!(state.mapped, 0);
        }
        let mut state = HeapState::new();
        unsafe {
            state
                .grow_with(arena.base(), CHUNK, CHUNK, |_| Ok(()))
                .unwrap();
        }
        assert_eq!(
            unsafe { state.grow_with(arena.base(), CHUNK, PAGE, |_| panic!("exhausted")) },
            Err(())
        );
        let oversized = Layout::from_size_align(CHUNK + 1, PAGE).unwrap();
        assert!(
            unsafe { state.allocate_with(arena.base(), CHUNK, oversized, |_| panic!("oversized")) }
                .is_null()
        );
        assert_eq!(state.mapped, CHUNK);
    }

    #[test]
    fn full_capacity_is_usable_without_lowering_the_limit() {
        let arena = Arena::new(2 * CHUNK);
        let mut state = HeapState::new();
        let layout = arena.layout;
        let ptr = unsafe { state.allocate_with(arena.base(), layout.size(), layout, |_| Ok(())) };
        assert_eq!(ptr, arena.ptr);
        assert_eq!(state.mapped, layout.size());
        unsafe {
            core::ptr::write_bytes(ptr, 0x5e, layout.size());
        }
        assert!(
            unsafe { core::slice::from_raw_parts(ptr, layout.size()) }
                .iter()
                .all(|v| *v == 0x5e)
        );
        unsafe {
            state.heap.deallocate(NonNull::new(ptr).unwrap(), layout);
        }
    }

    #[test]
    fn concurrent_allocations_share_one_contiguous_initialization() {
        let arena = Arena::new(8 * CHUNK);
        let state = Arc::new(Mutex::new(HeapState::new()));
        let base = arena.base();
        let mut threads = Vec::new();
        for _ in 0..8 {
            let state = Arc::clone(&state);
            threads.push(std::thread::spawn(move || {
                let layout = Layout::from_size_align(8192, PAGE).unwrap();
                let mut heap = state.lock();
                let start = heap.mapped;
                let mut next = start;
                let ptr = unsafe {
                    heap.allocate_with(base, 8 * CHUNK, layout, |va| {
                        assert_eq!(va, base + next);
                        next += PAGE;
                        Ok(())
                    })
                };
                assert!(!ptr.is_null());
                unsafe {
                    core::ptr::write_bytes(ptr, 0xb7, layout.size());
                }
                (ptr as usize, layout)
            }));
        }
        let blocks: Vec<_> = threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect();
        for (i, (ptr, layout)) in blocks.iter().enumerate() {
            assert!(
                blocks[..i]
                    .iter()
                    .all(|(other, other_layout)| *other + other_layout.size() <= *ptr
                        || *ptr + layout.size() <= *other)
            );
            assert!(
                unsafe { core::slice::from_raw_parts(*ptr as *const u8, layout.size()) }
                    .iter()
                    .all(|v| *v == 0xb7)
            );
            unsafe {
                state
                    .lock()
                    .heap
                    .deallocate(NonNull::new(*ptr as *mut u8).unwrap(), *layout);
            }
        }
    }

    #[test]
    fn display_reservation_keeps_automatic_mappings_out_of_dma_and_heap() {
        let mut reservation = None;
        assert!(reserve_display_native_window(|base, len| {
            reservation = Some(base..base + len);
            Some(base)
        }));
        let window = reservation.unwrap();
        assert_eq!(window.start, DISPLAY_DMA_BASE);
        assert!(window.contains(&(DISPLAY_SERVICE_HEAP_BASE - 1)));
        assert!(window.contains(&DISPLAY_SERVICE_HEAP_BASE));
        assert_eq!(
            window.end,
            DISPLAY_SERVICE_HEAP_BASE + DISPLAY_SERVICE_HEAP_BYTES
        );
        assert!(!reserve_display_native_window(|_, _| None));
        assert!(!reserve_display_native_window(|base, _| Some(base + PAGE)));
    }

    #[test]
    fn native_window_does_not_overlap_existing_service_windows() {
        let base = NATIVE_SERVICE_HEAP_BASE;
        let end = base + NATIVE_SERVICE_HEAP_MAX;
        let scratch = abi::spawn::SPAWN_BOOTSTRAP_SCRATCH_BASE_UVA_AARCH64;
        let scratch_end = scratch + abi::spawn::SPAWN_BOOTSTRAP_SCRATCH_WINDOW_BYTES_AARCH64;
        assert!(scratch_end <= base || end <= scratch);
        assert!(base >= 0x3_1800_0000 && end <= 0x3_1c00_0000);
        assert!(end <= abi::net::NET_SOCK_REQ_RING_BASE_UVA_V1_AARCH64);
        assert!(
            base > abi::protected_endpoint::LIFECYCLE_SERVICE_ADMISSION_LOCAL_WINDOW_UVA_V1
                as usize
        );
    }
}

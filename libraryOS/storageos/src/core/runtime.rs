use alloc::collections::TryReserveError;
use alloc::vec::Vec;
use core::alloc::{GlobalAlloc, Layout};
use core::panic::PanicInfo;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_rt::wait::wait as wait_for;
use libos_common::task::WaitSet;
use linked_list_allocator::LockedHeap;

/// Sized for one save at the plane budget: the committed journal (each record
/// is held twice), its candidate copy, one encoded plane and the decode that
/// checks it, about 0.4 MiB together. The rest is room for the device and
/// workspace state and for fragmentation.
pub const HEAP_SIZE: usize = 1024 * 1024;
static mut STORAGE_HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];
static GLOBAL_ALLOCATOR: LockedHeap = LockedHeap::empty();
static INITIALISED: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, Debug, Default)]
pub struct StorageAllocator;

unsafe impl GlobalAlloc for StorageAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { GlobalAlloc::alloc(&GLOBAL_ALLOCATOR, layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { GlobalAlloc::dealloc(&GLOBAL_ALLOCATOR, ptr, layout) }
    }
}

pub fn init_heap_once() {
    if INITIALISED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        unsafe {
            let heap_ptr = addr_of_mut!(STORAGE_HEAP) as *mut u8;
            GLOBAL_ALLOCATOR.lock().init(heap_ptr, HEAP_SIZE);
        }
    }
}

/// `items` in a vector with exactly `room` free places, or no effect.
pub(crate) fn try_copy<T: Copy>(items: &[T], room: usize) -> Result<Vec<T>, TryReserveError> {
    let mut out = Vec::new();
    out.try_reserve_exact(items.len().saturating_add(room))?;
    out.extend_from_slice(items);
    Ok(out)
}

/// `len` zero bytes, or no effect.
pub(crate) fn try_zeroed(len: usize) -> Result<Vec<u8>, TryReserveError> {
    let mut out = Vec::new();
    out.try_reserve_exact(len)?;
    out.resize(len, 0);
    Ok(out)
}

/// Save, load and block requests report a full heap as a typed completion and
/// never come here. What is left has no caller to answer to.
pub fn handle_alloc_error(layout: Layout) -> ! {
    serial_println!(
        "[STORAGEOS][ERROR] event=stopped cause=heap_exhausted bytes={} align={} heap_bytes={}",
        layout.size(),
        layout.align(),
        HEAP_SIZE
    );
    stop()
}

pub fn handle_panic(info: &PanicInfo) -> ! {
    serial_println!("[STORAGEOS][ERROR] event=stopped cause=panic {}", info);
    stop()
}

/// Leave the service. The client is answered first, then the process waits
/// without using a core. It does not exit: the device may still own its DMA
/// pages, and only an orderly teardown may give those back.
fn stop() -> ! {
    let answered = crate::channel::STOP_ANSWER.answer_and_close();
    serial_println!(
        "[STORAGEOS][CHANNEL] event=closed_after_stop request_answered={} acceptance_eligible=false",
        answered
    );
    loop {
        wait_for(WaitSet::TIMER0);
    }
}

/// The guest's allocator and heap size under host tests, so that a test fails
/// where the guest would run out: same first-fit list, same fragmentation.
#[cfg(test)]
pub(crate) mod test_heap {
    use super::HEAP_SIZE;
    use core::alloc::{GlobalAlloc, Layout};
    use core::cell::Cell;
    use linked_list_allocator::LockedHeap;
    use std::alloc::System;

    struct Arena {
        heap: LockedHeap,
        base: usize,
        active: Cell<bool>,
        peak: Cell<usize>,
        /// Refuse this allocation, counted from 1. Zero refuses none.
        refuse: Cell<usize>,
        count: Cell<usize>,
    }

    thread_local! {
        static ARENA: Cell<Option<&'static Arena>> = const { Cell::new(None) };
    }

    struct TestAllocator;

    #[global_allocator]
    static TEST_ALLOCATOR: TestAllocator = TestAllocator;

    fn arena() -> Option<&'static Arena> {
        ARENA.try_with(Cell::get).ok().flatten()
    }

    unsafe impl GlobalAlloc for TestAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let Some(arena) = arena().filter(|arena| arena.active.get()) else {
                return unsafe { System.alloc(layout) };
            };
            arena.count.set(arena.count.get() + 1);
            if arena.count.get() == arena.refuse.get() {
                return core::ptr::null_mut();
            }
            let ptr = unsafe { GlobalAlloc::alloc(&arena.heap, layout) };
            arena
                .peak
                .set(arena.peak.get().max(arena.heap.lock().used()));
            ptr
        }

        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            match arena() {
                Some(arena) if (arena.base..arena.base + HEAP_SIZE).contains(&(ptr as usize)) => unsafe {
                    GlobalAlloc::dealloc(&arena.heap, ptr, layout)
                },
                _ => unsafe { System.dealloc(ptr, layout) },
            }
        }
    }

    /// Give this test thread a guest heap. `used` bytes of it are taken for
    /// good, standing for what the rest of the service holds.
    pub(crate) fn install(used: usize) {
        assert!(arena().is_none(), "one heap per test");
        let memory: &'static mut [u64] = alloc::vec![0u64; HEAP_SIZE / 8].leak();
        let base = memory.as_mut_ptr() as usize;
        let heap = LockedHeap::empty();
        unsafe { heap.lock().init(base as *mut u8, HEAP_SIZE) };
        let arena = alloc::boxed::Box::leak(alloc::boxed::Box::new(Arena {
            heap,
            base,
            active: Cell::new(false),
            peak: Cell::new(0),
            refuse: Cell::new(0),
            count: Cell::new(0),
        }));
        ARENA.set(Some(arena));
        within(|| core::mem::forget(alloc::vec::Vec::<u8>::with_capacity(used)));
    }

    fn scope<T>(active: bool, work: impl FnOnce() -> T) -> T {
        let Some(arena) = arena() else {
            return work();
        };
        let before = arena.active.replace(active);
        let out = work();
        arena.active.set(before);
        out
    }

    /// Run `work` on the guest heap when this thread has one.
    pub(crate) fn within<T>(work: impl FnOnce() -> T) -> T {
        scope(true, work)
    }

    /// Run test bookkeeping that the guest would not hold in its heap.
    pub(crate) fn outside<T>(work: impl FnOnce() -> T) -> T {
        scope(false, work)
    }

    /// Run `work` on the guest heap with its `refused`th allocation refused.
    /// Returns whether that allocation was reached.
    pub(crate) fn refusing<T>(refused: usize, work: impl FnOnce() -> T) -> (bool, T) {
        let arena = arena().expect("install a heap first");
        arena.count.set(0);
        arena.refuse.set(refused);
        let out = within(work);
        arena.refuse.set(0);
        (arena.count.get() >= refused, out)
    }

    pub(crate) fn used() -> usize {
        arena().map_or(0, |arena| arena.heap.lock().used())
    }

    pub(crate) fn peak() -> usize {
        arena().map_or(0, |arena| arena.peak.get())
    }
}

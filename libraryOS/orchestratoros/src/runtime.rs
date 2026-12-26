#![allow(unsafe_code)]

#[cfg(all(not(test), feature = "standalone", target_os = "none"))]
use core::alloc::GlobalAlloc;
use core::alloc::Layout;
use core::panic::PanicInfo;
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use core::ptr::addr_of_mut;
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use linked_list_allocator::LockedHeap;

use crate::serial::serial_println;

// Small task and endpoint records outlive each executable's temporary ELF
// buffer. Keep them together so a CLI launch cannot split the free span for
// the browser that it launches next.
#[cfg(any(
    test,
    all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "dawn-browser-image"
    )
))]
mod image_launch_heap {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ptr::NonNull;
    use linked_list_allocator::LockedHeap;

    pub(super) struct SmallObjects(LockedHeap);

    impl SmallObjects {
        pub(super) const fn new() -> Self {
            Self(LockedHeap::empty())
        }

        // The parent owns the backing for the service's lifetime. Call the
        // backing allocator directly while the local heap is locked.
        pub(super) unsafe fn reserve(&self, parent: &impl GlobalAlloc, layout: Layout) -> bool {
            let mut heap = self.0.lock();
            if heap.size() != 0 {
                return true;
            }
            let backing = unsafe { parent.alloc(layout) };
            if backing.is_null() {
                return false;
            }
            unsafe { heap.init(backing, layout.size()) };
            true
        }

        pub(super) unsafe fn allocate(&self, parent: &impl GlobalAlloc, layout: Layout) -> *mut u8 {
            let mut heap = self.0.lock();
            if layout.size() <= heap.size() {
                if let Ok(small) = heap.allocate_first_fit(layout) {
                    return small.as_ptr();
                }
            }
            drop(heap);
            unsafe { parent.alloc(layout) }
        }

        pub(super) unsafe fn deallocate(
            &self,
            parent: &impl GlobalAlloc,
            ptr: *mut u8,
            layout: Layout,
        ) {
            let mut heap = self.0.lock();
            if (heap.bottom()..heap.top()).contains(&ptr) {
                unsafe { heap.deallocate(NonNull::new_unchecked(ptr), layout) };
            } else {
                drop(heap);
                unsafe { parent.dealloc(ptr, layout) };
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn released_cli_buffer_remains_contiguous_for_a_larger_browser() {
        let mut backing = [0usize; 16 * 1024];
        let bytes = core::mem::size_of_val(&backing);
        let parent = LockedHeap::empty();
        let small = SmallObjects::new();
        let layout = |size| Layout::from_size_align(size, 16).unwrap();
        unsafe {
            parent.lock().init(backing.as_mut_ptr().cast(), bytes);
            assert!(small.reserve(&parent, layout(bytes / 16)));
            let cli = small.allocate(&parent, layout(bytes / 2));
            assert!(!cli.is_null());
            let record = small.allocate(&parent, layout(128));
            assert!(!record.is_null());
            record.write(42);
            small.deallocate(&parent, cli, layout(bytes / 2));
            let browser = small.allocate(&parent, layout(bytes * 7 / 8));
            assert!(!browser.is_null());
            assert_eq!(record.read(), 42);
            small.deallocate(&parent, browser, layout(bytes * 7 / 8));
            small.deallocate(&parent, record, layout(128));
            assert_eq!(small.0.lock().used(), 0);
        }
    }
}

#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "dawn-browser-image"
))]
static SMALL_OBJECTS: image_launch_heap::SmallObjects = image_launch_heap::SmallObjects::new();

// OCI import path can transiently hold both imported ELF bytes and rebuilt
// spawn payload concurrently. GTK4-class binaries require large transient headroom.
#[cfg(not(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "codex-guest-image"
)))]
pub const HEAP_SIZE: usize = 64 * 1024 * 1024;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[cfg(not(feature = "codex-guest-image"))]
static GLOBAL_ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<HEAP_SIZE> =
    kagiroi_rt::service_heap::NativeServiceHeap::new();
#[cfg(all(
    target_arch = "aarch64",
    target_os = "none",
    feature = "codex-guest-image"
))]
#[cfg(not(feature = "dawn-browser-image"))]
static GLOBAL_ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::CODEX_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::BUILD_SERVICE_HEAP_BASE },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();

#[cfg(all(
    target_os = "none",
    target_arch = "aarch64",
    feature = "dawn-browser-image"
))]
static GLOBAL_ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::BROWSER_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::BROWSER_SERVICE_HEAP_BASE },
> = kagiroi_rt::service_heap::NativeServiceHeap::new();
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static GLOBAL_ALLOCATOR: LockedHeap = LockedHeap::empty();
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static INITIALISED: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, Debug)]
#[cfg(all(not(test), feature = "standalone", target_os = "none"))]
pub struct OrchestratorAllocator;

#[cfg(all(not(test), feature = "standalone", target_os = "none"))]
unsafe impl GlobalAlloc for OrchestratorAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "dawn-browser-image"
        ))]
        return unsafe { SMALL_OBJECTS.allocate(&GLOBAL_ALLOCATOR, layout) };
        #[cfg(not(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "dawn-browser-image"
        )))]
        unsafe {
            GLOBAL_ALLOCATOR.alloc(layout)
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        #[cfg(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "dawn-browser-image"
        ))]
        return unsafe { SMALL_OBJECTS.deallocate(&GLOBAL_ALLOCATOR, ptr, layout) };
        #[cfg(not(all(
            target_arch = "aarch64",
            target_os = "none",
            feature = "dawn-browser-image"
        )))]
        unsafe {
            GLOBAL_ALLOCATOR.dealloc(ptr, layout)
        }
    }
}

#[cfg(all(not(test), feature = "standalone", target_os = "none"))]
#[global_allocator]
static ALLOCATOR: OrchestratorAllocator = OrchestratorAllocator;

#[cfg(test)]
#[global_allocator]
static TEST_ALLOC: std::alloc::System = std::alloc::System;

pub fn init_heap() {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if GLOBAL_ALLOCATOR.initialize().is_err() {
        handle_alloc_error(core::alloc::Layout::from_size_align(64 * 1024, 4096).unwrap());
    }
    #[cfg(all(
        target_arch = "aarch64",
        target_os = "none",
        feature = "dawn-browser-image"
    ))]
    {
        // Part of the existing 320 MiB budget; the largest admitted image is 288 MiB.
        let layout = Layout::from_size_align(8 * 1024 * 1024, 4096).unwrap();
        if !unsafe { SMALL_OBJECTS.reserve(&GLOBAL_ALLOCATOR, layout) } {
            handle_alloc_error(layout);
        }
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        if INITIALISED
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            unsafe {
                let start = addr_of_mut!(HEAP) as *mut u8;
                GLOBAL_ALLOCATOR.lock().init(start, HEAP_SIZE);
            }
        }
    }
}

pub fn handle_alloc_error(layout: Layout) -> ! {
    serial_println!(
        "[ORCH][PANIC] alloc error size={} align={}",
        layout.size(),
        layout.align()
    );
    loop {
        core::hint::spin_loop();
    }
}

pub fn handle_panic(info: &PanicInfo) -> ! {
    serial_println!("[ORCH][PANIC] {}", info);
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(target_os = "none")]
use core::panic::PanicInfo;
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use core::ptr::addr_of_mut;
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
use linked_list_allocator::LockedHeap;

// RemoteOps import for gtk4/nix bundles resolves OCI metadata and rootfs digests in-process.
// 8 MiB was enough for light fs_put traffic but not for real same-run Wayland imports.
pub const HEAP_SIZE: usize = 64 * 1024 * 1024;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static GLOBAL_ALLOCATOR: kagiroi_rt::service_heap::NativeServiceHeap<HEAP_SIZE> =
    kagiroi_rt::service_heap::NativeServiceHeap::new();
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static GLOBAL_ALLOCATOR: LockedHeap = LockedHeap::empty();
#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
static INITIALISED: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, Debug)]
#[cfg(all(not(test), target_os = "none"))]
pub struct DiagnosticsAllocator;

#[cfg(all(not(test), target_os = "none"))]
unsafe impl GlobalAlloc for DiagnosticsAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { GLOBAL_ALLOCATOR.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { GLOBAL_ALLOCATOR.dealloc(ptr, layout) }
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[global_allocator]
static ALLOCATOR: DiagnosticsAllocator = DiagnosticsAllocator;

#[cfg(test)]
#[global_allocator]
static TEST_ALLOC: std::alloc::System = std::alloc::System;

pub fn init_heap() {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if GLOBAL_ALLOCATOR.initialize().is_err() {
        handle_alloc_error(core::alloc::Layout::from_size_align(64 * 1024, 4096).unwrap());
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

#[cfg(target_os = "none")]
pub fn handle_alloc_error(layout: Layout) -> ! {
    crate::serial_println!(
        "[DIAG][PANIC] alloc_error size={} align={}",
        layout.size(),
        layout.align()
    );
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
pub fn handle_panic(info: &PanicInfo) -> ! {
    crate::serial_println!("[DIAG][PANIC] {:?}", info);
    loop {
        core::hint::spin_loop();
    }
}

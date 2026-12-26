#[cfg(target_os = "none")]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(target_os = "none")]
use core::panic::PanicInfo;
use core::ptr::addr_of_mut;
use core::sync::atomic::{AtomicBool, Ordering};
use linked_list_allocator::LockedHeap;

// net-socket v1 state (udp queues + tcp loopback) can exceed 1MiB under load.
// Keep headroom for IPC rings, IRQ buffers, and diagnostics. Stage B4-2d: each
// TCP socket of a network connection keeps its private duplex rings here
// (two 64 KiB rings and four cursor pages), and each connection its own
// client state and bulk buffers; a browser opens tens of sockets at once.
pub const HEAP_SIZE: usize = 16 * 1024 * 1024;
static mut HEAP: [u8; HEAP_SIZE] = [0; HEAP_SIZE];
static GLOBAL_ALLOCATOR: LockedHeap = LockedHeap::empty();
static INITIALISED: AtomicBool = AtomicBool::new(false);

#[derive(Copy, Clone, Debug)]
#[cfg(all(not(test), target_os = "none"))]
pub struct NetworkAllocator;

#[cfg(all(not(test), target_os = "none"))]
unsafe impl GlobalAlloc for NetworkAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        unsafe { GLOBAL_ALLOCATOR.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { GLOBAL_ALLOCATOR.dealloc(ptr, layout) }
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[global_allocator]
static ALLOCATOR: NetworkAllocator = NetworkAllocator;

#[cfg(test)]
#[global_allocator]
static TEST_ALLOC: std::alloc::System = std::alloc::System;

pub fn init_heap() {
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

#[cfg(target_os = "none")]
pub fn handle_alloc_error(_layout: Layout) -> ! {
    crate::serial_println!(
        "[NET][PANIC] alloc_error size={} align={}",
        _layout.size(),
        _layout.align()
    );
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(target_os = "none")]
pub fn handle_panic(_info: &PanicInfo) -> ! {
    crate::serial_println!("[NET][PANIC] {:?}", _info);
    loop {
        core::hint::spin_loop();
    }
}

#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;
use windows_compat::{exit_process, write_console};

#[cfg(all(not(test), target_os = "none"))]
struct NoAlloc;

#[cfg(all(not(test), target_os = "none"))]
unsafe impl GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        core::ptr::null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[cfg(all(not(test), target_os = "none"))]
#[global_allocator]
static GLOBAL: NoAlloc = NoAlloc;

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    let mut canary: u64 = 0x1122_3344_5566_7788;
    unsafe {
        core::ptr::write_volatile(&mut canary as *mut u64, 0x8877_6655_4433_2211);
    }
    let msg = b"Hello from Kagiroi Windows Compat!\n";
    let _ = write_console(msg);
    exit_process(0);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

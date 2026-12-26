#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(
    all(
        not(test),
        any(target_os = "none", all(target_arch = "wasm32", target_os = "unknown"))
    ),
    no_main
)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use linux_compat::sys_write;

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

#[cfg(all(not(test), not(target_os = "none"), not(target_arch = "wasm32")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    let _ = sys_write(1, b"[spin] start\n".as_ptr(), b"[spin] start\n".len());

    let mut acc: u64 = 0;
    loop {
        acc = acc.wrapping_add(1);
        #[cfg(target_arch = "x86_64")]
        unsafe {
            core::arch::asm!("", inout("rax") acc, options(nomem, nostack, preserves_flags));
        }
        #[cfg(not(target_arch = "x86_64"))]
        {
            acc = core::hint::black_box(acc);
        }
        core::hint::spin_loop();
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

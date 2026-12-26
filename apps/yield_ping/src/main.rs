#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use linux_compat::{exo_yield_to, sys_write};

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

fn write_u64_dec(mut n: u64, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    if n == 0 {
        out[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 20];
    let mut len = 0usize;
    while n != 0 && len < tmp.len() {
        let digit = (n % 10) as u8;
        tmp[len] = b'0' + digit;
        len += 1;
        n /= 10;
    }
    let mut wrote = 0usize;
    while wrote < len && wrote < out.len() {
        out[wrote] = tmp[len - 1 - wrote];
        wrote += 1;
    }
    wrote
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    let _ = sys_write(1, b"[ping] start\n".as_ptr(), b"[ping] start\n".len());

    let mut count: u64 = 0;
    loop {
        count = count.wrapping_add(1);
        if count <= 4 || (count & (count - 1)) == 0 {
            let mut buf = [0u8; 48];
            let mut idx = 0usize;
            let prefix = b"[ping] count=";
            buf[..prefix.len()].copy_from_slice(prefix);
            idx += prefix.len();
            idx += write_u64_dec(count, &mut buf[idx..]);
            if idx + 1 < buf.len() {
                buf[idx] = b'\n';
                idx += 1;
            }
            let _ = sys_write(1, buf.as_ptr(), idx);
        }
        let _ = exo_yield_to(2);
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

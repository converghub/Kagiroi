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
use linux_compat::{sys_exit, sys_write};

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

// 短時間だけ忙しく回って少量の出力を行い、終了するデモ用タスク
#[cfg(all(not(test), not(target_os = "none"), not(target_arch = "wasm32")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    // 少しだけ計算してから適度に出力し、すぐ終了
    let mut acc: u64 = 1;
    for i in 0..20000u32 {
        // ダミー計算
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(i as u64);
        if i % 5000 == 0 {
            let msg = b"[busy] tick\n";
            let _ = sys_write(1, msg.as_ptr(), msg.len());
        }
    }
    let tail = b"[busy] exit\n";
    let _ = sys_write(1, tail.as_ptr(), tail.len());
    // acc を使用して最適化されないようにする
    if acc == 0 {
        let _ = sys_write(1, tail.as_ptr(), 0);
    }
    sys_exit(0);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

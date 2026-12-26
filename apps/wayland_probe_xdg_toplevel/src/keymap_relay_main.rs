#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(any(target_os = "none", target_arch = "wasm32"))]
mod keymap_relay_effect;
#[cfg(any(target_os = "none", target_arch = "wasm32"))]
mod keymap_relay_linux;
#[cfg(target_arch = "wasm32")]
mod wasm_linux;

#[cfg(target_os = "none")]
struct NoAlloc;
#[cfg(target_os = "none")]
unsafe impl core::alloc::GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _layout: core::alloc::Layout) -> *mut u8 {
        core::ptr::null_mut()
    }
    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: core::alloc::Layout) {}
}
#[cfg(target_os = "none")]
#[global_allocator]
static ALLOCATOR: NoAlloc = NoAlloc;
#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    linux_compat::sys_exit(79)
}

/// This separately named KEX is the explicit mode selector. Its existing
/// RuntimeLINUX loader enrolls it; it never changes the ordinary probe entry.
#[cfg(any(target_os = "none", target_arch = "wasm32"))]
#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    let status = keymap_relay_linux::run();
    linux_compat::sys_exit(status as i32)
}
#[cfg(not(target_os = "none"))]
fn main() {}

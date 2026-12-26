//! The two Wayland clients issue only Linux ABI calls in this instance.
#[link(wasm_import_module = "kagiroi")]
unsafe extern "C" {
    fn syscall(nr: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize) -> isize;
}
pub(super) unsafe fn raw_syscall6(
    nr: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> isize {
    if nr >= libos_common::SYS_GET_SCANCODE {
        return -38;
    }
    unsafe { syscall(nr, a, b, c, d, e, f) }
}

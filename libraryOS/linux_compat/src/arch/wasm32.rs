//! Imported trap boundary for direct Wasm processes. The supervisor binds
//! resource authority to the individual instance outside user memory.
#[link(wasm_import_module = "kagiroi")]
unsafe extern "C" {
    #[link_name = "syscall"]
    fn host_syscall(nr: usize, a: usize, b: usize, c: usize, d: usize, e: usize, f: usize)
    -> isize;
    fn monotonic_ticks() -> u64;
}

#[inline(always)]
pub(crate) unsafe fn trap_syscall6(
    nr: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> isize {
    unsafe { host_syscall(nr, a, b, c, d, e, f) }
}
pub(crate) fn read_stack_pointer() -> usize {
    0
} // no native stack/PC to publish
pub(crate) fn rdtsc() -> u64 {
    unsafe { monotonic_ticks() }
}
pub(crate) fn halt_forever() -> ! {
    core::arch::wasm32::unreachable()
}

// Shared mappings live in the caller's own allocator and disappear when the
// execution domain is retired. The browser bounds the total bytes per domain.
#[unsafe(no_mangle)]
pub extern "C" fn browser_map_shared(length: usize) -> *mut u8 {
    let Ok(layout) = alloc::alloc::Layout::from_size_align(length, 4096) else {
        return core::ptr::null_mut();
    };
    if length == 0 || length > 4 * 1024 * 1024 {
        return core::ptr::null_mut();
    }
    unsafe { alloc::alloc::alloc_zeroed(layout) }
}

#[inline(always)]
pub(crate) fn read_stack_pointer() -> usize {
    0
}

#[inline(always)]
pub(crate) fn halt_forever() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[inline(always)]
pub(crate) fn rdtsc() -> u64 {
    0
}

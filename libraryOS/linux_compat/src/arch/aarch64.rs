#[cfg(any(target_os = "none", target_os = "unknown", target_os = "linux"))]
#[inline(always)]
pub(super) unsafe fn trap_syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> isize {
    unsafe {
        let ret: isize;
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            in("x3") a4,
            in("x4") a5,
            in("x5") a6,
            clobber_abi("C"),
            options(nostack),
        );
        ret
    }
}

#[inline(always)]
pub(crate) fn read_stack_pointer() -> usize {
    let value: usize;
    unsafe {
        core::arch::asm!("mov {}, sp", out(reg) value);
    }
    value
}

#[inline(always)]
pub(crate) fn halt_forever() -> ! {
    loop {
        unsafe {
            core::arch::asm!("wfi", options(nomem, nostack));
        }
    }
}

#[inline(always)]
pub(crate) fn rdtsc() -> u64 {
    0
}

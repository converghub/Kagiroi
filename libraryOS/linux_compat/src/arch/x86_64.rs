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
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
            "syscall",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            in("r8") a5,
            in("r9") a6,
            lateout("rcx") _, lateout("r11") _,
            clobber_abi("sysv64"),
            options(preserves_flags),
        );
    }
    ret
}

#[inline(always)]
pub(crate) fn read_stack_pointer() -> usize {
    let value: usize;
    unsafe {
        core::arch::asm!("mov {}, rsp", out(reg) value);
    }
    value
}

#[inline(always)]
pub(crate) fn halt_forever() -> ! {
    loop {
        unsafe {
            core::arch::asm!("hlt", options(nomem, nostack));
        }
    }
}

#[inline(always)]
pub(crate) fn rdtsc() -> u64 {
    let hi: u32;
    let lo: u32;
    unsafe {
        core::arch::asm!(
            "rdtsc",
            out("edx") hi,
            out("eax") lo,
            options(nomem, nostack, preserves_flags)
        );
    }
    ((hi as u64) << 32) | (lo as u64)
}

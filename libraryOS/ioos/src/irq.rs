use core::sync::atomic::AtomicU32;
use libos_common::{Error, Result, SYS_EXO_BIND_IRQ};

#[repr(C)]
pub struct EventRingHeader {
    pub wptr: AtomicU32,
    pub rptr: AtomicU32,
    // events follow
}

#[inline(always)]
#[cfg(target_arch = "x86_64")]
unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> usize {
    let ret: usize;
    unsafe {
        core::arch::asm!(
            "push rbx", "push r12", "push r13", "push r14", "push r15",
            "syscall",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") 0usize,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _, lateout("r11") _,
            options(preserves_flags),
        );
    }
    ret
}

#[inline(always)]
#[cfg(target_arch = "aarch64")]
unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> usize {
    unsafe {
        let ret: usize;
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            in("x3") 0usize,
            in("x4") 0usize,
            in("x5") 0usize,
            clobber_abi("C"),
            options(nostack),
        );
        ret
    }
}

#[inline(always)]
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
unsafe fn raw_syscall3(_nr: usize, _a1: usize, _a2: usize, _a3: usize) -> usize {
    abi::errno::ENOSYS as usize
}

pub fn bind_irq_raw(cap: *const u8, ring: *mut EventRingHeader, ents: u32) -> Result<()> {
    let ret = unsafe {
        raw_syscall3(SYS_EXO_BIND_IRQ, cap as usize, ring as usize, ents as usize) as isize
    };
    if ret < 0 {
        return Err(Error::PermissionDenied);
    }
    Ok(())
}

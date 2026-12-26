#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct Status {
    pub errno: i32,
    pub flags: u32,
    pub trace_id: u64,
}

pub type RtResult<T> = core::result::Result<T, Status>;

pub const STATUS_FLAG_ERROR: u32 = 1 << 0;
pub const STATUS_FLAG_RETRYABLE: u32 = 1 << 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Syscall6Args {
    pub nr: usize,
    pub a1: usize,
    pub a2: usize,
    pub a3: usize,
    pub a4: usize,
    pub a5: usize,
    pub a6: usize,
}

impl Syscall6Args {
    #[inline(always)]
    pub const fn new(
        nr: usize,
        a1: usize,
        a2: usize,
        a3: usize,
        a4: usize,
        a5: usize,
        a6: usize,
    ) -> Self {
        Self {
            nr,
            a1,
            a2,
            a3,
            a4,
            a5,
            a6,
        }
    }
}

impl Status {
    #[inline(always)]
    pub const fn ok(trace_id: u64) -> Self {
        Self {
            errno: 0,
            flags: 0,
            trace_id,
        }
    }

    #[inline(always)]
    pub const fn err(errno: i32, flags: u32, trace_id: u64) -> Self {
        Self {
            errno,
            flags,
            trace_id,
        }
    }

    #[inline(always)]
    pub const fn is_ok(self) -> bool {
        self.errno == 0 && (self.flags & STATUS_FLAG_ERROR) == 0
    }
}

#[inline(always)]
pub fn status_from_ret(ret: isize, trace_id: u64) -> RtResult<usize> {
    if ret >= 0 {
        return Ok(ret as usize);
    }
    if ret >= -4095 {
        let errno = (-ret) as i32;
        return Err(Status::err(errno, STATUS_FLAG_ERROR, trace_id));
    }
    Err(Status::err(
        abi::errno::EINVAL as i32,
        STATUS_FLAG_ERROR,
        trace_id,
    ))
}

/// How often an EAGAIN is asked again, with a pause that grows to
/// `ASK_AGAIN_MAX_PAUSE` turns: a good tenth of a second in all. What is waited
/// for lasts about a millisecond, but the host may stop the core that does it.
const ASK_AGAIN_TRIES: u32 = 2048;
const ASK_AGAIN_MAX_PAUSE: u32 = 4096;

/// Repeat a call that the Kernel refused with EAGAIN before it changed
/// anything, for example because a program elsewhere was just ending. Every
/// other answer is final, and so is EAGAIN once the tries are used up.
pub fn ask_again(mut call: impl FnMut() -> isize) -> isize {
    for attempt in 0..ASK_AGAIN_TRIES {
        let result = call();
        if result != -abi::errno::EAGAIN {
            return result;
        }
        for _ in 0..(1u32 << attempt.min(31)).min(ASK_AGAIN_MAX_PAUSE) {
            core::hint::spin_loop();
        }
    }
    call()
}

#[cfg(test)]
#[test]
fn only_a_call_refused_before_any_effect_is_asked_again() {
    let mut answers = [-abi::errno::EAGAIN, -abi::errno::EAGAIN, 7].into_iter();
    assert_eq!(ask_again(|| answers.next().unwrap()), 7);
    for refusal in [
        abi::errno::ENOMEM,
        abi::errno::EACCES,
        abi::errno::EBUSY,
        abi::errno::EPERM,
    ] {
        let mut calls = 0;
        assert_eq!(
            ask_again(|| {
                calls += 1;
                -refusal
            }),
            -refusal
        );
        assert_eq!(calls, 1);
    }
    let mut calls = 0;
    assert_eq!(
        ask_again(|| {
            calls += 1;
            -abi::errno::EAGAIN
        }),
        -abi::errno::EAGAIN
    );
    assert_eq!(calls, ASK_AGAIN_TRIES + 1);
}

#[inline(always)]
pub fn status_with_ctx(status: Status, ctx: crate::trace::TraceContext) -> Status {
    Status {
        errno: status.errno,
        flags: status.flags,
        trace_id: ctx.trace_id,
    }
}

#[inline(always)]
pub fn syscall1(nr: usize, a1: usize) -> RtResult<usize> {
    syscall1_with_trace(nr, a1, crate::trace::next_trace_id())
}

#[inline(always)]
pub fn syscall1_with_trace(nr: usize, a1: usize, trace_id: u64) -> RtResult<usize> {
    let ret = unsafe { raw_syscall1(nr, a1) };
    status_from_ret(ret, trace_id)
}

#[inline(always)]
pub fn syscall1_with_ctx(ctx: crate::trace::TraceContext, nr: usize, a1: usize) -> RtResult<usize> {
    syscall1_with_trace(nr, a1, ctx.trace_id)
}

#[inline(always)]
pub fn syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> RtResult<usize> {
    syscall3_with_trace(nr, a1, a2, a3, crate::trace::next_trace_id())
}

#[inline(always)]
pub fn syscall3_with_trace(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    trace_id: u64,
) -> RtResult<usize> {
    let ret = unsafe { raw_syscall3(nr, a1, a2, a3) };
    status_from_ret(ret, trace_id)
}

#[inline(always)]
pub fn syscall3_with_ctx(
    ctx: crate::trace::TraceContext,
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
) -> RtResult<usize> {
    syscall3_with_trace(nr, a1, a2, a3, ctx.trace_id)
}

#[inline(always)]
pub fn syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> RtResult<usize> {
    syscall6_with_trace(
        Syscall6Args::new(nr, a1, a2, a3, a4, a5, a6),
        crate::trace::next_trace_id(),
    )
}

#[inline(always)]
pub fn syscall6_with_ctx(ctx: crate::trace::TraceContext, args: Syscall6Args) -> RtResult<usize> {
    syscall6_with_trace(args, ctx.trace_id)
}

#[inline(always)]
pub fn syscall6_with_trace(args: Syscall6Args, trace_id: u64) -> RtResult<usize> {
    let ret = unsafe { raw_syscall6(args) };
    status_from_ret(ret, trace_id)
}

// Traps enter only the current Wasm instance's capability-bound host.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
#[link(wasm_import_module = "kagiroi")]
unsafe extern "C" {
    fn kernel_syscall(
        nr: usize,
        a: usize,
        b: usize,
        c: usize,
        d: usize,
        e: usize,
        f: usize,
    ) -> isize;
}
/// # Safety
/// Arguments must satisfy the Kagiroi syscall ABI for this instance.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub unsafe fn raw_syscall6(args: Syscall6Args) -> isize {
    unsafe {
        kernel_syscall(
            args.nr, args.a1, args.a2, args.a3, args.a4, args.a5, args.a6,
        )
    }
}
/// # Safety
/// Arguments must satisfy the Kagiroi syscall ABI for this instance.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub unsafe fn raw_syscall3(nr: usize, a: usize, b: usize, c: usize) -> isize {
    unsafe { raw_syscall6(Syscall6Args::new(nr, a, b, c, 0, 0, 0)) }
}
/// # Safety
/// Arguments must satisfy the Kagiroi syscall ABI for this instance.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub unsafe fn raw_syscall1(nr: usize, a: usize) -> isize {
    unsafe { raw_syscall3(nr, a, 0, 0) }
}
#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")))]
pub unsafe fn raw_syscall1(nr: usize, a1: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
            "syscall",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") 0usize,
            in("rdx") 0usize,
            in("r10") 0usize,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(preserves_flags),
        );
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "unknown")
))]
pub unsafe fn raw_syscall1(nr: usize, a1: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") 0usize,
            in("x2") 0usize,
            in("x3") 0usize,
            in("x4") 0usize,
            in("x5") 0usize,
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// This fallback does not enter the kernel. It preserves the raw syscall
/// contract by always returning `-ENOSYS`.
#[cfg(not(any(
    all(target_arch = "wasm32", target_os = "unknown"),
    all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")),
    all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    )
)))]
pub unsafe fn raw_syscall1(_nr: usize, _a1: usize) -> isize {
    -abi::errno::ENOSYS
}

#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")))]
pub unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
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
            in("r10") 0usize,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "unknown")
))]
pub unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    let ret: isize;
    unsafe {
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
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// This fallback does not enter the kernel. It preserves the raw syscall
/// contract by always returning `-ENOSYS`.
#[cfg(not(any(
    all(target_arch = "wasm32", target_os = "unknown"),
    all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")),
    all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    )
)))]
pub unsafe fn raw_syscall3(_nr: usize, _a1: usize, _a2: usize, _a3: usize) -> isize {
    -abi::errno::ENOSYS
}

#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")))]
pub unsafe fn raw_syscall6(args: Syscall6Args) -> isize {
    let Syscall6Args {
        nr,
        a1,
        a2,
        a3,
        a4,
        a5,
        a6,
    } = args;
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
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// Caller must pass a valid Kagiroi syscall number and arguments that satisfy
/// that syscall's ABI contract. The kernel may dereference user pointers
/// described by the arguments.
#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "unknown")
))]
pub unsafe fn raw_syscall6(args: Syscall6Args) -> isize {
    let Syscall6Args {
        nr,
        a1,
        a2,
        a3,
        a4,
        a5,
        a6,
    } = args;
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            // A loop that only waits comes back from the Kernel to one place.
            // DisplayOS's watch over new code has to get past that place
            // without running code of the loop (`runtime::loop::watch`).
            "nop",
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
    }
    ret
}

#[inline(always)]
/// # Safety
///
/// This fallback does not enter the kernel. It preserves the raw syscall
/// contract by always returning `-ENOSYS`.
#[cfg(not(any(
    all(target_arch = "wasm32", target_os = "unknown"),
    all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")),
    all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    )
)))]
pub unsafe fn raw_syscall6(_args: Syscall6Args) -> isize {
    -abi::errno::ENOSYS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_is_ok_rejects_error_flag_even_with_zero_errno() {
        let status = Status::err(0, STATUS_FLAG_ERROR, 7);
        assert!(!status.is_ok());
    }

    #[test]
    fn status_is_ok_accepts_zero_errno_without_error_flag() {
        let status = Status::ok(7);
        assert!(status.is_ok());
    }
}

/// Fill a bounded buffer from the native kernel entropy source.
pub fn random_bytes_v1(output: &mut [u8]) -> RtResult<()> {
    let trace = crate::trace::next_trace_id();
    let args = Syscall6Args::new(
        abi::syscall::SYS_EXO_RANDOM_BYTES_V1,
        output.as_mut_ptr() as usize,
        output.len(),
        0,
        0,
        0,
        0,
    );
    let n = syscall6_with_trace(args, trace)?;
    if n == output.len() {
        Ok(())
    } else {
        Err(Status::err(
            abi::errno::EIO as i32,
            STATUS_FLAG_ERROR,
            trace,
        ))
    }
}

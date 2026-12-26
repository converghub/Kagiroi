//! Architecture trap transport with an explicit syscall-number boundary.
//!
//! The instruction used to enter a kernel is ISA-specific, but the syscall
//! number space is not. Linux ABI numbers and Kagiroi custom numbers must use
//! distinct entrypoints so a host build cannot accidentally issue a Kagiroi
//! Exokernel call to its host kernel.

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "wasm32"
)))]
mod other;
#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "aarch64")]
use aarch64 as platform;
#[cfg(not(any(
    target_arch = "x86_64",
    target_arch = "aarch64",
    target_arch = "wasm32"
)))]
use other as platform;
#[cfg(target_arch = "x86_64")]
use x86_64 as platform;

#[cfg(target_arch = "wasm32")]
mod wasm32;
#[cfg(target_arch = "wasm32")]
use wasm32 as platform;

const KAGIROI_CUSTOM_SYSCALL_BASE: usize = abi::syscall::SYS_GET_SCANCODE;
const ENOSYS_RETURN: isize = -(abi::errno::ENOSYS as isize);

#[inline(always)]
const fn is_linux_abi_number(nr: usize) -> bool {
    nr < KAGIROI_CUSTOM_SYSCALL_BASE
}

#[inline(always)]
const fn is_kagiroi_custom_number(nr: usize) -> bool {
    nr >= KAGIROI_CUSTOM_SYSCALL_BASE
}

/// Enter the Linux ABI number space.
///
/// This lane is available to the Kagiroi Linux personality and to an actual
/// Linux host. Numbers in Kagiroi's custom range are rejected before any trap.
#[inline(always)]
pub(crate) unsafe fn linux_abi_syscall0(nr: usize) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, 0, 0, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    ENOSYS_RETURN
}

#[inline(always)]
pub(crate) unsafe fn linux_abi_syscall1(nr: usize, a1: usize) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, 0, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    {
        let _ = a1;
        ENOSYS_RETURN
    }
}

#[cfg(feature = "linux-compat-server")]
#[inline(always)]
pub(crate) unsafe fn linux_abi_syscall2(nr: usize, a1: usize, a2: usize) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    {
        let _ = (a1, a2);
        ENOSYS_RETURN
    }
}

#[inline(always)]
pub(crate) unsafe fn linux_abi_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, a3, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    {
        let _ = (a1, a2, a3);
        ENOSYS_RETURN
    }
}

#[inline(always)]
pub(crate) unsafe fn linux_abi_syscall4(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, a3, a4, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    {
        let _ = (a1, a2, a3, a4);
        ENOSYS_RETURN
    }
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn linux_abi_syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> isize {
    if !is_linux_abi_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, a3, a4, a5, a6) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown", target_os = "linux")
    )))]
    {
        let _ = (a1, a2, a3, a4, a5, a6);
        ENOSYS_RETURN
    }
}

/// Enter the Kagiroi custom ABI number space.
///
/// Only freestanding Kagiroi guests can emit this trap. Host builds always
/// return `-ENOSYS`, even when their ISA uses the same trap instruction.
#[inline(always)]
pub(crate) unsafe fn kagiroi_exo_syscall0(nr: usize) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, 0, 0, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    ENOSYS_RETURN
}

#[inline(always)]
pub(crate) unsafe fn kagiroi_exo_syscall1(nr: usize, a1: usize) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, 0, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        let _ = a1;
        ENOSYS_RETURN
    }
}

#[inline(always)]
pub(crate) unsafe fn kagiroi_exo_syscall2(nr: usize, a1: usize, a2: usize) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, 0, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        let _ = (a1, a2);
        ENOSYS_RETURN
    }
}

#[inline(always)]
pub(crate) unsafe fn kagiroi_exo_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, a3, 0, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        let _ = (a1, a2, a3);
        ENOSYS_RETURN
    }
}

#[inline(always)]
pub(crate) unsafe fn kagiroi_exo_syscall4(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        return unsafe { platform::trap_syscall6(nr, a1, a2, a3, a4, 0, 0) };
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        let _ = (a1, a2, a3, a4);
        ENOSYS_RETURN
    }
}

// Preserve the actual native return values before errno translation. The
// resident reads these only when its lifecycle poll has already failed.
#[cfg(feature = "linux-compat-server")]
static LAST_LIFECYCLE_ACK: core::sync::atomic::AtomicIsize =
    core::sync::atomic::AtomicIsize::new(isize::MIN);
#[cfg(feature = "linux-compat-server")]
static LAST_LIFECYCLE_ERROR: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

#[cfg(feature = "linux-compat-server")]
pub(crate) fn begin_lifecycle_poll_diagnostic() {
    use core::sync::atomic::Ordering;
    LAST_LIFECYCLE_ACK.store(isize::MIN, Ordering::Release);
    LAST_LIFECYCLE_ERROR.store(0, Ordering::Release);
}

#[cfg(feature = "linux-compat-server")]
pub(crate) fn lifecycle_call_diagnostic() -> (isize, u64) {
    use core::sync::atomic::Ordering;
    (
        LAST_LIFECYCLE_ACK.load(Ordering::Acquire),
        LAST_LIFECYCLE_ERROR.load(Ordering::Acquire),
    )
}

#[inline(always)]
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn kagiroi_exo_syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> isize {
    if !is_kagiroi_custom_number(nr) {
        return ENOSYS_RETURN;
    }
    #[cfg(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    ))]
    {
        let ret = unsafe { platform::trap_syscall6(nr, a1, a2, a3, a4, a5, a6) };
        #[cfg(feature = "linux-compat-server")]
        {
            if nr == abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK {
                LAST_LIFECYCLE_ACK.store(ret, core::sync::atomic::Ordering::Release);
            }
            if ret < 0
                && (nr == abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_ACK
                    || (nr == abi::syscall::SYS_EXO_EXECUTION_LIFECYCLE_ENDPOINT_DEQUEUE
                        && ret != -abi::errno::EAGAIN))
            {
                let _ = LAST_LIFECYCLE_ERROR.compare_exchange(
                    0,
                    (nr as u64) << 32 | u64::from(ret as i32 as u32),
                    core::sync::atomic::Ordering::AcqRel,
                    core::sync::atomic::Ordering::Acquire,
                );
            }
        }
        return ret;
    }
    #[cfg(not(all(
        any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "wasm32"
        ),
        any(target_os = "none", target_os = "unknown")
    )))]
    {
        let _ = (a1, a2, a3, a4, a5, a6);
        ENOSYS_RETURN
    }
}

pub(crate) use platform::{halt_forever, rdtsc, read_stack_pointer};

#[inline(always)]
pub(crate) fn sys_exo_bind_irq2(
    cap: *const u8,
    ring_len: usize,
    out_uva: *mut u64,
) -> crate::Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_EXO_BIND_IRQ2,
            cap as usize,
            ring_len,
            out_uva as usize,
        )
    };
    if ret >= 0 {
        Ok(())
    } else {
        Err(crate::Error::IOError)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_spaces_are_disjoint_and_fail_closed() {
        assert_eq!(KAGIROI_CUSTOM_SYSCALL_BASE, 500);
        assert!(is_linux_abi_number(abi::syscall::SYS_GETPID));
        assert!(!is_linux_abi_number(abi::syscall::SYS_EXO_ABORT));
        assert!(is_kagiroi_custom_number(abi::syscall::SYS_EXO_ABORT));
        assert!(!is_kagiroi_custom_number(abi::syscall::SYS_GETPID));

        assert_eq!(
            unsafe { linux_abi_syscall0(abi::syscall::SYS_EXO_ABORT) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall0(abi::syscall::SYS_GETPID) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { linux_abi_syscall1(abi::syscall::SYS_EXO_ABORT, 1) },
            ENOSYS_RETURN
        );
        #[cfg(feature = "linux-compat-server")]
        assert_eq!(
            unsafe { linux_abi_syscall2(abi::syscall::SYS_EXO_ABORT, 1, 2) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { linux_abi_syscall3(abi::syscall::SYS_EXO_ABORT, 1, 2, 3) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { linux_abi_syscall4(abi::syscall::SYS_EXO_ABORT, 1, 2, 3, 4) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { linux_abi_syscall6(abi::syscall::SYS_EXO_ABORT, 1, 2, 3, 4, 5, 6) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall1(abi::syscall::SYS_GETPID, 1) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall2(abi::syscall::SYS_GETPID, 1, 2) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall3(abi::syscall::SYS_GETPID, 1, 2, 3) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall4(abi::syscall::SYS_GETPID, 1, 2, 3, 4) },
            ENOSYS_RETURN
        );
        assert_eq!(
            unsafe { kagiroi_exo_syscall6(abi::syscall::SYS_GETPID, 1, 2, 3, 4, 5, 6) },
            ENOSYS_RETURN
        );
    }

    #[cfg(not(any(target_os = "none", target_os = "unknown")))]
    #[test]
    fn host_build_cannot_emit_kagiroi_custom_syscalls() {
        assert_eq!(
            unsafe { kagiroi_exo_syscall0(abi::syscall::SYS_EXO_ABORT) },
            ENOSYS_RETURN
        );
        assert!(matches!(
            sys_exo_bind_irq2(core::ptr::null(), 0, core::ptr::null_mut()),
            Err(crate::Error::IOError)
        ));
    }

    #[cfg(not(any(target_os = "none", target_os = "unknown", target_os = "linux")))]
    #[test]
    fn foreign_host_cannot_emit_linux_abi_syscalls() {
        assert_eq!(
            unsafe { linux_abi_syscall0(abi::syscall::SYS_GETPID) },
            ENOSYS_RETURN
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_host_retains_explicit_linux_abi_lane() {
        assert!(unsafe { linux_abi_syscall0(abi::syscall::SYS_GETPID) } > 0);
    }
}

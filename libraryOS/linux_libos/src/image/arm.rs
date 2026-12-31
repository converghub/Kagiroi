//! Waits over poll arming (stage 4b-1, `abi::poll_arm`).
//!
//! The Kernel judges descriptors of this thread's own table and, when none
//! is ready, enrolls the thread on them; a later change sets
//! `WAKE_BITS_V1` on the thread's WaitSet, which the libOS waits for (583)
//! before it judges again. Every arming replaces the thread's previous
//! enrollment (what both enroll stays enrolled), so a wait is "arm,
//! (recheck its own objects), wait, arm again" and ends with an arming that
//! returned a count, an error or a scan. The enrollment stays between waits
//! (a sender then wakes this thread alone); a stale wake only ends the next
//! wait early, which judges again. The meaning of ppoll, select and epoll, the timeouts and the
//! libOS's own objects stay here (`epoll.rs`, `eventfd.rs`).
//!
//! Every process waits this way (stage 4b-2): one with a Linux syscall
//! filter too, once the filter admitted the application's wait call (see
//! `rejudges`), and a vfork child (its descriptors judged by the Kernel
//! alone, `epoll::child_wait`). Only a process whose arming the Kernel
//! refuses leaves its waits to the Kernel.
use core::sync::atomic::{AtomicU32, Ordering};

use abi::poll_arm::{self as wire, RequestV1};

use super::{eventfd, svc6};

const NR_ARM: u64 = abi::syscall::SYS_EXO_POLL_ARM_V1 as u64;
const NR_WAITSET_WAIT: u64 = abi::syscall::SYS_EXO_WAITSET_WAIT as u64;
const EPERM: i64 = 1;
const ENOSYS: i64 = 38;

/// Set once the Kernel refused an arming of this process.
static REFUSED: AtomicU32 = AtomicU32::new(0);
/// Set in an image entered by exec whose native scope is the own-process
/// class alone: a Linux syscall filter (or changed credentials) came before
/// the exec, and a filter stays across it.
static NARROWED: AtomicU32 = AtomicU32::new(0);

/// Whether this process's waits use arming.
pub(super) fn usable() -> bool {
    REFUSED.load(Ordering::Acquire) == 0
}

/// An image entered by exec: whether a filter may have come with it.
pub(super) fn exec_entered() {
    let query = svc6(
        abi::syscall::SYS_EXO_NATIVE_SCOPE_V1 as u64,
        abi::native_scope::NATIVE_SCOPE_OP_QUERY_SELF_V1,
        0,
        0,
        0,
        0,
        0,
    );
    if !linux_libos::credentials::needs_narrowing(query) {
        NARROWED.store(1, Ordering::Release);
    }
}

/// Whether a wait call from a rewritten site (no filter saw it) is issued
/// again through the redirect before it is served: a Linux syscall filter
/// may exist (installed here, inherited by fork, or kept across exec).
/// Without one the redirect only costs a round trip.
pub(super) fn rejudges() -> bool {
    eventfd::filtered() || NARROWED.load(Ordering::Acquire) != 0
}

/// What one arming did.
pub(super) enum Arming {
    /// A count (with `revents` or events written).
    Ready,
    /// Nothing ready: the thread waits (with the arming's signal mask).
    Enrolled,
    /// The Kernel refuses arming here: use the Kernel's wait.
    Refused,
    /// An error for the caller (EINTR, EFAULT, EINVAL, ...).
    Error(i64),
}

pub(super) fn arm(op: u64, req: &RequestV1) -> Arming {
    let rc = svc6(
        NR_ARM,
        op,
        core::ptr::from_ref(req) as u64,
        wire::REQUEST_BYTES_V1 as u64,
        0,
        0,
        0,
    );
    if rc == 0 && req.flags & wire::FLAG_SCAN_ONLY_V1 == 0 {
        Arming::Enrolled
    } else if rc >= 0 {
        Arming::Ready
    } else if rc == -EPERM || rc == -ENOSYS {
        REFUSED.store(1, Ordering::Release);
        Arming::Refused
    } else {
        Arming::Error(rc)
    }
}

/// Withdraw the thread's enrollment (and the signal mask an arming set).
pub(super) fn disarm() {
    svc6(NR_ARM, wire::OP_DISARM_V1, 0, 0, 0, 0, 0);
}

pub(super) fn cntvct() -> u64 {
    let ticks: u64;
    // SAFETY: the Kernel lets EL0 read the virtual counter (CNTKCTL_EL1.EL0VCTEN).
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) ticks, options(nomem, nostack, preserves_flags));
    }
    ticks
}

fn counter_frequency() -> u64 {
    let freq: u64;
    // SAFETY: CNTFRQ_EL0 is readable at EL0.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack, preserves_flags));
    }
    freq
}

pub(super) fn cntfrq() -> u64 {
    counter_frequency().max(1)
}

/// Longest single wait on the WaitSet: a wait without a deadline waits in
/// slices (see `wait`).
const SLICE_NS: u64 = 1_000_000_000;

/// Wait for a wake of the enrolled objects, until `deadline` (counter ticks;
/// `None`: no end) or the end of a slice. The wait may also end early
/// (another bit, a stale one, a scheduling period): the caller judges
/// again. Returns the wake bits as hints for that judgment when the wait
/// ended before its time (a wake), zero when it ran out or was refused.
///
/// Every wait carries a deadline (TIMER0): the Kernel's timed wait route
/// switches away from this thread when another task is runnable, where an
/// untimed wait of a Linux thread completes with EBUSY at once and makes
/// the wait a busy loop. No result pointer is passed: the libOS judges
/// again after every return, and the Kernel then writes nothing into this
/// address space on the thread's behalf when it completes the wait.
///
/// A signal queued for the thread ends the wait as well (stage B2-3): the
/// caller arms again, and an arming with `FLAG_SIGNAL_V1` then ends its call
/// with EINTR when the signal is deliverable.
pub(super) fn wait(deadline: Option<u64>) -> u64 {
    wait_for(deadline, wire::WAKE_BITS_V1 | abi::waitset::WAITSET_SIGNAL) & wire::WAKE_BITS_V1
}

/// Wait for a signal queued for the thread (sigsuspend, sigtimedwait, a
/// signalfd read), until `deadline` or the end of a slice.
pub(super) fn wait_for_signal(deadline: Option<u64>) {
    wait_for(deadline, abi::waitset::WAITSET_SIGNAL);
}

/// Seconds reported for the existing Linux uptime sample of `sysinfo`.
pub(super) fn uptime_secs() -> u64 {
    linux_libos::linux_values::sysinfo_uptime_seconds(cntvct(), cntfrq())
}

/// The counter now.
pub(super) fn now() -> u64 {
    cntvct()
}

/// Nanoseconds left until `deadline` (0 once it passed).
pub(super) fn left_ns(deadline: u64) -> u64 {
    let now = cntvct();
    if now >= deadline {
        return 0;
    }
    (u128::from(deadline - now) * 1_000_000_000 / u128::from(cntfrq())) as u64
}

/// The counter's deadline `ns` from now.
pub(super) fn deadline_after(ns: u64) -> u64 {
    cntvct().saturating_add((u128::from(ns) * u128::from(cntfrq()) / 1_000_000_000) as u64)
}

fn wait_for(deadline: Option<u64>, bits: u64) -> u64 {
    let start = cntvct();
    let freq = cntfrq();
    let ns = match deadline {
        None => SLICE_NS,
        Some(deadline) => {
            if start >= deadline {
                return 0;
            }
            let ns = u128::from(deadline - start) * 1_000_000_000 / u128::from(freq);
            (ns as u64).clamp(1, SLICE_NS)
        }
    };
    // A one-shot of this process may precede the caller's deadline.
    // The actual pending set is still checked after every return.
    let ns = super::recipe::wait_limit(ns, start, freq);
    let rc = svc6(
        NR_WAITSET_WAIT,
        bits | abi::waitset::WAITSET_TIMER0,
        ns,
        0,
        0,
        0,
        0,
    );
    if rc < 0 {
        // A refused registration: judge again after giving the CPU away.
        super::yield_hint();
        return 0;
    }
    let slice = (u128::from(ns) * u128::from(freq) / 1_000_000_000) as u64;
    if cntvct().wrapping_sub(start) < slice {
        bits
    } else {
        0
    }
}

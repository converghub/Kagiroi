//! Blocking transfers on the Kernel's descriptors (stage 4b-3).
//!
//! The Kernel never sleeps for a transfer of this process: one that cannot
//! move now on a descriptor in blocking mode returns `WOULD_BLOCK_V1`
//! (`abi::poll_arm`) and has taken and given nothing. The libOS arms the
//! descriptor for the direction the call moves (`arm.rs`), waits on the
//! thread's WaitSet and issues the same call again with the same arguments,
//! so a Linux syscall filter judges every attempt as it judged the
//! application's call. The rules are `linux_libos::transfer`.
//!
//! An application's transfer (`call`) waits as Linux's: a deliverable
//! signal with a handler ends the arming (`FLAG_SIGNAL_V1`, signal stage
//! B2-3), and the Kernel selects it for the call's return to the
//! application, where its handler runs. A call that moved nothing then
//! answers `rules::RESTART`: EINTR for the application, or, when the
//! handler's action has SA_RESTART, the same call again after the handler
//! (decided at that delivery, `signal.rs`, as Linux decides it). Channel
//! and network sockets implement their own receive loops in the libOS.
//! An EPIPE of a write or a send without
//! MSG_NOSIGNAL raises SIGPIPE on the calling thread (`sigpipe`).
use abi::poll_arm::{FLAG_SIGNAL_V1, OP_POLL_V1, ObjectV1, RequestV1, WOULD_BLOCK_V1};
use linux_libos::transfer as rules;

use super::arm::{self, Arming};
use super::svc6_raw;

/// What the Kernel returns for a transfer that would block.
pub(crate) const WOULD_BLOCK: i64 = -(WOULD_BLOCK_V1 as i64);

const NR_GETPID: u64 = 172;
const NR_GETTID: u64 = 178;
const NR_TGKILL: u64 = 131;
const NR_WAITSET_WAIT: u64 = abi::syscall::SYS_EXO_WAITSET_WAIT as u64;
const EAGAIN: i64 = 11;
/// The wait of an arming the Kernel refuses (none in a process whose
/// redirect works): a look every millisecond.
const REFUSED_NS: u64 = 1_000_000;

fn cntvct() -> u64 {
    let ticks: u64;
    // SAFETY: the Kernel lets EL0 read the virtual counter (CNTKCTL_EL1.EL0VCTEN).
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) ticks, options(nomem, nostack, preserves_flags));
    }
    ticks
}

fn cntfrq() -> u64 {
    let freq: u64;
    // SAFETY: CNTFRQ_EL0 is readable at EL0.
    unsafe {
        core::arch::asm!("mrs {}, cntfrq_el0", out(reg) freq, options(nomem, nostack, preserves_flags));
    }
    freq.max(1)
}

/// The waits of one blocking transfer between its attempts (also the libOS's
/// INET sockets', `inet.rs`).
pub(super) struct Waiter {
    fd: i32,
    events: i16,
    interruptible: bool,
    /// The WaitSet bits the last wait returned (a NetworkOS datagram wake).
    hints: u64,
    spurious: u32,
}

impl Waiter {
    /// Waits of number `fd` for `events`; `interruptible`: a signal with a
    /// handler ends a wait (EINTR).
    pub(super) fn new(fd: i32, events: i16, interruptible: bool) -> Self {
        Self {
            fd,
            events,
            interruptible,
            hints: 0,
            spurious: 0,
        }
    }

    /// `Ok`: try the transfer again. `Err`: the arming's error (EINTR when
    /// a signal with a handler ended it; it is delivered at the call's
    /// return to the application).
    pub(super) fn wait(&mut self) -> Result<(), i64> {
        let mut object = ObjectV1 {
            fd: self.fd,
            want: linux_libos::wait_rules::want_of(self.events as u16 as u32),
            ready: 0,
        };
        let req = RequestV1 {
            objects: (&raw mut object) as u64,
            count: 1,
            flags: if self.interruptible {
                FLAG_SIGNAL_V1
            } else {
                0
            },
            hints: self.hints,
            ..RequestV1::default()
        };
        self.hints = 0;
        match arm::arm(OP_POLL_V1, &req) {
            // Ready (data, room, end of file, an error, a closed number):
            // the transfer answers. Still enrolled: when readiness keeps
            // not letting it move, a change ends a short sleep early.
            Arming::Ready => {
                self.spurious += 1;
                if self.spurious > rules::SPURIOUS_MAX {
                    self.hints = arm::wait(Some(cntvct() + cntfrq() / 1000));
                }
                Ok(())
            }
            // Enrolled before judged: a change after the transfer's attempt
            // wakes this wait (or the wait ends with its slice).
            Arming::Enrolled => {
                self.spurious = 0;
                self.hints = arm::wait(None);
                Ok(())
            }
            Arming::Refused => {
                if svc6_raw(
                    NR_WAITSET_WAIT,
                    abi::waitset::WAITSET_TIMER0,
                    REFUSED_NS,
                    0,
                    0,
                    0,
                    0,
                ) < 0
                {
                    // The Kernel keeps no sched_yield (stage C1).
                    super::yield_hint();
                }
                Ok(())
            }
            Arming::Error(errno) => Err(errno),
        }
    }
}

/// Wait for and issue the transfer `nr` (x0..x5 `x`) again until it moves
/// or ends. `Ok`: the transfer's result. `Err`: a signal ended the wait,
/// with what the call returns (`done` bytes already moved, or
/// `rules::RESTART`).
fn until_moved(nr: u64, x: &[u64; 6], interruptible: bool, done: u64) -> Result<i64, i64> {
    let Some(events) = rules::wait_events(nr) else {
        // Only a transfer is answered WOULD_BLOCK_V1.
        return Ok(-EAGAIN);
    };
    let mut waiter = Waiter {
        fd: x[0] as i32,
        events,
        interruptible,
        hints: 0,
        spurious: 0,
    };
    loop {
        match waiter.wait() {
            Ok(()) => {}
            // The signal waits for the call's return to the application:
            // the delivery there decides SA_RESTART (`rules::RESTART`).
            Err(errno) if errno == -rules::EINTR && interruptible => {
                return Err(rules::after_signal(done));
            }
            Err(errno) => return Ok(errno),
        }
        let ret = svc6_raw(nr, x[0], x[1], x[2], x[3], x[4], x[5]);
        if ret != WOULD_BLOCK {
            return Ok(ret);
        }
    }
}

/// One transfer of an application's call: issued, and waited for when it
/// would block (interruptible).
fn once(nr: u64, x: &[u64; 6], done: u64) -> Result<i64, i64> {
    let ret = svc6_raw(nr, x[0], x[1], x[2], x[3], x[4], x[5]);
    if ret == WOULD_BLOCK {
        until_moved(nr, x, true, done)
    } else {
        Ok(ret)
    }
}

/// An application's transfer on a Kernel descriptor, with Linux's blocking
/// meaning (see the module).
#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let x = [a, b, c, d, e, f];
    match once(nr, &x, 0) {
        Ok(ret) | Err(ret) => ret,
    }
}

/// readv or writev (`nr`) of `count` buffers at `iov` on a Kernel
/// descriptor (stage M): the Kernel moves one buffer at a time (read,
/// write), so the vector is split here, as the Kernel split it. The first
/// buffer that has bytes waits as `call` waits (a signal before anything
/// moved restarts the vector call); a later one does not wait, and a part
/// already moved is the answer. Not for a thread whose calls the Kernel's
/// permission table decides (`ids::restricted`): its vector calls go to
/// the Kernel unchanged.
pub(super) fn vector(nr: u64, fd: u64, iov: u64, count: u64) -> i64 {
    const FIRST_PAGE: u64 = 0x1000;
    const EFAULT: i64 = 14;
    const EINVAL: i64 = 22;
    let part = if nr == rules::NR_READV {
        rules::NR_READ
    } else {
        rules::NR_WRITE
    };
    if count == 0 {
        return 0;
    }
    if count > rules::VECTOR_MAX {
        return -EINVAL;
    }
    if iov < FIRST_PAGE {
        return -EFAULT;
    }
    // SAFETY: the application's iovec array (a fault is its own, as for the
    // other vectors the libOS reads).
    let at = |i: u64| unsafe { ((iov + 16 * i) as *const [u64; 2]).read_unaligned() };
    if !rules::vector_valid(count, (0..count).map(|i| at(i)[1])) {
        return -EINVAL;
    }
    let mut total = 0i64;
    let mut first = true;
    let mut issue = |base: u64, len: u64| {
        let ret = if first {
            call(part, fd, base, len, 0, 0, 0)
        } else {
            svc6_raw(part, fd, base, len, 0, 0, 0)
        };
        first = false;
        total = rules::vector_next(total, len, ret)?;
        Ok::<(), i64>(())
    };
    // Adjacent buffers move as one (the order of the bytes is the same).
    let mut span: Option<(u64, u64)> = None;
    for i in 0..count {
        let [base, len] = at(i);
        if len == 0 {
            continue;
        }
        span = match span {
            Some((start, held)) if rules::vector_joins(start, held, base) => {
                Some((start, held + len))
            }
            Some((start, held)) => {
                if let Err(answer) = issue(start, held) {
                    return answer;
                }
                Some((base, len))
            }
            None => Some((base, len)),
        };
    }
    if let Some((start, held)) = span
        && let Err(answer) = issue(start, held)
    {
        return answer;
    }
    total
}

/// A transfer the libOS issued with `svc6` would block: wait for it
/// uninterrupted, as the Kernel's wait did (`mod.rs`).
#[cold]
#[inline(never)]
pub(crate) fn settle(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    match until_moved(nr, &[a, b, c, d, e, f], false, 0) {
        Ok(ret) | Err(ret) => ret,
    }
}

/// EPIPE of a write or a send (`rules::raises_sigpipe`): SIGPIPE on the
/// calling thread, as Linux sends it with the error. The disposition is the
/// libOS's table (stage B2-2), whose classes the Kernel delivers by
/// (blocked, a handler, the default end); a SIGPIPE the table ignores is not
/// raised (Linux drops it).
pub(super) fn sigpipe() {
    if super::signal::ignores(rules::SIGPIPE as u32) {
        return;
    }
    let tgid = svc6_raw(NR_GETPID, 0, 0, 0, 0, 0, 0);
    let tid = svc6_raw(NR_GETTID, 0, 0, 0, 0, 0, 0);
    if tgid > 0 && tid > 0 {
        svc6_raw(NR_TGKILL, tgid as u64, tid as u64, rules::SIGPIPE, 0, 0, 0);
        RAISED.store(true, core::sync::atomic::Ordering::Release);
    }
}

/// A SIGPIPE was raised for the call being served (`take_raised`).
static RAISED: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// Forget a SIGPIPE noted for an earlier call (`libos_fast` starts here).
pub(super) fn clear_raised() {
    RAISED.store(false, core::sync::atomic::Ordering::Release);
}

/// Whether the call being served raised SIGPIPE.
pub(super) fn take_raised() -> bool {
    RAISED.swap(false, core::sync::atomic::Ordering::AcqRel)
}

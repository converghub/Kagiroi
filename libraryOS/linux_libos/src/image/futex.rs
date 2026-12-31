//! futex (stage M, futex; rules in `linux_libos::futex`, the Kernel's
//! mechanisms in `abi::linux_futex`).
//!
//! The Kernel compares and enrolls the caller on the word, or performs
//! wake and compare-and-requeue. All three forms still go through nr 98 so
//! the Linux syscall filter judges their arguments. The libOS waits on the
//! enrolled thread's WaitSet and owns the relative and realtime conversions.
//! FUTEX_REQUEUE reads the word and retries a changing comparison.
//! FUTEX_WAKE_OP changes the second word with the caller's atomic update
//! and then wakes the selected waiters.
use core::sync::atomic::{AtomicU32, Ordering};

use abi::linux_futex::{MATCH_ANY, OP_CMP_REQUEUE, OP_WAIT, OP_WAKE, PRIVATE};
use abi::syscall::{SYS_EXO_POLL_ARM_V1, SYS_EXO_WAITSET_WAIT};
use abi::waitset::{WAITSET_FUTEX, WAITSET_SIGNAL, WAITSET_TIMER0};
use linux_libos::clock as clock_rules;
use linux_libos::futex::{self as rules, Call, Deadline};

use super::svc6;

pub(super) const NR_FUTEX: u64 = 98;
const EFAULT: i64 = 14;
const EAGAIN: i64 = 11;
const EBUSY: i64 = abi::errno::EBUSY as i64;
const ETIMEDOUT: i64 = abi::errno::ETIMEDOUT as i64;
const WAIT_SLICE_NS: u64 = 1_000_000_000;
const EINVAL: i64 = 22;
/// The lowest address a timeout or word may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;
/// Reads of a changing word one `FUTEX_REQUEUE` makes at most.
const REQUEUE_ATTEMPTS: usize = 1024;

/// futex(uaddr, op, val, timeout or val2, uaddr2, val3).
pub(super) fn call(uaddr: u64, op: u64, val: u64, timeout: u64, uaddr2: u64, val3: u64) -> i64 {
    let (call, private) = match rules::decode(op as u32, timeout, val3 as u32) {
        Ok(decoded) => decoded,
        Err(errno) => return errno,
    };
    let flag = if private { PRIVATE } else { 0 };
    match call {
        Call::Wait { mask, deadline } => {
            let events = super::recipe::interrupts_futex();
            let result = wait(uaddr, val, mask, deadline, timeout, flag, events);
            if events && result == -(abi::errno::EINTR as i64) && matches!(deadline, Deadline::None)
            {
                // An untimed wait may reissue the original call after
                // its handler. Never reset a relative timeout on restart.
                linux_libos::transfer::RESTART
            } else {
                result
            }
        }
        Call::Wake { mask } => wake(uaddr, val, mask, flag),
        Call::Requeue { expected } => requeue(uaddr, val, timeout, uaddr2, expected, flag),
        Call::WakeOp => wake_op(uaddr, val, timeout, uaddr2, val3 as u32, flag),
    }
}

/// A blocked semaphore operation is interrupted even under SA_RESTART.
/// Use the ordinary enrollment and disarm path also on that return.
pub(super) fn wait_interruptible(word: &AtomicU32, value: u32, slice: &[i64; 2]) -> i64 {
    wait(
        word.as_ptr() as u64,
        u64::from(value),
        MATCH_ANY,
        Deadline::Relative,
        core::ptr::from_ref(slice) as u64,
        0,
        true,
    )
}

fn wait(
    uaddr: u64,
    val: u64,
    mask: u32,
    deadline: Deadline,
    timeout: u64,
    flag: u32,
    interrupt: bool,
) -> i64 {
    let at: [i64; 2];
    let pointer = match deadline {
        Deadline::None => 0,
        Deadline::Monotonic => timeout,
        Deadline::Relative | Deadline::Wall => {
            if timeout < FIRST_PAGE {
                return -EFAULT;
            }
            // SAFETY: the caller's timespec (a fault is the caller's).
            let ts = unsafe { (timeout as *const [i64; 2]).read_unaligned() };
            if !clock_rules::valid_timespec(ts) {
                return -EINVAL;
            }
            let monotonic = super::clock::monotonic();
            let ns = if deadline == Deadline::Relative {
                clock_rules::timespec_ns(monotonic).saturating_add(clock_rules::timespec_ns(ts))
            } else {
                clock_rules::wall_to_monotonic(
                    clock_rules::timespec_ns(ts),
                    super::clock::wall(),
                    monotonic,
                )
            };
            at = clock_rules::split_ns(ns);
            (&raw const at) as u64
        }
    };
    let armed = svc6(
        NR_FUTEX,
        uaddr,
        u64::from(OP_WAIT | flag),
        val,
        pointer,
        0,
        u64::from(mask),
    );
    if armed < 0 {
        return armed;
    }
    let deadline = abi::linux_futex::decode_wait_deadline_ns(armed as u64);
    let result = wait_armed(uaddr, val as u32, deadline, interrupt);
    let pending = svc6(
        SYS_EXO_POLL_ARM_V1 as u64,
        abi::poll_arm::OP_FUTEX_DISARM_V1,
        0,
        0,
        0,
        0,
        0,
    );
    rules::finish_wait(result, pending)
}

fn wait_armed(uaddr: u64, expected: u32, deadline: Option<u64>, interrupt: bool) -> i64 {
    let left_ns = |deadline: u64| {
        deadline.saturating_sub(clock_rules::timespec_ns(super::clock::monotonic()))
    };
    loop {
        if interrupt && let Err(rc) = super::signal::take(0, true) {
            return rc;
        }
        let slice = deadline.map_or(WAIT_SLICE_NS, |at| left_ns(at).min(WAIT_SLICE_NS));
        if slice == 0 {
            return -ETIMEDOUT;
        }
        let slice = if interrupt {
            super::recipe::wait_limit(slice, super::arm::cntvct(), super::arm::cntfrq())
        } else {
            slice
        };
        let mut events = 0u64;
        let rc = svc6(
            SYS_EXO_WAITSET_WAIT as u64,
            // A signal, also one that ends the thread, does not wait for the
            // end of the slice.
            WAITSET_FUTEX | WAITSET_TIMER0 | WAITSET_SIGNAL,
            slice,
            (&raw mut events) as u64,
            core::mem::size_of::<u64>() as u64,
            0,
            0,
        );
        if rc == -EBUSY {
            super::yield_hint();
            continue;
        }
        if rc < 0 {
            return rc;
        }
        if events & WAITSET_FUTEX != 0 {
            return 0;
        }
        if deadline.is_some_and(|at| left_ns(at) == 0) {
            return -ETIMEDOUT;
        }
        let mut word = [0; 4];
        let copy = super::procself::copy_in(uaddr, &mut word);
        if copy < 0 {
            return copy;
        }
        if u32::from_le_bytes(word) != expected {
            return 0;
        }
    }
}

fn wake(uaddr: u64, count: u64, mask: u32, flag: u32) -> i64 {
    svc6(
        NR_FUTEX,
        uaddr,
        u64::from(OP_WAKE | flag),
        count,
        0,
        0,
        u64::from(mask),
    )
}

/// FUTEX_CMP_REQUEUE as it is; FUTEX_REQUEUE against the value just read.
fn requeue(
    uaddr: u64,
    count: u64,
    moved: u64,
    uaddr2: u64,
    expected: Option<u32>,
    flag: u32,
) -> i64 {
    if uaddr2 == 0 {
        return -EINVAL;
    }
    let op = u64::from(OP_CMP_REQUEUE | flag);
    if let Some(expected) = expected {
        return svc6(
            NR_FUTEX,
            uaddr,
            op,
            count,
            moved,
            uaddr2,
            u64::from(expected),
        );
    }
    if uaddr % 4 != 0 {
        return -EINVAL;
    }
    if uaddr < FIRST_PAGE {
        return -EFAULT;
    }
    let mut ret = -EAGAIN;
    for _ in 0..REQUEUE_ATTEMPTS {
        // SAFETY: the caller's aligned futex word (a fault is the caller's).
        let current = unsafe { (uaddr as *const u32).read_volatile() };
        ret = svc6(
            NR_FUTEX,
            uaddr,
            op,
            count,
            moved,
            uaddr2,
            u64::from(current),
        );
        if ret != -EAGAIN {
            break;
        }
    }
    ret
}

/// FUTEX_WAKE_OP(uaddr, wake, wake2, uaddr2, encoded change).
fn wake_op(uaddr: u64, count: u64, count2: u64, uaddr2: u64, encoded: u32, flag: u32) -> i64 {
    if uaddr2 == 0 || uaddr2 % 4 != 0 || u32::try_from(count2).is_err() {
        return -EINVAL;
    }
    if let Err(errno) = rules::wake_op(0, encoded) {
        return errno;
    }
    // The Kernel reads the word first: a compare-and-requeue that moves
    // nothing (EFAULT for a word the caller cannot read, EPERM for an
    // unflagged futex of a confined caller).
    let probe = svc6(
        NR_FUTEX,
        uaddr2,
        u64::from(OP_CMP_REQUEUE | flag),
        0,
        0,
        0,
        0,
    );
    if probe < 0 && probe != -EAGAIN {
        return probe;
    }
    // SAFETY: the caller's aligned futex word, which the Kernel has just read.
    let word = unsafe { AtomicU32::from_ptr(uaddr2 as *mut u32) };
    let mut old = word.load(Ordering::Relaxed);
    let holds = loop {
        let (next, holds) = rules::wake_op(old, encoded).unwrap_or((old, false));
        match word.compare_exchange_weak(old, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => break holds,
            Err(now) => old = now,
        }
    };
    let first = wake(uaddr, count, MATCH_ANY, flag);
    if first < 0 || !holds {
        return first;
    }
    let second = wake(uaddr2, count2, MATCH_ANY, flag);
    if second < 0 {
        return second;
    }
    first + second
}

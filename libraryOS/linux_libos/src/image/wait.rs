//! wait4 and waitid (process migration stage B5-2, rules in
//! `linux_libos::child_wait`).
//!
//! The Kernel keeps the ledger of terminal records, the parents and the PID
//! namespace numbering, and hands over one record of the calling thread
//! group's own children at a time (`abi::child_exit::OP_TAKE_V1`, 672).
//! When none waits, the thread arms on the matching live children
//! (`abi::poll_arm::OP_CHILD_V1`, 669) and waits on its WaitSet (583, in
//! slices, `arm::wait`); a terminal record of one of them wakes it, and it
//! takes again. Both numbers are the caller's own (SELF): a confined process
//! and one with a Linux syscall filter use them as well, after the filter
//! judged the application's own call (neither number is in `fast_mask`, so
//! the call always takes the redirect).
//!
//! Outputs: the Kernel checks that the status word or the `siginfo_t` can be
//! written before it hands a record over (nothing is taken otherwise), and
//! the `rusage` is checked at both ends with the Kernel's `clock_gettime`
//! (as `values.rs` checks its outputs) before it is cleared. An output the
//! caller cannot write is EFAULT, as before.
//!
//! The calls touch no libOS table: a vfork child waits the same way.
//!
//! Signals: a signal queued for the thread ends a WaitSet wait early (stage
//! B2-3, `arm::wait`), and the take is repeated, so a record of a child that
//! ended decides first, as Linux's wait reports a child before a pending
//! signal (a SIGCHLD of that child included). When no record is reported and
//! a signal with a handler is deliverable, the Kernel selects it for the
//! call's return (`signal::take` with an empty set) and the call answers
//! `transfer::RESTART`, as Linux's ERESTARTSYS: EINTR, or the same call
//! again after the handler when its action has SA_RESTART, decided at the
//! delivery (`signal.rs`, stage 4b-3). WNOHANG never waits, so it is never
//! interrupted.
use abi::child_exit::{
    OP_TAKE_V1, RecordV1, TAKE_CHECK_EMPTY_V1, TAKE_DEST_SHIFT_V1, TAKE_KEEP_V1,
};
use linux_libos::child_wait::{self as rules, Request};

use super::{arm, signal, svc6};

pub(super) const NR_WAIT4: u64 = rules::NR_WAIT4;
pub(super) const NR_WAITID: u64 = rules::NR_WAITID;
const NR_CHILD_EXIT: u64 = abi::syscall::SYS_EXO_CHILD_EXIT_V1 as u64;
const NR_ARM: u64 = abi::syscall::SYS_EXO_POLL_ARM_V1 as u64;
const EFAULT: i64 = 14;
const EINTR: i64 = 4;

/// One take of `req`'s children: 1 with `record` written, 0, or an errno.
/// `dest` (`len` bytes) is the caller's output the record becomes.
fn take(req: &Request, record: &mut RecordV1, dest: u64, len: usize, check_empty: bool) -> i64 {
    let mut flags = (len as u64) << TAKE_DEST_SHIFT_V1;
    if req.keep || !req.exits {
        flags |= TAKE_KEEP_V1;
    }
    if check_empty && len != 0 {
        flags |= TAKE_CHECK_EMPTY_V1;
    }
    svc6(
        NR_CHILD_EXIT,
        OP_TAKE_V1,
        req.which,
        req.id,
        flags,
        core::ptr::from_mut(record) as u64,
        dest,
    )
}

/// The record `req` asks for, `None` when nothing is reported (WNOHANG), or
/// an errno. Without `WEXITED` (waitid) a take only checks that children
/// exist: no record is reported, and a wait waits in slices.
fn wait_for(
    req: &Request,
    dest: u64,
    len: usize,
    check_empty: bool,
) -> Result<Option<RecordV1>, i64> {
    loop {
        let mut record = RecordV1::default();
        let taken = take(req, &mut record, dest, len, check_empty);
        if taken < 0 {
            return Err(taken);
        }
        if taken == 1 && req.exits {
            return Ok(Some(record));
        }
        if req.nohang {
            return Ok(None);
        }
        let armed = svc6(
            NR_ARM,
            abi::poll_arm::OP_CHILD_V1,
            req.which,
            req.id,
            0,
            0,
            0,
        );
        if armed < 0 {
            return Err(armed);
        }
        if armed == 1 && req.exits {
            // A record arrived before the enrollment: take it.
            continue;
        }
        // Nothing to report: a deliverable signal with a handler ends the
        // wait (selected for the call's return to the application).
        if signal::take(0, true) == Err(-EINTR) {
            return Err(linux_libos::transfer::RESTART);
        }
        arm::wait(None);
    }
}

/// Clear the caller's `rusage` (no resource usage is accounted): its two
/// ends are checked by the Kernel first.
fn clear_rusage(rusage: u64) -> Result<(), i64> {
    if rusage == 0 {
        return Ok(());
    }
    match super::values::write_checked(rusage, &[0; rules::RUSAGE_BYTES]) {
        0 => Ok(()),
        errno => Err(errno),
    }
}

/// wait4(pid, status, options, rusage).
pub(super) fn wait4(pid: u64, status: u64, options: u64, rusage: u64) -> i64 {
    let req = match rules::wait4_request(pid as i32, options) {
        Ok(req) => req,
        Err(errno) => return errno,
    };
    if let Err(errno) = clear_rusage(rusage) {
        return errno;
    }
    let len = if status == 0 { 0 } else { rules::STATUS_BYTES };
    match wait_for(&req, status, len, false) {
        Ok(Some(record)) => {
            if status != 0 {
                // SAFETY: the caller's status word, checked by the take.
                unsafe { (status as *mut u32).write_unaligned(rules::wait4_status(record)) };
            }
            i64::from(record.pid)
        }
        Ok(None) => 0,
        Err(errno) => errno,
    }
}

/// waitid(which, id, info, options, rusage).
pub(super) fn waitid(which: u64, id: u64, info: u64, options: u64, rusage: u64) -> i64 {
    if info == 0 {
        return -EFAULT;
    }
    let req = match rules::waitid_request(which as i32, id as i32, options) {
        Ok(req) => req,
        Err(errno) => return errno,
    };
    if let Err(errno) = clear_rusage(rusage) {
        return errno;
    }
    let siginfo = match wait_for(&req, info, rules::SIGINFO_BYTES, true) {
        Ok(Some(record)) => rules::waitid_siginfo(record),
        Ok(None) => [0; rules::SIGINFO_BYTES],
        Err(errno) => return errno,
    };
    // SAFETY: the caller's siginfo_t, checked by the take.
    unsafe {
        core::ptr::copy_nonoverlapping(siginfo.as_ptr(), info as *mut u8, rules::SIGINFO_BYTES)
    };
    0
}

//! Poll arming V1 (experimental, FD-table migration stages 4b and 4c-1).
//!
//! The Kernel holds the readiness of the objects it still keeps (channels,
//! sockets, pidfds, bell pairs) and their waiter tables; until this call a
//! thread was enrolled there only inside a Linux wait that slept in the
//! Kernel. `SYS_EXO_POLL_ARM_V1` judges descriptors of the caller's own
//! table and, when none is ready, enrolls the calling thread on each of them
//! and returns zero: a later change of any of them sets `WAKE_BITS_V1` on
//! that thread's WaitSet, which the caller waits for with
//! `SYS_EXO_WAITSET_WAIT` (that wait may also return early; the caller
//! judges again). DISARM withdraws every enrollment of the thread.
//! The meaning of ppoll, select and epoll, the conversion of timeouts and
//! whether to sleep stay with the caller (the libOS).
//!
//! An arming names objects of the caller's own table (`ObjectV1`, by
//! descriptor number) with what the caller wants of each (`WANT_*_V1`) and
//! gets the Kernel's readiness facts back (`READY_*_V1`). No Linux format
//! (pollfd, epoll_event, fd_set, POLL* or EPOLL* bits) is read or written
//! here: the libOS converts. An object wanted with `WANT_EDGE_V1` is
//! enrolled without being judged (its `ready` is 0): its next change wakes
//! the thread whatever it holds already (a doorbell the caller does not
//! read). The Kernel has no epoll set: the sets, their interest and their
//! nesting are the libOS's, which arms the objects a set names.
//!
//! Only the calling thread is enrolled, only on its own descriptors, under
//! its own signal mask. A caller with a Linux syscall filter arms as well
//! (stage 4b-2): nothing an arming reaches lies outside the caller, and its
//! libOS arms only for an application wait call the filter has admitted, so
//! the filter answers that call (an error, SIGSYS) as in Linux.
//!
//! Bell pairs (stage 4c-1) are doorbells without bytes the libOS rings and
//! waits on. A pair is two descriptors of the caller's own table; fork, dup,
//! exec (when not close-on-exec) and SCM_RIGHTS carry them as any
//! descriptor. Ringing one end counts one more unacknowledged ring on the
//! other end and wakes every thread enrolled on it (`WAKE_BITS_V1`);
//! acknowledging an end takes its count. An end is readable while it has
//! unacknowledged rings and ended while no table holds its peer; it is
//! waited on as any object (on edge or judged). Only an end the caller
//! holds is rung or acknowledged, a caller with a Linux syscall filter
//! included: a ring reaches the holders of the pair and nothing else. What
//! a ring means is the libOS's (an eventfd, an epoll set).
//!
//! Children (stage B5-2, `OP_CHILD_V1`) are armed the same way: the calling
//! thread is enrolled on the live children of its own thread group that
//! match, and a terminal record of one of them wakes it. The libOS takes the
//! record with `abi::child_exit` and owns the meaning of wait4 and waitid.

use crate::waitset::WAITSET_IPC_STOR;

/// x0 of `SYS_EXO_POLL_ARM_V1`: judge the `objects` of the request (each
/// object not wanted on edge) and enroll the thread on all of them; x1 =
/// `RequestV1`, x2 = its size. Every `ready` is written. Returns the count of
/// judged objects with a fact the caller wants (`ready_for`), zero (nothing
/// ready: the thread waits) or an error. With `FLAG_SCAN_ONLY_V1` nothing is
/// enrolled. (Operation 2, the Kernel's epoll set, is retired: EINVAL.)
pub const OP_POLL_V1: u64 = 1;
/// Withdraw the calling thread's enrollment and restore the signal mask an
/// arming set (x1..x5 = 0). Returns zero, also when nothing was enrolled.
/// Every `OP_POLL_V1` call replaces the thread's previous
/// enrollment: the previous mask is restored first, an object both enroll
/// stays enrolled without a gap and the rest of the previous one is
/// withdrawn (a scan keeps it). The enrollment stays after the call
/// returns, until the next arming, DISARM or the thread's end, so a change
/// between two waits wakes this thread exactly; the arming's signal mask
/// stays only while the call returned zero (enrolled).
pub const OP_DISARM_V1: u64 = 3;

/// x1 = the caller's `[i32; 2]`, x2 = flags (`BELL_CLOEXEC_V1` or 0),
/// x3..x5 = 0: a new bell pair in the caller's own table, its two numbers
/// written there (the first end is opened read-only and the second
/// write-only, as pipe2 names its ends; either end rings its peer). Returns
/// zero; nothing is published when the numbers cannot be written.
pub const OP_BELL_CREATE_V1: u64 = 4;
/// x1 = a bell end of the caller's own table, x2..x5 = 0: one more
/// unacknowledged ring on its peer, and every thread enrolled on the peer
/// woken. Returns zero, or EPIPE when no table holds the peer (nothing
/// changes).
pub const OP_BELL_RING_V1: u64 = 5;
/// x1 = a bell end of the caller's own table, x2..x5 = 0: take its
/// unacknowledged rings. Returns how many (at most `u32::MAX`).
pub const OP_BELL_ACK_V1: u64 = 6;
/// Linux `O_CLOEXEC`: both ends of a new pair close on exec.
pub const BELL_CLOEXEC_V1: u64 = 0o2_000_000;

/// x1 = which children, x2 = id (as `abi::child_exit::OP_TAKE_V1` names
/// them), x3..x5 = 0 (stage B5-2): judge whether a terminal record of a
/// matching child of the calling thread group is waiting. Returns 1 when one
/// is (nothing enrolled), zero when the calling thread is now enrolled on the
/// matching live children (a later terminal record of one of them sets
/// `WAKE_BITS_V1`), or `ECHILD` when no child matches. It replaces the
/// thread's previous enrollment as any arming does; DISARM withdraws it.
pub const OP_CHILD_V1: u64 = 7;

/// Withdraw the caller's compare-and-enroll futex, including after requeue.
/// x1 through x5 are zero. Returns 1 if a wake was already published.
pub const OP_FUTEX_DISARM_V1: u64 = 8;

/// Atomically install a public bell and its two native companions (the
/// peer end and an empty private memory object). x1 names three i32s.
/// All are initially marked for closure on exec. x2..x5 must be zero.
/// The companion namespace is bounded and disjoint from permitted
/// application numbers. It is available only on a bounded table.
pub const OP_BELL_STORAGE_V1: u64 = 9;
/// Retain the public reader x1 for as long as a native registration
/// needs the same bell. x2 must be that bell's companion writer. x3..x5
/// must be zero. The result is a marked, independently releasable
/// companion number. It cannot be used for public duplication.
pub const OP_BELL_RETAIN_V1: u64 = 10;
/// Is the original reader of a retained bell still held? x1 is a reader
/// returned by RETAIN and x2 is its companion writer. Both must still
/// belong to the caller. Returns 1 while the source description lives,
/// 0 once it has gone. Retained readers cannot keep the source alive.
pub const OP_BELL_SOURCE_V1: u64 = 11;

pub const COMPANION_FIRST_V1: i32 = 1 << 28;
pub const COMPANION_END_V1: i32 = COMPANION_FIRST_V1 + 4096;

pub const fn companion_v1(number: u64) -> bool {
    number >= COMPANION_FIRST_V1 as u64 && number < COMPANION_END_V1 as u64
}

/// The shape checks of a bell operation `op` with arguments `x` (x0..x5),
/// before any descriptor is looked at. A descriptor that is no bell end is
/// the adapter's EINVAL, one that is not open its EBADF.
pub const fn check_bell_v1(op: u64, x: &[u64; 6]) -> Result<(), isize> {
    use crate::errno::{EFAULT, EINVAL};
    match op {
        OP_BELL_SOURCE_V1 => {
            if !companion_v1(x[1]) || !companion_v1(x[2]) || x[1] == x[2] || x[3] | x[4] | x[5] != 0
            {
                return Err(EINVAL);
            }
        }
        OP_BELL_RETAIN_V1 => {
            if x[1] >= COMPANION_FIRST_V1 as u64 || !companion_v1(x[2]) || x[3] | x[4] | x[5] != 0 {
                return Err(EINVAL);
            }
        }
        OP_BELL_STORAGE_V1 => {
            if x[2] | x[3] | x[4] | x[5] != 0 {
                return Err(EINVAL);
            }
            if x[1] == 0 {
                return Err(EFAULT);
            }
        }
        OP_BELL_CREATE_V1 => {
            if x[2] & !BELL_CLOEXEC_V1 != 0 || x[3] | x[4] | x[5] != 0 {
                return Err(EINVAL);
            }
            if x[1] == 0 {
                return Err(EFAULT);
            }
        }
        OP_BELL_RING_V1 | OP_BELL_ACK_V1 => {
            if x[1] > i32::MAX as u64 || x[2] | x[3] | x[4] | x[5] != 0 {
                return Err(EINVAL);
            }
        }
        _ => return Err(EINVAL),
    }
    Ok(())
}

/// Judge only: never enroll, never set a signal mask, never interrupt.
pub const FLAG_SCAN_ONLY_V1: u32 = 1 << 0;
/// When nothing is ready, a deliverable signal interrupts the arming
/// (`EINTR`), as it interrupts ppoll, select and epoll_pwait (stage B2-3).
/// For a thread with a signal upcall entry (`crate::signal_upcall`) that is
/// any signal the arming's mask lets through and its disposition does not
/// ignore: it is selected for the thread's next return to the application,
/// where it is delivered under the arming's mask and its frame restores the
/// mask before the arming. Without an entry only a SIGCHLD with a handler
/// interrupts it (the Kernel's own frame).
pub const FLAG_SIGNAL_V1: u32 = 1 << 1;
pub const FLAGS_V1: u32 = FLAG_SCAN_ONLY_V1 | FLAG_SIGNAL_V1;

/// Objects of one call at most (the Kernel's bound on one enrollment).
pub const MAX_OBJECTS_V1: u32 = 4096;

/// Readiness facts of an object (`ObjectV1::ready`), the Kernel's own:
/// bytes, records, rings, a pending connection or an ended child to take.
pub const READY_READ_V1: u16 = 1 << 0;
/// Room to give bytes now.
pub const READY_WRITE_V1: u16 = 1 << 1;
/// Ended: no peer is left on the object (reported whatever is wanted).
pub const READY_HUP_V1: u16 = 1 << 2;
/// Failed: the object reports an error (reported whatever is wanted).
pub const READY_ERR_V1: u16 = 1 << 3;
/// The peer will send nothing more (its sending side ended).
pub const READY_READ_END_V1: u16 = 1 << 4;
/// Urgent data (a network socket's, as NetworkOS reports it).
pub const READY_URGENT_V1: u16 = 1 << 5;
/// The number names nothing in the caller's table.
pub const READY_CLOSED_V1: u16 = 1 << 6;
/// What a caller may want of an object: the facts above it names (read,
/// write, read end, urgent; hang-up, error and closed are always reported)
/// ...
pub const WANTS_V1: u16 = READY_READ_V1 | READY_WRITE_V1 | READY_READ_END_V1 | READY_URGENT_V1;
/// ... and enrollment without judgment (a doorbell): `ready` stays 0.
pub const WANT_EDGE_V1: u16 = 1 << 15;
/// Facts reported whatever is wanted.
pub const READY_ALWAYS_V1: u16 = READY_HUP_V1 | READY_ERR_V1 | READY_CLOSED_V1;

/// The facts of `ready` a caller wanting `want` is told of.
pub const fn ready_for(want: u16, ready: u16) -> u16 {
    if want & WANT_EDGE_V1 != 0 {
        return 0;
    }
    ready & ((want & WANTS_V1) | READY_ALWAYS_V1)
}

/// One object of an arming: a descriptor of the caller's own table
/// (negative: nothing, skipped), what is wanted, the facts found.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ObjectV1 {
    pub fd: i32,
    pub want: u16,
    pub ready: u16,
}

pub const OBJECT_BYTES_V1: usize = core::mem::size_of::<ObjectV1>();
const _: () = assert!(OBJECT_BYTES_V1 == 8);
/// The WaitSet bits a change of an enrolled object sets.
pub const WAKE_BITS_V1: u64 = WAITSET_IPC_STOR;

/// Stage 4b-3: a Linux transfer (read, readv, write, writev, and on the
/// Kernel's AF_UNIX and INET stream sockets sendto, recvfrom, sendmsg,
/// recvmsg and sendmmsg) never sleeps in the Kernel. When nothing can move
/// now on a descriptor in blocking mode (neither `O_NONBLOCK` nor
/// `MSG_DONTWAIT`), the call of a thread whose libOS serves its waits
/// returns `-WOULD_BLOCK_V1` and has taken and given nothing (a thread
/// without a libOS gets `EAGAIN`); a descriptor in non-blocking mode still
/// answers `EAGAIN`, as in Linux. The libOS then
/// arms the descriptor (`OP_POLL_V1`), waits and issues the call again: the
/// blocking meaning (signals and `SA_RESTART`, `MSG_WAITALL`, `SIGPIPE`) is
/// the libOS's. Only the libOS sees this value: every application call of
/// these numbers is selected by its redirect, and a Linux image whose
/// redirect could not be registered does not run. It lies outside the Linux
/// errno range and outside Linux's internal restart codes (512-530).
pub const WOULD_BLOCK_V1: isize = 0x4b3;

/// The request of `OP_POLL_V1`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RequestV1 {
    /// The caller's `ObjectV1` array, `count` of them.
    pub objects: u64,
    pub count: u32,
    pub flags: u32,
    /// The signal mask while enrolled (0: the thread's own stays).
    pub sigmask: u64,
    /// Size of the signal set at `sigmask` (8), 0 without one.
    pub sigsetsize: u32,
    pub reserved: u32,
    /// WaitSet bits the caller's last wait returned: resource hints the
    /// judgment reads for this thread (a NetworkOS datagram wake).
    pub hints: u64,
}

pub const REQUEST_BYTES_V1: usize = core::mem::size_of::<RequestV1>();
const _: () = assert!(REQUEST_BYTES_V1 == 40);

/// The shape checks of a request, before any descriptor is looked at.
pub const fn check_v1(op: u64, req: &RequestV1) -> Result<(), isize> {
    use crate::errno::{EFAULT, EINVAL};
    if op != OP_POLL_V1 || req.flags & !FLAGS_V1 != 0 || req.reserved != 0 {
        return Err(EINVAL);
    }
    if req.count > MAX_OBJECTS_V1 {
        return Err(EINVAL);
    }
    if req.flags & FLAG_SCAN_ONLY_V1 != 0 && (req.flags & FLAG_SIGNAL_V1 != 0 || req.sigmask != 0) {
        return Err(EINVAL);
    }
    if req.sigmask == 0 && req.sigsetsize != 0 {
        return Err(EINVAL);
    }
    if req.count != 0 && req.objects == 0 {
        return Err(EFAULT);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errno::{EFAULT, EINVAL};

    fn poll() -> RequestV1 {
        RequestV1 {
            objects: 0x1000,
            count: 2,
            ..RequestV1::default()
        }
    }

    #[test]
    fn requests_are_checked_before_any_descriptor() {
        assert_eq!(check_v1(OP_POLL_V1, &poll()), Ok(()));
        // DISARM takes no request; the retired epoll operation, unknown
        // operations and flags are refused.
        assert_eq!(check_v1(OP_DISARM_V1, &poll()), Err(EINVAL));
        assert_eq!(check_v1(2, &poll()), Err(EINVAL));
        assert_eq!(check_v1(9, &poll()), Err(EINVAL));
        let mut r = poll();
        r.flags = 1 << 7;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EINVAL));
        let mut r = poll();
        r.reserved = 1;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EINVAL));
        // A scan neither masks signals nor is interrupted.
        let mut r = poll();
        r.flags = FLAG_SCAN_ONLY_V1 | FLAG_SIGNAL_V1;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EINVAL));
        let mut r = poll();
        r.flags = FLAG_SCAN_ONLY_V1;
        r.sigmask = 0x3000;
        r.sigsetsize = 8;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EINVAL));
        // The Kernel bounds one enrollment; a missing array is a fault.
        let mut r = poll();
        r.count = MAX_OBJECTS_V1 + 1;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EINVAL));
        let mut r = poll();
        r.objects = 0;
        assert_eq!(check_v1(OP_POLL_V1, &r), Err(EFAULT));
        let r = RequestV1::default();
        assert_eq!(check_v1(OP_POLL_V1, &r), Ok(()));
    }

    #[test]
    fn a_caller_is_told_the_facts_it_wants_and_the_ends() {
        let all = READY_READ_V1 | READY_WRITE_V1 | READY_READ_END_V1 | READY_URGENT_V1;
        assert_eq!(ready_for(READY_READ_V1, all), READY_READ_V1);
        assert_eq!(
            ready_for(READY_WRITE_V1, all | READY_HUP_V1),
            READY_WRITE_V1 | READY_HUP_V1
        );
        assert_eq!(ready_for(0, READY_ERR_V1 | READY_READ_V1), READY_ERR_V1);
        assert_eq!(ready_for(0, READY_CLOSED_V1), READY_CLOSED_V1);
        // An edge object is never judged.
        assert_eq!(
            ready_for(WANT_EDGE_V1 | READY_READ_V1, all | READY_HUP_V1),
            0
        );
        // The bits are distinct and leave the edge bit free.
        assert_eq!(WANTS_V1 & READY_ALWAYS_V1, 0);
        assert_eq!((WANTS_V1 | READY_ALWAYS_V1) & WANT_EDGE_V1, 0);
    }

    #[test]
    fn retaining_a_bell_requires_a_public_reader_and_a_native_writer() {
        let start = COMPANION_FIRST_V1 as u64;
        let op = OP_BELL_RETAIN_V1;
        for (r, w) in [(0, start), (12, COMPANION_END_V1 as u64 - 1)] {
            let args = [op, r, w, 0, 0, 0];
            assert_eq!(check_bell_v1(op, &args), Ok(()));
            for i in 3..6 {
                let mut extra = args;
                extra[i] = 1;
                assert_eq!(check_bell_v1(op, &extra), Err(EINVAL));
            }
        }
        for (r, w) in [
            (start, start),
            (u64::MAX, start),
            (0, 5),
            (0, COMPANION_END_V1 as u64),
        ] {
            assert_eq!(check_bell_v1(op, &[op, r, w, 0, 0, 0]), Err(EINVAL));
        }
    }

    #[test]
    fn querying_a_retained_source_accepts_only_two_distinct_native_numbers() {
        let op = OP_BELL_SOURCE_V1;
        let (first, end) = (COMPANION_FIRST_V1 as u64, COMPANION_END_V1 as u64);
        let good = [op, first, end - 1, 0, 0, 0];
        assert_eq!(check_bell_v1(op, &good), Ok(()));
        for i in 1..6 {
            for invalid in [1, first - 1, end, u64::MAX] {
                let mut args = good;
                args[i] = invalid;
                assert_eq!(check_bell_v1(op, &args), Err(EINVAL));
            }
        }
        assert_eq!(check_bell_v1(op, &[op, first, first, 0, 0, 0]), Err(EINVAL));
    }

    #[test]
    fn bell_operations_are_checked_before_any_descriptor() {
        let group = [OP_BELL_STORAGE_V1, 0x1000, 0, 0, 0, 0];
        assert_eq!(check_bell_v1(group[0], &group), Ok(()));
        for i in 1..6 {
            let mut x = group;
            x[i] = if i == 1 { 0 } else { 1 };
            assert_eq!(
                check_bell_v1(x[0], &x),
                Err(if i == 1 { EFAULT } else { EINVAL })
            );
        }
        assert!(!companion_v1(COMPANION_FIRST_V1 as u64 - 1));
        assert!(companion_v1(COMPANION_FIRST_V1 as u64));
        assert!(companion_v1(COMPANION_END_V1 as u64 - 1));
        assert!(!companion_v1(COMPANION_END_V1 as u64));
        let create = [OP_BELL_CREATE_V1, 0x1000, 0, 0, 0, 0];
        assert_eq!(check_bell_v1(OP_BELL_CREATE_V1, &create), Ok(()));
        let mut x = create;
        x[2] = BELL_CLOEXEC_V1;
        assert_eq!(check_bell_v1(OP_BELL_CREATE_V1, &x), Ok(()));
        // Only close-on-exec is a creation flag (no blocking mode: a bell
        // operation never waits); the output array must be given.
        for flag in [0o4000, 1, 2] {
            x[2] = flag;
            assert_eq!(check_bell_v1(OP_BELL_CREATE_V1, &x), Err(EINVAL));
        }
        let mut x = create;
        x[1] = 0;
        assert_eq!(check_bell_v1(OP_BELL_CREATE_V1, &x), Err(EFAULT));
        let mut x = create;
        x[5] = 1;
        assert_eq!(check_bell_v1(OP_BELL_CREATE_V1, &x), Err(EINVAL));
        // A ring and an acknowledgement name one descriptor and nothing else.
        for op in [OP_BELL_RING_V1, OP_BELL_ACK_V1] {
            assert_eq!(check_bell_v1(op, &[op, 7, 0, 0, 0, 0]), Ok(()));
            assert_eq!(check_bell_v1(op, &[op, 0, 0, 0, 0, 0]), Ok(()));
            assert_eq!(check_bell_v1(op, &[op, 7, 1, 0, 0, 0]), Err(EINVAL));
            assert_eq!(check_bell_v1(op, &[op, 7, 0, 0, 0, 9]), Err(EINVAL));
            assert_eq!(check_bell_v1(op, &[op, 1 << 31, 0, 0, 0, 0]), Err(EINVAL));
            assert_eq!(check_bell_v1(op, &[op, u64::MAX, 0, 0, 0, 0]), Err(EINVAL));
        }
        // The waits are not bell operations, nor is anything unknown.
        for op in [OP_POLL_V1, 2, OP_DISARM_V1, 7, 0] {
            assert_eq!(check_bell_v1(op, &[op, 7, 0, 0, 0, 0]), Err(EINVAL));
        }
        assert_eq!(check_v1(OP_BELL_RING_V1, &poll()), Err(EINVAL));
    }
}

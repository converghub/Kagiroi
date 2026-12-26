//! Transfers on the Kernel's descriptors (stage 4b-3, `image/blocking.rs`):
//! the rules, tested on the host.
//!
//! The Kernel serves every transfer of a process with a libOS without
//! sleeping: one that cannot move now on a descriptor in blocking mode
//! returns `abi::poll_arm::WOULD_BLOCK_V1` and has taken and given nothing.
//! The libOS arms the descriptor for the direction the call moves, waits on
//! its WaitSet and issues the same call again. What blocking means is
//! decided here: which descriptor transfers wait, whether an interrupted call
//! restarts (`SA_RESTART`, at the delivery of the signal that ended it) and
//! which `EPIPE` raises `SIGPIPE`.

use abi::svc_redirect::SvcRedirectFrameV1;

pub const NR_READ: u64 = 63;
pub const NR_WRITE: u64 = 64;
pub const NR_READV: u64 = 65;
pub const NR_WRITEV: u64 = 66;
pub const NR_SENDTO: u64 = 206;
pub const NR_RECVFROM: u64 = 207;
pub const NR_SENDMSG: u64 = 211;
pub const NR_RECVMSG: u64 = 212;
pub const NR_SENDMMSG: u64 = 269;

pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;

pub const MSG_NOSIGNAL: u64 = 0x4000;

pub const SIGPIPE: u64 = 13;
pub const SIGCHLD: u64 = 17;
pub const SA_RESTART: u64 = 0x1000_0000;

pub const EPIPE: i64 = 32;
pub const EINTR: i64 = 4;

/// The poll events a transfer waits for: `POLLIN` for a receive, `POLLOUT`
/// for a send. `None`: not a transfer the Kernel answers `WOULD_BLOCK_V1`.
pub const fn wait_events(nr: u64) -> Option<i16> {
    match nr {
        NR_READ | NR_READV => Some(POLLIN),
        NR_WRITE | NR_WRITEV => Some(POLLOUT),
        _ => None,
    }
}

/// The `flags` argument of a transfer (`x`: x0..x5): x3 of sendto,
/// recvfrom and sendmmsg, x2 of sendmsg and recvmsg; read, readv, write and
/// writev have none.
pub const fn flags_of(nr: u64, x: &[u64; 6]) -> u64 {
    match nr {
        NR_SENDTO | NR_RECVFROM | NR_SENDMMSG => x[3],
        NR_SENDMSG | NR_RECVMSG => x[2],
        _ => 0,
    }
}

/// Whether an `EPIPE` of this call raises `SIGPIPE` on the calling thread,
/// as Linux's write and send do unless the send says `MSG_NOSIGNAL`. The
/// signal's disposition (ignored, blocked, a handler, the default end) is
/// the Kernel's, as for any signal.
pub const fn raises_sigpipe(nr: u64, x: &[u64; 6]) -> bool {
    match nr {
        NR_WRITE | NR_WRITEV => true,
        NR_SENDTO | NR_SENDMSG | NR_SENDMMSG => flags_of(nr, x) & MSG_NOSIGNAL == 0,
        _ => false,
    }
}

/// What an application's transfer answers when a signal ended its wait
/// before it moved anything. The Kernel selects the signal for the call's
/// return to the application, where the libOS's upcall runs its handler
/// (signal stage B2-3). Like Linux's ERESTARTSYS it never reaches the
/// application: the libOS's return gives EINTR and leaves a note in its own
/// redirect frame (`restart_note`), and the delivery at that very return
/// (`restarted_x0`) resumes the handler's frame at the same call again when
/// the handler's action has `SA_RESTART` (`resume_after_handler`). The
/// value is the trampoline's reissue (`image/mod.rs`): a rewritten call
/// site issues such a call again through the redirect, whose return
/// delivers the signal.
pub const RESTART: i64 = -512;

/// What a blocking transfer answers when a signal ended its wait: the part
/// a MSG_WAITALL receive already moved (Linux returns it, restart or not),
/// or `RESTART`.
pub const fn after_signal(done: u64) -> i64 {
    if done != 0 { done as i64 } else { RESTART }
}

/// Mixed into a note so that zero words (the Kernel writes the frame's
/// `reserved` words zero at every redirect) or a stale frame never match.
const NOTE: u64 = 0x6b67_3462_3372_7374;

/// The `reserved` words of the redirect frame a return of `RESTART` resumes
/// through (the Kernel writes them zero and never reads them): the return
/// point and the call's first argument (x0, which the return replaces with
/// EINTR). The upcall finds the frame again below the interrupted stack
/// pointer (`abi::svc_redirect::svc_redirect_frame_address_v1`), which its
/// own stack (a reserve lower) leaves untouched.
pub const fn restart_note(pc: u64, sp: u64, x0: u64) -> [u64; 3] {
    [NOTE ^ pc ^ sp.rotate_left(32), x0, !(NOTE ^ x0)]
}

/// At a delivery interrupting `pc`, `sp` with registers `x`: the first
/// argument of the call to issue again when that point is the return of a
/// `RESTART` (`left` is the redirect frame below `sp` as that return left
/// it: the same point, the same registers with EINTR in x0, and its note).
pub fn restarted_x0(left: &SvcRedirectFrameV1, pc: u64, sp: u64, x: &[u64; 31]) -> Option<u64> {
    (left.pc == pc
        && left.sp == sp
        && left.x == *x
        && x[0] == (-EINTR) as u64
        && left.reserved == restart_note(pc, sp, left.reserved[1]))
    .then_some(left.reserved[1])
}

/// Where the handler's frame resumes a call the signal ended (`RESTART`),
/// as `(pc, x0)`: with `SA_RESTART` at the call's `svc` (the instruction
/// before `pc`) with its first argument again, as Linux restarts it;
/// otherwise after it with EINTR.
pub const fn resume_after_handler(sa_flags: u64, pc: u64, x0: u64, restart_x0: u64) -> (u64, u64) {
    if sa_flags & SA_RESTART != 0 {
        (pc.wrapping_sub(4), restart_x0)
    } else {
        (pc, x0)
    }
}

/// Consecutive readiness answers that did not let the transfer move before
/// the wait sleeps a little between armings (a readiness the transfer does
/// not see, as another thread taking the bytes first, never spins).
pub const SPURIOUS_MAX: u32 = 8;

/// Linux's `UIO_MAXIOV`: a longer vector is EINVAL.
pub const VECTOR_MAX: u64 = 1024;

/// readv and writev are the libOS's (stage M): the Kernel moves one buffer
/// at a time (read, write) and the vector is split here. Whether a vector
/// of `count` buffers of `lens` may move at all: Linux checks the whole
/// vector first (more than `VECTOR_MAX` buffers, or more than `isize::MAX`
/// bytes in all, is EINVAL and nothing moves).
pub fn vector_valid(count: u64, lens: impl Iterator<Item = u64>) -> bool {
    if count > VECTOR_MAX {
        return false;
    }
    let mut total: u64 = 0;
    for len in lens {
        match total.checked_add(len) {
            Some(sum) if sum <= isize::MAX as u64 => total = sum,
            _ => return false,
        }
    }
    true
}

/// After one buffer of `want` bytes of a vector answered `ret`, with
/// `total` bytes moved before it: `Ok(total)` to go on with the next
/// buffer, `Err(answer)` for the call's answer. A short part ends the call;
/// an error after a part (a transfer that would block included) returns the
/// part, as the Kernel's split did.
pub const fn vector_next(total: i64, want: u64, ret: i64) -> Result<i64, i64> {
    if ret < 0 {
        return Err(if total > 0 { total } else { ret });
    }
    let total = total + ret;
    if (ret as u64) < want {
        Err(total)
    } else {
        Ok(total)
    }
}

/// Whether the buffer at `next` starts right where the span of `held`
/// bytes at `start` ends: the two move as one transfer (the Kernel's read of
/// an adjacent vector did the same).
pub const fn vector_joins(start: u64, held: u64, next: u64) -> bool {
    matches!(start.checked_add(held), Some(end) if end == next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjacent_buffers_of_a_vector_move_as_one() {
        assert!(vector_joins(0x20000, 4096, 0x21000));
        assert!(!vector_joins(0x20000, 4096, 0x21001));
        assert!(!vector_joins(0x20000, 4096, 0x1f000));
        assert!(!vector_joins(u64::MAX - 1, 2, 0));
    }

    #[test]
    fn a_vector_is_checked_whole_and_split_as_the_kernel_split_it() {
        assert!(vector_valid(0, [].into_iter()));
        assert!(vector_valid(VECTOR_MAX, [1u64; 1024].into_iter()));
        assert!(!vector_valid(VECTOR_MAX + 1, [].into_iter()));
        assert!(!vector_valid(2, [isize::MAX as u64, 1].into_iter()));
        assert!(!vector_valid(2, [u64::MAX, 1].into_iter()));
        assert!(vector_valid(2, [isize::MAX as u64, 0].into_iter()));
        // A whole buffer goes on; a short one or an error ends the call.
        assert_eq!(vector_next(0, 4, 4), Ok(4));
        assert_eq!(vector_next(4, 8, 3), Err(7));
        assert_eq!(vector_next(4, 8, 0), Err(4));
        assert_eq!(vector_next(0, 8, -11), Err(-11));
        assert_eq!(vector_next(4, 8, -11), Err(4));
        // A part, then a transfer that would block: the part.
        let would_block = -(abi::poll_arm::WOULD_BLOCK_V1 as i64);
        assert_eq!(vector_next(5, 8, would_block), Err(5));
    }

    #[test]
    fn transfers_wait_in_the_direction_they_move() {
        for nr in [NR_READ, NR_READV] {
            assert_eq!(wait_events(nr), Some(POLLIN), "nr {nr}");
        }
        for nr in [NR_WRITE, NR_WRITEV] {
            assert_eq!(wait_events(nr), Some(POLLOUT), "nr {nr}");
        }
        // pread64, pwrite64, recvmmsg and every other number: not a transfer
        // the Kernel answers WOULD_BLOCK_V1.
        for nr in [0, 57, 67, 68, 72, 73, 206, 207, 211, 212, 243, 269, 1203] {
            assert_eq!(wait_events(nr), None, "nr {nr}");
        }
    }

    #[test]
    fn the_flags_argument_is_read_from_its_own_register() {
        let x = [3, 0x1000, 0x40, 0x4000, 0, 0];
        assert_eq!(flags_of(NR_SENDTO, &x), 0x4000);
        assert_eq!(flags_of(NR_RECVFROM, &x), 0x4000);
        assert_eq!(flags_of(NR_SENDMMSG, &x), 0x4000);
        assert_eq!(flags_of(NR_SENDMSG, &x), 0x40);
        assert_eq!(flags_of(NR_RECVMSG, &x), 0x40);
        assert_eq!(flags_of(NR_READ, &x), 0);
        assert_eq!(flags_of(NR_WRITEV, &x), 0);
    }

    #[test]
    fn epipe_raises_sigpipe_unless_the_send_says_msg_nosignal() {
        let plain = [3, 0x1000, 8, 0, 0, 0];
        for nr in [NR_WRITE, NR_WRITEV, NR_SENDTO, NR_SENDMMSG] {
            assert!(raises_sigpipe(nr, &plain), "nr {nr}");
        }
        assert!(raises_sigpipe(NR_SENDMSG, &[3, 0x1000, 0, 0, 0, 0]));
        // MSG_NOSIGNAL in the call's own flags argument.
        assert!(!raises_sigpipe(
            NR_SENDTO,
            &[3, 0x1000, 8, MSG_NOSIGNAL, 0, 0]
        ));
        assert!(!raises_sigpipe(
            NR_SENDMMSG,
            &[3, 0x1000, 8, MSG_NOSIGNAL, 0, 0]
        ));
        assert!(!raises_sigpipe(
            NR_SENDMSG,
            &[3, 0x1000, MSG_NOSIGNAL, 0, 0, 0]
        ));
        // write has no flags: whatever sits in x3 says nothing.
        assert!(raises_sigpipe(
            NR_WRITE,
            &[3, 0x1000, 8, MSG_NOSIGNAL, 0, 0]
        ));
        // A receive never raises it.
        for nr in [NR_READ, NR_READV, NR_RECVFROM, NR_RECVMSG, 67, 68] {
            assert!(!raises_sigpipe(nr, &plain), "nr {nr}");
        }
    }

    #[test]
    fn an_interrupted_wait_restarts_only_with_sa_restart_and_nothing_moved() {
        // Nothing moved: the delivery decides. RESTART is Linux's own
        // ERESTARTSYS, which never reaches an application.
        assert_eq!(after_signal(0), RESTART);
        assert_eq!(RESTART, -512);
        // A part already moved is what the call returns, restart or not.
        assert_eq!(after_signal(12), 12);
        let (pc, fd) = (0x40_1004, 5);
        let eintr = (-EINTR) as u64;
        // With SA_RESTART the handler's frame resumes at the svc with the
        // first argument again; without, after it with EINTR.
        assert_eq!(
            resume_after_handler(SA_RESTART, pc, eintr, fd),
            (pc - 4, fd)
        );
        assert_eq!(
            resume_after_handler(SA_RESTART | 0x4, pc, eintr, fd),
            (pc - 4, fd)
        );
        assert_eq!(resume_after_handler(0x4, pc, eintr, fd), (pc, eintr));
    }

    #[test]
    fn only_the_return_of_a_restart_is_restarted_at_its_delivery() {
        let (pc, sp, fd) = (0x40_1004u64, 0x7fff_f000u64, 5u64);
        let mut x = [0u64; 31];
        for (i, v) in x.iter_mut().enumerate() {
            *v = 0x1000 + i as u64;
        }
        x[0] = (-EINTR) as u64;
        x[8] = NR_READ;
        let left = SvcRedirectFrameV1 {
            x,
            sp,
            pc,
            pstate: 0,
            nr: NR_READ,
            reserved: restart_note(pc, sp, fd),
        };
        assert_eq!(restarted_x0(&left, pc, sp, &x), Some(fd));
        // A frame the Kernel wrote and no RESTART returned through (zero
        // words), or a note of another point or call, restarts nothing.
        let fresh = SvcRedirectFrameV1 {
            reserved: [0; 3],
            ..left
        };
        assert_eq!(restarted_x0(&fresh, pc, sp, &x), None);
        assert_eq!(restarted_x0(&left, pc + 4, sp, &x), None);
        assert_eq!(restarted_x0(&left, pc, sp - 16, &x), None);
        let mut other = x;
        other[1] ^= 1;
        assert_eq!(restarted_x0(&left, pc, sp, &other), None);
        // The point returned something else than EINTR.
        let mut done = x;
        done[0] = 3;
        let returned = SvcRedirectFrameV1 { x: done, ..left };
        assert_eq!(restarted_x0(&returned, pc, sp, &done), None);
        // A note whose argument word was changed.
        let mut forged = left;
        forged.reserved[1] = 6;
        assert_eq!(restarted_x0(&forged, pc, sp, &x), None);
    }
}

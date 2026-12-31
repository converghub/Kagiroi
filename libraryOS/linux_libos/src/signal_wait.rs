//! The Linux records of a taken signal (signal migration stage B2-3,
//! `abi::signal_upcall::OP_TAKE_V1`): rt_sigtimedwait's `siginfo_t` and a
//! signalfd read's `struct signalfd_siginfo` (AArch64 layouts). The Kernel
//! reports what it holds of the signal (its number, and a SIGCHLD's child
//! record); the Linux formats are the libOS's.
use abi::signal_upcall::TakenV1;

/// `siginfo_t` and `struct signalfd_siginfo` are 128 bytes each.
pub const SIGINFO_BYTES: usize = 128;
pub const SIGNALFD_SIGINFO_BYTES: usize = 128;
pub const SIGCHLD: u32 = abi::signal_upcall::SIGCHLD;
pub const SI_KERNEL: i32 = 128;
pub const SI_TIMER: i32 = -2;
pub const SI_TKILL: i32 = -6;

/// Only the libOS chooses the Linux cause for an addressed event.
pub fn fields(signo: u32, cause: i32, status: i32) -> (u32, u32) {
    if cause == SI_KERNEL {
        (SI_KERNEL as u32, 0)
    } else if cause == abi::signal_upcall::MEMBER_OFFER_V1 {
        (SI_TKILL as u32, 0)
    } else {
        crate::child_wait::signal_fields(signo, cause, status)
    }
}

fn put(out: &mut [u8; 128], at: usize, value: u32) {
    out[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// `siginfo_t`: si_signo, si_errno, si_code, then the union at 16 (si_pid,
/// si_uid, and for SIGCHLD si_status; si_utime and si_stime stay 0).
pub fn siginfo(taken: &TakenV1) -> [u8; SIGINFO_BYTES] {
    let mut out = [0u8; SIGINFO_BYTES];
    put(&mut out, 0, taken.signo);
    let (code, status) = fields(taken.signo, taken.code, taken.status);
    put(&mut out, 8, code);
    put(&mut out, 16, taken.pid);
    put(&mut out, 20, taken.uid);
    if taken.code == SI_TIMER {
        put(&mut out, 8, SI_TIMER as u32);
        put(&mut out, 24, taken.status as u32);
        put(&mut out, 28, taken.reserved);
    } else if taken.signo == SIGCHLD {
        put(&mut out, 24, status);
    }
    out
}

/// `struct signalfd_siginfo`: ssi_signo, ssi_errno, ssi_code, ssi_pid,
/// ssi_uid at 0..20 and, for SIGCHLD, ssi_status at 40.
pub fn signalfd_siginfo(taken: &TakenV1) -> [u8; SIGNALFD_SIGINFO_BYTES] {
    let mut out = [0u8; SIGNALFD_SIGINFO_BYTES];
    put(&mut out, 0, taken.signo);
    let (code, status) = fields(taken.signo, taken.code, taken.status);
    put(&mut out, 8, code);
    if taken.code == SI_TIMER {
        put(&mut out, 8, SI_TIMER as u32);
        put(&mut out, 24, taken.pid);
        put(&mut out, 32, taken.uid);
        put(&mut out, 44, taken.status as u32);
        put(&mut out, 48, taken.status as u32);
        put(&mut out, 52, taken.reserved);
        return out;
    }
    put(&mut out, 12, taken.pid);
    put(&mut out, 16, taken.uid);
    if taken.signo == SIGCHLD {
        put(&mut out, 40, status);
    }
    out
}

/// rt_sigprocmask's `how` (stage M: the Kernel keeps the mask it delivers
/// by and sets it whole, `abi::signal_upcall::OP_MASK_V1`).
pub const SIG_BLOCK: u64 = 0;
pub const SIG_UNBLOCK: u64 = 1;
pub const SIG_SETMASK: u64 = 2;
/// The one `sigsetsize` of the AArch64 calls.
pub const SIGSET_BYTES: u64 = 8;

/// The mask rt_sigprocmask makes of `current` with `how` and the caller's
/// `set`, or `None` (EINVAL) for another `how`. SIGKILL and SIGSTOP are
/// never blocked: the Kernel drops them from any mask it is given.
pub const fn procmask(how: u64, current: u64, set: u64) -> Option<u64> {
    match how {
        SIG_BLOCK => Some(current | set),
        SIG_UNBLOCK => Some(current & !set),
        SIG_SETMASK => Some(set),
        _ => None,
    }
}

/// rt_sigpending's set: the pending signals (`pending`, the Kernel's facts
/// of the calling thread) that its `mask` blocks, as Linux reports them.
pub const fn pending_blocked(pending: u64, mask: u64) -> u64 {
    pending & mask
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mask_follows_how_and_pending_reports_only_blocked_signals() {
        assert_eq!(procmask(SIG_BLOCK, 0b0101, 0b0011), Some(0b0111));
        assert_eq!(procmask(SIG_UNBLOCK, 0b0101, 0b0011), Some(0b0100));
        assert_eq!(procmask(SIG_SETMASK, 0b0101, 0b0011), Some(0b0011));
        assert_eq!(procmask(3, 0b0101, 0b0011), None);
        assert_eq!(procmask(u64::MAX, 0, 0), None);
        assert_eq!(pending_blocked(0b1100, 0b0110), 0b0100);
        assert_eq!(SIGSET_BYTES, 8);
    }

    fn word(raw: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(raw[at..at + 4].try_into().unwrap())
    }

    #[test]
    fn a_child_record_fills_the_sigchld_fields() {
        let taken = TakenV1 {
            signo: SIGCHLD,
            code: 1,
            pid: 77,
            uid: 1000,
            status: 7,
            reserved: 0,
        };
        let info = siginfo(&taken);
        assert_eq!([word(&info, 0), word(&info, 4), word(&info, 8)], [17, 0, 1]);
        assert_eq!(
            [word(&info, 16), word(&info, 20), word(&info, 24)],
            [77, 1000, 7]
        );
        assert!(info[28..].iter().all(|b| *b == 0));
        let ssi = signalfd_siginfo(&taken);
        assert_eq!(
            [
                word(&ssi, 0),
                word(&ssi, 4),
                word(&ssi, 8),
                word(&ssi, 12),
                word(&ssi, 16)
            ],
            [17, 0, 1, 77, 1000]
        );
        assert_eq!(word(&ssi, 40), 7);
    }

    #[test]
    fn another_signal_is_sent_by_a_user_without_a_status() {
        let taken = TakenV1 {
            signo: 10,
            status: 9,
            ..TakenV1::default()
        };
        let info = siginfo(&taken);
        assert_eq!(
            [word(&info, 0), word(&info, 8), word(&info, 24)],
            [10, 0, 0]
        );
        let ssi = signalfd_siginfo(&taken);
        assert_eq!([word(&ssi, 0), word(&ssi, 8), word(&ssi, 40)], [10, 0, 0]);
    }
}

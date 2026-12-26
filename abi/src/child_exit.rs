//! Child exit records V1 (experimental, process migration stage B5-2).
//!
//! The Kernel keeps what only it has: the full identity of every execution,
//! who its parent is (reparenting included), the ledger of terminal records
//! and the number a parent's PID namespace sees for a child. The meaning of
//! Linux `wait4` and `waitid` (their options, the status word, the
//! `siginfo_t`, the `rusage`, whether and how to wait) is the libOS's.
//!
//! `SYS_EXO_CHILD_EXIT_V1` x0 = `OP_TAKE_V1` takes one terminal record of a
//! child of the calling thread group, once: x1 = which children (`WHICH_*`,
//! the values of Linux `P_ALL`, `P_PID`, `P_PGID` and `P_PIDFD`), x2 = the
//! id as the caller sees it (a number of the caller's own PID namespace, a
//! process group, or a descriptor of the caller's own table; `WHICH_PGID`
//! with 0 is the caller's own group), x3 = flags, x4 = the caller's
//! [`RecordV1`] buffer, x5 = the caller's output the libOS will encode the
//! record into (0: none). Returns 1 with the record written (and taken
//! unless `TAKE_KEEP_V1`), 0 when no record matches yet but a matching child
//! lives, or `ECHILD` when no child matches. Nothing is taken when a record
//! or the destination cannot be written (`EFAULT`).
//!
//! The wait itself is a poll arming (`abi::poll_arm::OP_CHILD_V1`): it
//! enrolls the calling thread on the matching live children, whose terminal
//! records then set `WAKE_BITS_V1` on its WaitSet (583 waits for it).
//!
//! Every operation acts on the calling thread group's own children only and
//! conveys no authority.

/// x0 of `SYS_EXO_CHILD_EXIT_V1`: take one terminal record (see above).
pub const OP_TAKE_V1: u64 = 1;

/// Any child of the calling thread group (Linux `P_ALL`; x2 = 0).
pub const WHICH_ALL_V1: u64 = 0;
/// The child the caller's PID namespace numbers x2 (Linux `P_PID`).
pub const WHICH_PID_V1: u64 = 1;
/// The children in process group x2, 0 for the caller's own (Linux `P_PGID`).
pub const WHICH_PGID_V1: u64 = 2;
/// The child a pidfd of the caller's own table names (Linux `P_PIDFD`).
pub const WHICH_PIDFD_V1: u64 = 3;

/// Leave the record in the ledger (Linux `WNOWAIT`).
pub const TAKE_KEEP_V1: u64 = 1 << 0;
/// Check the destination also when no record is taken (the libOS clears
/// a `siginfo_t` then).
pub const TAKE_CHECK_EMPTY_V1: u64 = 1 << 1;
/// Bits 8..15 of the flags: the destination's length in bytes (1..=128).
pub const TAKE_DEST_SHIFT_V1: u32 = 8;
pub const TAKE_DEST_MAX_V1: u64 = 128;
pub const TAKE_FLAGS_V1: u64 = TAKE_KEEP_V1 | TAKE_CHECK_EMPTY_V1 | (0xff << TAKE_DEST_SHIFT_V1);

/// The child ended by exit with `status` (its exit argument as given).
pub const KIND_EXITED_V1: u32 = 1;
/// The child was ended by signal `status`.
pub const KIND_KILLED_V1: u32 = 2;

/// One terminal record as the caller sees it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RecordV1 {
    /// The child's number in the caller's PID namespace.
    pub pid: u32,
    /// `KIND_EXITED_V1` or `KIND_KILLED_V1`.
    pub kind: u32,
    /// The exit argument, or the signal number.
    pub status: i32,
    pub reserved: u32,
}

pub const RECORD_BYTES_V1: usize = core::mem::size_of::<RecordV1>();
const _: () = assert!(RECORD_BYTES_V1 == 16);

impl RecordV1 {
    pub const fn to_bytes(self) -> [u8; RECORD_BYTES_V1] {
        let mut out = [0u8; RECORD_BYTES_V1];
        let words = [
            self.pid.to_le_bytes(),
            self.kind.to_le_bytes(),
            self.status.to_le_bytes(),
            self.reserved.to_le_bytes(),
        ];
        let mut i = 0;
        while i < 16 {
            out[i] = words[i / 4][i % 4];
            i += 1;
        }
        out
    }
}

/// The shape checks of a take, before any child or descriptor is looked at:
/// the destination length it asks the Kernel to check (0: none).
pub const fn check_take_v1(x: &[u64; 6]) -> Result<usize, isize> {
    use crate::errno::{EFAULT, EINVAL};
    let (which, id, flags, record, dest) = (x[1], x[2], x[3], x[4], x[5]);
    if which > WHICH_PIDFD_V1 || flags & !TAKE_FLAGS_V1 != 0 {
        return Err(EINVAL);
    }
    if (which == WHICH_ALL_V1 && id != 0) || id > i32::MAX as u64 {
        return Err(EINVAL);
    }
    let len = (flags >> TAKE_DEST_SHIFT_V1) & 0xff;
    if len > TAKE_DEST_MAX_V1 || (len == 0) != (dest == 0) {
        return Err(EINVAL);
    }
    if flags & TAKE_CHECK_EMPTY_V1 != 0 && len == 0 {
        return Err(EINVAL);
    }
    if record == 0 {
        return Err(EFAULT);
    }
    Ok(len as usize)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn take(which: u64, id: u64, flags: u64, record: u64, dest: u64) -> [u64; 6] {
        [OP_TAKE_V1, which, id, flags, record, dest]
    }

    #[test]
    fn a_take_names_its_children_and_destination_exactly() {
        let word = 4 << TAKE_DEST_SHIFT_V1;
        let info = (128 << TAKE_DEST_SHIFT_V1) | TAKE_CHECK_EMPTY_V1;
        assert_eq!(check_take_v1(&take(WHICH_ALL_V1, 0, 0, 0x1000, 0)), Ok(0));
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 7, word, 0x1000, 0x2000)),
            Ok(4)
        );
        assert_eq!(
            check_take_v1(&take(
                WHICH_PIDFD_V1,
                3,
                info | TAKE_KEEP_V1,
                0x1000,
                0x2000
            )),
            Ok(128)
        );
        // P_ALL takes no id; an unknown kind of child, flag or length is EINVAL.
        assert_eq!(
            check_take_v1(&take(WHICH_ALL_V1, 1, 0, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(4, 0, 0, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 1, 1 << 2, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(
                WHICH_PID_V1,
                1,
                129 << TAKE_DEST_SHIFT_V1,
                0x1000,
                0x2000
            )),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, u64::from(u32::MAX), 0, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        // A length without a destination, a destination without a length,
        // and a check of an empty take without a destination.
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 1, word, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 1, 0, 0x1000, 0x2000)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 1, TAKE_CHECK_EMPTY_V1, 0x1000, 0)),
            Err(crate::errno::EINVAL)
        );
        assert_eq!(
            check_take_v1(&take(WHICH_PID_V1, 1, 0, 0, 0)),
            Err(crate::errno::EFAULT)
        );
    }
}

//! The three futex mechanisms the Kernel keeps for the Linux personality
//! (stage M, futex): compare-and-enroll, wake and compare-and-requeue. Each is a Linux
//! futex call (number 98) in one fixed form, so a Linux syscall filter
//! judges it as the call it is.
//!
//! - wait: `FUTEX_WAIT_BITSET`; x2 = the expected value, x3 = an absolute
//!   `CLOCK_MONOTONIC` timespec (or 0: no deadline), x5 = the mask (not 0).
//!   A successful arm returns the snapshotted deadline in four-nanosecond
//!   units (rounded up) or zero for no deadline. The libOS waits on
//!   `WAITSET_FUTEX` and withdraws
//!   its enrollment with `poll_arm::OP_FUTEX_DISARM_V1`.
//! - wake: `FUTEX_WAKE_BITSET`; x2 = how many, x5 = the mask (not 0). A
//!   waiter whose mask has no bit of it stays.
//! - compare-and-requeue: `FUTEX_CMP_REQUEUE`; x2 = how many to wake, x3 =
//!   how many to move, x4 = the second word, x5 = the value the first word
//!   must hold. The comparison and the move are one step under the Kernel's
//!   futex lock.
//!
//! `PRIVATE` keys the word by the caller's thread group. Every other
//! operation, flag, clock and the relative-to-absolute conversion are the
//! libOS's (`libraryOS/linux_libos`).

/// Linux futex operation numbers of the three forms.
pub const OP_CMP_REQUEUE: u32 = 4;
pub const OP_WAIT: u32 = 9;
pub const OP_WAKE: u32 = 10;
/// `FUTEX_PRIVATE_FLAG`.
pub const PRIVATE: u32 = 128;
/// `FUTEX_BITSET_MATCH_ANY`.
pub const MATCH_ANY: u32 = u32::MAX;

const DEADLINE_UNIT_NS: u64 = 4;

/// Keep the entire saturated u64 time range in a nonnegative syscall result.
pub const fn encode_wait_deadline_ns(deadline: u64) -> u64 {
    deadline.div_ceil(DEADLINE_UNIT_NS)
}

/// Decode a successful arm. Unit zero denotes an indefinite wait.
pub const fn decode_wait_deadline_ns(units: u64) -> Option<u64> {
    if units == 0 {
        None
    } else {
        Some(units.saturating_mul(DEADLINE_UNIT_NS))
    }
}

/// One of the three forms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mechanism {
    Wait,
    Wake,
    CmpRequeue,
}

/// The form of a futex call and whether it is private; `None` for any other
/// operation or flag (EINVAL).
pub const fn mechanism(op: u32) -> Option<(Mechanism, bool)> {
    let private = op & PRIVATE != 0;
    match op & !PRIVATE {
        OP_WAIT => Some((Mechanism::Wait, private)),
        OP_WAKE => Some((Mechanism::Wake, private)),
        OP_CMP_REQUEUE => Some((Mechanism::CmpRequeue, private)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadline_return_rounds_up_without_entering_the_errno_range() {
        assert_eq!(decode_wait_deadline_ns(0), None);
        for deadline in [1, 4, 5, i64::MAX as u64, 1 << 63, u64::MAX - 1, u64::MAX] {
            let units = encode_wait_deadline_ns(deadline);
            assert!((1..=i64::MAX as u64).contains(&units));
            let decoded = decode_wait_deadline_ns(units).unwrap();
            assert!((deadline..=deadline.saturating_add(3)).contains(&decoded));
        }
        assert_eq!(
            decode_wait_deadline_ns(encode_wait_deadline_ns(u64::MAX)),
            Some(u64::MAX)
        );
    }

    #[test]
    fn only_the_three_forms_with_or_without_private_are_mechanisms() {
        assert_eq!(mechanism(9), Some((Mechanism::Wait, false)));
        assert_eq!(mechanism(9 | 128), Some((Mechanism::Wait, true)));
        assert_eq!(mechanism(10 | 128), Some((Mechanism::Wake, true)));
        assert_eq!(mechanism(4), Some((Mechanism::CmpRequeue, false)));
        // FUTEX_WAIT, FUTEX_WAKE, FUTEX_REQUEUE, FUTEX_WAKE_OP, the PI
        // operations and FUTEX_CLOCK_REALTIME are the libOS's.
        for op in [
            0,
            1,
            3,
            5,
            6,
            7,
            8,
            11,
            12,
            13,
            128,
            129,
            9 | 256,
            10 | 256,
            4 | 512,
        ] {
            assert_eq!(mechanism(op), None, "{op}");
        }
    }
}

/// The only unflagged form that may be narrowed to a private word.
pub fn join_form((kind, private): (Mechanism, bool), mask: u32) -> bool {
    !private && kind == Mechanism::Wait && mask == MATCH_ANY
}

pub fn is_shared_match_any_wait_bitset(operation: u32, bitset: u32) -> bool {
    mechanism(operation).is_some_and(|form| join_form(form, bitset))
}

#[cfg(test)]
mod wait_form_tests {
    #[test]
    fn join_wait_uses_only_the_unflagged_wait_mechanism_with_any_mask() {
        assert!(super::is_shared_match_any_wait_bitset(9, u32::MAX));
        // The libOS converts FUTEX_CLOCK_REALTIME before the Kernel sees it.
        for op in [0, 1, 4, 5, 10, 137, 265, 266, 521] {
            assert!(!super::is_shared_match_any_wait_bitset(op, u32::MAX));
        }
        for bits in [0, 1, u32::MAX - 1] {
            assert!(!super::is_shared_match_any_wait_bitset(9, bits));
        }
    }
}

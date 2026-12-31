//! Linux futex operations over the Kernel's three mechanisms (stage M,
//! futex; `image/futex.rs`, `abi::linux_futex`): the rules, tested on the
//! host.
//!
//! The Kernel keeps enrollment (word, expected value, mask, absolute monotonic
//! deadline), wake (word, count, mask) and compare-and-requeue. Every
//! operation is decoded here: `FUTEX_WAIT` is a wait with any mask and a
//! deadline the libOS computes from its relative timeout,
//! `FUTEX_WAIT_BITSET` with `FUTEX_CLOCK_REALTIME` a wait whose wall-clock
//! deadline the libOS moves to the monotonic clock, `FUTEX_WAKE` a wake with
//! any mask, `FUTEX_REQUEUE` a compare-and-requeue against the value the
//! libOS has just read (again while the word changes), and `FUTEX_WAKE_OP`
//! the libOS's own atomic change of the second word followed by one or two
//! wakes. The PI operations and every other operation are EINVAL, as the
//! Kernel answered; `FUTEX_CLOCK_REALTIME` on an operation without a
//! deadline is ENOSYS, as in Linux.

pub const FUTEX_WAIT: u32 = 0;
pub const FUTEX_WAKE: u32 = 1;
pub const FUTEX_REQUEUE: u32 = 3;
pub const FUTEX_CMP_REQUEUE: u32 = 4;
pub const FUTEX_WAKE_OP: u32 = 5;
pub const FUTEX_WAIT_BITSET: u32 = 9;
pub const FUTEX_WAKE_BITSET: u32 = 10;
pub const FUTEX_PRIVATE_FLAG: u32 = 128;
pub const FUTEX_CLOCK_REALTIME: u32 = 256;

const EINVAL: i64 = 22;
const ENOSYS: i64 = 38;

/// The deadline of a wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deadline {
    /// No deadline (a null timeout).
    None,
    /// A timeout relative to now (`FUTEX_WAIT`).
    Relative,
    /// An absolute monotonic time, supplied to the enrollment as given.
    Monotonic,
    /// An absolute wall-clock time.
    Wall,
}

/// One futex call, decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Wait {
        mask: u32,
        deadline: Deadline,
    },
    Wake {
        mask: u32,
    },
    /// Wake `val`, move up to x3 to the second word, after comparing the
    /// first word with `expected` (none: the value just read).
    Requeue {
        expected: Option<u32>,
    },
    WakeOp,
}

/// Decode `op` (with the timeout pointer `timeout` and the third value
/// `val3`); the error is a negative errno.
pub const fn decode(op: u32, timeout: u64, val3: u32) -> Result<(Call, bool), i64> {
    let private = op & FUTEX_PRIVATE_FLAG != 0;
    let realtime = op & FUTEX_CLOCK_REALTIME != 0;
    let cmd = op & !(FUTEX_PRIVATE_FLAG | FUTEX_CLOCK_REALTIME);
    if realtime && cmd != FUTEX_WAIT && cmd != FUTEX_WAIT_BITSET {
        return Err(-ENOSYS);
    }
    let call = match cmd {
        FUTEX_WAIT => Call::Wait {
            mask: u32::MAX,
            deadline: if timeout == 0 {
                Deadline::None
            } else {
                Deadline::Relative
            },
        },
        FUTEX_WAIT_BITSET if val3 != 0 => Call::Wait {
            mask: val3,
            deadline: if timeout == 0 {
                Deadline::None
            } else if realtime {
                Deadline::Wall
            } else {
                Deadline::Monotonic
            },
        },
        FUTEX_WAKE => Call::Wake { mask: u32::MAX },
        FUTEX_WAKE_BITSET if val3 != 0 => Call::Wake { mask: val3 },
        FUTEX_REQUEUE => Call::Requeue { expected: None },
        FUTEX_CMP_REQUEUE => Call::Requeue {
            expected: Some(val3),
        },
        FUTEX_WAKE_OP => Call::WakeOp,
        _ => return Err(-EINVAL),
    };
    Ok((call, private))
}

const fn sign_extend_12(raw: u32) -> i32 {
    let raw = raw & 0x0fff;
    if raw & 0x0800 != 0 {
        (raw | 0xffff_f000) as i32
    } else {
        raw as i32
    }
}

/// `FUTEX_WAKE_OP`'s change of the second word: its new value from `old`,
/// and whether the comparison of `old` holds (the second wake). EINVAL for
/// an unknown operation, comparison or shift.
pub const fn wake_op(old: u32, encoded: u32) -> Result<(u32, bool), i64> {
    const OPARG_SHIFT: u32 = 8;
    let op_field = (encoded >> 28) & 0x0f;
    let cmp = (encoded >> 24) & 0x0f;
    let raw_oparg = (encoded >> 12) & 0x0fff;
    let oparg = if op_field & OPARG_SHIFT != 0 {
        if raw_oparg >= 32 {
            return Err(-EINVAL);
        }
        1u32 << raw_oparg
    } else {
        sign_extend_12(raw_oparg) as u32
    };
    let next = match op_field & !OPARG_SHIFT {
        0 => oparg,
        1 => old.wrapping_add(oparg),
        2 => old | oparg,
        3 => old & !oparg,
        4 => old ^ oparg,
        _ => return Err(-EINVAL),
    };
    let old = old as i32;
    let cmparg = sign_extend_12(encoded);
    let holds = match cmp {
        0 => old == cmparg,
        1 => old != cmparg,
        2 => old < cmparg,
        3 => old <= cmparg,
        4 => old > cmparg,
        5 => old >= cmparg,
        _ => return Err(-EINVAL),
    };
    Ok((next, holds))
}

/// The kernel withdraws the enrollment under the same lock as wake and
/// requeue. Once a peer has consumed its wake budget on this waiter, a
/// concurrent interrupt must not make it restart on an unchanged word.
pub const fn finish_wait(result: i64, disarmed: i64) -> i64 {
    if disarmed == 1
        && (result == -(abi::errno::ETIMEDOUT as i64) || result == -(abi::errno::EINTR as i64))
    {
        0
    } else {
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_already_published_wake_wins_over_interrupt_and_expiry_only() {
        for pending in [-22, 0, 1, 2] {
            for result in [-(abi::errno::EINTR as i64), -(abi::errno::ETIMEDOUT as i64)] {
                let expected = if pending == 1 { 0 } else { result };
                assert_eq!(finish_wait(result, pending), expected);
            }
            for result in [0, -11, -14, -22] {
                assert_eq!(finish_wait(result, pending), result);
            }
        }
    }

    #[test]
    fn every_operation_decodes_to_one_call_and_the_rest_are_errors() {
        assert_eq!(
            decode(FUTEX_WAIT | FUTEX_PRIVATE_FLAG, 0, 0),
            Ok((
                Call::Wait {
                    mask: u32::MAX,
                    deadline: Deadline::None
                },
                true
            ))
        );
        assert_eq!(
            decode(FUTEX_WAIT, 0x1000, 0),
            Ok((
                Call::Wait {
                    mask: u32::MAX,
                    deadline: Deadline::Relative
                },
                false
            ))
        );
        // FUTEX_WAIT with FUTEX_CLOCK_REALTIME stays a relative timeout.
        assert_eq!(
            decode(FUTEX_WAIT | FUTEX_CLOCK_REALTIME, 0x1000, 0)
                .unwrap()
                .0,
            Call::Wait {
                mask: u32::MAX,
                deadline: Deadline::Relative
            }
        );
        assert_eq!(
            decode(FUTEX_WAIT_BITSET, 0x1000, 6).unwrap().0,
            Call::Wait {
                mask: 6,
                deadline: Deadline::Monotonic
            }
        );
        assert_eq!(
            decode(FUTEX_WAIT_BITSET | FUTEX_CLOCK_REALTIME, 0x1000, u32::MAX)
                .unwrap()
                .0,
            Call::Wait {
                mask: u32::MAX,
                deadline: Deadline::Wall
            }
        );
        assert_eq!(
            decode(FUTEX_WAKE, 0, 0).unwrap().0,
            Call::Wake { mask: u32::MAX }
        );
        assert_eq!(
            decode(FUTEX_WAKE_BITSET, 0, 2).unwrap().0,
            Call::Wake { mask: 2 }
        );
        assert_eq!(
            decode(FUTEX_REQUEUE, 0, 0).unwrap().0,
            Call::Requeue { expected: None }
        );
        assert_eq!(
            decode(FUTEX_CMP_REQUEUE, 0, 7).unwrap().0,
            Call::Requeue { expected: Some(7) }
        );
        assert_eq!(decode(FUTEX_WAKE_OP, 0, 0).unwrap().0, Call::WakeOp);
        // A zero mask, the PI operations and unknown ones are EINVAL.
        for op in [9, 10, 6, 7, 8, 11, 12, 13, 2, 14, 127] {
            assert_eq!(decode(op, 0, 0), Err(-EINVAL), "{op}");
        }
        // FUTEX_CLOCK_REALTIME without a deadline is ENOSYS.
        for op in [
            FUTEX_WAKE,
            FUTEX_REQUEUE,
            FUTEX_CMP_REQUEUE,
            FUTEX_WAKE_OP,
            FUTEX_WAKE_BITSET,
        ] {
            assert_eq!(
                decode(op | FUTEX_CLOCK_REALTIME, 0, 1),
                Err(-ENOSYS),
                "{op}"
            );
        }
    }

    #[test]
    fn wake_op_changes_and_compares_as_linux_encodes_it() {
        // FUTEX_OP(op, oparg, cmp, cmparg)
        let enc = |op: u32, oparg: u32, cmp: u32, cmparg: u32| {
            (op << 28) | (cmp << 24) | ((oparg & 0xfff) << 12) | (cmparg & 0xfff)
        };
        assert_eq!(wake_op(5, enc(0, 9, 0, 5)), Ok((9, true)));
        assert_eq!(wake_op(5, enc(1, 2, 1, 5)), Ok((7, false)));
        assert_eq!(wake_op(0b100, enc(2, 0b001, 2, 5)), Ok((0b101, true)));
        assert_eq!(wake_op(0b111, enc(3, 0b010, 3, 7)), Ok((0b101, true)));
        assert_eq!(wake_op(0b110, enc(4, 0b011, 4, 7)), Ok((0b101, false)));
        // A negative argument is sign-extended; the shift form is 1 << oparg.
        assert_eq!(wake_op(1, enc(1, 0xfff, 5, 0xfff)), Ok((0, true)));
        assert_eq!(wake_op(0, enc(8, 4, 0, 0)), Ok((16, true)));
        assert_eq!(wake_op(0, enc(8 | 2, 31, 0, 0)), Ok((1 << 31, true)));
        assert_eq!(wake_op(0, enc(8, 32, 0, 0)), Err(-EINVAL));
        assert_eq!(wake_op(0, enc(5, 0, 0, 0)), Err(-EINVAL));
        assert_eq!(wake_op(0, enc(0, 0, 6, 0)), Err(-EINVAL));
    }
}

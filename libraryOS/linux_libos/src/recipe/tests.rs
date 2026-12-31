use super::*;

fn full() -> Program {
    Program::decode(b"v1:010203016f060163000000").unwrap()
}

#[test]
fn complete_or_disabled() {
    let valid = b"v1:010203016f060163000000";
    for n in 0..valid.len() {
        assert!(Program::decode(&valid[..n]).is_none());
    }
    for value in [
        "v2:010203016f060163000000",
        "v1:010203016f0601630000000",
        "v1:010203016F060163000000",
        "v1:040203016f060163000000",
        "v1:010200016f060163000000",
        "v1:010203046f060163000000",
        "v1:010203016f860163000000",
        "v1:010203016f066364000000",
        "v1:010203016f0602630000000",
        "v1:010203016f066301000000",
        "v1:010203016f060063000000",
        "v1:0102030100000163000000",
    ] {
        assert!(Program::decode(value.as_bytes()).is_none(), "{value}");
    }
    assert_eq!(
        Program::decode(b"v1:0000000000000000000000"),
        Some(Program::default())
    );
    assert_eq!(Program::default().priority(1, false), -38);
    for nr in 0..512 {
        assert_eq!(owns(nr), CALLS.contains(&nr));
        if owns(nr) {
            assert!(!crate::recovery::permits(nr, 0, 0, 0, 0));
        }
    }
}

#[test]
fn priority_uses_both_masks_and_the_linux_int_argument() {
    for policy in (0..32).chain([u32::MAX, 1 << 31]) {
        let expected = match policy {
            0 | 3 | 5 | 6 => (0, 0),
            1 | 2 => (1, 99),
            _ => (-22, -22),
        };
        assert_eq!(
            (
                full().priority(policy, false),
                full().priority(policy, true)
            ),
            expected
        );
    }
}

fn op(index: u16, delta: i16) -> Entry {
    Entry {
        index,
        delta,
        flags: 0,
    }
}

#[test]
fn comparisons_signed_limits_and_independence_of_fields() {
    for n in 0..WIDTH {
        for value in [0, 1, 5, LIMIT - 1, LIMIT] {
            let old = replace(0x0abc_def0_1234_5678, n, value);
            for delta in [i16::MIN, -32767, -2, -1, 0, 1, 2, i16::MAX] {
                let next = i32::from(value) + i32::from(delta);
                let got = full().evaluate(old, &[op(n as u16, delta)]);
                if (delta == 0 && value != 0) || next < 0 {
                    assert_eq!(
                        got,
                        Ok(Outcome::Wait {
                            index: n,
                            zero: delta == 0
                        })
                    );
                } else if next > i32::from(LIMIT) {
                    assert_eq!(got, Err(-34));
                } else {
                    let Outcome::Publish(word) = got.unwrap() else {
                        panic!("expected publication")
                    };
                    assert_eq!(super::value(word, n), next as u16);
                    assert_eq!(replace(word, n, value), old);
                }
            }
        }
    }
}

#[test]
fn whole_operation_or_none() {
    let old = replace(0, 0, 3);
    let take = op(0, -3);
    let mut need = op(1, -1);
    assert_eq!(
        full().evaluate(old, &[take, need]),
        Ok(Outcome::Wait {
            index: 1,
            zero: false
        })
    );
    need.flags = NOWAIT;
    assert_eq!(full().evaluate(old, &[take, need]), Err(-11));
    assert_eq!(
        full().evaluate(old, &[op(0, 1), op(0, -4), op(0, 0)]),
        Ok(Outcome::Publish(0))
    );
    assert_eq!(
        full().evaluate(old, &[take, op(1, 32767), op(1, 1)]),
        Err(-34)
    );
    assert_eq!(full().evaluate(old, &[take, op(4, 1)]), Err(-27));
    assert_eq!(Program::default().evaluate(old, &[take]), Err(-38));
    assert_eq!(old, 3);
}

#[test]
fn no_named_objects_or_undo_or_out_of_range_counters() {
    assert_eq!(private(1, 0o1600), Err(-95));
    assert_eq!(private(0, 0o5600), Err(-95));
    assert_eq!(private(0, 0o3600), Ok(READ | WRITE));
    assert_eq!(Entry::parse(&[1, 0, 1, 0, 0, 0], 1), Err(-27));
    assert_eq!(Entry::parse(&[1, 0, 1, 0, 0, 16], 2), Err(-95));
    assert_eq!(Entry::parse(&[0, 0, 255, 255, 0, 0], 1), Ok(op(0, -1)));
}

#[test]
fn slot_reuse_never_aliases_an_earlier_handle() {
    for slots in [32, 64] {
        for n in 0..slots {
            let mut id = 0;
            for _ in 0..128 {
                let next = next_id(id, n, slots).unwrap();
                assert!(next > id);
                assert_eq!((next as usize - 1) % slots, n);
                id = next;
            }
        }
    }
    assert_eq!(next_id(i32::MAX as u32, 0, 32), None);
    assert_eq!(next_id(0, 32, 32), None);
}

#[test]
fn limits_are_bounded_and_disabled_independently() {
    assert_eq!(full().nofile(), None);
    let p = Program::decode(b"v1:00000000000000000a0c03").unwrap();
    assert_eq!(p.nofile(), Some([1024, 4096]));
    assert_eq!(p.timer_clocks(), 3);
    for code in ["000c03", "070c03", "0d0c03", "0a1503", "0a0c04"] {
        assert!(Program::decode(format!("v1:0000000000000000{code}").as_bytes()).is_none());
    }
}

#[test]
fn opt_in_features_are_independent() {
    for i in 0..=255 {
        let code = format!("v1:{i:02x}00000000000000000000");
        let parsed = Program::decode(code.as_bytes());
        assert_eq!(parsed.is_some(), i <= 3);
        if let Some(p) = parsed {
            assert_eq!(p.aliases, i & 1 != 0);
            assert_eq!(p.lowest, i & 2 != 0);
        }
    }
}

#[test]
fn stream_and_identity_families_require_version_four_and_preserve_earlier_rules() {
    for flags in 0u8..=255 {
        for clocks in 0u8..=4 {
            let text = format!("v4:{flags:02x}000000000000000000{clocks:02x}");
            let parsed = Program::decode(text.as_bytes());
            let valid = flags & 0xc0 != 0
                && flags & 8 == 0
                && (flags & 32 == 0 || flags & 20 == 20)
                && clocks <= 3
                && (flags & 4 == 0 || clocks != 0);
            assert_eq!(parsed.is_some(), valid, "{text}");
            if let Some(p) = parsed {
                assert_eq!(p.streams, flags & 64 != 0);
                assert_eq!(p.same_ids, flags & 128 != 0);
                assert_eq!(p.real, flags & 32 != 0);
                assert_eq!(p.origins, flags & 16 != 0);
                for prefix in ["v1", "v2", "v3"] {
                    assert!(Program::decode(text.replace("v4", prefix).as_bytes()).is_none());
                }
            }
        }
    }
}

#[test]
fn timer_deadlines_cross_periods_without_drift() {
    for absolute in [true, false] {
        assert_eq!(Deadline::set(101, 0, 11, absolute), Deadline::DISARMED);
    }
    let once = Deadline::set(101, 7, 0, false);
    assert_eq!(once.left(103), 5);
    assert_eq!(once.left(108), 0);
    let cycle = Deadline::set(101, 108, 11, true);
    assert_eq!(cycle.left(107), 1);
    assert_eq!(cycle.left(108), 11);
    assert_eq!(cycle.left(129), 1);
    assert_eq!(cycle.left(110131), 10);
    assert_eq!(cycle.stopped(127, true), Deadline::DISARMED);
    let end = cycle.stopped(127, false);
    assert_eq!(end.interval, 0);
    assert_eq!(end.left(127), 3);
    assert_eq!(end.left(129), 1);
    assert_eq!(end.left(130), 0);
    assert_eq!(once.stopped(110, false), Deadline::DISARMED);
}

#[test]
fn counters_require_a_clock_and_survive_period_overrun() {
    assert!(Program::decode(b"v1:0400000000000000000000").is_none());
    assert!(
        Program::decode(b"v1:0400000000000000000001")
            .unwrap()
            .notifications
    );
    assert!(
        !Program::decode(b"v1:0000000000000000000001")
            .unwrap()
            .notifications
    );
    assert!(Program::decode(b"v1:0800000000000000000003").is_none());
    let d = Deadline::set(0, 7, 5, false);
    assert_eq!(d.delivered(6), None);
    assert_eq!(
        d.delivered(7),
        Some((
            Deadline {
                first: 12,
                interval: 5
            },
            0
        ))
    );
    assert_eq!(
        d.delivered(22),
        Some((
            Deadline {
                first: 27,
                interval: 5
            },
            3
        ))
    );
    assert_eq!(d.delivered(26), d.delivered(22));
    assert_eq!(
        d.delivered(u64::MAX),
        Some((Deadline::DISARMED, i32::MAX as u32))
    );
    assert_eq!(Deadline::DISARMED.delivered(u64::MAX), None);
    assert_eq!(
        Deadline::set(0, 1, 0, false).delivered(100),
        Some((Deadline::DISARMED, 0))
    );
}

#[test]
fn a_claim_before_rearm_or_disarm_cannot_advance_a_new_schedule() {
    let mut arms = Arms::EMPTY;
    assert_eq!(arms.next(0), None);
    let original = arms.next(41).unwrap();
    arms.published(original, 0);
    assert_eq!(arms.classify(41, original), Some(ClaimedArm::Current));
    // The consumer already won the kernel claim. Its cookie arrives
    // in the handler after a different thread has stopped the timer.
    arms.published(0, 0);
    assert_eq!(arms.classify(41, original), Some(ClaimedArm::Replaced));
    let replacement = arms.next(41).unwrap();
    assert_ne!(original, replacement);
    arms.published(replacement, 0);
    let third = arms.next(41).unwrap();
    arms.published(third, 1);
    let snapshot = arms;
    assert_eq!(arms.classify(41, original), Some(ClaimedArm::Replaced));
    assert_eq!(arms.classify(41, replacement), Some(ClaimedArm::Retained));
    assert_eq!(arms.classify(41, third), Some(ClaimedArm::Current));
    assert_eq!(arms.classify(41, third + 1), None);
    assert_eq!(arms.classify(41, 41 << 32), None);
    assert_eq!(arms.classify(42, original), None);
    assert_eq!(arms.classify(0, 0), None);
    assert_eq!(arms, snapshot);
    arms.published(0, 2);
    assert_eq!(arms.classify(41, replacement), Some(ClaimedArm::Retained));
    let full = Arms {
        last: u32::MAX,
        ..arms
    };
    assert_eq!(full.next(41), None);
}

#[test]
fn event_origins_are_independent_of_counter_notifications() {
    for flags in 0..=255u8 {
        let ver = if flags & 0x10 == 0 { 1 } else { 2 };
        let text = format!("v{ver}:{flags:02x}00000000000000000003");
        let other = format!("v{}:{flags:02x}00000000000000000003", 3 - ver);
        assert!(Program::decode(other.as_bytes()).is_none());
        let program = Program::decode(text.as_bytes());
        assert_eq!(program.is_some(), flags & !0x17 == 0);
        if let Some(p) = program {
            assert_eq!(p.origins, flags & 0x10 != 0);
            assert_eq!(p.notifications, flags & 4 != 0);
            assert_eq!(p.lowest, flags & 2 != 0);
            assert_eq!(p.aliases, flags & 1 != 0);
        }
    }
    assert!(
        Program::decode(b"v2:1000000000000000000000")
            .unwrap()
            .origins
    );
}

#[test]
fn interval_requires_a_versioned_recipe_with_a_notification_route() {
    let p = Program::decode(b"v3:3400000000000000000002").unwrap();
    assert!(p.real && p.notifications && p.origins);
    for text in [
        "v1:2400000000000000000002",
        "v2:3400000000000000000002",
        "v3:1400000000000000000002",
        "v3:2000000000000000000002",
        "v3:2400000000000000000000",
        "v3:2400000000000000000002",
        "v3:3000000000000000000002",
        "v3:3400000000000000000000",
        "v3:6400000000000000000002",
    ] {
        assert!(Program::decode(text.as_bytes()).is_none(), "{text}");
    }
    assert!(!Program::decode(b"v2:1400000000000000000002").unwrap().real);
}

#[test]
fn interval_validates_both_times_and_keeps_a_masked_expiry_at_zero() {
    let tv = |values: [i64; 4]| -> [u8; 32] {
        let mut wire = [0; 32];
        for (chunk, word) in wire.chunks_exact_mut(8).zip(values) {
            chunk.copy_from_slice(&word.to_le_bytes());
        }
        wire
    };
    for i in 0..4 {
        for bad in [-1, if i & 1 == 0 { i64::MIN } else { 1_000_000 }] {
            let mut values = [0; 4];
            values[i] = bad;
            assert!(RealInterval::decode(&tv(values)).is_none());
        }
    }
    assert_eq!(
        RealInterval::decode(&tv([i64::MAX, 1, 0, 0]))
            .unwrap()
            .interval,
        i64::MAX as u64
    );
    let edge = i64::MAX / 1_000_000_000;
    let params = RealInterval::decode(&tv([edge, 0, edge - 1, 999_999])).unwrap();
    assert_eq!(params.interval, i64::MAX as u64);
    assert_eq!(params.initial, (edge as u64 * 1_000_000_000) - 1_000);
    assert_eq!(params.arm(1_000_000_000).first, i64::MAX as u64);
    let value = tv([1, 999_999, 0, 9]);
    let params = RealInterval::decode(&value).unwrap();
    let spec = params.arm(100);
    assert_eq!(RealInterval::encode(spec, 100), value);
    assert_eq!(RealInterval::encode(spec, 101), tv([1, 999_999, 0, 8]));
    let late = spec.first + 5 * spec.interval;
    assert_eq!(RealInterval::encode(spec, late), tv([1, 999_999, 0, 0]));
    let (resumed, extra) = spec.delivered(late).unwrap();
    assert_eq!(extra, 5);
    assert_eq!(
        RealInterval::encode(resumed, late),
        tv([1, 999_999, 1, 999_999])
    );
    let stopped = Deadline::set(late, 0, spec.interval, false);
    assert_eq!(RealInterval::encode(stopped, late), [0; 32]);
}

#[test]
fn real_interval_cause_is_identical_in_wait_fd_and_handler_input() {
    use crate::signal_wait::{SI_KERNEL, fields, siginfo, signalfd_siginfo};
    let taken = abi::signal_upcall::TakenV1 {
        signo: 14,
        code: SI_KERNEL,
        ..Default::default()
    };
    let mut expected = [0; 128];
    expected[0] = 14;
    expected[8] = 128;
    assert_eq!(fields(14, SI_KERNEL, 0), (128, 0));
    assert_eq!(siginfo(&taken), expected);
    assert_eq!(signalfd_siginfo(&taken), expected);
}

#[test]
fn semaphore_totals_name_the_limits_a_set_and_a_call_have() {
    let words = |used| {
        let bytes = seminfo(64, used);
        core::array::from_fn::<i32, 10, _>(|i| {
            i32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
        })
    };
    let limits = [256, 64, 256, 256, 4, 16, 16, 20, 32767, 32767];
    assert_eq!(words(None), limits);
    let mut used = limits;
    [used[7], used[9]] = [3, 7];
    assert_eq!(words(Some([3, 7])), used);
}

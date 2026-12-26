//! Linux clocks over the Kernel's facts (stage M, clocks; `image/clock.rs`):
//! the rules, tested on the host.
//!
//! The Kernel returns facts only: the counters EL0 reads itself, whether its
//! monotonic counter is the virtual one, the boot's wall-clock base and the
//! CPU time it charged to the calling thread and its thread group
//! (`abi::self_resource_facts`, 675). The clock ids, their sources, the
//! resolution and the conversions to a `timespec` are the libOS's:
//!
//! - the wall clocks (`CLOCK_REALTIME`, its coarse and alarm forms and
//!   `CLOCK_TAI`, whose offset is zero here) are the base plus the physical
//!   counter, as the vDSO counts them; a boot without a base reports the
//!   physical counter alone, as the Kernel did;
//! - the monotonic clocks (`CLOCK_MONOTONIC`, raw, coarse, `CLOCK_BOOTTIME`
//!   and its alarm form) are the Kernel's monotonic counter;
//! - `CLOCK_PROCESS_CPUTIME_ID` and `CLOCK_THREAD_CPUTIME_ID` are the CPU
//!   time charged to the thread group and to the thread (the Kernel answered
//!   both with its monotonic counter before).
//!
//! Every clock reports a resolution of 1 ns, as the Kernel did. Another id
//! (and the CPU clocks of other tasks, negative ids) is EINVAL.

pub const CLOCK_REALTIME: u64 = 0;
pub const CLOCK_MONOTONIC: u64 = 1;
pub const CLOCK_PROCESS_CPUTIME_ID: u64 = 2;
pub const CLOCK_THREAD_CPUTIME_ID: u64 = 3;
pub const CLOCK_MONOTONIC_RAW: u64 = 4;
pub const CLOCK_REALTIME_COARSE: u64 = 5;
pub const CLOCK_MONOTONIC_COARSE: u64 = 6;
pub const CLOCK_BOOTTIME: u64 = 7;
pub const CLOCK_REALTIME_ALARM: u64 = 8;
pub const CLOCK_BOOTTIME_ALARM: u64 = 9;
pub const CLOCK_TAI: u64 = 11;
/// The resolution every clock reports.
pub const RESOLUTION_NS: i64 = 1;

/// Where a clock's time comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Wall,
    Monotonic,
    GroupCpu,
    ThreadCpu,
}

pub const fn source(clock: u64) -> Option<Source> {
    match clock {
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE | CLOCK_REALTIME_ALARM | CLOCK_TAI => {
            Some(Source::Wall)
        }
        CLOCK_MONOTONIC
        | CLOCK_MONOTONIC_RAW
        | CLOCK_MONOTONIC_COARSE
        | CLOCK_BOOTTIME
        | CLOCK_BOOTTIME_ALARM => Some(Source::Monotonic),
        CLOCK_PROCESS_CPUTIME_ID => Some(Source::GroupCpu),
        CLOCK_THREAD_CPUTIME_ID => Some(Source::ThreadCpu),
        _ => None,
    }
}

/// The counter `ticks` at `frequency` as whole seconds and the truncated
/// nanosecond remainder (the Kernel's former arithmetic). An unusable
/// frequency counts nothing.
pub const fn split_ticks(ticks: u64, frequency: u64) -> [i64; 2] {
    if frequency == 0 {
        return [0, 0];
    }
    [
        (ticks / frequency) as i64,
        (((ticks % frequency) as u128 * 1_000_000_000) / frequency as u128) as i64,
    ]
}

/// Nanoseconds as a timespec.
pub const fn split_ns(ns: u64) -> [i64; 2] {
    [(ns / 1_000_000_000) as i64, (ns % 1_000_000_000) as i64]
}

/// A timespec as nanoseconds (a negative part counts as zero).
pub const fn timespec_ns(ts: [i64; 2]) -> u64 {
    let sec = if ts[0] < 0 { 0 } else { ts[0] as u64 };
    let nsec = if ts[1] < 0 { 0 } else { ts[1] as u64 };
    sec.saturating_mul(1_000_000_000).saturating_add(nsec)
}

/// A caller's timespec: whole seconds not below zero, nanoseconds below one
/// second (else EINVAL).
pub const fn valid_timespec(ts: [i64; 2]) -> bool {
    ts[0] >= 0 && ts[1] >= 0 && ts[1] < 1_000_000_000
}

/// The wall clock: the boot's base plus the physical counter.
pub const fn wall(base_seconds: u64, physical_ticks: u64, frequency: u64) -> [i64; 2] {
    let [sec, nsec] = split_ticks(physical_ticks, frequency);
    [(sec as u64).saturating_add(base_seconds) as i64, nsec]
}

/// What is left of an absolute deadline `deadline` (nanoseconds of a clock
/// whose time is `now`).
pub const fn left_ns(deadline: u64, now: [i64; 2]) -> u64 {
    deadline.saturating_sub(timespec_ns(now))
}

/// An absolute wall-clock deadline as one of the monotonic clock: the same
/// distance from `monotonic_now` as from `wall_now`.
pub const fn wall_to_monotonic(deadline: u64, wall_now: [i64; 2], monotonic_now: [i64; 2]) -> u64 {
    timespec_ns(monotonic_now).saturating_add(left_ns(deadline, wall_now))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_known_clock_has_one_source_and_the_others_none() {
        for clock in [0, 5, 8, 11] {
            assert_eq!(source(clock), Some(Source::Wall), "{clock}");
        }
        for clock in [1, 4, 6, 7, 9] {
            assert_eq!(source(clock), Some(Source::Monotonic), "{clock}");
        }
        // The CPU-time clocks are CPU time, not the monotonic counter.
        assert_eq!(source(2), Some(Source::GroupCpu));
        assert_eq!(source(3), Some(Source::ThreadCpu));
        for clock in [10, 12, 16, u64::MAX, (-2i64) as u64, (-6i64) as u64] {
            assert_eq!(source(clock), None, "{clock}");
        }
    }

    #[test]
    fn counter_conversion_matches_the_former_kernel_sample() {
        for freq in [
            1u64,
            19_200_000,
            24_000_000,
            1_000_000_000,
            u64::from(u32::MAX),
        ] {
            for ticks in [0, 1, freq - 1, freq, freq + 1, 91 * freq + 17, u64::MAX] {
                let sec = ticks / freq;
                let nsec = ((ticks % freq) as u128 * 1_000_000_000) / freq as u128;
                assert_eq!(split_ticks(ticks, freq), [sec as i64, nsec as i64]);
            }
        }
        assert_eq!(split_ticks(5, 0), [0, 0]);
    }

    #[test]
    fn the_wall_clock_adds_the_base_and_keeps_the_counter_without_one() {
        assert_eq!(
            wall(1_765_000_000, 36_000_000, 24_000_000),
            [1_765_000_001, 500_000_000]
        );
        assert_eq!(wall(0, 36_000_000, 24_000_000), [1, 500_000_000]);
        assert_eq!(wall(u64::MAX, 48_000_000, 24_000_000)[0], -1);
    }

    #[test]
    fn deadlines_count_what_is_left_and_move_between_clocks() {
        assert_eq!(left_ns(2_000_000_000, [1, 500_000_000]), 500_000_000);
        assert_eq!(left_ns(1_000_000_000, [1, 500_000_000]), 0);
        assert_eq!(left_ns(3_000_000_000, [-1, -1]), 3_000_000_000);
        // A wall deadline 2 s ahead is 2 s ahead on the monotonic clock.
        assert_eq!(
            wall_to_monotonic(1_765_000_012_000_000_000, [1_765_000_010, 0], [7, 0]),
            9_000_000_000
        );
        // A deadline that passed is the monotonic now: no wait.
        assert_eq!(
            wall_to_monotonic(5, [1_765_000_010, 0], [7, 1]),
            7_000_000_001
        );
        assert_eq!(split_ns(9_000_000_007), [9, 7]);
        assert!(valid_timespec([0, 0]) && valid_timespec([5, 999_999_999]));
        assert!(!valid_timespec([-1, 0]) && !valid_timespec([0, 1_000_000_000]));
        assert!(!valid_timespec([0, -1]));
    }
}

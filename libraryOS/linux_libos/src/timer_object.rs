//! timerfd rules (`image/eventfd.rs`), tested on the host.
//!
//! A timer object is an event object whose readiness is a time: the libOS
//! keeps when the first expiry nobody read yet is due, and everything else
//! follows from the clock. Nothing runs when a timer expires. A waiter ends
//! its own wait at that time, and a changed schedule wakes the waiters.

use crate::clock::{
    CLOCK_BOOTTIME, CLOCK_BOOTTIME_ALARM, CLOCK_MONOTONIC, CLOCK_REALTIME, CLOCK_REALTIME_ALARM,
    split_ns, timespec_ns, valid_timespec,
};

pub const NR_TIMERFD_CREATE: u64 = 85;
pub const NR_TIMERFD_SETTIME: u64 = 86;
pub const NR_TIMERFD_GETTIME: u64 = 87;
pub const ABSOLUTE: u64 = 1;
/// Ends a wait when the wall clock is set. No call sets it here.
pub const CANCEL_ON_SET: u64 = 2;
/// Bytes of a `struct itimerspec`: the interval, then the value.
pub const SPEC_BYTES: usize = 32;
/// The largest time of Linux's signed clock.
const FOREVER: u64 = i64::MAX as u64;
const WALL: u64 = 1 << 63;

/// Whether a timer of `clock` follows the wall clock. The alarm clocks may
/// wake a sleeping machine, which no Linux program is allowed here.
pub const fn clock_kind(clock: u64) -> Result<bool, i64> {
    // A clockid_t is an int.
    match clock as u32 as u64 {
        CLOCK_REALTIME => Ok(true),
        CLOCK_MONOTONIC | CLOCK_BOOTTIME => Ok(false),
        CLOCK_REALTIME_ALARM | CLOCK_BOOTTIME_ALARM => Err(-(abi::errno::EPERM as i64)),
        _ => Err(-(abi::errno::EINVAL as i64)),
    }
}

/// When a timer is due, in one word pair that changes as a whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Schedule {
    /// The first expiry not read yet, in nanoseconds; zero when disarmed.
    pub due: u64,
    /// The period; zero for a single expiry.
    pub interval: u64,
    /// `due` is a time of the wall clock, not of the monotonic one.
    pub wall: bool,
}

impl Schedule {
    pub const fn word(self) -> u128 {
        let due = self.due | if self.wall { WALL } else { 0 };
        (due as u128) << 64 | self.interval as u128
    }

    pub const fn of(word: u128) -> Self {
        let due = (word >> 64) as u64;
        Self {
            due: due & !WALL,
            interval: word as u64,
            wall: due & WALL != 0,
        }
    }

    /// `initial` zero disarms the timer. The interval is kept: a query
    /// reports it.
    pub const fn new(now: u64, initial: u64, interval: u64, absolute: bool, wall: bool) -> Self {
        let due = if initial == 0 || absolute {
            initial
        } else {
            now.saturating_add(initial)
        };
        Self {
            due: if due > FOREVER { FOREVER } else { due },
            interval,
            wall,
        }
    }

    pub const fn expired(self, now: u64) -> bool {
        self.due != 0 && self.due <= now
    }

    /// The expiries so far nobody read, and what is left of the schedule
    /// once they are: the next point of the original grid, or nothing.
    pub fn read(self, now: u64) -> Option<(u64, Self)> {
        if !self.expired(now) {
            return None;
        }
        if self.interval == 0 {
            return Some((1, Self { due: 0, ..self }));
        }
        let missed = (now - self.due) / self.interval;
        let next = self
            .due
            .saturating_add(missed.saturating_add(1).saturating_mul(self.interval));
        let due = next.min(FOREVER);
        Some((missed + 1, Self { due, ..self }))
    }

    /// Nanoseconds to the next expiry.
    pub const fn left(self, now: u64) -> u64 {
        if self.due > now {
            self.due - now
        } else if self.due == 0 || self.interval == 0 {
            0
        } else {
            self.interval - (now - self.due) % self.interval
        }
    }

    /// The `struct itimerspec` a query reports.
    pub fn spec(self, now: u64) -> [u8; SPEC_BYTES] {
        let [a, b] = split_ns(self.interval);
        let [c, d] = split_ns(self.left(now));
        let mut out = [0; SPEC_BYTES];
        for (chunk, part) in out.chunks_exact_mut(8).zip([a, b, c, d]) {
            chunk.copy_from_slice(&part.to_le_bytes());
        }
        out
    }
}

/// The interval and the value a `struct itimerspec` asks for, or `None` for
/// a time that is none (EINVAL).
pub fn asked(spec: &[u8; SPEC_BYTES]) -> Option<[u64; 2]> {
    let time = |at: usize| {
        let word = |at: usize| i64::from_le_bytes(spec[at..at + 8].try_into().unwrap());
        let pair = [word(at), word(at + 8)];
        valid_timespec(pair).then(|| timespec_ns(pair).min(FOREVER))
    };
    Some([time(0)?, time(16)?])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn relative(now: u64, initial: u64, interval: u64) -> Schedule {
        Schedule::new(now, initial, interval, false, false)
    }

    #[test]
    fn a_schedule_survives_its_word() {
        for due in [0, 1, FOREVER] {
            for interval in [0, 1, FOREVER] {
                for wall in [false, true] {
                    let schedule = Schedule {
                        due,
                        interval,
                        wall,
                    };
                    assert_eq!(Schedule::of(schedule.word()), schedule);
                }
            }
        }
        // The page of a new object.
        assert_eq!(Schedule::of(0), Schedule::new(5, 0, 0, false, false));
    }

    #[test]
    fn one_expiry_is_read_once() {
        let timer = relative(100, 50, 0);
        assert_eq!((timer.left(100), timer.left(149)), (50, 1));
        assert!(timer.read(149).is_none());
        let (count, rest) = timer.read(1_000_000).unwrap();
        assert_eq!((count, rest.due, rest.left(1_000_000)), (1, 0, 0));
        assert!(rest.read(u64::MAX).is_none());
    }

    #[test]
    fn a_period_counts_every_expiry_and_keeps_its_grid() {
        let timer = relative(100, 50, 20);
        let mut total = 0;
        let mut now = timer;
        for time in [150, 169, 170, 171, 300, 300, 1009] {
            if let Some((count, next)) = now.read(time) {
                assert!(count > 0 && next.due > time);
                assert_eq!((next.due - 150) % 20, 0, "no drift");
                assert_eq!(next.left(time), next.due - time);
                total += count;
                now = next;
            }
            assert_eq!(total, (time - 150) / 20 + 1, "at {time}");
        }
        // Unread expiries do not move the time a query reports off the grid.
        assert_eq!((timer.left(150), timer.left(155)), (20, 15));
    }

    #[test]
    fn a_start_in_the_past_has_expired_since() {
        let timer = Schedule::new(1_000, 1, 100, true, true);
        assert_eq!(timer.read(1_000).unwrap().0, 10);
        assert!(!Schedule::new(1_000, 0, 100, true, true).expired(1_000));
        assert_eq!(Schedule::new(1_000, 0, 100, true, true).interval, 100);
    }

    #[test]
    fn the_end_of_time_is_not_the_wall_bit() {
        let timer = relative(FOREVER - 1, FOREVER, FOREVER);
        assert_eq!((timer.due, timer.wall), (FOREVER, false));
        let (_, next) = timer.read(FOREVER).unwrap();
        assert_eq!(Schedule::of(next.word()), next);
    }

    #[test]
    fn a_request_is_two_valid_times() {
        let spec = |parts: [i64; 4]| {
            let mut out = [0; SPEC_BYTES];
            for (chunk, part) in out.chunks_exact_mut(8).zip(parts) {
                chunk.copy_from_slice(&part.to_le_bytes());
            }
            out
        };
        let second = 1_000_000_000;
        assert_eq!(
            asked(&spec([1, 2, 3, 4])),
            Some([second + 2, 3 * second + 4])
        );
        assert_eq!(asked(&spec([i64::MAX, 0, 0, 0])), Some([FOREVER, 0]));
        for bad in [
            [-1, 0, 0, 0],
            [0, -1, 0, 0],
            [0, 0, -1, 0],
            [0, 0, 0, second as i64],
        ] {
            assert_eq!(asked(&spec(bad)), None, "{bad:?}");
        }
        assert_eq!(relative(0, 7, 5).spec(3), spec([0, 5, 0, 4]));
    }

    #[test]
    fn only_clocks_a_program_may_wait_on_make_a_timer() {
        assert_eq!([0, 1, 7].map(clock_kind), [Ok(true), Ok(false), Ok(false)]);
        assert_eq!([8, 9].map(clock_kind), [Err(-1), Err(-1)]);
        for clock in [2, 3, 4, 5, 6, 10, 11, 12, u32::MAX as u64] {
            assert_eq!(clock_kind(clock), Err(-22), "{clock}");
        }
    }
}

//! How fast the system's running totals grow.
//!
//! A total (`page_faults`, `doorbells`) only counts up. A custom panel shows
//! what it grew by per second as `page_faults/s`. The meter keeps the last
//! reading of every total and divides the difference by the time that
//! really passed between the two readings, so a sample that came late is not
//! read as a burst. A total is a line in `ShellValueSourceV1::TOTALS`;
//! nothing here knows one from another.

use super::snapshot::SHELL_TOTALS;

/// Two readings closer than this say little about a second: the desktop is
/// sampled early when something asks for a refresh. The rate stays the one
/// before and the next sample measures from the older reading.
const SPAN_MIN_MS: u64 = 500;

#[derive(Clone, Copy)]
struct Reading {
    at_ms: u64,
    total: u64,
}

/// The last reading of every total and the rate it gave.
#[derive(Clone, Copy)]
pub struct ShellRateMeterV1 {
    last: [Option<Reading>; SHELL_TOTALS],
    per_s: [Option<u64>; SHELL_TOTALS],
}

impl ShellRateMeterV1 {
    pub const EMPTY: Self = Self {
        last: [None; SHELL_TOTALS],
        per_s: [None; SHELL_TOTALS],
    };

    /// Takes the totals read at `at_ms`, `None` for one that did not answer,
    /// and gives what each grew by per second. `None` until there are two
    /// readings to compare: at the first one, and again after a total went
    /// back or was not read.
    pub fn sample(
        &mut self,
        at_ms: u64,
        totals: [Option<u64>; SHELL_TOTALS],
    ) -> [Option<u64>; SHELL_TOTALS] {
        for (at, total) in totals.into_iter().enumerate() {
            let now = total.map(|total| Reading { at_ms, total });
            let grown = match (self.last[at], now) {
                (Some(before), Some(now)) => now
                    .total
                    .checked_sub(before.total)
                    .zip(now.at_ms.checked_sub(before.at_ms)),
                _ => None,
            };
            if grown.is_some_and(|(_, span_ms)| span_ms < SPAN_MIN_MS) {
                continue;
            }
            self.last[at] = now;
            self.per_s[at] = grown.map(|(by, span_ms)| per_second(by, span_ms));
        }
        self.per_s
    }
}

/// `by` over `span_ms` milliseconds as a rate per second, to the nearest
/// whole number.
fn per_second(by: u64, span_ms: u64) -> u64 {
    let span = u128::from(span_ms.max(1));
    let rate = (u128::from(by) * 1_000 + span / 2) / span;
    rate.min(u128::from(u64::MAX)) as u64
}

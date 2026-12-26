//! Executed CPU time of one core, in counter units.
//!
//! A core charges the process it runs for the interval between two marks. A
//! wait that stays the core's current process pauses the interval, so sleeping
//! is never charged; switching, the periodic timer and the wait are the only
//! marks. Every mark of a core is made by that core with interrupts masked,
//! so the cell needs no lock and no compare-exchange. Other cores only read.

use core::sync::atomic::{AtomicU64, Ordering};

/// 0 means that the core charges nothing (idle, waiting or not started).
pub(crate) struct CoreChargeV1 {
    started: AtomicU64,
}

impl CoreChargeV1 {
    pub(crate) const fn new() -> Self {
        Self {
            started: AtomicU64::new(0),
        }
    }

    /// Begin an interval at `now`. An unfinished one is discarded: the caller
    /// has already charged it.
    #[inline]
    pub(crate) fn resume(&self, now: u64) {
        self.started.store(now.max(1), Ordering::Relaxed);
    }

    /// End the interval and return its length; 0 when none was open.
    #[inline]
    pub(crate) fn pause(&self, now: u64) -> u64 {
        // One exchange: a timer mark that lands around it finds either the open
        // interval or none, and never charges the same time a second time.
        Self::span(self.started.swap(0, Ordering::Relaxed), now)
    }

    /// Close the interval so far and continue it. A paused core stays paused,
    /// so an interrupt taken while a process sleeps charges nobody.
    #[inline]
    pub(crate) fn mark(&self, now: u64) -> u64 {
        let started = self.started.load(Ordering::Relaxed);
        if started != 0 {
            self.started.store(now.max(1), Ordering::Relaxed);
        }
        Self::span(started, now)
    }

    #[inline]
    pub(crate) fn executing(&self) -> bool {
        self.started.load(Ordering::Relaxed) != 0
    }

    #[inline]
    const fn span(started: u64, now: u64) -> u64 {
        match started {
            0 => 0,
            started => now.saturating_sub(started),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CoreChargeV1;

    #[test]
    fn a_sleeping_interval_is_not_charged() {
        let core = CoreChargeV1::new();
        core.resume(100);
        assert_eq!(core.pause(130), 30);
        assert!(!core.executing());
        // Interrupts during the sleep, and a second pause, charge nothing.
        assert_eq!(core.mark(9_000), 0);
        assert!(!core.executing());
        assert_eq!(core.pause(9_500), 0);
        core.resume(10_000);
        assert_eq!(core.pause(10_004), 4);
    }

    #[test]
    fn a_counter_that_reads_zero_or_steps_back_never_charges_a_negative_interval() {
        let core = CoreChargeV1::new();
        core.resume(0);
        assert!(core.executing());
        assert_eq!(core.mark(0), 0);
        core.resume(500);
        assert_eq!(core.mark(400), 0);
        assert_eq!(core.pause(410), 10);
    }
}

//! A valid unchanged clock sample is not a reason to select another clock.
use core::sync::atomic::{AtomicU64, Ordering};

/// Cadence uses an observed scheduler clock, without synthetic timeout progress.
/// Absence and a valid zero sample stay distinct, and regression stays visible.
pub(super) fn scheduler_ms(ticks: Option<u64>, hz: u64) -> Option<u64> {
    let ticks = ticks?;
    if hz == 0 {
        return None;
    }
    u64::try_from(u128::from(ticks) * 1_000 / u128::from(hz)).ok()
}

pub(super) fn observe(
    last: &AtomicU64,
    telemetry_ms: Option<u64>,
    unavailable_provider: impl FnOnce() -> u64,
) -> u64 {
    let observed = match telemetry_ms {
        Some(ms) => ms,
        None => unavailable_provider(),
    };
    last.fetch_max(observed, Ordering::AcqRel).max(observed)
}

/// The counter selects a sub-millisecond sampling interval. Only a successful
/// scheduler observation supplies a time value or marks an interval reusable.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
pub(super) fn sample_monotonic_ms(
    last: &AtomicU64,
    sampled_interval: &AtomicU64,
    interval: Option<u64>,
    scheduler: impl FnOnce() -> Option<u64>,
    fallback: impl FnOnce() -> u64,
) -> u64 {
    if let Some(interval) = interval
        && sampled_interval.load(Ordering::Acquire) == interval
    {
        return last.load(Ordering::Acquire);
    }
    let sample = scheduler();
    let ms = observe(last, sample, fallback);
    if let (Some(interval), Some(_)) = (interval, sample) {
        sampled_interval.store(interval, Ordering::Release);
    }
    ms
}

#[cfg(all(not(test), target_arch = "aarch64", target_os = "none"))]
pub(super) fn virtual_sample_interval() -> Option<u64> {
    if kagiroi_rt::aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
        == 0
    {
        return None;
    }
    static INTERVAL_TICKS: AtomicU64 = AtomicU64::new(0);
    let mut span = INTERVAL_TICKS.load(Ordering::Relaxed);
    if span == 0 {
        let frequency: u64;
        unsafe {
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack, preserves_flags))
        };
        if frequency == 0 {
            return None;
        }
        span = (frequency / 4000).max(1);
        INTERVAL_TICKS.store(span, Ordering::Relaxed);
    }
    let counter: u64;
    unsafe {
        core::arch::asm!("isb", "mrs {}, cntvct_el0", out(reg) counter, options(nostack, preserves_flags))
    };
    (counter / span).checked_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_is_bounded_to_one_interval_and_requires_a_scheduler_sample() {
        let last = AtomicU64::new(0);
        let interval = AtomicU64::new(0);
        let read = |bucket, value| sample_monotonic_ms(&last, &interval, bucket, || value, || 7);
        assert_eq!(read(Some(1), None), 7);
        assert_eq!(interval.load(Ordering::Relaxed), 0);
        assert_eq!(read(Some(1), Some(8)), 8);
        assert_eq!(
            sample_monotonic_ms(&last, &interval, Some(1), || panic!(), || panic!()),
            8
        );
        assert_eq!(read(Some(2), Some(12)), 12);
        assert_eq!(read(Some(1), Some(10)), 12);
        assert_eq!(read(None, Some(16)), 16);
    }

    #[test]
    fn scheduler_availability_zero_and_regression_are_observed_without_invented_time() {
        assert_eq!(scheduler_ms(None, 1_000), None);
        assert_eq!(scheduler_ms(Some(0), 1_000), Some(0));
        assert_eq!(scheduler_ms(Some(45), 100), Some(450));
        assert_eq!(scheduler_ms(Some(44), 100), Some(440));
        assert_eq!(scheduler_ms(Some(1), 0), None);
        assert_eq!(scheduler_ms(Some(u64::MAX), 1), None);
    }

    #[test]
    fn repeated_valid_samples_never_select_fallback_or_expire_a_deadline_early() {
        let last = AtomicU64::new(0);
        let start = observe(&last, Some(7000), || panic!("valid provider"));
        let deadline = start + 30_000;
        for _ in 0..10000 {
            let now = observe(&last, Some(7000), || panic!("unchanged sample is valid"));
            assert_eq!(now, start);
            assert!(now < deadline);
        }
        assert!(observe(&last, Some(36999), || panic!()) < deadline);
        assert_eq!(observe(&last, Some(37000), || panic!()), deadline);
    }

    #[test]
    fn older_observation_cannot_erase_newer_monotonic_time() {
        let last = AtomicU64::new(20000);
        assert_eq!(observe(&last, Some(19000), || panic!()), 20000);
        assert_eq!(last.load(Ordering::Acquire), 20000);
        let mut calls = 0;
        assert_eq!(
            observe(&last, None, || {
                calls += 1;
                21000
            }),
            21000
        );
        assert_eq!(calls, 1);
        assert_eq!(last.load(Ordering::Acquire), 21000);
        // A newer observation published while the unavailable-provider
        // callback runs must survive that callback's older result.
        assert_eq!(
            observe(&last, None, || {
                last.store(30000, Ordering::Release);
                22000
            }),
            30000
        );
    }
}

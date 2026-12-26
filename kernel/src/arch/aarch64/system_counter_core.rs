//! Architected counter -> 1 kHz global time; IRQ delivery count is not time.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CounterError {
    InvalidFrequency,
    Overflow,
}

pub(super) fn counter_millis(counter: u64, frequency: u64) -> Result<u64, CounterError> {
    // CNTFRQ_EL0's frequency field is 32 bits. No invented fallback frequency.
    if frequency == 0 || frequency > u64::from(u32::MAX) {
        return Err(CounterError::InvalidFrequency);
    }
    let whole = (counter / frequency)
        .checked_mul(1000)
        .ok_or(CounterError::Overflow)?;
    // remainder < 2^32, so this multiplication is representable in u64.
    let fractional = ((counter % frequency) * 1000) / frequency;
    whole.checked_add(fractional).ok_or(CounterError::Overflow)
}

#[cfg(any(
    test,
    all(
        feature = "aarch64-live-entry-trial",
        feature = "aarch64-run-orchestrator"
    )
))]
pub(super) mod split_clock {
    // The offset is an unsigned, wrapping counter displacement. Nanoseconds
    // would lose ticks for frequencies that do not divide a billion.
    pub(crate) fn migrate(
        [version, virtual_counter, offset, origin_ms]: [u64; 4],
        frequency: u64,
    ) -> Option<[u64; 6]> {
        if version != 1
            || virtual_counter > 1
            || (virtual_counter == 0 && offset != 0)
            || !(1..=u64::from(u32::MAX)).contains(&frequency)
        {
            return None;
        }
        Some([
            virtual_counter + 1,
            frequency,
            offset / frequency,
            offset % frequency,
            origin_ms / 1000,
            (origin_ms % 1000) * 1_000_000,
        ])
    }

    pub(crate) fn offset(frequency: u64, seconds: u64, ticks: u64) -> Option<u64> {
        if ticks >= frequency || frequency > u64::from(u32::MAX) {
            return None;
        }
        seconds.checked_mul(frequency)?.checked_add(ticks)
    }

    pub(crate) fn origin_ms(seconds: u64, nanos: u64) -> Option<u64> {
        if nanos >= 1_000_000_000 || !nanos.is_multiple_of(1_000_000) {
            return None;
        }
        seconds.checked_mul(1000)?.checked_add(nanos / 1_000_000)
    }
}

pub(super) fn parse_boot_epoch(raw: &[u8]) -> Option<u64> {
    let end = raw
        .iter()
        .position(|b| *b == 0 || *b == b'\n' || *b == b'\r')
        .unwrap_or(raw.len());
    let mut start = 0usize;
    while start < end && raw[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut trimmed_end = end;
    while trimmed_end > start && raw[trimmed_end - 1].is_ascii_whitespace() {
        trimmed_end -= 1;
    }
    if start == trimmed_end {
        return None;
    }
    let mut value = 0u64;
    for &b in &raw[start..trimmed_end] {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    if (946_684_800..=4_102_444_800).contains(&value) {
        Some(value)
    } else {
        None
    }
}

/// Zero is the valid no-epoch result. The first completed firmware sample
/// establishes the base seen by every clock reader for this boot.
pub(super) fn boot_epoch_once(
    cache: &core::sync::atomic::AtomicU64,
    read: impl FnOnce() -> Option<u64>,
) -> u64 {
    use core::sync::atomic::Ordering;
    let cached = cache.load(Ordering::Acquire);
    if cached != u64::MAX {
        return cached;
    }
    let base = read().unwrap_or(0);
    match cache.compare_exchange(u64::MAX, base, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => base,
        Err(first) => first,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn epoch_is_boot_scoped_including_the_absent_firmware_case() {
        use core::sync::atomic::AtomicU64;
        for (input, expected) in [
            (b"1700000000\n".as_slice(), 1_700_000_000),
            (b"bad".as_slice(), 0),
        ] {
            let cache = AtomicU64::new(u64::MAX);
            assert_eq!(
                super::boot_epoch_once(&cache, || super::parse_boot_epoch(input)),
                expected
            );
            assert_eq!(
                super::boot_epoch_once(&cache, || panic!("re-read firmware")),
                expected
            );
        }
        let cache = AtomicU64::new(u64::MAX);
        assert_eq!(
            super::boot_epoch_once(&cache, || {
                assert_eq!(
                    super::boot_epoch_once(&cache, || Some(1_700_000_001)),
                    1_700_000_001
                );
                None
            }),
            1_700_000_001
        );
    }

    use super::*;

    #[test]
    fn split_clock_preserves_counter_phase_and_epoch_without_rounding() {
        for frequency in [1, 19_200_123, 24_000_000, u64::from(u32::MAX)] {
            for offset in [0, 1, frequency - 1, frequency, u64::MAX] {
                for origin in [0, 999, 1000, 1234, u64::MAX] {
                    let [source, hz, seconds, ticks, boot, ns] =
                        split_clock::migrate([1, 1, offset, origin], frequency).unwrap();
                    assert_eq!([source, hz], [2, frequency]);
                    assert_eq!(split_clock::offset(hz, seconds, ticks), Some(offset));
                    assert_eq!(split_clock::origin_ms(boot, ns), Some(origin));
                }
            }
        }
        assert_eq!(
            split_clock::migrate([1, 0, 0, 1234], 24_000_000),
            Some([1, 24_000_000, 0, 0, 1, 234_000_000])
        );
    }

    #[test]
    fn split_clock_rejects_wrong_schema_domain_precision_and_overflow() {
        for raw in [[2, 1, 0, 0], [1, 2, 0, 0], [1, 0, 1, 0]] {
            assert!(split_clock::migrate(raw, 24_000_000).is_none());
        }
        for hz in [0, u64::from(u32::MAX) + 1] {
            assert!(split_clock::migrate([1, 1, 0, 0], hz).is_none());
            assert!(split_clock::offset(hz, 0, 0).is_none());
        }
        assert!(split_clock::offset(10, 1, 10).is_none());
        assert!(split_clock::offset(10, u64::MAX, 0).is_none());
        assert!(split_clock::origin_ms(0, 1).is_none());
        assert!(split_clock::origin_ms(0, 1_000_000_000).is_none());
        assert!(split_clock::origin_ms(u64::MAX, 0).is_none());
    }

    #[test]
    fn missed_irqs_and_non_integral_khz_do_not_change_counter_time() {
        let frequency = 19_200_123;
        assert_eq!(counter_millis(frequency - 1, frequency), Ok(999));
        assert_eq!(counter_millis(frequency, frequency), Ok(1000));
        // No timer interrupt observation is required between these reads.
        assert_eq!(counter_millis(45 * frequency, frequency), Ok(45_000));
        assert_eq!(counter_millis(0, frequency), Ok(0));
    }

    #[test]
    fn invalid_frequency_and_overflow_fail_closed() {
        assert_eq!(counter_millis(10, 0), Err(CounterError::InvalidFrequency));
        assert_eq!(
            counter_millis(10, u64::from(u32::MAX) + 1),
            Err(CounterError::InvalidFrequency)
        );
        assert_eq!(counter_millis(u64::MAX, 1), Err(CounterError::Overflow));
        assert_eq!(counter_millis(u64::MAX, 1000), Ok(u64::MAX));
    }
}

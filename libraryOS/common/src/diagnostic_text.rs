//! Permanent sampling of ordinary diagnostic text only. Callers keep every
//! observation and state transition outside the emit closure. Exceptional text
//! is never sampled, and an omitted line says nothing about the operation.
use core::sync::atomic::{AtomicU32, Ordering};

/// One-based first four and powers of two, with at most 33 samples per counter.
/// The counter has no rearm/reset operation; saturation cannot restart output.
pub fn ordinary_sample(counter: &AtomicU32) -> Option<u32> {
    let previous = counter
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
        .ok()?;
    let count = previous + 1;
    (count <= 4 || count.is_power_of_two()).then_some(count)
}

/// Formatting and all text sinks stay lazy. Unknown or exceptional cases keep
/// their original text and do not consume the ordinary counter.
pub fn emit(counter: &AtomicU32, ordinary: bool, emit: impl FnOnce(Option<u32>)) {
    if !ordinary {
        emit(None);
    } else if let Some(count) = ordinary_sample(counter) {
        emit(Some(count));
    }
}

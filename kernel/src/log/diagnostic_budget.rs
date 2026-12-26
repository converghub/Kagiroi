//! Sampling budget for the lazy file mapping diagnostic.

use core::sync::atomic::{AtomicU32, Ordering};

const NORMAL_PREFIX: u32 = 8;
const NORMAL_PACKET_LIMIT: u32 = 32;

pub(crate) struct SerialOutputBudget {
    normal_seen: AtomicU32,
    normal_emitted: AtomicU32,
}

impl SerialOutputBudget {
    pub(crate) const fn new() -> Self {
        Self {
            normal_seen: AtomicU32::new(0),
            normal_emitted: AtomicU32::new(0),
        }
    }

    pub(crate) fn admit(&self) -> bool {
        let Ok(previous) =
            self.normal_seen
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |seen| {
                    seen.checked_add(1)
                })
        else {
            return false;
        };
        let ordinal = previous + 1;
        if ordinal > NORMAL_PREFIX && !ordinal.is_power_of_two() {
            return false;
        }
        self.normal_emitted
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |emitted| {
                emitted
                    .checked_add(1)
                    .filter(|next| *next <= NORMAL_PACKET_LIMIT)
            })
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saturation_does_not_restart_regular_output() {
        let budget = SerialOutputBudget::new();
        budget.normal_seen.store(u32::MAX - 1, Ordering::Relaxed);
        assert!(!budget.admit());
        for _ in 0..32 {
            assert!(!budget.admit());
        }
        assert_eq!(budget.normal_seen.load(Ordering::Relaxed), u32::MAX);
    }
}

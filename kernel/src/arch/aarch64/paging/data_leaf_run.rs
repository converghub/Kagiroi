//! Exact data leaf installation and retirement under a retained, preflighted root.
//! Callers keep execution exclusion, physical publication and frame ownership
//! through the final broadcast. This module does not authorize a descriptor.

use core::sync::atomic::{AtomicU64, Ordering};

pub(super) struct DataLeaf<'a> {
    pub(super) slot: &'a AtomicU64,
    pub(super) before: u64,
    pub(super) after: u64,
    pub(super) va: u64,
}

/// A failed compare-exchange changes no bits in its own slot. Only the exact
/// prefix changed by this owner is restored. A failed rollback or unacknowledged
/// broadcast must never be reported to a caller that could release its pins.
pub(super) fn change_and_synchronize<T>(
    leaves: &[DataLeaf<'_>],
    mut broadcast: impl FnMut() -> T,
    sequence: impl Fn(&T) -> u64,
    fail_stop: fn() -> !,
) -> Result<T, ()> {
    for (index, leaf) in leaves.iter().enumerate() {
        if leaf
            .slot
            .compare_exchange(leaf.before, leaf.after, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            continue;
        }
        if index > 0 {
            let broken = sequence(&broadcast());
            if broken == 0 {
                fail_stop();
            }
            for prior in leaves[..index].iter().rev() {
                if prior
                    .slot
                    .compare_exchange(
                        prior.after,
                        prior.before,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    fail_stop();
                }
            }
            if sequence(&broadcast()) <= broken {
                fail_stop();
            }
        }
        return Err(());
    }
    let complete = broadcast();
    if sequence(&complete) == 0 {
        fail_stop();
    }
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;
    use core::cell::Cell;

    const NX: u64 = 3 << 53;
    fn slots(n: usize) -> Vec<AtomicU64> {
        (0..n)
            .map(|i| AtomicU64::new(((i as u64 + 1) << 12) | NX | 0x443))
            .collect()
    }
    fn plan(slots: &[AtomicU64]) -> Vec<DataLeaf<'_>> {
        slots
            .iter()
            .enumerate()
            .map(|(i, slot)| DataLeaf {
                slot,
                before: slot.load(Ordering::Acquire),
                after: 0,
                va: (i as u64 + 1) << 12,
            })
            .collect()
    }
    fn fail_stop() -> ! {
        panic!("data retirement fail stop")
    }

    #[test]
    fn fresh_installation_completes_once_or_removes_only_its_own_prefix() {
        for failure in 0..=64 {
            check_install_at(64, failure);
        }
        // Span four L3 tables and test the first/last leaf of each boundary.
        for failure in [0, 511, 512, 1023, 1024, 1535, 1536, 2047, 2048] {
            check_install_at(2048, failure);
        }
    }

    fn check_install_at(count: usize, failure: usize) {
        let cells: Vec<_> = (0..count).map(|_| AtomicU64::new(0)).collect();
        let leaves: Vec<_> = cells
            .iter()
            .enumerate()
            .map(|(index, slot)| DataLeaf {
                slot,
                before: 0,
                after: NX | ((index as u64 + 1) << 12) | 0x443,
                va: (index as u64 + 1) << 12,
            })
            .collect();
        if failure < count {
            cells[failure].store(0x777, Ordering::Release);
        }
        let calls = Cell::new(0);
        let result = change_and_synchronize(
            &leaves,
            || {
                let step = calls.get() + 1;
                calls.set(step);
                for (index, leaf) in leaves.iter().enumerate() {
                    let expected = if index == failure {
                        0x777
                    } else if index < failure && step == 1 {
                        leaf.after
                    } else {
                        0
                    };
                    assert_eq!(leaf.slot.load(Ordering::Acquire), expected);
                }
                step
            },
            |seq| *seq,
            fail_stop,
        );
        if failure == count {
            assert_eq!(result, Ok(1));
            assert_eq!(calls.get(), 1);
        } else {
            assert_eq!(result, Err(()));
            assert_eq!(calls.get(), if failure == 0 { 0 } else { 2 });
            for (index, slot) in cells.iter().enumerate() {
                assert_eq!(
                    slot.load(Ordering::Acquire),
                    if index == failure { 0x777 } else { 0 }
                );
            }
        }
    }

    #[test]
    #[should_panic(expected = "data retirement fail stop")]
    fn rollback_slot_drift_never_returns_a_recoverable_error() {
        let cells = slots(4);
        let leaves = plan(&cells);
        cells[3].store(0x555, Ordering::Release);
        let _ = change_and_synchronize(
            &leaves,
            || {
                cells[1].store(0xaaa, Ordering::Release);
                1
            },
            |seq| *seq,
            fail_stop,
        );
    }

    #[test]
    #[should_panic(expected = "data retirement fail stop")]
    fn absent_final_completion_never_yields_a_receipt() {
        let cells = slots(4);
        let _ = change_and_synchronize(&plan(&cells), || 0, |seq| *seq, fail_stop);
    }

    #[test]
    #[should_panic(expected = "data retirement fail stop")]
    fn stale_rollback_completion_never_yields_a_recoverable_error() {
        let cells = slots(4);
        let leaves = plan(&cells);
        cells[3].store(0x555, Ordering::Release);
        let _ = change_and_synchronize(&leaves, || 1, |seq| *seq, fail_stop);
    }
}

//! Shared fixed-storage publication only; callers keep independent wire contracts.
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(4096))]
pub(super) struct Mirror<const WORDS: usize> {
    pub(super) words: [AtomicU64; 4096 / 8],
}

impl<const WORDS: usize> Mirror<WORDS> {
    pub(super) const fn new(initial: [u64; WORDS]) -> Self {
        let mut words = [const { AtomicU64::new(0) }; 4096 / 8];
        let mut index = 0;
        while index < WORDS {
            words[index] = AtomicU64::new(initial[index]);
            index += 1;
        }
        Self { words }
    }
    fn count(&self, index: usize) {
        if self.words[index]
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .is_err()
        {
            self.words[6].store(1, Ordering::Release);
        }
    }
    pub(super) fn record(&self, words: [u64; WORDS]) {
        match self.words[0].compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                core::sync::atomic::fence(Ordering::SeqCst);
                for (cell, value) in self.words[8..WORDS].iter().zip(&words[8..]) {
                    cell.store(*value, Ordering::Relaxed);
                }
                self.words[0].store(2, Ordering::Release);
            }
            Err(2) => self.count(5),
            Err(_) => self.count(4),
        }
    }
}

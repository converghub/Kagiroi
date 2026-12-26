// The transport serializes consumers. Final reference drops may occur on any
// core, including under the transport lock, so producers only set a flag.
use alloc::{sync::Weak, vec::Vec};
use core::sync::atomic::{AtomicBool, Ordering};

pub(crate) struct RetainedTokens<T> {
    entries: Vec<(u64, Weak<T>)>,
    next: usize,
}

impl<T> RetainedTokens<T> {
    pub(crate) const fn new() -> Self {
        Self {
            entries: Vec::new(),
            next: 0,
        }
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.next = 0;
    }

    /// A token stays reserved until its retirement is consumed.
    pub(crate) fn has_record(&self, token: u64) -> bool {
        self.entries.iter().any(|(key, _)| *key == token)
    }

    pub(crate) fn record(&mut self, token: u64, owner: &alloc::sync::Arc<T>) -> bool {
        if self.has_record(token) || self.entries.try_reserve(1).is_err() {
            return false;
        }
        self.entries
            .push((token, alloc::sync::Arc::downgrade(owner)));
        true
    }

    /// A drop can retire an entry behind the cursor. A stale notification
    /// can request an extra scan of these exact retained tokens.
    pub(crate) fn take_retired(&mut self, dropped: &AtomicBool) -> Option<u64> {
        if dropped.load(Ordering::Acquire) && dropped.swap(false, Ordering::AcqRel) {
            self.next = 0;
        }
        while let Some((_, file)) = self.entries.get(self.next) {
            if file.strong_count() == 0 {
                return Some(self.entries.swap_remove(self.next).0);
            }
            self.next += 1;
        }
        None
    }
}

//! Track which bytes are already in the uncommitted portion of the receive
//! ring. Only gaps allocate coverage: one bit per byte, even for alternating
//! single-byte arrivals. The payload remains in its final position.
use alloc::vec::Vec;

#[derive(Default, Debug)]
pub(super) struct ReceiveOrder {
    words: Coverage,
    head: usize,
    staged: usize,
    fin: Option<u32>,
}

#[derive(Default, Debug)]
struct Coverage {
    small: Vec<u64>,
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    mapped: Option<super::stream_rx::CoverageLease>,
}
impl core::ops::Deref for Coverage {
    type Target = [u64];
    fn deref(&self) -> &[u64] {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if let Some(large) = &self.mapped {
            return large;
        }
        &self.small
    }
}
impl core::ops::DerefMut for Coverage {
    fn deref_mut(&mut self) -> &mut [u64] {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if let Some(large) = &mut self.mapped {
            return large;
        }
        &mut self.small
    }
}

impl ReceiveOrder {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub(super) fn use_large(&mut self, coverage: super::stream_rx::CoverageLease) {
        assert!(!self.has_gaps() && self.fin.is_none());
        self.head = 0;
        self.words = Coverage {
            small: Vec::new(),
            mapped: Some(coverage),
        };
    }

    pub(super) fn has_gaps(&self) -> bool {
        self.staged != 0
    }

    pub(super) fn fin(&self) -> Option<u32> {
        self.fin
    }

    fn bit(&self, offset: usize) -> (usize, u64) {
        let index = (self.head + offset) % (self.words.len() * 64);
        (index / 64, 1 << (index % 64))
    }

    fn contains(&self, offset: usize) -> bool {
        let (word, bit) = self.bit(offset);
        self.words[word] & bit != 0
    }

    fn clear(&mut self, offset: usize) {
        let (word, bit) = self.bit(offset);
        if self.words[word] & bit != 0 {
            self.words[word] &= !bit;
            self.staged -= 1;
        }
    }

    pub(super) fn observe_fin(&mut self, next: u32, fin: u32, window: usize) {
        let distance = fin.wrapping_sub(next) as usize;
        if distance >= window
            || self
                .fin
                .is_some_and(|old| old.wrapping_sub(next) <= fin.wrapping_sub(next))
        {
            return;
        }
        self.fin = Some(fin);
        if self.has_gaps() {
            for index in distance..self.words.len() * 64 {
                self.clear(index);
            }
        }
    }

    /// Only commit coverage after every hole has been written. On refusal the
    /// previous coverage remains authoritative and new bytes are still hidden.
    pub(super) fn store(
        &mut self,
        offset: usize,
        bytes: &[u8],
        capacity: usize,
        mut write: impl FnMut(usize, &[u8]) -> bool,
    ) -> bool {
        if bytes.is_empty() {
            return true;
        }
        if offset
            .checked_add(bytes.len())
            .is_none_or(|end| end > capacity)
        {
            return false;
        }
        let words = capacity.div_ceil(64);
        if self.words.is_empty() {
            if self.words.small.try_reserve_exact(words).is_err() {
                return false;
            }
            self.words.small.resize(words, 0);
        }
        // Coverage can move only when no outstanding hole or FIN depends on it.
        if self.words.len() != words {
            return false;
        }
        let mut i = 0;
        while i < bytes.len() {
            if self.contains(offset + i) {
                i += 1;
                continue;
            }
            let start = i;
            i += 1;
            while i < bytes.len() && !self.contains(offset + i) {
                i += 1;
            }
            if !write(offset + start, &bytes[start..i]) {
                return false;
            }
        }
        for n in offset..offset + bytes.len() {
            let (word, bit) = self.bit(n);
            if self.words[word] & bit == 0 {
                self.words[word] |= bit;
                self.staged += 1;
            }
        }
        true
    }

    pub(super) fn prefix(&self) -> usize {
        (0..self.staged).take_while(|&i| self.contains(i)).count()
    }

    pub(super) fn published(&mut self, count: usize) {
        debug_assert!(count != 0 && self.prefix() == count);
        for i in 0..count {
            self.clear(i);
        }
        self.head = (self.head + count) % (self.words.len() * 64);
    }
}

#[cfg(test)]
mod tests {
    use super::ReceiveOrder;

    #[test]
    fn alternating_gaps_need_one_bit_per_byte_and_failed_staging_does_not_commit() {
        let mut order = ReceiveOrder::default();
        const CAP: usize = 4096;
        for i in (1..CAP).step_by(2) {
            assert!(order.store(i, &[42], CAP, |_, _| true));
        }
        assert_eq!(order.words.len() * 8, CAP / 8);
        assert!(!order.store(0, &[1; 8], CAP, |at, _| at < 4));
        assert_eq!(order.prefix(), 0);
        assert!(!order.store(CAP, &[3], CAP, |_, _| panic!("outside window")));
        assert!(order.store(0, &[7; CAP], CAP, |at, bytes| at % 2 == 0
            && bytes.len() == 1));
        assert_eq!(order.prefix(), CAP);
        order.published(CAP);
        assert!(!order.has_gaps());
    }
}

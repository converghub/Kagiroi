//! Returned UNPROJECT failures only. No owner lookup, allocation or retry.
use abi::endpoint_mmio_failure as wire;
use core::sync::atomic::{AtomicU64, Ordering};

#[repr(C, align(4096))]
pub(super) struct Mirror {
    words: [AtomicU64; wire::BYTES / 8],
}
impl Mirror {
    const fn new() -> Self {
        let initial = wire::initial_words();
        let mut words = [const { AtomicU64::new(0) }; wire::BYTES / 8];
        let mut i = 0;
        while i < words.len() {
            words[i] = AtomicU64::new(initial[i]);
            i += 1;
        }
        Self { words }
    }
    fn count(&self, index: usize) {
        let old = self.words[index].load(Ordering::Relaxed);
        if old.checked_add(1).is_none_or(|next| {
            self.words[index]
                .compare_exchange(old, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        }) {
            self.words[11].store(1, Ordering::Relaxed);
        }
    }
    fn record(&self, record: wire::Record) {
        let before = self.words[0].load(Ordering::Acquire);
        if before & 1 != 0
            || before > u64::MAX - 2
            || self.words[0]
                .compare_exchange(before, before + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            self.count(4);
            return;
        }
        if !record.valid() {
            self.count(4);
            self.words[0].store(before + 2, Ordering::Release);
            return;
        }
        let count = self.words[7].load(Ordering::Relaxed) as usize;
        let key = record.key();
        if (0..count).any(|i| {
            let offset = wire::HEADER_WORDS + i * wire::RECORD_WORDS;
            let load = |n: usize| self.words[offset + n].load(Ordering::Relaxed);
            [
                load(2),
                load(3),
                load(4),
                (load(1) >> 1) & 1,
                load(11),
                load(12),
                load(13),
                load(14),
            ] == key
        }) {
            self.count(5);
            self.words[0].store(before + 2, Ordering::Release);
            return;
        }
        if count == wire::CAPACITY {
            self.words[6].store(1, Ordering::Relaxed);
            self.count(4);
            self.words[0].store(before + 2, Ordering::Release);
            return;
        }
        let offset = wire::HEADER_WORDS + count * wire::RECORD_WORDS;
        for (cell, value) in self.words[offset..offset + wire::RECORD_WORDS]
            .iter()
            .zip(record.words(count as u64 + 1))
        {
            cell.store(value, Ordering::Relaxed);
        }
        self.words[7].store(count as u64 + 1, Ordering::Relaxed);
        self.words[0].store(before + 2, Ordering::Release);
    }
    #[cfg(test)]
    fn bytes(&self) -> [u8; wire::BYTES] {
        let mut b = [0; wire::BYTES];
        for (i, w) in self.words.iter().enumerate() {
            b[i * 8..i * 8 + 8].copy_from_slice(&w.load(Ordering::Acquire).to_le_bytes());
        }
        b
    }
}
const _: () = {
    assert!(core::mem::size_of::<Mirror>() == wire::BYTES);
    assert!(core::mem::align_of::<Mirror>() == 4096);
};
#[cfg(all(target_arch = "aarch64", not(test)))]
#[used]
#[unsafe(no_mangle)]
static KAGIROI_ENDPOINT_MMIO_FAILURE_V1: Mirror = Mirror::new();
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn record(mut record: wire::Record) {
    unsafe {
        core::arch::asm!("isb","mrs {0}, cntpct_el0","mrs {1}, cntfrq_el0",out(reg)record.counter,out(reg)record.frequency,options(nostack,preserves_flags));
    }
    KAGIROI_ENDPOINT_MMIO_FAILURE_V1.record(record);
}
#[cfg(test)]
mod tests {
    use super::*;
    fn failure(pointer: u64) -> wire::Record {
        let mut r = wire::Record::new(pointer);
        r.issuer = Some(1);
        r.site = wire::Site::UserCopy;
        r.status = -22;
        r.frequency = 24_000_000;
        r.counter = 10;
        r
    }
    #[test]
    fn actual_endpoint_publisher_keeps_first_key_capacity_and_contention_without_replay() {
        let m = Mirror::new();
        let first = failure(0x1000);
        m.record(first);
        let mut later = first;
        later.counter = 20;
        m.record(later);
        for i in 1..wire::CAPACITY {
            m.record(failure(0x1000 + i as u64));
        }
        m.record(failure(0x2000));
        let wire::Observation::Snapshot(s) = wire::decode(&m.bytes()).unwrap() else {
            panic!()
        };
        assert_eq!(s.records[0], Some(first));
        assert_eq!((s.count, s.ignored, s.loss), (16, 1, 1));
        assert!(s.overflow);
        let busy = Mirror::new();
        busy.words[0].store(1, Ordering::Release);
        busy.record(first);
        assert_eq!(busy.words[4].load(Ordering::Acquire), 1);
        assert_eq!(busy.words[7].load(Ordering::Acquire), 0);
        let invalid = Mirror::new();
        let mut bad = first;
        bad.request = Some(wire::Request {
            iommu_root: 1,
            endpoint: 2,
            target_root: 3,
            generation: 4,
        });
        invalid.record(bad);
        assert_eq!(invalid.words[7].load(Ordering::Acquire), 0);
        assert_eq!(invalid.words[4].load(Ordering::Acquire), 1);
    }
}

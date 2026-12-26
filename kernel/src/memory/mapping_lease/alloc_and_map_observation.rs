//! Independent bounded first rejection per exact target; no authority or locks.
use abi::alloc_and_map_failure as wire;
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
        match old.checked_add(1) {
            Some(next) => {
                if self.words[index]
                    .compare_exchange(old, next, Ordering::Relaxed, Ordering::Relaxed)
                    .is_err()
                {
                    self.words[11].store(1, Ordering::Relaxed);
                }
            }
            None => self.words[11].store(1, Ordering::Relaxed),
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
        if (0..count).any(|i| {
            self.words[wire::HEADER_WORDS + i * wire::RECORD_WORDS + 2].load(Ordering::Relaxed)
                == record.target_pid as u64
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
static KAGIROI_ALLOC_AND_MAP_FAILURE_V1: Mirror = Mirror::new();
#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) fn record(mut record: wire::Record) {
    // Only the clock is sampled here; owner/error values came from their branch.
    unsafe {
        core::arch::asm!("mrs {0}, cntpct_el0",out(reg) record.counter,options(nomem,nostack,preserves_flags));
        core::arch::asm!("mrs {0}, cntfrq_el0",out(reg) record.frequency,options(nomem,nostack,preserves_flags));
    }
    KAGIROI_ALLOC_AND_MAP_FAILURE_V1.record(record);
}
#[cfg(test)]
mod tests {
    use super::*;
    fn record(pid: u32) -> wire::Record {
        wire::Record {
            current_pid: pid,
            target_pid: pid,
            address: 0x318001000,
            permissions: 3,
            explicit_root_request: false,
            site: wire::Site::Map,
            source_errno: Some(12),
            authority_site: None,
            map_site: Some(wire::MapSite::PrepareRecord),
            identity: Some(wire::Identity {
                root: 0x60000000,
                root_allocation_generation: 1,
                incarnation: 2,
                address_revision: 1,
            }),
            counter: 10,
            frequency: 24000000,
        }
    }
    #[test]
    fn actual_alloc_map_publisher_preserves_first_per_target_and_bounded_loss() {
        let mirror = Mirror::new();
        let first = record(2);
        mirror.record(first);
        let mut later = first;
        later.source_errno = Some(16);
        mirror.record(later);
        for i in 1..wire::CAPACITY {
            mirror.record(record(4101 + i as u32));
        }
        mirror.record(record(9000));
        let wire::Observation::Snapshot(s) = wire::decode(&mirror.bytes()).unwrap() else {
            panic!()
        };
        assert_eq!(s.records[0], Some(first));
        assert_eq!(s.count, 16);
        assert_eq!(s.ignored, 1);
        assert_eq!(s.loss, 1);
        assert!(s.overflow);
        let busy = Mirror::new();
        busy.words[0].store(1, Ordering::Release);
        busy.record(first);
        assert_eq!(busy.words[4].load(Ordering::Acquire), 1);
        assert_eq!(busy.words[7].load(Ordering::Acquire), 0);
        let saturated = Mirror::new();
        saturated.words[4].store(u64::MAX, Ordering::Release);
        saturated.count(4);
        assert_eq!(saturated.words[4].load(Ordering::Acquire), u64::MAX);
        assert_eq!(saturated.words[11].load(Ordering::Acquire), 1);
    }
}

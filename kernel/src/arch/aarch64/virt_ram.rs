//! The optional physical RAM bank above the fixed QEMU dev-hotload reservation.
use core::sync::atomic::{AtomicU64, Ordering};

pub(crate) const GIB: u64 = 1 << 30;
pub(crate) const DRAM_START: u64 = GIB;
pub(crate) const EXTRA_START: u64 = DRAM_START + 2 * GIB;
pub(crate) const MAX_EXTRA_GIBS: usize = 6;
pub(crate) const MAX_END: u64 = EXTRA_START + MAX_EXTRA_GIBS as u64 * GIB;
const BLOCK: u64 = 2 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExtraRamRange {
    end: u64,
}

impl ExtraRamRange {
    pub(crate) fn from_firmware(base: u64, size: u64) -> Option<Self> {
        let end = base.checked_add(size)?;
        (base == DRAM_START && size % GIB == 0 && end > EXTRA_START && end <= MAX_END)
            .then_some(Self { end })
    }

    pub(crate) fn end(self) -> u64 {
        self.end
    }

    pub(crate) fn windows(self) -> core::ops::Range<usize> {
        (EXTRA_START / GIB) as usize..(self.end / GIB) as usize
    }
}

/// A direct boot can publish the actual RAM bank before configuring the
/// advisory reclaim counter. Preserve any larger registered reclaim floor.
pub(crate) fn fault_headroom_total_frames(ram_end: u64, registered_frames: u64) -> u64 {
    registered_frames.max(ram_end.saturating_sub(DRAM_START) / 4096)
}

/// Fresh RAM that user pages leave to the Kernel's heap: a 64th, 32 MiB of
/// 2 GiB. A program that finds no page is ended, and that takes a list of all
/// its pages first.
pub(crate) fn heap_floor(ram_end: u64) -> u64 {
    (ram_end.saturating_sub(DRAM_START) / 64) & !(BLOCK - 1)
}

/// The low bump allocator skips the fixed hotload capsule and rounds to 2 MiB.
pub(crate) fn available_low_bytes(cursor: u64, limit: u64) -> u64 {
    use abi::dev_hotload::{DEV_HOTLOAD_AARCH64_PHYS_BASE, DEV_HOTLOAD_AARCH64_PHYS_END};
    if !(DRAM_START..=limit).contains(&cursor) || limit > EXTRA_START {
        return 0;
    }
    let start = (cursor + BLOCK - 1) & !(BLOCK - 1);
    let before = limit
        .min(DEV_HOTLOAD_AARCH64_PHYS_BASE)
        .saturating_sub(start);
    let after = limit.saturating_sub(start.max(DEV_HOTLOAD_AARCH64_PHYS_END));
    before + after
}

pub(crate) struct ExtraRamBank {
    next: AtomicU64,
    end: AtomicU64,
}

impl ExtraRamBank {
    pub(crate) const fn new() -> Self {
        Self {
            next: AtomicU64::new(EXTRA_START),
            end: AtomicU64::new(0),
        }
    }

    /// The boot CPU has installed both data aliases and checked the firmware range.
    pub(crate) fn publish(&self, range: ExtraRamRange) -> bool {
        self.end
            .compare_exchange(0, range.end(), Ordering::Release, Ordering::Relaxed)
            .is_ok()
    }

    pub(crate) fn ram_end(&self, baseline_end: u64) -> u64 {
        match self.end.load(Ordering::Acquire) {
            0 => baseline_end,
            end => end,
        }
    }

    /// Reserve the boot heap from mapped firmware RAM before any user frames
    /// are issued. Large resident sets need concurrent space for the live
    /// mapping inventory and the allocator's exact retirement journals.
    pub(crate) fn reserve_boot_heap(&self, minimum: usize) -> Option<(u64, usize)> {
        let end = self.end.load(Ordering::Acquire);
        let bytes = end.checked_sub(DRAM_START)?;
        // The large-image profile simultaneously owns the live ELF mappings,
        // an unpublished fork, and the records required for exact rollback.
        let divisor = if cfg!(feature = "aarch64-large-user-images") {
            12
        } else {
            16
        };
        let size = usize::try_from(bytes / divisor / BLOCK * BLOCK).ok()?;
        if size <= minimum {
            return None;
        }
        self.allocate(size as u64).map(|start| (start, size))
    }

    pub(crate) fn available_bytes(&self) -> u64 {
        self.end
            .load(Ordering::Acquire)
            .saturating_sub(self.next.load(Ordering::Acquire))
    }

    pub(crate) fn allocate(&self, size: u64) -> Option<u64> {
        let limit = self.end.load(Ordering::Acquire);
        if size == 0 || limit == 0 {
            return None;
        }
        let bytes = size.checked_add(BLOCK - 1)? & !(BLOCK - 1);
        self.next
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |next| {
                next.checked_add(bytes).filter(|end| *end <= limit)
            })
            .ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fault_headroom_uses_booted_ram_even_without_a_reclaim_registration() {
        assert_eq!(fault_headroom_total_frames(0, 0), 0);
        assert_eq!(fault_headroom_total_frames(EXTRA_START, 0), 2 * GIB / 4096);
        assert_eq!(fault_headroom_total_frames(MAX_END, 0), 8 * GIB / 4096);
        let registered = MAX_END / 4096;
        assert_eq!(fault_headroom_total_frames(MAX_END, registered), registered);
    }

    #[test]
    fn user_pages_leave_the_heap_a_64th_of_the_ram() {
        assert_eq!(heap_floor(DRAM_START + 2 * GIB), 32 << 20);
        assert_eq!(heap_floor(MAX_END), 128 << 20);
        assert_eq!(heap_floor(DRAM_START + (258 << 20)), 4 << 20);
        assert_eq!(heap_floor(0), 0);
    }

    #[test]
    fn available_low_frames_exclude_uninitialized_and_reserved_space() {
        use abi::dev_hotload::DEV_HOTLOAD_AARCH64_PHYS_BASE as cap;
        assert_eq!(available_low_bytes(0, EXTRA_START), 0);
        assert_eq!(available_low_bytes(EXTRA_START + BLOCK, EXTRA_START), 0);
        assert_eq!(available_low_bytes(cap, EXTRA_START), 0);
        assert_eq!(available_low_bytes(cap - BLOCK, EXTRA_START), BLOCK);
        assert_eq!(available_low_bytes(cap - BLOCK + 1, EXTRA_START), 0);
        assert_eq!(available_low_bytes(DRAM_START, DRAM_START + GIB), GIB);
    }

    #[test]
    fn boot_heap_scales_with_verified_ram_and_is_disjoint_from_user_frames() {
        const MINIMUM: usize = 160 << 20;
        for gib in 3..=8 {
            let bank = ExtraRamBank::new();
            assert_eq!(bank.available_bytes(), 0);
            assert_eq!(bank.reserve_boot_heap(MINIMUM), None);
            assert!(bank.publish(ExtraRamRange::from_firmware(DRAM_START, gib * GIB).unwrap()));
            let expected_divisor = if cfg!(feature = "aarch64-large-user-images") {
                12
            } else {
                16
            };
            let size = gib * GIB / expected_divisor / BLOCK * BLOCK;
            assert_eq!(
                bank.reserve_boot_heap(MINIMUM),
                Some((EXTRA_START, size as usize))
            );
            assert_eq!(
                bank.available_bytes(),
                DRAM_START + gib * GIB - EXTRA_START - size
            );
            assert_eq!(bank.allocate(4096), Some(EXTRA_START + size));
            assert_eq!(bank.ram_end(EXTRA_START), DRAM_START + gib * GIB);
        }
        let bank = ExtraRamBank::new();
        assert!(bank.publish(ExtraRamRange::from_firmware(DRAM_START, 3 * GIB).unwrap()));
        assert_eq!(bank.reserve_boot_heap(256 << 20), None);
        assert_eq!(bank.allocate(GIB), Some(EXTRA_START));
        assert_eq!(bank.reserve_boot_heap(MINIMUM), None);
    }

    #[test]
    fn fresh_extents_are_disjoint_and_an_exhausted_bank_cannot_restart() {
        for gib in 3..=8 {
            let bank = ExtraRamBank::new();
            let range = ExtraRamRange::from_firmware(DRAM_START, gib * GIB).unwrap();
            let end = range.end();
            assert_eq!(range.windows(), 3..gib as usize + 1);
            assert_eq!(bank.allocate(1), None);
            assert_eq!(bank.ram_end(EXTRA_START), EXTRA_START);
            assert!(bank.publish(range));
            assert_eq!(bank.allocate(0), None);
            assert_eq!(bank.allocate(u64::MAX), None);
            assert_eq!(bank.allocate(4096), Some(EXTRA_START));
            assert_eq!(bank.allocate(end - EXTRA_START), None);
            assert_eq!(
                bank.allocate(end - EXTRA_START - BLOCK),
                Some(EXTRA_START + BLOCK)
            );
            assert_eq!(bank.available_bytes(), 0);
            assert_eq!(bank.allocate(1), None);
            assert!(!bank.publish(range));
            assert_eq!(bank.ram_end(EXTRA_START), end);
        }
        assert!(ExtraRamRange::from_firmware(DRAM_START + 4096, 8 * GIB).is_none());
        for size in [0, 2 * GIB, 3 * GIB - 1, 8 * GIB + 1, 9 * GIB, u64::MAX] {
            assert!(ExtraRamRange::from_firmware(DRAM_START, size).is_none());
        }
    }
}

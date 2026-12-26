use core::sync::atomic::{Ordering, fence};

pub use super::common::entry_main;

pub(crate) const PCI_MMIO_BASE: usize = 0x0000_0003_0800_0000;
pub(crate) const DMA_UVA_BASE: usize = 0x0000_0003_2000_0000;
pub(crate) const SCHED_HZ: u64 = 1000;

#[inline(always)]
pub(crate) fn mfence() {
    fence(Ordering::SeqCst);
}

#[inline(always)]
pub(crate) fn mfence_lfence() {
    fence(Ordering::SeqCst);
}

#[inline(always)]
pub(crate) fn flush_cache_range(_: *const u8, _: usize) {}

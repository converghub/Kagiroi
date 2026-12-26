pub use super::common::entry_main;

pub(crate) const PCI_MMIO_BASE: usize = 0x0000_0003_6000_0000;
pub(crate) const DMA_UVA_BASE: usize = 0x0000_0003_7000_0000;
pub(crate) const SCHED_HZ: u64 = 100;

#[inline(always)]
pub(crate) fn mfence() {
    unsafe {
        core::arch::asm!("mfence", options(nostack, preserves_flags));
    }
}

#[inline(always)]
pub(crate) fn mfence_lfence() {
    unsafe {
        core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags));
    }
}

#[inline(always)]
pub(crate) fn flush_cache_range(ptr: *const u8, len: usize) {
    if len == 0 {
        return;
    }
    let mut offset = 0usize;
    while offset < len {
        unsafe {
            core::arch::x86_64::_mm_clflush(ptr.add(offset));
        }
        offset = offset.saturating_add(64);
    }
    unsafe {
        core::arch::x86_64::_mm_mfence();
    }
}

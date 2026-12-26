use core::sync::atomic::{Ordering, fence};

pub(crate) const PCI_MMIO_BASE: usize = 0;
pub(crate) const DMA_UVA_BASE: usize = 0;
pub(crate) const SCHED_HZ: u64 = 0;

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

pub fn entry_main() -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic_handler(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[alloc_error_handler]
fn alloc_error_handler(_layout: core::alloc::Layout) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

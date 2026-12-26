use core::arch::asm;
use core::sync::atomic::{AtomicBool, Ordering};

const KERNEL_PHYS_OFFSET: usize = 0xffff_8000_0000_0000;
const LOW_MMIO_LIMIT: usize = 0x4000_0000;

static MMIO_HIGH_ALIAS_ENABLED: AtomicBool = AtomicBool::new(false);

#[inline(always)]
pub(crate) fn enable_mmio_high_alias() {
    MMIO_HIGH_ALIAS_ENABLED.store(true, Ordering::Release);
}

#[inline(always)]
pub(crate) fn remap_mmio_addr(addr: usize) -> usize {
    if MMIO_HIGH_ALIAS_ENABLED.load(Ordering::Acquire) && addr < LOW_MMIO_LIMIT {
        KERNEL_PHYS_OFFSET.wrapping_add(addr)
    } else {
        addr
    }
}

#[inline(always)]
pub(crate) unsafe fn write_reg32(addr: usize, value: u32) {
    unsafe {
        let addr = remap_mmio_addr(addr);
        // NOTE: HVF data-abort path may assert when ISV=0. Keep the instruction form simple.
        asm!(
            "str {value:w}, [{addr}]",
            addr = in(reg) addr,
            value = in(reg) value,
            options(nostack, preserves_flags)
        );
    }
}

#[inline(always)]
pub(crate) unsafe fn read_reg32(addr: usize) -> u32 {
    unsafe {
        let addr = remap_mmio_addr(addr);
        let mut out: u32;
        asm!(
            "ldr {out:w}, [{addr}]",
            addr = in(reg) addr,
            out = out(reg) out,
            options(nostack, preserves_flags)
        );
        out
    }
}

#[inline(always)]
pub(crate) unsafe fn write_reg8(addr: usize, value: u8) {
    unsafe {
        let addr = remap_mmio_addr(addr);
        asm!(
            "strb {value:w}, [{addr}]",
            addr = in(reg) addr,
            value = in(reg) value,
            options(nostack, preserves_flags)
        );
    }
}

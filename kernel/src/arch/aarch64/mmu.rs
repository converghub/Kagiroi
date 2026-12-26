use core::arch::asm;
use core::ptr::addr_of;

use super::paging::{L0_TABLE, build_tables};

pub(crate) use crate::aarch64_mmu_config_contract::{
    AARCH64_USER_MMU_CONFIG_V1, CONFIGURED_TCR_EL1_V1,
};

#[inline(always)]
fn calc_tcr() -> u64 {
    CONFIGURED_TCR_EL1_V1
}

#[inline(always)]
fn calc_sctlr() -> u64 {
    const SCTLR_M: u64 = 1 << 0;
    const SCTLR_C: u64 = 1 << 2;
    const SCTLR_SA: u64 = 1 << 3;
    const SCTLR_I: u64 = 1 << 12;
    // EL0 runtimes read the implemented I/D cache line sizes from CTR_EL0.
    const SCTLR_UCT: u64 = 1 << 15;
    // User JITs synchronize their own code through architectural by-VA cache operations.
    const SCTLR_UCI: u64 = 1 << 26;
    const SCTLR_RES1: u64 = (1 << 11) | (1 << 20) | (1 << 22) | (1 << 23) | (1 << 28) | (1 << 29);
    // Linux 互換バイナリは非アラインアクセスを前提にするため、
    // EL0 の alignment check は無効化する（SCTLR.A を立てない）。
    SCTLR_RES1 | SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_SA | SCTLR_UCT | SCTLR_UCI
}

unsafe fn activate_mmu_with_l0(l0_phys: u64) {
    unsafe {
        // Attr0=normal WB, Attr1=device-nGnRE, Attr2=normal non-cacheable
        let mair = 0xFF | (0x04 << 8) | (0x44 << 16);
        asm!(
            "msr mair_el1, {val:x}",
            val = in(reg) mair,
            options(nostack, preserves_flags)
        );

        let tcr = calc_tcr();
        asm!(
            "msr tcr_el1, {val:x}",
            val = in(reg) tcr,
            options(nostack, preserves_flags)
        );

        asm!(
            "msr ttbr0_el1, {val:x}",
            val = in(reg) l0_phys,
            options(nostack, preserves_flags)
        );
        asm!(
            "msr ttbr1_el1, {val:x}",
            val = in(reg) l0_phys,
            options(nostack, preserves_flags)
        );

        // Invalidate TLBs before enabling MMU
        asm!(
            "dsb ish; isb; tlbi vmalle1; dsb ish; isb",
            options(nostack, preserves_flags)
        );

        let sctlr = calc_sctlr();
        asm!(
            "msr sctlr_el1, {val:x}",
            val = in(reg) sctlr,
            options(nostack, preserves_flags)
        );
        asm!("isb", options(nostack, preserves_flags));
    }
}

/// # Safety
///
/// Caller must invoke this during primary CPU boot before concurrent MMU setup,
/// with `L0_TABLE` reserved for the kernel page tables.
pub unsafe fn init_mmu() {
    unsafe {
        build_tables();
        let l0_phys = addr_of!(L0_TABLE) as u64;
        activate_mmu_with_l0(l0_phys);
    }
}

/// # Safety
///
/// Caller must invoke this only after the primary CPU has initialized `L0_TABLE`
/// and while the secondary CPU is ready to switch to the shared page tables.
pub unsafe fn init_mmu_secondary() {
    unsafe {
        let l0_phys = addr_of!(L0_TABLE) as u64;
        activate_mmu_with_l0(l0_phys);
    }
}

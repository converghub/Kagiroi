use core::arch::asm;

#[inline(always)]
pub fn current_el() -> u8 {
    let el: u64;
    unsafe {
        asm!("mrs {val}, CurrentEL", val = out(reg) el, options(nostack, preserves_flags));
    }
    ((el >> 2) & 0b11) as u8
}

#[inline(always)]
/// Configures EL2 timer and interrupt-controller access for the EL1 kernel.
///
/// # Safety
/// The caller must execute during single-core early boot before EL1 timer/GIC
/// users depend on the registers being stable, and only on a platform where
/// these EL2 system registers are present.
pub unsafe fn setup_el2_for_timer() {
    unsafe {
        // Allow EL1 access to physical/virtual timers and cntpct/cntvct
        let mut cnthctl: u64;
        asm!(
            "mrs {val}, cnthctl_el2",
            val = out(reg) cnthctl,
            options(nostack, preserves_flags)
        );
        cnthctl |= (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3); // EL1PCTEN/EL1PCEN/EL1TVCT/EL1TVT
        asm!(
            "msr cnthctl_el2, {val}",
            val = in(reg) cnthctl,
            options(nostack, preserves_flags)
        );
        // Ensure CNTVOFF is zero for simplicity
        asm!("msr cntvoff_el2, xzr", options(nostack, preserves_flags));
        // Enable system register interface at EL2 as well
        let mut sre: u64;
        asm!("mrs {val}, ICC_SRE_EL2", val = out(reg) sre, options(nostack, preserves_flags));
        sre |= 0b111;
        asm!("msr ICC_SRE_EL2, {val}", val = in(reg) sre, options(nostack, preserves_flags));
        asm!("isb", options(nostack, preserves_flags));
    }
}

#[inline(always)]
/// Allows EL0 reads of the architectural counter registers.
///
/// # Safety
/// The caller must ensure the kernel policy allows exposing CNTVCT/CNTPCT to
/// user mode and must call this before untrusted EL0 tasks can depend on the
/// previous trap behavior.
pub unsafe fn enable_el0_cntvct() {
    unsafe {
        // Allow EL0 access to CNTVCT_EL0/CNTPCT_EL0 (userland rdtsc-like).
        // DisplayOS の early boot が `mrs cntvct_el0` を行うため、これが無いと
        // EC_SYSTEMREGISTERTRAP で EL0 sync へ落ちる。
        let mut cntkctl: u64 = 0;
        asm!(
            "mrs {val}, cntkctl_el1",
            val = out(reg) cntkctl,
            options(nostack, preserves_flags)
        );
        // EL0PCTEN (bit0) / EL0VCTEN (bit1)
        cntkctl |= (1 << 0) | (1 << 1);
        asm!(
            "msr cntkctl_el1, {val}",
            val = in(reg) cntkctl,
            options(nostack, preserves_flags)
        );
        asm!("isb", options(nostack, preserves_flags));
    }
}

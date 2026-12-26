use core::arch::asm;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use super::gic_redistributor_core::{self as redistributor, Error, Redistributor, Registers};
use crate::arch::aarch64::mem::{read_reg32, write_reg8, write_reg32};
use crate::arch::aarch64::timer::{
    ENABLE_GICR, SGI_EXECUTION_KICK, TIMER_PPI, USE_GICC_INTERFACE, timer_source,
};
use crate::arch::aarch64::uart::{UartWriter, uart_hex32, uart_hex64, uart_puts};

// GICv3 distributor base (GICD) on QEMU virt
const GICD_BASE: usize = 0x0800_0000;
const GICD_CTLR: usize = 0x0000;
const GICD_IGROUPR0: usize = 0x0080;
const GICD_ISENABLER0: usize = 0x0100;
const GICD_ICFGR1: usize = 0x0C04;
const GICD_IPRIORITYR: usize = 0x0400;
const GICD_ITARGETSR: usize = 0x0800;
const GICD_ISPENDR0: usize = 0x0200;
const GICD_SGIR: usize = 0x0F00;

// Legacy CPU interface (GICC) for GICv2 compatibility
pub const GICC_BASE: usize = 0x0801_0000;
pub const GICC_CTLR: usize = 0x0000;
pub const GICC_PMR: usize = 0x0004;
const GICC_BPR: usize = 0x0008;
pub const GICC_IAR: usize = 0x000C;
pub const GICC_EOIR: usize = 0x0010;

// QEMU virt low redistributor region. Never probe a guessed second region.
const GICR_BASE: usize = 0x080A_0000;
const GICR_LEN: usize = 0x00F6_0000;
const GICR_ISENABLER0: usize = 0x0100;
const GICR_ISPENDR0: usize = 0x0200;

static LOG_TIMER_TRACE_ONCE: AtomicBool = AtomicBool::new(false);

/// Raises the execution kick on every core in `core_mask` whose MPIDR has
/// been recorded. GICv3 sends one ICC_SGI1R_EL1 write per target affinity;
/// the GICv2 build uses the distributor target list. Delivery only: the
/// target's interrupt return decides everything.
pub fn raise_execution_kick(core_mask: u64) {
    let mut remaining = core_mask;
    while remaining != 0 {
        let core = remaining.trailing_zeros() as usize;
        remaining &= remaining - 1;
        if USE_GICC_INTERFACE {
            if core < 8 {
                unsafe {
                    write_reg32(
                        GICD_BASE + GICD_SGIR,
                        (1u32 << (16 + core)) | (SGI_EXECUTION_KICK & 0xF),
                    );
                }
            }
            continue;
        }
        let Some(mpidr) = super::cpu::core_mpidr(core) else {
            continue;
        };
        let aff0 = mpidr & 0xff;
        if aff0 >= 16 {
            continue;
        }
        let value = (((mpidr >> 32) & 0xff) << 48)
            | (((mpidr >> 16) & 0xff) << 32)
            | (u64::from(SGI_EXECUTION_KICK & 0xF) << 24)
            | (((mpidr >> 8) & 0xff) << 16)
            | (1u64 << aff0);
        unsafe {
            asm!(
                "msr ICC_SGI1R_EL1, {value}",
                "isb",
                value = in(reg) value,
                options(nostack, preserves_flags)
            );
        }
    }
}

/// Initializes the boot CPU's GIC distributor and CPU interface path.
///
/// # Safety
/// The caller must execute during early interrupt-controller bring-up, before
/// concurrent interrupt users exist, and only on a platform matching the fixed
/// QEMU virt GIC register layout used by this module.
pub(super) unsafe fn init_gic() -> Result<(), Error> {
    unsafe { init_gic_current(true) }
}

/// Initializes only the secondary's banked/local interface after BSP completion.
/// # Safety
/// The BSP must have completed init_gic before CPU_ON; local DAIF stays masked.
pub(super) unsafe fn init_gic_secondary() -> Result<(), Error> {
    unsafe { init_gic_current(false) }
}

fn raw_mpidr() -> u64 {
    let value;
    unsafe {
        asm!("mrs {value}, MPIDR_EL1", value = out(reg) value, options(nostack, preserves_flags));
    }
    value
}

fn current_redistributor(boot_diagnostic: bool) -> Result<Redistributor, Error> {
    redistributor::select(GICR_BASE, GICR_LEN, raw_mpidr(), |base| unsafe {
        // GICR_TYPER is a 64-bit register; one architectural load preserves
        // affinity and layout together on the actual HVF device interface.
        let address = crate::arch::aarch64::mem::remap_mmio_addr(base + 8);
        let typer: u64;
        asm!("ldr {value}, [{address}]", value = out(reg) typer,
            address = in(reg) address, options(nostack, preserves_flags));
        if boot_diagnostic {
            let _ = writeln!(
                UartWriter,
                "[GIC diagnostic] mpidr={:#x} base={:#x} typer={:#018x}",
                raw_mpidr(),
                base,
                typer
            );
        }
        typer
    })
}

fn local_sgi_base() -> usize {
    current_redistributor(false)
        .expect("current CPU must own one redistributor")
        .sgi_base()
}

struct MmioRegisters;
impl Registers for MmioRegisters {
    fn read(&mut self, address: usize) -> u32 {
        unsafe { read_reg32(address) }
    }
    fn write(&mut self, address: usize, value: u32) {
        unsafe { write_reg32(address, value) }
    }
    fn write_byte(&mut self, address: usize, value: u8) {
        unsafe { write_reg8(address, value) }
    }
    fn barrier(&mut self) {
        unsafe {
            asm!("dsb sy; isb", options(nostack, preserves_flags));
        }
    }
}

unsafe fn init_gic_current(primary: bool) -> Result<(), Error> {
    unsafe {
        if USE_GICC_INTERFACE {
            // GICv2 SGI/PPI registers are CPU-banked. Only CTLR is global.
            write_reg32(GICD_BASE + 0x180, u32::MAX);
            write_reg32(GICD_BASE + GICD_IGROUPR0, u32::MAX);
            let shift = (TIMER_PPI - 16) * 2;
            let config = read_reg32(GICD_BASE + GICD_ICFGR1) & !(3 << shift);
            write_reg32(GICD_BASE + GICD_ICFGR1, config);
            write_reg8(GICD_BASE + GICD_IPRIORITYR + TIMER_PPI as usize, 0x20);
            write_reg8(
                GICD_BASE + GICD_IPRIORITYR + SGI_EXECUTION_KICK as usize,
                0x20,
            );
            write_reg32(
                GICD_BASE + GICD_ISENABLER0,
                (1 << TIMER_PPI) | (1 << SGI_EXECUTION_KICK),
            );
            if primary {
                write_reg32(GICD_BASE + GICD_CTLR, 3);
            }
            asm!("dsb sy; isb", options(nostack, preserves_flags));
            write_reg32(GICC_BASE + GICC_PMR, 0xFF);
            write_reg32(GICC_BASE + GICC_BPR, 0);
            write_reg32(GICC_BASE + GICC_CTLR, 3);
            return Ok(());
        }
        if !ENABLE_GICR {
            return Err(Error::UnsupportedLayout);
        }
        // Resolve the actual local frame before any controller mutation.
        let frame = current_redistributor(true)?;
        let mut sre: u64;
        asm!("mrs {v}, ICC_SRE_EL1", v = out(reg) sre, options(nostack, preserves_flags));
        asm!("msr ICC_SRE_EL1, {v}", v = in(reg) sre | 7, options(nostack, preserves_flags));
        asm!("isb", options(nostack, preserves_flags));
        asm!("mrs {v}, ICC_SRE_EL1", v = out(reg) sre, options(nostack, preserves_flags));
        if sre & 1 == 0 {
            return Err(Error::Readback);
        }
        // The existing QEMU platform group-enable contract is global, BSP-only.
        if primary {
            write_reg32(GICD_BASE + GICD_CTLR, 3);
            asm!("dsb sy; isb", options(nostack, preserves_flags));
            let mut ready = false;
            for _ in 0..1000 {
                if read_reg32(GICD_BASE + GICD_CTLR) & (1 << 31) == 0 {
                    ready = true;
                    break;
                }
                core::hint::spin_loop();
            }
            if !ready {
                return Err(Error::WritePendingTimeout);
            }
        }
        redistributor::initialize(&frame, &mut MmioRegisters, TIMER_PPI, SGI_EXECUTION_KICK)?;
        asm!("msr ICC_PMR_EL1, {v}", v = in(reg) 0xFFu64, options(nostack, preserves_flags));
        // EOIR also deactivates; retain the existing HVF-compatible interface.
        asm!("msr ICC_CTLR_EL1, xzr", options(nostack, preserves_flags));
        asm!("msr ICC_BPR1_EL1, xzr", options(nostack, preserves_flags));
        asm!("msr ICC_IGRPEN1_EL1, {v}", v = in(reg) 1u64, options(nostack, preserves_flags));
        asm!("msr ICC_IGRPEN0_EL1, {v}", v = in(reg) 1u64, options(nostack, preserves_flags));
        asm!("isb", options(nostack, preserves_flags));
        let hppi0: u64;
        let hppi1: u64;
        asm!("mrs {v}, ICC_HPPIR0_EL1", v = out(reg) hppi0, options(nostack, preserves_flags));
        asm!("mrs {v}, ICC_HPPIR1_EL1", v = out(reg) hppi1, options(nostack, preserves_flags));
        // Early boot diagnostic only; never acknowledge an interrupt to inspect it.
        let _ = writeln!(
            UartWriter,
            "[INIT] GIC local mpidr={:#x} base={:#x} typer={:#x} waker={:#x} group={:#x} enable={:#x} pending={:#x} hppi0={} hppi1={}",
            raw_mpidr(),
            frame.base(),
            frame.typer(),
            read_reg32(frame.base() + redistributor::WAKER),
            read_reg32(frame.base() + redistributor::GROUP),
            read_reg32(frame.base() + redistributor::ENABLE),
            read_reg32(frame.base() + redistributor::PENDING),
            hppi0,
            hppi1
        );
        Ok(())
    }
}

pub fn log_timer_state(tag: &str) {
    let trace = !LOG_TIMER_TRACE_ONCE.swap(true, Ordering::Relaxed);
    if trace {
        uart_puts("[TDBG] log_timer_state enter\n");
    }
    let cnt: u64;
    let ctl: u64;
    let tval: u64;
    let gic_pend: u32;
    let gic_en: u32;
    let iar: u32;
    let hppi: u64;
    unsafe {
        match timer_source() {
            0 => {
                asm!(
                    "mrs {val}, cntvct_el0",
                    val = out(reg) cnt,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntv_ctl_el0",
                    val = out(reg) ctl,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntv_tval_el0",
                    val = out(reg) tval,
                    options(nostack, preserves_flags)
                );
            }
            2 => {
                asm!(
                    "mrs {val}, cntpct_el0",
                    val = out(reg) cnt,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntps_ctl_el1",
                    val = out(reg) ctl,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntps_tval_el1",
                    val = out(reg) tval,
                    options(nostack, preserves_flags)
                );
            }
            _ => {
                asm!(
                    "mrs {val}, cntpct_el0",
                    val = out(reg) cnt,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntp_ctl_el0",
                    val = out(reg) ctl,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "mrs {val}, cntp_tval_el0",
                    val = out(reg) tval,
                    options(nostack, preserves_flags)
                );
            }
        }
        if trace {
            uart_puts("[TDBG] after timer regs\n");
        }
        if USE_GICC_INTERFACE {
            gic_pend = read_reg32(GICD_BASE + GICD_ISPENDR0);
            gic_en = read_reg32(GICD_BASE + GICD_ISENABLER0);
            iar = 0;
            hppi = read_reg32(GICC_BASE + 0x18) as u64; // HPPIR, no acknowledge
        } else {
            gic_pend = read_reg32(local_sgi_base() + GICR_ISPENDR0);
            gic_en = read_reg32(local_sgi_base() + GICR_ISENABLER0);
            asm!(
                "mrs {val}, ICC_HPPIR1_EL1",
                val = out(reg) hppi,
                options(nostack, preserves_flags)
            );
            iar = 0;
        }
        if trace {
            uart_puts("[TDBG] after gic regs\n");
        }
    }
    uart_puts("[TIMER] ");
    uart_puts(tag);
    uart_puts(" ctl=");
    uart_hex64(ctl);
    if trace {
        uart_puts("[TDBG] after ctl print\n");
    }
    uart_puts(" tval=");
    uart_hex64(tval);
    if trace {
        uart_puts("[TDBG] after tval print\n");
    }
    uart_puts(" cnt=");
    uart_hex64(cnt);
    if trace {
        uart_puts("[TDBG] after cnt print\n");
    }
    uart_puts(" gpend=");
    uart_hex32(gic_pend);
    if trace {
        uart_puts("[TDBG] after gpend print\n");
    }
    uart_puts(" gen=");
    uart_hex32(gic_en);
    if trace {
        uart_puts("[TDBG] after gen print\n");
    }
    uart_puts(" iar=");
    uart_hex32(iar);
    if trace {
        uart_puts("[TDBG] after iar print\n");
    }
    uart_puts(" hppi=");
    uart_hex64(hppi);
    uart_puts("\n");
    if trace {
        uart_puts("[TDBG] log_timer_state exit\n");
    }
}

pub fn set_ppi_pending(intid: u32) {
    if !(16..32).contains(&intid) {
        return;
    }
    unsafe {
        if USE_GICC_INTERFACE {
            write_reg32(GICD_BASE + GICD_ISPENDR0, 1u32 << intid);
        } else {
            write_reg32(local_sgi_base() + GICR_ISPENDR0, 1u32 << intid);
        }
    }
}

pub fn enable_ppi(intid: u32) {
    if !(16..32).contains(&intid) {
        return;
    }
    unsafe {
        if USE_GICC_INTERFACE {
            let cur = read_reg32(GICD_BASE + GICD_ISENABLER0);
            write_reg32(GICD_BASE + GICD_ISENABLER0, cur | (1u32 << intid));
        } else {
            let cur = read_reg32(local_sgi_base() + GICR_ISENABLER0);
            write_reg32(local_sgi_base() + GICR_ISENABLER0, cur | (1u32 << intid));
        }
    }
}

pub fn enable_gic_intid(intid: u32) {
    let _ = configure_spi(intid, 1);
}

/// Exact SPI mechanism. Trigger is supplied only by retained firmware topology
/// for PCI; the existing legacy MMIO caller retains its explicit edge contract.
pub(crate) fn configure_spi(intid: u32, trigger: u32) -> bool {
    // Minimal SPI enable helper (virtio-mmio 等). Use distributor registers.
    // NOTE: gic-version=2 では ITARGETSR が必須。gic-version=3 でも ARE_NS 無効なら同様。
    if !(32..1020).contains(&intid) || !matches!(trigger, 1 | 4) {
        return false;
    }
    if !mask_spi(intid) {
        return false;
    }
    unsafe {
        let reg32 = (intid / 32) as usize;
        let bit = intid % 32;
        let igroup_off = GICD_IGROUPR0 + (reg32 * 4);
        let mut igroup = read_reg32(GICD_BASE + igroup_off);
        igroup |= 1u32 << bit; // Group1NS
        write_reg32(GICD_BASE + igroup_off, igroup);

        let icfgr_off = 0x0C00usize + ((intid / 16) as usize) * 4;
        let shift = (intid % 16) * 2;
        let mut icfgr = read_reg32(GICD_BASE + icfgr_off);
        icfgr &= !(0b11u32 << shift);
        let trigger_bits = if trigger == 1 { 0b10u32 } else { 0 };
        icfgr |= trigger_bits << shift;
        write_reg32(GICD_BASE + icfgr_off, icfgr);

        // priority
        write_reg8(GICD_BASE + GICD_IPRIORITYR + intid as usize, 0x20);
        // target CPU0 (SPIs only)
        if intid >= 32 {
            write_reg8(GICD_BASE + GICD_ITARGETSR + intid as usize, 0x01);
            // gic-version=3: route SPIs to CPU0 via IROUTER (legacy ITARGETSR may be ignored).
            // IROUTER is 64-bit; for CPU0 affinity 0 is sufficient.
            const GICD_IROUTER_BASE: usize = 0x6100;
            let off = GICD_IROUTER_BASE + ((intid as usize).saturating_sub(32) * 8);
            write_reg32(GICD_BASE + off, 0);
            write_reg32(GICD_BASE + off + 4, 0);
        }

        let isen_off = GICD_ISENABLER0 + (reg32 * 4);
        write_reg32(GICD_BASE + isen_off, 1u32 << bit);
        asm!("dsb sy", options(nostack, preserves_flags));
        distributor_write_complete()
            && read_reg32(GICD_BASE + isen_off) & (1u32 << bit) != 0
            && (read_reg32(GICD_BASE + icfgr_off) >> shift) & 3 == trigger_bits
    }
}

pub(crate) fn mask_spi(intid: u32) -> bool {
    if !(32..1020).contains(&intid) {
        return false;
    }
    let offset = (intid / 32) as usize * 4;
    let bit = 1u32 << (intid % 32);
    unsafe {
        write_reg32(GICD_BASE + 0x180 + offset, bit);
        asm!("dsb sy", options(nostack, preserves_flags));
        distributor_write_complete() && read_reg32(GICD_BASE + GICD_ISENABLER0 + offset) & bit == 0
    }
}
fn distributor_write_complete() -> bool {
    // GICv3 RWP; this reserved bit reads zero on the supported GICv2 path.
    // Match the existing init bound. Timeout is unknown, never a retry/pass.
    for _ in 0..1000 {
        if unsafe { read_reg32(GICD_BASE + GICD_CTLR) } & (1 << 31) == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

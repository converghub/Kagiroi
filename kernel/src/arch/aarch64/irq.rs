use core::arch::asm;
use core::fmt::Write;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::arch::aarch64::TrapFrame;
use crate::arch::aarch64::gic::{GICC_BASE, GICC_EOIR, GICC_IAR};
use crate::arch::aarch64::mem::{read_reg32, write_reg32};
use crate::arch::aarch64::paging::{read_ttbr0, write_ttbr0};
use crate::arch::aarch64::timer::{
    SGI_EXECUTION_KICK, TIMER_PPI, USE_GICC_INTERFACE, tick_count, timer_is_virtual, timer_source,
};
use crate::arch::aarch64::uart::{UartWriter, uart_puts, uart_read_byte};

#[cfg_attr(
    feature = "aarch64-live-entry-cycle",
    unsafe(export_name = "KAGIROI_LIVE_IRQ_COUNT_V1")
)]
static IRQ_COUNT: AtomicU64 = AtomicU64::new(0);

static IRQ_PUSH_KBD_DEBUG: AtomicU32 = AtomicU32::new(0);
static IRQ_RING2_UVA_LOG_KBD: AtomicU32 = AtomicU32::new(0);
static IRQ_RING2_UVA_LOG_MOUSE: AtomicU32 = AtomicU32::new(0);
static IRQ_RING2_KVA_LOG_KBD: AtomicU32 = AtomicU32::new(0);
static IRQ_RING2_KVA_LOG_MOUSE: AtomicU32 = AtomicU32::new(0);
static SERIAL_POLL_LOGGED: AtomicU32 = AtomicU32::new(0);
static SERIAL_RX_TRACE_COUNT: AtomicU32 = AtomicU32::new(0);
const SERIAL_RX_DIAGNOSTIC_EVENT: &str = "[PF][uart] rx received";
const SCANCODE_QUEUE_DIAGNOSTIC_EVENT: &str = "[IRQ] scq push event=keyboard";
const KEYBOARD_PUSH_DIAGNOSTIC_EVENT: &str = "[IRQ] kbd push event=keyboard";
static USER_PREEMPT_PICK_SEQ: AtomicU32 = AtomicU32::new(0);
static HANDOFF_TIMER_PREEMPT_LOG: AtomicU32 = AtomicU32::new(0);
static HANDOFF_TIMER_RESUME_LOG: AtomicU32 = AtomicU32::new(0);

const IRQ_RETURN_RECEIPT_NOOP_V1: u64 = 0x4b47_4952_5154_0001;
const IRQ_RETURN_RECEIPT_TIMER_REARM_V1: u64 = 0x4b47_4952_5154_0002;

/// Move-only receipt transported through the IRQ frame between final EOI and
/// the exact architectural return frontier. Only a completed timer IRQ mints
/// the rearm variant; every other completed IRQ mints the nonzero no-op. This
/// is a frame-local one-shot contract and makes no cross-entry generation
/// claim. Zero is cleared storage and is therefore invalid on consumption.
#[must_use = "IRQ return receipt must cross the exact return frontier"]
struct IrqReturnReceiptV1(u64);

#[derive(Debug, Eq, PartialEq)]
enum IrqReturnReceiptDispositionV1 {
    Noop,
    TimerRearm,
    Invalid,
}

impl IrqReturnReceiptV1 {
    const fn for_completed_intid(intid: u32) -> Self {
        if intid == TIMER_PPI {
            Self(IRQ_RETURN_RECEIPT_TIMER_REARM_V1)
        } else {
            Self(IRQ_RETURN_RECEIPT_NOOP_V1)
        }
    }

    const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    const fn into_raw(self) -> u64 {
        self.0
    }

    const fn consume(self) -> IrqReturnReceiptDispositionV1 {
        match self.0 {
            IRQ_RETURN_RECEIPT_NOOP_V1 => IrqReturnReceiptDispositionV1::Noop,
            IRQ_RETURN_RECEIPT_TIMER_REARM_V1 => IrqReturnReceiptDispositionV1::TimerRearm,
            _ => IrqReturnReceiptDispositionV1::Invalid,
        }
    }
}

#[inline(always)]
fn disable_timer_irq_for_return_frontier_v1() {
    unsafe {
        match timer_source() {
            0 => asm!(
                "msr cntv_ctl_el0, {val}",
                val = in(reg) 0u64,
                options(nostack, preserves_flags)
            ),
            2 => asm!(
                "msr cntps_ctl_el1, {val}",
                val = in(reg) 0u64,
                options(nostack, preserves_flags)
            ),
            _ => asm!(
                "msr cntp_ctl_el0, {val}",
                val = in(reg) 0u64,
                options(nostack, preserves_flags)
            ),
        }
        asm!("isb", options(nostack, preserves_flags));
    }
}

#[inline(always)]
fn timer_return_frontier_interval_ticks_v1(freq: u64) -> u64 {
    core::cmp::max(1, freq / 1000)
}

/// A timer IRQ leaves this core's timer off (deasserted above, before EOI)
/// until its return frontier rearms it. Work at the return safe point can
/// wait in WFI for other cores (a fatal member's own retirement waits for
/// their acknowledgements); such a wait ends only at an interrupt, and none
/// is guaranteed to reach this core. Arm the same periodic interval when the
/// timer is off, so every wait rechecks its exact condition; nothing is
/// granted or completed here. The frontier still rearms the full interval
/// for the context it returns to.
pub(crate) fn arm_disabled_timer_for_return_window_wait_v1() {
    if cfg!(feature = "aarch64-skip-timer") {
        return;
    }
    let ctl: u64;
    unsafe {
        match timer_source() {
            0 => {
                asm!("mrs {val}, cntv_ctl_el0", val = out(reg) ctl, options(nostack, preserves_flags))
            }
            2 => {
                asm!("mrs {val}, cntps_ctl_el1", val = out(reg) ctl, options(nostack, preserves_flags))
            }
            _ => {
                asm!("mrs {val}, cntp_ctl_el0", val = out(reg) ctl, options(nostack, preserves_flags))
            }
        }
    }
    // ENABLE (bit 0) is clear only between the timer PPI deassert and the
    // frontier rearm; a masked or running timer is left as it is.
    if ctl & 1 == 0 {
        rearm_timer_irq_at_return_frontier_v1();
    }
}

#[inline(always)]
fn rearm_timer_irq_at_return_frontier_v1() {
    unsafe {
        let freq: u64;
        asm!(
            "mrs {val}, cntfrq_el0",
            val = out(reg) freq,
            options(nostack, preserves_flags)
        );
        let interval = timer_return_frontier_interval_ticks_v1(freq);
        match timer_source() {
            0 => {
                asm!(
                    "msr cntv_tval_el0, {val}",
                    val = in(reg) interval,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntv_ctl_el0, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
            2 => {
                asm!(
                    "msr cntps_tval_el1, {val}",
                    val = in(reg) interval,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntps_ctl_el1, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
            _ => {
                asm!(
                    "msr cntp_tval_el0, {val}",
                    val = in(reg) interval,
                    options(nostack, preserves_flags)
                );
                asm!(
                    "msr cntp_ctl_el0, {val}",
                    val = in(reg) 1u64,
                    options(nostack, preserves_flags)
                );
            }
        }
        asm!("isb", options(nostack, preserves_flags));
    }
}

/// Consume the raw frame receipt exactly once after the ActiveEL0 return
/// claim. A malformed receipt is architectural state loss and fails closed.
#[unsafe(no_mangle)]
pub extern "C" fn timer_irq_rearm_at_return_frontier_v1(raw_receipt: u64) {
    match IrqReturnReceiptV1::from_raw(raw_receipt).consume() {
        IrqReturnReceiptDispositionV1::Noop => {}
        IrqReturnReceiptDispositionV1::TimerRearm => {
            rearm_timer_irq_at_return_frontier_v1();
        }
        IrqReturnReceiptDispositionV1::Invalid => {
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
    }
    // Inline, lock-free final service start; no Rust/claim work follows the
    // counter sample. Periodic rearm above remains IRQ-owned, never dispatch-owned.
    super::timer::start_handoff_timer_service_at_return_frontier();
}

const SCANCODE_QUEUE_LEN: usize = 256;
static SCANCODE_Q_HEAD: AtomicUsize = AtomicUsize::new(0);
static SCANCODE_Q_TAIL: AtomicUsize = AtomicUsize::new(0);
static mut SCANCODE_Q: [u8; SCANCODE_QUEUE_LEN] = [0; SCANCODE_QUEUE_LEN];
pub(crate) static SYS_GET_SC_LOG: AtomicUsize = AtomicUsize::new(0);
static SCQ_PUSH_LOG: AtomicUsize = AtomicUsize::new(0);

#[repr(C)]
pub(crate) struct ExoEvent {
    pub(crate) type_: u32,
    pub(crate) data32: u32,
    pub(crate) data64: u64,
}

const EVENT_TYPE_IRQ: u32 = abi::event::EVENT_TYPE_IRQ;
const EVENT_TYPE_PGF: u32 = abi::event::EVENT_TYPE_PGF;
const EVENT_TYPE_ABORT_OVERFLOW: u32 = abi::event::EVENT_TYPE_ABORT_OVERFLOW;
const EVENT_TYPE_RECLAIM: u32 = abi::event::EVENT_TYPE_RECLAIM;
const IRQ_KEYBOARD: u32 = abi::event::IRQ_KEYBOARD;
const IRQ_MOUSE: u32 = abi::event::IRQ_MOUSE;

const MAX_IRQ_LINES: usize = 256;

#[cfg_attr(
    feature = "aarch64-live-entry-cycle",
    unsafe(export_name = "KAGIROI_LIVE_IRQ_OWNER_V1")
)]
static OWNER_V1: [AtomicU32; MAX_IRQ_LINES] = [const { AtomicU32::new(0) }; MAX_IRQ_LINES];
#[cfg_attr(
    feature = "aarch64-live-entry-cycle",
    unsafe(export_name = "KAGIROI_LIVE_IRQ_AFFINITY_V1")
)]
static AFFINITY_V1: [AtomicU64; MAX_IRQ_LINES] = [const { AtomicU64::new(0) }; MAX_IRQ_LINES];
#[cfg_attr(
    feature = "aarch64-live-entry-cycle",
    unsafe(export_name = "KAGIROI_LIVE_IRQ_SEQUENCE_V1")
)]
static SEQUENCE_V1: [AtomicU64; MAX_IRQ_LINES] = [const { AtomicU64::new(0) }; MAX_IRQ_LINES];

#[cfg(not(feature = "aarch64-live-entry-cycle"))]
use self::{
    AFFINITY_V1 as IRQ_AFFINITY_MASK, OWNER_V1 as IRQ_OWNER_PID,
    SEQUENCE_V1 as IRQ_BINDING_SEQUENCE,
};

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(crate) use live_irq::migrate_live_interrupts;
#[cfg(feature = "aarch64-live-entry-cycle")]
use live_irq::{IRQ_AFFINITY_MASK, IRQ_BINDING_SEQUENCE, IRQ_OWNER_PID};

#[cfg(feature = "aarch64-live-entry-cycle")]
mod live_irq {
    use super::{AFFINITY_V1, IRQ_COUNT, MAX_IRQ_LINES, OWNER_V1, SEQUENCE_V1};
    use core::sync::atomic::{
        AtomicBool, AtomicU32, AtomicU64,
        Ordering::{Acquire, Release},
    };

    // Only routing scalars move. Pins, delivery guards and the shared Ring2
    // mapping retain their addresses. Guards refer to lines by index.
    #[repr(C)]
    pub(super) struct Line {
        pub(super) sequence: AtomicU64,
        pub(super) affinity: AtomicU64,
        pub(super) owner: AtomicU32,
        reserved: u32,
    }

    #[repr(C)]
    pub(super) struct Table {
        count: AtomicU64,
        pub(super) lines: [Line; MAX_IRQ_LINES],
    }
    const _: () = assert!(core::mem::size_of::<Table>() == 8 + 24 * MAX_IRQ_LINES);

    #[unsafe(export_name = "KAGIROI_LIVE_IRQ_V2")]
    pub(super) static V2: Table = Table {
        count: AtomicU64::new(0),
        lines: [const {
            Line {
                sequence: AtomicU64::new(0),
                affinity: AtomicU64::new(0),
                owner: AtomicU32::new(0),
                reserved: 0,
            }
        }; MAX_IRQ_LINES],
    };
    pub(super) static INTERLEAVED: AtomicBool = AtomicBool::new(false);

    pub(super) struct Column<T: 'static>(&'static [T; MAX_IRQ_LINES], fn(&Line) -> &T);
    impl<T> core::ops::Index<usize> for Column<T> {
        type Output = T;
        fn index(&self, i: usize) -> &T {
            if INTERLEAVED.load(Acquire) {
                (self.1)(&V2.lines[i])
            } else {
                &self.0[i]
            }
        }
    }

    pub(super) static IRQ_OWNER_PID: Column<AtomicU32> = Column(&OWNER_V1, |l| &l.owner);
    pub(super) static IRQ_AFFINITY_MASK: Column<AtomicU64> = Column(&AFFINITY_V1, |l| &l.affinity);
    pub(super) static IRQ_BINDING_SEQUENCE: Column<AtomicU64> =
        Column(&SEQUENCE_V1, |l| &l.sequence);

    pub(super) fn count() -> &'static AtomicU64 {
        if INTERLEAVED.load(Acquire) {
            &V2.count
        } else {
            &IRQ_COUNT
        }
    }

    fn read(i: usize) -> [u64; 3] {
        [
            IRQ_BINDING_SEQUENCE[i].load(Acquire),
            IRQ_AFFINITY_MASK[i].load(Acquire),
            u64::from(IRQ_OWNER_PID[i].load(Acquire)),
        ]
    }

    fn fold(hash: u64, value: u64) -> u64 {
        (hash ^ value).wrapping_mul(0x100000001b3)
    }

    // BSP only, after every PE has parked and before the epoch is released.
    // Keep the source intact for byte-for-byte comparison after publication.
    pub(crate) fn migrate_live_interrupts(source: u64, target: u64) -> [u64; 4] {
        assert!(matches!(source, 1 | 2) && matches!(target, 1 | 2));
        assert_eq!(INTERLEAVED.load(Acquire), source == 2);
        let total = count().load(Acquire);
        let mut before = fold(0xcbf29ce484222325, total);
        let mut populated = 0;
        for i in 0..MAX_IRQ_LINES {
            let row = read(i);
            before = row.into_iter().fold(before, fold);
            populated += u64::from(row != [0; 3]);
            if target != source {
                let dst = &V2.lines[i];
                let (sequence, affinity, owner) = if target == 2 {
                    (&dst.sequence, &dst.affinity, &dst.owner)
                } else {
                    (&SEQUENCE_V1[i], &AFFINITY_V1[i], &OWNER_V1[i])
                };
                affinity.store(row[1], Release);
                owner.store(row[2] as u32, Release);
                sequence.store(row[0], Release);
            }
        }
        if target != source {
            let dst = if target == 2 { &V2.count } else { &IRQ_COUNT };
            dst.store(total, Release);
            INTERLEAVED.store(target == 2, Release);
        }
        let observed = count().load(Acquire);
        assert_eq!(observed, total);
        let mut after = fold(0xcbf29ce484222325, observed);
        for i in 0..MAX_IRQ_LINES {
            let row = read(i);
            if source != target {
                let old = &V2.lines[i];
                let expected = if source == 2 {
                    [
                        old.sequence.load(Acquire),
                        old.affinity.load(Acquire),
                        u64::from(old.owner.load(Acquire)),
                    ]
                } else {
                    [
                        SEQUENCE_V1[i].load(Acquire),
                        AFFINITY_V1[i].load(Acquire),
                        u64::from(OWNER_V1[i].load(Acquire)),
                    ]
                };
                assert_eq!(row, expected);
            }
            after = row.into_iter().fold(after, fold);
        }
        assert_eq!(before, after);
        [before, after, populated, total]
    }
}

static IRQ_ACTIVE_DELIVERIES: [AtomicU32; MAX_IRQ_LINES] =
    [const { AtomicU32::new(0) }; MAX_IRQ_LINES];
static PCI_IRQ_LINES: [super::pci_irq_core::Line; MAX_IRQ_LINES] =
    [const { super::pci_irq_core::Line::new() }; MAX_IRQ_LINES];
type PciIrqPin =
    crate::cap::res_table::ResDependencyPinV1<'static, { crate::cap::res_table::RES_TABLE_SIZE }>;
static PCI_IRQ_PINS: [crate::sync::Mutex<Option<PciIrqPin>>; MAX_IRQ_LINES] =
    [const { crate::sync::Mutex::new(None) }; MAX_IRQ_LINES];

/// A device-on lifetime dependency, distinct from the line's own binding pin.
/// Only actual same-batch CAP authority can construct it. Data cannot.
pub(crate) struct DmaIrqDependencyV2 {
    pin: PciIrqPin,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    capability: crate::cap::Capability,
    root: u64,
    ring_generation: u64,
}
pub(crate) struct DmaIrqBorrowV2 {
    _delivery: IrqDeliveryGuardV1,
}
impl DmaIrqDependencyV2 {
    pub(crate) fn identity(&self) -> (u32, u64, u64) {
        (
            self.capability.res_id,
            self.authority.incarnation,
            self.ring_generation,
        )
    }
    pub(crate) fn retained_for(&self, pid: u32, root: u64) -> bool {
        pid != 0
            && root != 0
            && self.authority.meta.owner == pid
            && self.root == root
            && self.pin.matches_authority_exact(
                crate::cap::resid::ResId::new(self.capability.res_id),
                self.authority,
            )
    }
    pub(crate) fn borrow(&self) -> Option<DmaIrqBorrowV2> {
        let intid = self.capability.res_id & 0x0fff_ffff;
        let guard = begin_irq_delivery(intid)?;
        let line = &PCI_IRQ_LINES[guard.index];
        if guard.owner_pid != self.authority.meta.owner
            || line.owner() != guard.owner_pid
            || line.root() != self.root
            || line.incarnation() != self.authority.incarnation
            || !matches!(line.phase(), abi::pci_irq::BOUND | abi::pci_irq::MASKED)
            || IRQ_RING2_BINDINGS[guard.index]
                .owner_l0
                .load(Ordering::Acquire)
                != self.root
            || IRQ_BINDING_SEQUENCE[guard.index].load(Ordering::Acquire) != self.ring_generation
            || !self.pin.matches_authority_exact(
                crate::cap::resid::ResId::new(self.capability.res_id),
                self.authority,
            )
        {
            return None;
        }
        Some(DmaIrqBorrowV2 { _delivery: guard })
    }
}
pub(crate) fn retain_dma_irq_dependency_v2(
    pid: u32,
    root: u64,
    cap: crate::cap::Capability,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
) -> Option<DmaIrqDependencyV2> {
    if cap.res_id >> 28 != 1
        || cap.rights != abi::pci_irq::RIGHTS
        || !caps.inputs_owned_by(pid)
        || !caps.revalidate_capability(cap)
    {
        return None;
    }
    let authority = caps.authority_for(cap)?;
    if authority.meta.owner != pid {
        return None;
    }
    let intid = cap.res_id & 0x0fff_ffff;
    let guard = begin_irq_delivery(intid)?;
    let line = &PCI_IRQ_LINES[guard.index];
    if guard.owner_pid != pid
        || line.owner() != pid
        || line.root() != root
        || line.incarnation() != authority.incarnation
        || !matches!(line.phase(), abi::pci_irq::BOUND | abi::pci_irq::MASKED)
        || IRQ_RING2_BINDINGS[guard.index]
            .owner_l0
            .load(Ordering::Acquire)
            != root
        || !PCI_IRQ_PINS[guard.index].lock().as_ref().is_some_and(|p| {
            p.matches_authority_exact(crate::cap::resid::ResId::new(cap.res_id), authority)
        })
    {
        return None;
    }
    let generation = IRQ_BINDING_SEQUENCE[guard.index].load(Ordering::Acquire);
    if generation == 0 || generation % 2 != 0 {
        return None;
    }
    let pin = crate::cap::res_table::RES_TABLE
        .pin_dependency_authority(crate::cap::resid::ResId::new(cap.res_id), authority)
        .ok()?;
    Some(DmaIrqDependencyV2 {
        pin,
        authority,
        capability: cap,
        root,
        ring_generation: generation,
    })
}

fn irq_binding_update_sequences(sequence: u64) -> Option<(u64, u64)> {
    if sequence & 1 != 0 {
        return None;
    }
    Some((sequence.checked_add(1)?, sequence.checked_add(2)?))
}

struct IrqDeliveryGuardV1 {
    index: usize,
    owner_pid: u32,
    _runtime_generation: crate::sched::config::RuntimeGenerationOperationGuardV1,
}

impl Drop for IrqDeliveryGuardV1 {
    fn drop(&mut self) {
        IRQ_ACTIVE_DELIVERIES[self.index].fetch_sub(1, Ordering::Release);
    }
}

fn begin_irq_delivery(intid: u32) -> Option<IrqDeliveryGuardV1> {
    let index = intid as usize;
    if index >= MAX_IRQ_LINES {
        return None;
    }
    let sequence = IRQ_BINDING_SEQUENCE[index].load(Ordering::Acquire);
    if sequence & 1 != 0 {
        return None;
    }
    let owner_pid = IRQ_OWNER_PID[index].load(Ordering::Acquire);
    let runtime_generation = crate::sched::config::begin_runtime_generation_operation(owner_pid)?;
    IRQ_ACTIVE_DELIVERIES[index].fetch_add(1, Ordering::AcqRel);
    if IRQ_BINDING_SEQUENCE[index].load(Ordering::Acquire) != sequence
        || IRQ_OWNER_PID[index].load(Ordering::Acquire) != owner_pid
    {
        IRQ_ACTIVE_DELIVERIES[index].fetch_sub(1, Ordering::Release);
        return None;
    }
    Some(IrqDeliveryGuardV1 {
        index,
        owner_pid,
        _runtime_generation: runtime_generation,
    })
}

pub(crate) struct IrqBindingUpdateGuardV1 {
    index: usize,
    owner_pid: u32,
    observed_owner_pid: u32,
    sequence: u64,
    committed: bool,
    _runtime_generation: crate::sched::config::RuntimeGenerationOperationGuardV1,
}

impl IrqBindingUpdateGuardV1 {
    pub(crate) fn pci_binding_vacant(&self) -> bool {
        self.observed_owner_pid == 0
            && PCI_IRQ_LINES[self.index].owner() == 0
            && PCI_IRQ_LINES[self.index].phase() == 0
    }
    /// Called with actual CAP/RES custody before the binding's infallible
    /// publication. The same seal covers hardware unmask and exact owner move.
    pub(crate) fn prepare_pci_line(
        &self,
        authority: crate::cap::res_table::ResAuthoritySnapshotV1,
        pin: PciIrqPin,
        owner_root: u64,
    ) -> bool {
        let Some(trigger) = super::pci::firmware_irq_trigger(self.index as u32) else {
            return false;
        };
        let resource = crate::cap::resid::ResId::make(1, self.index as u32);
        if trigger != 4
            || owner_root == 0
            || authority.meta.owner != self.owner_pid
            || !pin.matches_authority_exact(resource, authority)
            || !self.pci_binding_vacant()
            || !PCI_IRQ_LINES[self.index].bind(authority.incarnation, self.owner_pid, owner_root)
        {
            return false;
        }
        let mut retained = PCI_IRQ_PINS[self.index].lock();
        if retained.is_some() {
            irq_lifecycle_fail_stop();
        }
        *retained = Some(pin);
        drop(retained); // before the first hardware effect
        PCI_IRQ_LINES[self.index].initialized(true);
        let known = super::gic::configure_spi(self.index as u32, trigger);
        if !known {
            let line = &PCI_IRQ_LINES[self.index];
            line.initialized(false);
            if line.begin(abi::pci_irq::RETIRE_LINE, false) {
                let off = super::gic::mask_spi(self.index as u32);
                line.hardware(abi::pci_irq::RETIRE_LINE, off);
                line.complete(abi::pci_irq::RETIRE_LINE, off, false);
            }
        }
        known
    }
    pub(crate) fn observed_owner_pid(&self) -> u32 {
        self.observed_owner_pid
    }
    pub(crate) fn owner_root(&self) -> u64 {
        IRQ_RING2_BINDINGS[self.index]
            .owner_l0
            .load(Ordering::Acquire)
    }

    pub(crate) fn ring2_snapshot(&self) -> Ring2Snapshot {
        let binding = &IRQ_RING2_BINDINGS[self.index];
        Ring2Snapshot {
            state_kva: binding.state_kva.load(Ordering::Acquire),
            buf_kva: binding.buf_kva.load(Ordering::Acquire),
            doorbell_kva: binding.doorbell_kva.load(Ordering::Acquire),
            len: binding.len.load(Ordering::Acquire),
            state_uva: binding.state_uva.load(Ordering::Acquire),
            buf_uva: binding.buf_uva.load(Ordering::Acquire),
            doorbell_uva: binding.doorbell_uva.load(Ordering::Acquire),
        }
    }

    pub(crate) fn commit_ring2<F, R>(
        mut self,
        owner_l0: u64,
        state_kva: u64,
        buf_kva: u64,
        doorbell_kva: u64,
        len: u32,
        state_uva: u64,
        buf_uva: u64,
        doorbell_uva: u64,
        commit_authority: F,
    ) where
        F: FnOnce() -> R,
    {
        IRQ_RING2_BINDINGS[self.index].update(IrqRing2BindingUpdate {
            owner_l0,
            state_kva,
            buf_kva,
            doorbell_kva,
            len,
            state_uva,
            buf_uva,
            doorbell_uva,
        });
        let committed_authority = commit_authority();
        self.publish_owner_and_complete();
        drop(committed_authority);
    }

    fn publish_owner_and_complete(&mut self) {
        if IRQ_OWNER_PID[self.index]
            .compare_exchange(
                self.observed_owner_pid,
                self.owner_pid,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            irq_lifecycle_fail_stop();
        }
        let next_sequence = self
            .sequence
            .checked_add(2)
            .unwrap_or_else(|| irq_lifecycle_fail_stop());
        let updating_sequence = self
            .sequence
            .checked_add(1)
            .unwrap_or_else(|| irq_lifecycle_fail_stop());
        if IRQ_BINDING_SEQUENCE[self.index]
            .compare_exchange(
                updating_sequence,
                next_sequence,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            irq_lifecycle_fail_stop();
        }
        self.committed = true;
    }
}

impl Drop for IrqBindingUpdateGuardV1 {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        // No binding field is mutated before an infallible commit method is
        // entered. Abort therefore restores the exact stable sequence and
        // leaves the previous owner and addresses untouched.
        let updating_sequence = self
            .sequence
            .checked_add(1)
            .unwrap_or_else(|| irq_lifecycle_fail_stop());
        if IRQ_BINDING_SEQUENCE[self.index]
            .compare_exchange(
                updating_sequence,
                self.sequence,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            irq_lifecycle_fail_stop();
        }
    }
}

pub(crate) fn prepare_irq_binding_update(
    intid: u32,
    owner_pid: u32,
) -> Option<IrqBindingUpdateGuardV1> {
    let index = intid as usize;
    if owner_pid == 0 || index >= MAX_IRQ_LINES {
        return None;
    }
    let runtime_generation = crate::sched::config::begin_runtime_generation_operation(owner_pid)?;
    let sequence = IRQ_BINDING_SEQUENCE[index].load(Ordering::Acquire);
    if sequence & 1 != 0 {
        return None;
    }
    let Some((updating_sequence, _next_stable_sequence)) = irq_binding_update_sequences(sequence)
    else {
        // Sequence exhaustion is a permanent fail-closed retirement. It may
        // later be consumed by the exact owner's teardown seal, but it can
        // never wrap and authorize an ABA binding.
        let _ = IRQ_BINDING_SEQUENCE[index].compare_exchange(
            sequence,
            u64::MAX,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        return None;
    };
    if IRQ_BINDING_SEQUENCE[index]
        .compare_exchange(
            sequence,
            updating_sequence,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return None;
    }
    let observed_owner = IRQ_OWNER_PID[index].load(Ordering::Acquire);
    if IRQ_ACTIVE_DELIVERIES[index].load(Ordering::Acquire) != 0 {
        if IRQ_BINDING_SEQUENCE[index]
            .compare_exchange(
                updating_sequence,
                sequence,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            irq_lifecycle_fail_stop();
        }
        return None;
    }
    Some(IrqBindingUpdateGuardV1 {
        index,
        owner_pid,
        observed_owner_pid: observed_owner,
        sequence,
        committed: false,
        _runtime_generation: runtime_generation,
    })
}

pub(crate) fn is_irq_owner(pid: u32, intid: u32) -> bool {
    if (intid as usize) >= MAX_IRQ_LINES {
        return false;
    }
    let owner = IRQ_OWNER_PID[intid as usize].load(Ordering::Acquire);
    owner != 0 && owner == pid
}

pub(crate) fn set_irq_affinity_mask(owner_pid: u32, intid: u32, mask: u64) -> bool {
    let Some(guard) = begin_irq_delivery(intid) else {
        return false;
    };
    if guard.owner_pid != owner_pid {
        return false;
    }
    IRQ_AFFINITY_MASK[guard.index].store(mask, Ordering::Release);
    true
}

pub(crate) fn irq_affinity_mask(intid: u32) -> u64 {
    if (intid as usize) < MAX_IRQ_LINES {
        IRQ_AFFINITY_MASK[intid as usize].load(Ordering::Acquire)
    } else {
        0
    }
}

#[inline]
fn pick_user_peer_for_preempt(
    current_pid: u32,
    core: usize,
) -> Option<crate::sched::arch::SelectedDispatchV1> {
    if crate::proc::is_reserved_pid(current_pid) {
        return None;
    }
    // The table already visits every visible non-service slot once. A
    // personality roster can only duplicate these PIDs or name retired ones.
    let mut candidates = alloc::vec::Vec::new();
    crate::proc::PROC_TABLE
        .lock()
        .for_each_active(|pid, _, _, _| {
            if pid != current_pid {
                candidates.push(pid);
            }
        });
    candidates.sort_unstable();
    if candidates.is_empty() {
        return None;
    }
    let start = (USER_PREEMPT_PICK_SEQ.fetch_add(1, Ordering::Relaxed) as usize) % candidates.len();
    for step in 0..candidates.len() {
        let pid = candidates[(start + step) % candidates.len()];
        if let Some(dispatch) = prepare_explicit_resume_dispatch(pid, current_pid, core) {
            return Some(dispatch);
        }
    }
    None
}

fn handoff_timer_target_candidate(
    from_el0: bool,
    current_pid: Option<u32>,
    handoff_active: bool,
    handoff_target: u32,
) -> Option<u32> {
    if !from_el0 || !handoff_active || handoff_target == 0 {
        return None;
    }
    match current_pid {
        Some(pid) if pid == handoff_target => Some(pid),
        _ => None,
    }
}

#[inline]
fn current_handoff_timer_target(from_el0: bool, current_pid: Option<u32>) -> Option<u32> {
    handoff_timer_target_candidate(
        from_el0,
        current_pid,
        crate::arch::aarch64::syscall::handoff_active(),
        crate::arch::aarch64::syscall::handoff_target_pid(),
    )
}

#[inline]
fn handoff_timer_resume_candidate(
    from_el0: bool,
    current_pid: Option<u32>,
    current_reserved: bool,
    resume_pid: u32,
) -> Option<u32> {
    if !from_el0 || !current_reserved || resume_pid == 0 {
        return None;
    }
    match current_pid {
        Some(pid) if pid != resume_pid => Some(resume_pid),
        _ => None,
    }
}

#[inline]
fn current_handoff_timer_resume_pid(
    from_el0: bool,
    current_pid: Option<u32>,
    resume_pid: u32,
) -> Option<u32> {
    let current_reserved = matches!(current_pid, Some(pid) if crate::proc::is_reserved_pid(pid));
    handoff_timer_resume_candidate(from_el0, current_pid, current_reserved, resume_pid)
}

#[inline]
fn handoff_resume_clear_before_switch(
    resume_pid: Option<u32>,
    candidate_checked: bool,
    validated_resume: Option<u32>,
    next_pid: Option<u32>,
) -> Option<u32> {
    let resume_pid = resume_pid?;
    if candidate_checked {
        match validated_resume {
            None => Some(resume_pid),
            Some(validated_resume) if matches!(next_pid, Some(next_pid) if next_pid != validated_resume) => {
                Some(resume_pid)
            }
            _ => None,
        }
    } else {
        match next_pid {
            Some(next_pid) if next_pid != resume_pid => Some(resume_pid),
            _ => None,
        }
    }
}

#[inline]
fn handoff_resume_clear_after_switch(
    resume_pid: Option<u32>,
    next_pid: u32,
    switch_ret: isize,
) -> Option<u32> {
    let resume_pid = resume_pid?;
    if next_pid != resume_pid {
        return None;
    }
    if switch_ret != 0 {
        return Some(resume_pid);
    }
    Some(resume_pid)
}

#[inline]
fn validate_resume_dispatch(
    candidate: u32,
    current_pid: u32,
    core: usize,
) -> Result<
    Option<crate::sched::arch::SelectedDispatchV1>,
    crate::sched::arch::PullNextDispatchErrorV1,
> {
    if candidate == 0 || candidate == current_pid || core != crate::sched::arch::current_core_id() {
        return Ok(None);
    }
    let owner = crate::sched::arch::select_direct_dispatch(candidate)?;
    Ok(
        crate::sched::blocked_wait_dispatch_core::prepare_resume_with_selected_owner(
            owner,
            |owner| owner.revalidate_custody() && owner.peer_current_is_clear(),
            |owner| {
                let pid = owner.pid();
                if crate::sched::waitset::may_hold_wait(pid)
                    && !crate::sched::waitset::prepare_switch_wait(pid)
                {
                    return false;
                }
                crate::sched::config::pid_allowed_on_core(pid, core)
                    && crate::sched::reservation::can_run(pid, core)
            },
        ),
    )
}

fn prepare_explicit_resume_dispatch(
    candidate: u32,
    current_pid: u32,
    core: usize,
) -> Option<crate::sched::arch::SelectedDispatchV1> {
    validate_resume_dispatch(candidate, current_pid, core)
        .ok()??
        .retain_explicit_runnable_source()
        .ok()
}

/// Timer-local policy choice. Scheduler-owned sources retain their non-copyable
/// custody through the context compositor. Explicit handoff/group candidates
/// retain the same selected owner across readiness and publication.
enum TimerDispatchCandidateV1 {
    Explicit(crate::sched::arch::SelectedDispatchV1),
    Scheduler(crate::sched::arch::SelectedDispatchV1),
    Preempted {
        source: crate::sched::arch::ProductionPreemptedTakeV1,
        dispatch: crate::sched::arch::SelectedDispatchV1,
    },
}

impl TimerDispatchCandidateV1 {
    fn pid(&self) -> u32 {
        match self {
            Self::Explicit(owner) | Self::Scheduler(owner) => owner.pid(),
            Self::Preempted { source, dispatch } => {
                if source.pid() != dispatch.pid() {
                    timer_dispatch_fail_stop();
                }
                source.pid()
            }
        }
    }

    fn switch(self, frame: &mut TrapFrame, ordinary_timeslice: bool) -> isize {
        match self {
            Self::Explicit(owner) | Self::Scheduler(owner) => {
                let expected_pid = owner.pid();
                let queued = if ordinary_timeslice {
                    let Some(queued) = crate::sched::arch::timer_needs_queued_predecessor(&owner)
                    else {
                        return -abi::errno::EBUSY;
                    };
                    queued
                } else {
                    false
                };
                let switched = if queued {
                    crate::arch::aarch64::usermode::context::switch_selected_dispatch_from_run_queue(
                        owner, frame,
                    )
                } else {
                    crate::arch::aarch64::usermode::switch_selected_dispatch(owner, frame)
                };
                match switched {
                    Ok(
                        crate::arch::aarch64::usermode::SwitchToNextDispatchOutcomeV1::Switched {
                            pid,
                            ..
                        },
                    ) if pid == expected_pid => 0,
                    Ok(_) => timer_dispatch_fail_stop(),
                    Err(error) => error,
                }
            }
            Self::Preempted { source, dispatch } => {
                let identity = source.identity();
                if identity.pid != dispatch.pid() {
                    timer_dispatch_fail_stop();
                }
                match crate::arch::aarch64::usermode::switch_selected_dispatch(dispatch, frame) {
                    Ok(
                        crate::arch::aarch64::usermode::SwitchToNextDispatchOutcomeV1::Switched {
                            pid,
                            ..
                        },
                    ) if pid == identity.pid => {
                        source.consume_after_current_publication_infallible();
                        0
                    }
                    Ok(_) => timer_dispatch_fail_stop(),
                    Err(error) => error,
                }
            }
        }
    }
}

#[track_caller]
fn timer_dispatch_fail_stop() -> ! {
    #[cfg(test)]
    panic!("timer dispatch custody invariant violated");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::IrqStopReason::TimerDispatch,
        &[],
    );
}

#[inline]
fn pick_preempted_resume_dispatch(
    current_pid: u32,
    core: usize,
) -> Result<Option<TimerDispatchCandidateV1>, ()> {
    let Some(source) = crate::sched::arch::take_preempted_exact(core) else {
        return Ok(None);
    };
    let pid = source.pid();
    let Some(dispatch) = validate_resume_dispatch(pid, current_pid, core).map_err(|_| ())? else {
        return Ok(None);
    };
    Ok(Some(TimerDispatchCandidateV1::Preempted {
        source,
        dispatch,
    }))
}

#[inline]
fn pull_scheduler_dispatch() -> Result<Option<TimerDispatchCandidateV1>, ()> {
    crate::sched::arch::pull_next_dispatch()
        .map(|owner| owner.map(TimerDispatchCandidateV1::Scheduler))
        .map_err(|_| ())
}

#[inline]
fn linux_user_timeslice_expired(
    pid: u32,
    now_tick: u64,
    last_run_tick: u64,
    slice_ticks: u32,
) -> bool {
    if pid == 0 || crate::proc::is_reserved_pid(pid) {
        return false;
    }
    if last_run_tick == 0 {
        return false;
    }
    let slice = u64::from(slice_ticks.max(1));
    now_tick.saturating_sub(last_run_tick) >= slice
}

#[cfg(test)]
#[inline]
fn timer_switch_window_requested(
    from_el0: bool,
    current_pid_missing: bool,
    linux_user_slice_expired: bool,
    handoff_target_present: bool,
    handoff_resume_present: bool,
) -> bool {
    super::handoff_timer_entry_core::TimerSwitchWindowV1 {
        from_el0,
        current_pid_missing,
        linux_user_slice_expired,
        handoff_target_present,
        handoff_resume_present,
    }
    .requested(false)
}

pub(crate) fn is_valid_irq_line(intid: u32) -> bool {
    (intid as usize) < MAX_IRQ_LINES
}

#[inline(always)]
pub(crate) fn should_enable_gic_intid(intid: u32) -> bool {
    // Virtual input IRQs are synthetic; do not touch GIC for them.
    intid != IRQ_KEYBOARD && intid != IRQ_MOUSE
}

#[repr(C)]
pub(crate) struct IrqRingState {
    pub(crate) write: AtomicU32,
    pub(crate) len: u32,
}

#[repr(C)]
pub(crate) struct IrqRingDoorbell {
    pub(crate) read: AtomicU32,
}

struct IrqRing2Binding {
    owner_l0: AtomicU64,
    state_kva: AtomicU64,
    buf_kva: AtomicU64,
    doorbell_kva: AtomicU64,
    len: AtomicU32,
    read_cached: AtomicU32,
    state_uva: AtomicU64,
    buf_uva: AtomicU64,
    doorbell_uva: AtomicU64,
}

struct IrqRing2BindingUpdate {
    owner_l0: u64,
    state_kva: u64,
    buf_kva: u64,
    doorbell_kva: u64,
    len: u32,
    state_uva: u64,
    buf_uva: u64,
    doorbell_uva: u64,
}

impl IrqRing2Binding {
    const fn new() -> Self {
        Self {
            owner_l0: AtomicU64::new(0),
            state_kva: AtomicU64::new(0),
            buf_kva: AtomicU64::new(0),
            doorbell_kva: AtomicU64::new(0),
            len: AtomicU32::new(0),
            read_cached: AtomicU32::new(0),
            state_uva: AtomicU64::new(0),
            buf_uva: AtomicU64::new(0),
            doorbell_uva: AtomicU64::new(0),
        }
    }

    fn update(&self, update: IrqRing2BindingUpdate) {
        self.owner_l0.store(update.owner_l0, Ordering::Release);
        self.state_kva.store(update.state_kva, Ordering::Release);
        self.buf_kva.store(update.buf_kva, Ordering::Release);
        self.doorbell_kva
            .store(update.doorbell_kva, Ordering::Release);
        self.len.store(update.len, Ordering::Release);
        self.read_cached.store(0, Ordering::Release);
        self.state_uva.store(update.state_uva, Ordering::Release);
        self.buf_uva.store(update.buf_uva, Ordering::Release);
        self.doorbell_uva
            .store(update.doorbell_uva, Ordering::Release);
    }

    fn clear(&self) {
        self.len.store(0, Ordering::Release);
        self.read_cached.store(0, Ordering::Release);
        self.state_kva.store(0, Ordering::Release);
        self.buf_kva.store(0, Ordering::Release);
        self.doorbell_kva.store(0, Ordering::Release);
        self.state_uva.store(0, Ordering::Release);
        self.buf_uva.store(0, Ordering::Release);
        self.doorbell_uva.store(0, Ordering::Release);
        self.owner_l0.store(0, Ordering::Release);
    }
}

// Ring2 IRQ binding storage is part of the terminal-retirement inventory. Keeping it
// statically allocated guarantees that clearing an already sealed owner never
// enters the allocator, including the first teardown on a freshly booted
// system.
static IRQ_RING2_BINDINGS: [IrqRing2Binding; MAX_IRQ_LINES] =
    [const { IrqRing2Binding::new() }; MAX_IRQ_LINES];

pub(crate) struct Ring2Snapshot {
    pub(crate) state_kva: u64,
    pub(crate) buf_kva: u64,
    pub(crate) doorbell_kva: u64,
    pub(crate) len: u32,
    pub(crate) state_uva: u64,
    pub(crate) buf_uva: u64,
    pub(crate) doorbell_uva: u64,
}

fn clear_irq_ring2_binding_storage(index: usize) {
    if !PCI_IRQ_LINES[index].teardown_ready() {
        irq_lifecycle_fail_stop();
    }
    PCI_IRQ_LINES[index].clear();
    IRQ_RING2_BINDINGS[index].clear();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IrqOwnerTeardownErrorV1 {
    GenerationNotSealed,
    BindingBusy,
    ActiveDelivery,
    HardwareUnknown,
}

/// Reversible all-line journal for one exact PID generation.
///
/// The scheduler/config terminal seal must already be armed. Each owned line
/// is moved to its odd update phase before any binding is cleared, so a later
/// failure can restore the entire prefix without partially detaching the
/// process. The addresses remain present but unreachable until commit.
struct IrqOwnerTeardownSealV1 {
    // The issuer holds the seal inside EL1 until commit or abort. Capture
    // the layout before the store-only suffix. Leave retired tables frozen.
    #[cfg(feature = "aarch64-live-entry-cycle")]
    interleaved: bool,
    indices: [usize; MAX_IRQ_LINES],
    sequences: [u64; MAX_IRQ_LINES],
    count: usize,
    armed: bool,
}

impl IrqOwnerTeardownSealV1 {
    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        let mut cursor = self.count;
        while cursor != 0 {
            cursor -= 1;
            let index = self.indices[cursor];
            let sequence = self.sequences[cursor];
            if sequence != u64::MAX {
                let updating_sequence = sequence
                    .checked_add(1)
                    .unwrap_or_else(|| irq_lifecycle_fail_stop());
                if IRQ_BINDING_SEQUENCE[index]
                    .compare_exchange(
                        updating_sequence,
                        sequence,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .is_err()
                {
                    irq_lifecycle_fail_stop();
                }
            }
        }
        self.armed = false;
    }

    fn abort(mut self) {
        self.abort_inner();
    }

    fn commit_infallible(mut self) {
        for cursor in 0..self.count {
            let index = self.indices[cursor];
            let sequence = self.sequences[cursor];
            // Preparation already moved the exact line to its odd update
            // sequence and proved active deliveries drained. Odd sequence
            // admission prevents any later reader/writer from entering, so
            // the terminal suffix is store-only and cannot fail after the
            // no-return frontier.
            clear_irq_ring2_binding_storage(index);
            let next_sequence = sequence.checked_add(2).unwrap_or(u64::MAX);
            #[cfg(feature = "aarch64-live-entry-cycle")]
            if self.interleaved {
                let line = &live_irq::V2.lines[index];
                line.affinity.store(0, Ordering::Release);
                line.owner.store(0, Ordering::Release);
                line.sequence.store(next_sequence, Ordering::Release);
                continue;
            }
            #[cfg(feature = "aarch64-live-entry-cycle")]
            use self::{
                AFFINITY_V1 as IRQ_AFFINITY_MASK, OWNER_V1 as IRQ_OWNER_PID,
                SEQUENCE_V1 as IRQ_BINDING_SEQUENCE,
            };
            IRQ_AFFINITY_MASK[index].store(0, Ordering::Release);
            IRQ_OWNER_PID[index].store(0, Ordering::Release);
            IRQ_BINDING_SEQUENCE[index].store(next_sequence, Ordering::Release);
        }
        self.armed = false;
    }
}

impl Drop for IrqOwnerTeardownSealV1 {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

fn prepare_irq_owner_teardown_with(
    pid: u32,
    generation_is_terminal: &mut impl FnMut(u32) -> bool,
) -> Result<IrqOwnerTeardownSealV1, IrqOwnerTeardownErrorV1> {
    if !generation_is_terminal(pid) {
        return Err(IrqOwnerTeardownErrorV1::GenerationNotSealed);
    }
    let mut seal = IrqOwnerTeardownSealV1 {
        #[cfg(feature = "aarch64-live-entry-cycle")]
        interleaved: live_irq::INTERLEAVED.load(Ordering::Acquire),
        indices: [0; MAX_IRQ_LINES],
        sequences: [0; MAX_IRQ_LINES],
        count: 0,
        armed: true,
    };
    for index in 0..MAX_IRQ_LINES {
        if IRQ_OWNER_PID[index].load(Ordering::Acquire) != pid
            && PCI_IRQ_LINES[index].owner() != pid
        {
            continue;
        }
        let sequence = IRQ_BINDING_SEQUENCE[index].load(Ordering::Acquire);
        let updating_sequence = if sequence == u64::MAX {
            u64::MAX
        } else if sequence & 1 == 0 {
            sequence
                .checked_add(1)
                .ok_or(IrqOwnerTeardownErrorV1::BindingBusy)?
        } else {
            seal.abort_inner();
            return Err(IrqOwnerTeardownErrorV1::BindingBusy);
        };
        if sequence != u64::MAX
            && IRQ_BINDING_SEQUENCE[index]
                .compare_exchange(
                    sequence,
                    updating_sequence,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            seal.abort_inner();
            return Err(IrqOwnerTeardownErrorV1::BindingBusy);
        }
        seal.indices[seal.count] = index;
        seal.sequences[seal.count] = sequence;
        seal.count += 1;
        if IRQ_ACTIVE_DELIVERIES[index].load(Ordering::Acquire) != 0 {
            seal.abort_inner();
            return Err(IrqOwnerTeardownErrorV1::ActiveDelivery);
        }
    }
    for cursor in 0..seal.count {
        let index = seal.indices[cursor];
        if (IRQ_OWNER_PID[index].load(Ordering::Acquire) != pid
            && PCI_IRQ_LINES[index].owner() != pid)
            || IRQ_ACTIVE_DELIVERIES[index].load(Ordering::Acquire) != 0
        {
            seal.abort_inner();
            return Err(IrqOwnerTeardownErrorV1::BindingBusy);
        }
        if !PCI_IRQ_LINES[index].teardown_ready() {
            #[cfg(test)]
            {
                seal.abort_inner();
                return Err(IrqOwnerTeardownErrorV1::HardwareUnknown);
            }
            #[cfg(not(test))]
            {
                let line = &PCI_IRQ_LINES[index];
                if !line.begin(abi::pci_irq::RETIRE_LINE, false) {
                    seal.abort_inner();
                    return Err(IrqOwnerTeardownErrorV1::HardwareUnknown);
                }
                let off = super::gic::mask_spi(index as u32);
                line.hardware(abi::pci_irq::RETIRE_LINE, off);
                line.complete(abi::pci_irq::RETIRE_LINE, off, off);
                if !off {
                    seal.abort_inner();
                    return Err(IrqOwnerTeardownErrorV1::HardwareUnknown);
                }
            }
        }
        // Single-process retirement reaches IRQ prepare before RES reservation.
        // Release only the exact already known-off prefix here, never under the
        // store-only commit. Pair retirement with a live pin stays preblocked at
        // its earlier RES reservation; it has no new dependency exception.
        if !PCI_IRQ_LINES[index].release_known_off(&mut PCI_IRQ_PINS[index].lock()) {
            seal.abort_inner();
            return Err(IrqOwnerTeardownErrorV1::HardwareUnknown);
        }
    }
    Ok(seal)
}

/// Fixed-capacity aggregate over the exact full-PID IRQ owners of a retiring
/// execution group.
///
/// Member seals are acquired in canonical PID order after that member's
/// scheduler/config generation is terminal-drained. Any partial acquisition
/// is unwound in reverse order. Once acquired, commit only performs bounded
/// atomic/static-storage updates; it neither allocates nor takes a lock.
#[must_use = "IRQ owner group teardown must be aborted or committed"]
pub(crate) struct IrqOwnerGroupTeardownSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    seals: [Option<IrqOwnerTeardownSealV1>; CAPACITY],
    count: usize,
    armed: bool,
}

impl<const CAPACITY: usize> IrqOwnerGroupTeardownSealV1<CAPACITY> {
    pub(crate) fn exact_members(
        &self,
    ) -> &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY> {
        &self.members
    }

    fn abort_in_place(&mut self) {
        if !self.armed {
            return;
        }
        while self.count != 0 {
            self.count -= 1;
            self.seals[self.count]
                .take()
                .unwrap_or_else(|| irq_lifecycle_fail_stop())
                .abort();
        }
        self.armed = false;
    }

    pub(crate) fn abort(mut self) {
        self.abort_in_place();
    }

    pub(crate) fn commit_infallible(mut self) {
        let mut cursor = 0;
        while cursor < self.count {
            self.seals[cursor]
                .take()
                .unwrap_or_else(|| irq_lifecycle_fail_stop())
                .commit_infallible();
            cursor += 1;
        }
        self.count = 0;
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for IrqOwnerGroupTeardownSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_in_place();
    }
}

pub(crate) fn prepare_irq_owner_group_teardown<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<IrqOwnerGroupTeardownSealV1<CAPACITY>, IrqOwnerTeardownErrorV1> {
    prepare_irq_owner_group_teardown_with(members, |pid| {
        crate::sched::config::runtime_generation_terminal_is_drained(pid)
    })
}

fn prepare_irq_owner_group_teardown_with<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    mut generation_is_terminal: impl FnMut(u32) -> bool,
) -> Result<IrqOwnerGroupTeardownSealV1<CAPACITY>, IrqOwnerTeardownErrorV1> {
    let mut group = IrqOwnerGroupTeardownSealV1 {
        members,
        seals: [const { None }; CAPACITY],
        count: 0,
        armed: true,
    };
    while group.count < group.members.len() {
        let pid = group.members.as_slice()[group.count];
        match prepare_irq_owner_teardown_with(pid, &mut generation_is_terminal) {
            Ok(seal) => {
                group.seals[group.count] = Some(seal);
                group.count += 1;
            }
            Err(error) => {
                group.abort_in_place();
                return Err(error);
            }
        }
    }
    Ok(group)
}

#[track_caller]
fn irq_lifecycle_fail_stop() -> ! {
    #[cfg(test)]
    panic!("IRQ binding lifecycle invariant violated");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::IrqStopReason::Lifecycle,
        &[],
    );
}

#[inline(always)]
fn push_scancode_queue(sc: u8) {
    let head = SCANCODE_Q_HEAD.load(Ordering::Relaxed);
    let tail = SCANCODE_Q_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= SCANCODE_QUEUE_LEN {
        SCANCODE_Q_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    }
    unsafe {
        SCANCODE_Q[head % SCANCODE_QUEUE_LEN] = sc;
    }
    SCANCODE_Q_HEAD.store(head.wrapping_add(1), Ordering::Release);
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none() {
        let n = SCQ_PUSH_LOG.fetch_add(1, Ordering::Relaxed);
        if n < 8 {
            let _ = writeln!(
                UartWriter,
                "{} ordinal={} head=0x{:x} tail=0x{:x}",
                SCANCODE_QUEUE_DIAGNOSTIC_EVENT,
                n + 1,
                head.wrapping_add(1),
                tail
            );
        }
    }
}

#[inline(always)]
pub(crate) fn pop_scancode_queue() -> u8 {
    let tail = SCANCODE_Q_TAIL.load(Ordering::Relaxed);
    let head = SCANCODE_Q_HEAD.load(Ordering::Acquire);
    if tail == head {
        return 0;
    }
    let sc = unsafe { SCANCODE_Q[tail % SCANCODE_QUEUE_LEN] };
    SCANCODE_Q_TAIL.store(tail.wrapping_add(1), Ordering::Release);
    sc
}

#[derive(Copy, Clone)]
struct SerialKeyStroke {
    scancode: u8,
    shift: bool,
}

#[inline(always)]
const fn serial_key(scancode: u8, shift: bool) -> SerialKeyStroke {
    SerialKeyStroke { scancode, shift }
}

#[inline(always)]
fn serial_ascii_to_keystroke(byte: u8) -> Option<SerialKeyStroke> {
    match byte {
        b'a' => Some(serial_key(0x1E, false)),
        b'b' => Some(serial_key(0x30, false)),
        b'c' => Some(serial_key(0x2E, false)),
        b'd' => Some(serial_key(0x20, false)),
        b'e' => Some(serial_key(0x12, false)),
        b'f' => Some(serial_key(0x21, false)),
        b'g' => Some(serial_key(0x22, false)),
        b'h' => Some(serial_key(0x23, false)),
        b'i' => Some(serial_key(0x17, false)),
        b'j' => Some(serial_key(0x24, false)),
        b'k' => Some(serial_key(0x25, false)),
        b'l' => Some(serial_key(0x26, false)),
        b'm' => Some(serial_key(0x32, false)),
        b'n' => Some(serial_key(0x31, false)),
        b'o' => Some(serial_key(0x18, false)),
        b'p' => Some(serial_key(0x19, false)),
        b'q' => Some(serial_key(0x10, false)),
        b'r' => Some(serial_key(0x13, false)),
        b's' => Some(serial_key(0x1F, false)),
        b't' => Some(serial_key(0x14, false)),
        b'u' => Some(serial_key(0x16, false)),
        b'v' => Some(serial_key(0x2F, false)),
        b'w' => Some(serial_key(0x11, false)),
        b'x' => Some(serial_key(0x2D, false)),
        b'y' => Some(serial_key(0x15, false)),
        b'z' => Some(serial_key(0x2C, false)),
        b'A' => Some(serial_key(0x1E, true)),
        b'B' => Some(serial_key(0x30, true)),
        b'C' => Some(serial_key(0x2E, true)),
        b'D' => Some(serial_key(0x20, true)),
        b'E' => Some(serial_key(0x12, true)),
        b'F' => Some(serial_key(0x21, true)),
        b'G' => Some(serial_key(0x22, true)),
        b'H' => Some(serial_key(0x23, true)),
        b'I' => Some(serial_key(0x17, true)),
        b'J' => Some(serial_key(0x24, true)),
        b'K' => Some(serial_key(0x25, true)),
        b'L' => Some(serial_key(0x26, true)),
        b'M' => Some(serial_key(0x32, true)),
        b'N' => Some(serial_key(0x31, true)),
        b'O' => Some(serial_key(0x18, true)),
        b'P' => Some(serial_key(0x19, true)),
        b'Q' => Some(serial_key(0x10, true)),
        b'R' => Some(serial_key(0x13, true)),
        b'S' => Some(serial_key(0x1F, true)),
        b'T' => Some(serial_key(0x14, true)),
        b'U' => Some(serial_key(0x16, true)),
        b'V' => Some(serial_key(0x2F, true)),
        b'W' => Some(serial_key(0x11, true)),
        b'X' => Some(serial_key(0x2D, true)),
        b'Y' => Some(serial_key(0x15, true)),
        b'Z' => Some(serial_key(0x2C, true)),
        b'0' => Some(serial_key(0x0B, false)),
        b'1' => Some(serial_key(0x02, false)),
        b'2' => Some(serial_key(0x03, false)),
        b'3' => Some(serial_key(0x04, false)),
        b'4' => Some(serial_key(0x05, false)),
        b'5' => Some(serial_key(0x06, false)),
        b'6' => Some(serial_key(0x07, false)),
        b'7' => Some(serial_key(0x08, false)),
        b'8' => Some(serial_key(0x09, false)),
        b'9' => Some(serial_key(0x0A, false)),
        b')' => Some(serial_key(0x0B, true)),
        b'!' => Some(serial_key(0x02, true)),
        b'@' => Some(serial_key(0x03, true)),
        b'#' => Some(serial_key(0x04, true)),
        b'$' => Some(serial_key(0x05, true)),
        b'%' => Some(serial_key(0x06, true)),
        b'^' => Some(serial_key(0x07, true)),
        b'&' => Some(serial_key(0x08, true)),
        b'*' => Some(serial_key(0x09, true)),
        b'(' => Some(serial_key(0x0A, true)),
        b' ' => Some(serial_key(0x39, false)),
        b'\t' => Some(serial_key(0x0F, false)),
        b'\r' | b'\n' => Some(serial_key(0x1C, false)),
        b'\x08' | b'\x7f' => Some(serial_key(0x0E, false)),
        b'-' => Some(serial_key(0x0C, false)),
        b'_' => Some(serial_key(0x0C, true)),
        b'=' => Some(serial_key(0x0D, false)),
        b'+' => Some(serial_key(0x0D, true)),
        b'[' => Some(serial_key(0x1A, false)),
        b'{' => Some(serial_key(0x1A, true)),
        b']' => Some(serial_key(0x1B, false)),
        b'}' => Some(serial_key(0x1B, true)),
        b';' => Some(serial_key(0x27, false)),
        b':' => Some(serial_key(0x27, true)),
        b'\'' => Some(serial_key(0x28, false)),
        b'"' => Some(serial_key(0x28, true)),
        b'`' => Some(serial_key(0x29, false)),
        b'~' => Some(serial_key(0x29, true)),
        b'\\' => Some(serial_key(0x2B, false)),
        b'|' => Some(serial_key(0x2B, true)),
        b',' => Some(serial_key(0x33, false)),
        b'<' => Some(serial_key(0x33, true)),
        b'.' => Some(serial_key(0x34, false)),
        b'>' => Some(serial_key(0x34, true)),
        b'/' => Some(serial_key(0x35, false)),
        b'?' => Some(serial_key(0x35, true)),
        _ => None,
    }
}

#[inline(always)]
fn push_scancode_make_break(scancode: u8) {
    push_keyboard_event(scancode);
    push_keyboard_event(scancode | 0x80);
}

#[inline(always)]
fn poll_serial_input_to_keyboard() {
    let Some(_uart_rx_access) = crate::arch::aarch64::uart_rx_lease::try_begin_legacy_uart_rx_v1()
    else {
        return;
    };
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none()
        && SERIAL_POLL_LOGGED.fetch_add(1, Ordering::Relaxed) == 0
    {
        uart_puts("[PF][uart] poll active\n");
    }
    for _ in 0..64 {
        let Some(byte) = uart_read_byte() else {
            break;
        };
        if option_env!("KAGIROI_GPU_PERF_MODE").is_none() {
            let logged = SERIAL_RX_TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
            if logged < 64 {
                let _ = writeln!(
                    UartWriter,
                    "{} ordinal={}",
                    SERIAL_RX_DIAGNOSTIC_EVENT,
                    logged + 1
                );
            }
        }
        if let Some(stroke) = serial_ascii_to_keystroke(byte) {
            if stroke.shift {
                push_keyboard_event(0x2A);
            }
            push_scancode_make_break(stroke.scancode);
            if stroke.shift {
                push_keyboard_event(0xAA);
            }
        }
    }
}

#[inline(always)]
unsafe fn push_irq_event_kva(binding: &IrqRing2Binding, intid: u32, data64: u64) -> bool {
    unsafe {
        let state_kva = binding.state_kva.load(Ordering::Acquire);
        let buf_kva = binding.buf_kva.load(Ordering::Acquire);
        let doorbell_kva = binding.doorbell_kva.load(Ordering::Acquire);
        let len = binding.len.load(Ordering::Acquire);
        if state_kva == 0 || buf_kva == 0 || doorbell_kva == 0 || len == 0 {
            return false;
        }
        let state = state_kva as *mut IrqRingState;
        let doorbell = doorbell_kva as *const IrqRingDoorbell;
        let buf = buf_kva as *mut ExoEvent;
        let write = (*state).write.load(Ordering::Relaxed);
        let mut read = binding.read_cached.load(Ordering::Relaxed);
        if write.wrapping_sub(read) >= len {
            let new_read = (*doorbell).read.load(Ordering::Acquire);
            binding.read_cached.store(new_read, Ordering::Release);
            read = new_read;
        }
        if write.wrapping_sub(read) >= len {
            let slot = (write % len) as usize;
            core::ptr::write_volatile(
                buf.add(slot),
                ExoEvent {
                    type_: EVENT_TYPE_ABORT_OVERFLOW,
                    data32: 0,
                    data64,
                },
            );
            (*state)
                .write
                .store(write.wrapping_add(1), Ordering::Release);
            crate::arch::aarch64::cpu::cache_clean_range(
                buf.add(slot) as *const u8,
                core::mem::size_of::<ExoEvent>(),
            );
            crate::arch::aarch64::cpu::cache_clean_range(
                state as *const u8,
                core::mem::size_of::<IrqRingState>(),
            );
            return true;
        }
        let slot = (write % len) as usize;
        core::ptr::write_volatile(
            buf.add(slot),
            ExoEvent {
                type_: EVENT_TYPE_IRQ,
                data32: intid,
                data64,
            },
        );
        (*state)
            .write
            .store(write.wrapping_add(1), Ordering::Release);
        crate::arch::aarch64::cpu::cache_clean_range(
            buf.add(slot) as *const u8,
            core::mem::size_of::<ExoEvent>(),
        );
        crate::arch::aarch64::cpu::cache_clean_range(
            state as *const u8,
            core::mem::size_of::<IrqRingState>(),
        );
        if intid == IRQ_KEYBOARD || intid == IRQ_MOUSE {
            let counter = if intid == IRQ_KEYBOARD {
                &IRQ_RING2_KVA_LOG_KBD
            } else {
                &IRQ_RING2_KVA_LOG_MOUSE
            };
            let n = counter.fetch_add(1, Ordering::Relaxed);
            if n < 8 {
                let w_now = (*state).write.load(Ordering::Acquire);
                let r_now = (*doorbell).read.load(Ordering::Acquire);
                let _ = writeln!(
                    UartWriter,
                    "[IRQ] ring2 kva irq={} w={} r={} len={} state=0x{:x} buf=0x{:x} doorbell=0x{:x}",
                    intid, w_now, r_now, len, state_kva, buf_kva, doorbell_kva
                );
            }
        }
        true
    }
}

#[inline(always)]
unsafe fn push_event_kva(binding: &IrqRing2Binding, type_: u32, data32: u32, data64: u64) -> bool {
    unsafe {
        let state_kva = binding.state_kva.load(Ordering::Acquire);
        let buf_kva = binding.buf_kva.load(Ordering::Acquire);
        let doorbell_kva = binding.doorbell_kva.load(Ordering::Acquire);
        let len = binding.len.load(Ordering::Acquire);
        if state_kva == 0 || buf_kva == 0 || doorbell_kva == 0 || len == 0 {
            return false;
        }
        let state = state_kva as *mut IrqRingState;
        let doorbell = doorbell_kva as *const IrqRingDoorbell;
        let buf = buf_kva as *mut ExoEvent;
        let write = (*state).write.load(Ordering::Relaxed);
        let mut read = binding.read_cached.load(Ordering::Relaxed);
        if write.wrapping_sub(read) >= len {
            let new_read = (*doorbell).read.load(Ordering::Acquire);
            binding.read_cached.store(new_read, Ordering::Release);
            read = new_read;
        }
        if write.wrapping_sub(read) >= len {
            let slot = (write % len) as usize;
            core::ptr::write_volatile(
                buf.add(slot),
                ExoEvent {
                    type_: EVENT_TYPE_ABORT_OVERFLOW,
                    data32: 0,
                    data64,
                },
            );
            (*state)
                .write
                .store(write.wrapping_add(1), Ordering::Release);
            crate::arch::aarch64::cpu::cache_clean_range(
                buf.add(slot) as *const u8,
                core::mem::size_of::<ExoEvent>(),
            );
            crate::arch::aarch64::cpu::cache_clean_range(
                state as *const u8,
                core::mem::size_of::<IrqRingState>(),
            );
            return true;
        }
        let slot = (write % len) as usize;
        core::ptr::write_volatile(
            buf.add(slot),
            ExoEvent {
                type_,
                data32,
                data64,
            },
        );
        (*state)
            .write
            .store(write.wrapping_add(1), Ordering::Release);
        crate::arch::aarch64::cpu::cache_clean_range(
            buf.add(slot) as *const u8,
            core::mem::size_of::<ExoEvent>(),
        );
        crate::arch::aarch64::cpu::cache_clean_range(
            state as *const u8,
            core::mem::size_of::<IrqRingState>(),
        );
        true
    }
}

#[inline(always)]
unsafe fn push_irq_event_uva(binding: &IrqRing2Binding, intid: u32, data64: u64) -> bool {
    unsafe {
        let owner_l0 = binding.owner_l0.load(Ordering::Acquire);
        let state_uva = binding.state_uva.load(Ordering::Acquire);
        let buf_uva = binding.buf_uva.load(Ordering::Acquire);
        let doorbell_uva = binding.doorbell_uva.load(Ordering::Acquire);
        let len = binding.len.load(Ordering::Acquire);
        if owner_l0 == 0 || state_uva == 0 || buf_uva == 0 || doorbell_uva == 0 || len == 0 {
            return false;
        }
        let prev = read_ttbr0();
        write_ttbr0(owner_l0);
        let mut log_snapshot: Option<(u32, u32, u32, u64, u64, u64)> = None;
        let ok = {
            let state = state_uva as *mut IrqRingState;
            let doorbell = doorbell_uva as *const IrqRingDoorbell;
            let buf = buf_uva as *mut ExoEvent;
            let write = (*state).write.load(Ordering::Relaxed);
            let mut read = binding.read_cached.load(Ordering::Relaxed);
            if write.wrapping_sub(read) >= len {
                let new_read = (*doorbell).read.load(Ordering::Acquire);
                binding.read_cached.store(new_read, Ordering::Release);
                read = new_read;
            }
            if write.wrapping_sub(read) >= len {
                let slot = (write % len) as usize;
                core::ptr::write_volatile(
                    buf.add(slot),
                    ExoEvent {
                        type_: EVENT_TYPE_ABORT_OVERFLOW,
                        data32: 0,
                        data64,
                    },
                );
                (*state)
                    .write
                    .store(write.wrapping_add(1), Ordering::Release);
                true
            } else {
                let slot = (write % len) as usize;
                core::ptr::write_volatile(
                    buf.add(slot),
                    ExoEvent {
                        type_: EVENT_TYPE_IRQ,
                        data32: intid,
                        data64,
                    },
                );
                (*state)
                    .write
                    .store(write.wrapping_add(1), Ordering::Release);
                true
            }
        };
        if option_env!("KAGIROI_GPU_PERF_MODE").is_none()
            && (intid == IRQ_KEYBOARD || intid == IRQ_MOUSE)
        {
            let counter = if intid == IRQ_KEYBOARD {
                &IRQ_RING2_UVA_LOG_KBD
            } else {
                &IRQ_RING2_UVA_LOG_MOUSE
            };
            let n = counter.fetch_add(1, Ordering::Relaxed);
            if n < 8 {
                let state = state_uva as *const IrqRingState;
                let doorbell = doorbell_uva as *const IrqRingDoorbell;
                let w_now = (*state).write.load(Ordering::Acquire);
                let r_now = (*doorbell).read.load(Ordering::Acquire);
                log_snapshot = Some((w_now, r_now, len, state_uva, buf_uva, doorbell_uva));
            }
        }
        write_ttbr0(prev);
        if let Some((w_now, r_now, len_now, state_uva_now, buf_uva_now, doorbell_uva_now)) =
            log_snapshot
        {
            let _ = writeln!(
                UartWriter,
                "[IRQ] ring2 uva irq={} w={} r={} len={} state=0x{:x} buf=0x{:x} doorbell=0x{:x}",
                intid, w_now, r_now, len_now, state_uva_now, buf_uva_now, doorbell_uva_now
            );
        }
        ok
    }
}

#[inline(always)]
unsafe fn push_event_uva(binding: &IrqRing2Binding, type_: u32, data32: u32, data64: u64) -> bool {
    unsafe {
        let owner_l0 = binding.owner_l0.load(Ordering::Acquire);
        let state_uva = binding.state_uva.load(Ordering::Acquire);
        let buf_uva = binding.buf_uva.load(Ordering::Acquire);
        let doorbell_uva = binding.doorbell_uva.load(Ordering::Acquire);
        let len = binding.len.load(Ordering::Acquire);
        if owner_l0 == 0 || state_uva == 0 || buf_uva == 0 || doorbell_uva == 0 || len == 0 {
            return false;
        }
        let prev = read_ttbr0();
        write_ttbr0(owner_l0);
        let ok = {
            let state = state_uva as *mut IrqRingState;
            let doorbell = doorbell_uva as *const IrqRingDoorbell;
            let buf = buf_uva as *mut ExoEvent;
            let write = (*state).write.load(Ordering::Relaxed);
            let mut read = binding.read_cached.load(Ordering::Relaxed);
            if write.wrapping_sub(read) >= len {
                let new_read = (*doorbell).read.load(Ordering::Acquire);
                binding.read_cached.store(new_read, Ordering::Release);
                read = new_read;
            }
            if write.wrapping_sub(read) >= len {
                let slot = (write % len) as usize;
                core::ptr::write_volatile(
                    buf.add(slot),
                    ExoEvent {
                        type_: EVENT_TYPE_ABORT_OVERFLOW,
                        data32: 0,
                        data64,
                    },
                );
                (*state)
                    .write
                    .store(write.wrapping_add(1), Ordering::Release);
                true
            } else {
                let slot = (write % len) as usize;
                core::ptr::write_volatile(
                    buf.add(slot),
                    ExoEvent {
                        type_,
                        data32,
                        data64,
                    },
                );
                (*state)
                    .write
                    .store(write.wrapping_add(1), Ordering::Release);
                true
            }
        };
        write_ttbr0(prev);
        ok
    }
}

#[inline(always)]
unsafe fn push_irq_event_inner(guard: &IrqDeliveryGuardV1, data64: u64) -> bool {
    let intid = guard.index as u32;
    unsafe {
        let binding = &IRQ_RING2_BINDINGS[guard.index];
        let owner_l0 = binding.owner_l0.load(Ordering::Acquire);
        if owner_l0 != 0 && binding.state_uva.load(Ordering::Acquire) != 0 {
            return push_irq_event_uva(binding, intid, data64);
        }
        if binding.state_kva.load(Ordering::Acquire) != 0 {
            return push_irq_event_kva(binding, intid, data64);
        }
        false
    }
}

#[inline(always)]
unsafe fn push_event_inner(
    guard: &IrqDeliveryGuardV1,
    type_: u32,
    data32: u32,
    data64: u64,
) -> bool {
    unsafe {
        let binding = &IRQ_RING2_BINDINGS[guard.index];
        let owner_l0 = binding.owner_l0.load(Ordering::Acquire);
        if owner_l0 != 0 && binding.state_uva.load(Ordering::Acquire) != 0 {
            return push_event_uva(binding, type_, data32, data64);
        }
        if binding.state_kva.load(Ordering::Acquire) != 0 {
            return push_event_kva(binding, type_, data32, data64);
        }
        false
    }
}

#[inline(always)]
unsafe fn try_push_irq_event(intid: u32) -> bool {
    let Some(guard) = begin_irq_delivery(intid) else {
        // A direct level SPI remains asserted while its exact update seal is
        // held. EOI allows it to be delivered after the seal is published.
        // This suppresses only diagnostic spam; no ring event/proof is minted.
        if (intid as usize) < MAX_IRQ_LINES
            && super::pci::firmware_irq_trigger(intid) == Some(4)
            && IRQ_BINDING_SEQUENCE[intid as usize].load(Ordering::Acquire) & 1 != 0
        {
            return true;
        }
        return false;
    };
    let pci = super::pci::firmware_irq_trigger(intid);
    if pci == Some(4) && !PCI_IRQ_LINES[guard.index].delivery_masked(super::gic::mask_spi(intid)) {
        wake_irq_owner(&guard, intid);
        return false;
    }
    let pushed = unsafe { push_irq_event_inner(&guard, 0) };
    if pci.is_some() {
        PCI_IRQ_LINES[guard.index].delivered(pushed);
    }
    wake_irq_owner(&guard, intid);
    pushed
}

pub(crate) fn push_irq_event(intid: u32, data64: u64) {
    let Some(guard) = begin_irq_delivery(intid) else {
        return;
    };
    let _ = unsafe { push_irq_event_inner(&guard, data64) };
    wake_irq_owner(&guard, intid);
}
fn wake_irq_owner(guard: &IrqDeliveryGuardV1, intid: u32) {
    let affinity = irq_affinity_mask(intid);
    let core = crate::sched::arch::current_core_id();
    if affinity != 0 && (affinity & (1u64 << core)) == 0 {
        return;
    }
    crate::sched::wake_pid(guard.owner_pid);
    let mask = match intid {
        IRQ_KEYBOARD => abi::waitset::WAITSET_IRQ_KBD,
        IRQ_MOUSE => abi::waitset::WAITSET_IRQ_MOUSE,
        _ => abi::waitset::WAITSET_IRQ_OTHER,
    };
    if mask != 0 {
        crate::sched::waitset::signal(guard.owner_pid, mask);
    }
}

pub(crate) fn control_pci_line(
    pid: u32,
    request: abi::pci_irq::ControlRequest,
    caps: &crate::cap::table::ExactCapabilityMutationAuthorityV1,
    address: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    publish: impl FnOnce(&abi::pci_irq::LineObservation) -> bool,
) -> Result<(), isize> {
    use abi::{errno, pci_irq as a};
    if !request.canonical()
        || !caps.inputs_owned_by(pid)
        || !caps.revalidate_all()
        || !address.revalidate()
        || address.pid() != pid
    {
        return Err(-errno::EPERM);
    }
    let authority = caps
        .authority_for(request.capability)
        .ok_or(-errno::EPERM)?;
    let intid = request.capability.res_id & 0x0fff_ffff;
    let trigger = super::pci::firmware_irq_trigger(intid).ok_or(-errno::EPERM)?;
    let guard = prepare_irq_binding_update(intid, pid).ok_or(-errno::EBUSY)?;
    let ring = &IRQ_RING2_BINDINGS[guard.index];
    let line = &PCI_IRQ_LINES[guard.index];
    if authority.meta.owner != pid
        || guard.observed_owner_pid != pid
        || ring.owner_l0.load(Ordering::Acquire) != address.root()
        || line.owner() != pid
        || line.root() != address.root()
        || ring.state_kva.load(Ordering::Acquire) == 0
        || line.incarnation() != authority.incarnation
    {
        return Err(-errno::EPERM);
    }
    if request.operation != a::OBSERVE_LINE
        && !PCI_IRQ_PINS[guard.index]
            .lock()
            .as_ref()
            .is_some_and(|pin| {
                pin.matches_authority_exact(
                    crate::cap::resid::ResId::new(request.capability.res_id),
                    authority,
                )
            })
    {
        return Err(-errno::EPERM);
    }
    let mut phase = line.phase();
    let known = if request.operation == a::OBSERVE_LINE {
        true
    } else {
        if request.operation == a::REARM && trigger != 4 {
            return Err(-errno::EINVAL);
        }
        if !line.begin(request.operation, false) {
            return Err(-errno::EBUSY);
        }
        let known = if request.operation == a::RETIRE_LINE {
            super::gic::mask_spi(intid)
        } else {
            super::gic::configure_spi(intid, trigger)
        };
        line.hardware(request.operation, known);
        phase = if known {
            if request.operation == a::RETIRE_LINE {
                a::RETIRED
            } else {
                a::BOUND
            }
        } else {
            a::UNKNOWN
        };
        known
    };
    let (delivered, lost) = line.counters();
    let observation = a::LineObservation {
        version: a::VERSION,
        size: 64,
        operation: request.operation,
        phase,
        owner_pid: pid,
        intid,
        trigger,
        resource_incarnation: authority.incarnation,
        address_root: address.root(),
        ring_generation: guard.sequence,
        delivered,
        lost,
    };
    let published = known && observation.valid() && publish(&observation);
    if request.operation != a::OBSERVE_LINE {
        line.complete(request.operation, known, published);
    }
    if request.operation == a::RETIRE_LINE
        && known
        && published
        && !line.release_known_off(&mut PCI_IRQ_PINS[guard.index].lock())
    {
        return Err(-errno::EIO);
    }
    if !known || !published {
        return Err(-errno::EIO);
    }
    Ok(())
}

pub(crate) fn push_page_fault_event(addr: u64, code: u32) {
    let Some(guard) = begin_irq_delivery(IRQ_KEYBOARD) else {
        return;
    };
    let _ = unsafe { push_event_inner(&guard, EVENT_TYPE_PGF, code, addr) };
}

pub(crate) fn push_reclaim_event(session_id: u32, target_pages: u32) {
    let Some(guard) = begin_irq_delivery(IRQ_KEYBOARD) else {
        return;
    };
    let _ =
        unsafe { push_event_inner(&guard, EVENT_TYPE_RECLAIM, session_id, target_pages as u64) };
}

pub(crate) fn push_keyboard_event(scancode: u8) {
    push_scancode_queue(scancode);
    let guard = begin_irq_delivery(IRQ_KEYBOARD);
    let ok = guard
        .as_ref()
        .is_some_and(|guard| unsafe { push_irq_event_inner(guard, scancode as u64) });
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none() {
        let n = IRQ_PUSH_KBD_DEBUG.fetch_add(1, Ordering::Relaxed);
        if n < 16 {
            let _ = writeln!(
                UartWriter,
                "{} ordinal={} ok={}",
                KEYBOARD_PUSH_DIAGNOSTIC_EVENT,
                n + 1,
                ok as u8
            );
        }
    }
    if let Some(guard) = guard.as_ref() {
        let affinity = irq_affinity_mask(IRQ_KEYBOARD);
        let core = crate::sched::arch::current_core_id();
        if affinity != 0 && (affinity & (1u64 << core)) == 0 {
            return;
        }
        crate::sched::wake_pid(guard.owner_pid);
        crate::sched::waitset::signal(guard.owner_pid, abi::waitset::WAITSET_IRQ_KBD);
    } else if scancode != 0 {
        // aarch64 は IRQ リングがポーリング前提のため、入力到達時に DisplayOS を起床させる。
        crate::sched::wake_pid(crate::storage::DISPLAYOS_PID);
    }
}

#[inline]
unsafe fn trap_frame_from_addr<'a>(tf_addr: usize) -> Option<&'a mut TrapFrame> {
    unsafe { (tf_addr as *mut TrapFrame).as_mut() }
}

#[unsafe(no_mangle)]
pub extern "C" fn irq_rust(
    tf_ptr: *mut TrapFrame,
    origin_pid: u32,
    origin_spsr: u64,
    origin_elr: u64,
) -> u64 {
    let mut tf = unsafe { trap_frame_from_addr(tf_ptr as usize) };
    // Immutable entry-origin facts, before IAR handling can change any lease/current state.
    let origin_core = crate::sched::arch::current_core_id();
    crate::sched::arch::note_wait_wake_interrupt(origin_core);
    #[cfg(feature = "aarch64-live-entry-cycle")]
    let sample = live_irq::count().fetch_add(1, Ordering::Relaxed) + 1;
    #[cfg(not(feature = "aarch64-live-entry-cycle"))]
    let sample = IRQ_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if sample <= 8 {
        uart_puts("[IRQ] enter\n");
    }
    let mut iar_sys: u64 = 0;
    let mut iar_mmio: u32 = 0;
    let intid: u32;
    let use_sys = !USE_GICC_INTERFACE;
    if USE_GICC_INTERFACE {
        unsafe {
            iar_mmio = read_reg32(GICC_BASE + GICC_IAR);
        }
        intid = iar_mmio & 0x3FF;
    } else {
        unsafe {
            asm!(
                "mrs {val}, ICC_IAR1_EL1",
                val = out(reg) iar_sys,
                options(nostack, preserves_flags)
            );
        }
        intid = (iar_sys & 0x3FF) as u32;
    }

    crate::sched::arch::observe_first_el0_entry(
        origin_core,
        origin_pid,
        origin_spsr & 0xf == 0,
        || crate::sched::dispatch_wait_observation_core::El0EntryV3 {
            from_el0: true,
            core: origin_core as u32,
            pid: origin_pid,
            kind: if intid == TIMER_PPI {
                abi::dispatch_wait::ENTRY_TIMER_INTERRUPT
            } else {
                abi::dispatch_wait::ENTRY_OTHER_INTERRUPT
            },
            tick: crate::sched::arch::tick_count(),
            elr: origin_elr,
            esr: 0,
            far: 0,
        },
    );
    match intid {
        TIMER_PPI => {
            let expiry_registers = super::timer::read_timer_expiry_registers();
            // Deassert the level PPI before EOI. Full TVAL/enable rearm is
            // deferred until after the exact ActiveEL0 return claim.
            disable_timer_irq_for_return_frontier_v1();
            let tick = tick_count();
            let core = crate::sched::arch::current_core_id();
            crate::sched::arch::mark_cpu_time(core);
            crate::proc::image_replacement_observer::timing::cpu_timer_irq(
                core,
                super::cpu::current_mpidr(),
            );
            let current_pid = crate::proc::current_pid_for_core(core);
            let mut elr_el1 = 0u64;
            let mut spsr_el1 = 0u64;
            unsafe {
                core::arch::asm!(
                    "mrs {elr}, elr_el1",
                    "mrs {spsr}, spsr_el1",
                    elr = out(reg) elr_el1,
                    spsr = out(reg) spsr_el1,
                    options(nostack, preserves_flags)
                );
            }
            // irq_common の TrapFrame は「例外発生時点の文脈」をそのまま持つ。
            // EL1（syscall ハンドラ中）割り込み時に switch_to_pid へ渡すと、
            // カーネルレジスタをユーザ文脈として保存して破壊するため EL0 起点のみ許可する。
            let from_el0 = (spsr_el1 & 0xFu64) == 0;
            if tick <= 4 || tick.is_multiple_of(10_000) {
                let _ = writeln!(
                    UartWriter,
                    "[IRQ] {} tick {} pid={} elr=0x{:x}",
                    if timer_is_virtual() { "CNTV" } else { "CNTP" },
                    tick,
                    current_pid.unwrap_or(0),
                    elr_el1
                );
            }
            crate::event::tx::on_tick(tick);
            crate::sched::waitset::on_tick(tick);
            crate::sched::reservation::on_tick(core, tick, current_pid);
            crate::sched::perf::on_tick(core, tick);
            unsafe {
                let now: u64;
                asm!(
                    "mrs {val}, cntvct_el0",
                    val = out(reg) now,
                    options(nostack, preserves_flags)
                );
                crate::cap::lease::on_tick(now);
            }
            #[cfg(kagiroi_linux_personality_active)]
            crate::arch::aarch64::fido_events::device_tick();
            #[cfg(kagiroi_linux_personality_active)]
            crate::storage::private_input::linux_compat_ephemeral_private_file_on_tick_v1(tick);
            crate::arch::aarch64::usb_xhci::poll();
            #[cfg(kagiroi_linux_personality_active)]
            crate::arch::aarch64::fido_console::poll();
            // aarch64 では UART RX IRQ を使わないため、timer tick で serial 入力を吸い上げる。
            poll_serial_input_to_keyboard();
            crate::arch::aarch64::uart::uart_drain_stale(tick);
            // A real EL1 idle IRQ has no outgoing user context. Only a parked
            // idle custody (the secondary's one-shot launch park or a
            // re-armable retirement park) may enter this compositor;
            // ordinary EL1 syscall/initialization frames keep the EL0 guard.
            if let Some(parked) =
                super::entry::try_claim_secondary_idle_dispatch(core, origin_spsr, origin_elr)
            {
                if let Some(frame) = tf.as_deref_mut() {
                    if dispatch_from_parked_idle(core, frame) {
                        parked.commit_after_actual_dispatch();
                        crate::proc::image_replacement_observer::timing::cpu_idle_switched(core);
                    }
                }
            } else if let Some(parked) =
                super::entry::try_claim_retirement_parked_dispatch(core, origin_spsr, origin_elr)
            {
                if let Some(frame) = tf.as_deref_mut() {
                    if dispatch_from_parked_idle(core, frame) {
                        parked.commit_after_actual_dispatch();
                        crate::proc::image_replacement_observer::timing::cpu_idle_switched(core);
                    }
                }
            }
            let handoff_resume_token = crate::arch::aarch64::syscall::handoff_resume_pid();
            if from_el0 && matches!(current_pid, Some(pid) if pid == handoff_resume_token) {
                let _ =
                    crate::arch::aarch64::syscall::handoff_clear_resume_pid(handoff_resume_token);
            }
            let handoff_resume_token = crate::arch::aarch64::syscall::handoff_resume_pid();
            let expiry_before_handoff_service = super::timer::take_expiry_before_handoff_service(
                core,
                current_pid.unwrap_or(0),
                from_el0,
                expiry_registers,
            );
            let handoff_target = current_handoff_timer_target(from_el0, current_pid);
            let handoff_resume =
                current_handoff_timer_resume_pid(from_el0, current_pid, handoff_resume_token);
            let linux_user_slice_expired = current_pid
                .and_then(|pid| {
                    let stats = crate::sched::pid_runtime_stats(pid)?;
                    Some(linux_user_timeslice_expired(
                        pid,
                        tick,
                        stats.last_run_tick,
                        crate::sched::config::base_timeslice_ticks(pid),
                    ))
                })
                .unwrap_or(false);
            if (super::handoff_timer_entry_core::TimerSwitchWindowV1 {
                from_el0,
                current_pid_missing: current_pid.is_none(),
                linux_user_slice_expired,
                handoff_target_present: handoff_target.is_some(),
                handoff_resume_present: handoff_resume.is_some(),
            })
            .requested(expiry_before_handoff_service)
            {
                let considered_resume = (handoff_resume_token != 0).then_some(handoff_resume_token);
                let checked_resume_candidate = handoff_target.is_some() || handoff_resume.is_some();
                let validated_dispatch = if let Some(handoff_target_pid) = handoff_target {
                    prepare_explicit_resume_dispatch(handoff_resume_token, handoff_target_pid, core)
                } else if let Some(resume_pid) = handoff_resume {
                    prepare_explicit_resume_dispatch(resume_pid, current_pid.unwrap_or(0), core)
                } else {
                    None
                };
                let validated_resume = validated_dispatch.as_ref().map(|owner| owner.pid());
                // Identity comes from this actual lease before disarm, with
                // the immutable pre-release EL0 origin, never a late query.
                let queue_return_publication = handoff_target
                    .filter(|pid| {
                        from_el0
                            && origin_spsr & 0xf == 0
                            && *pid == origin_pid
                            && current_pid == Some(*pid)
                    })
                    .and_then(|pid| crate::sched::arch::take_queue_return_publication(core, pid));
                let mut selection_failed = false;
                let mut candidate = if let Some(handoff_target_pid) = handoff_target {
                    let _ =
                        crate::arch::aarch64::syscall::handoff_disarm_if_target(handoff_target_pid);
                    if let Some(owner) = validated_dispatch {
                        Some(TimerDispatchCandidateV1::Explicit(owner))
                    } else {
                        match pick_preempted_resume_dispatch(handoff_target_pid, core) {
                            Ok(Some(candidate)) => Some(candidate),
                            Ok(None) => match pull_scheduler_dispatch() {
                                Ok(candidate) => candidate,
                                Err(()) => {
                                    selection_failed = true;
                                    None
                                }
                            },
                            Err(()) => {
                                selection_failed = true;
                                None
                            }
                        }
                    }
                } else if handoff_resume.is_some() {
                    if let Some(owner) = validated_dispatch {
                        Some(TimerDispatchCandidateV1::Explicit(owner))
                    } else {
                        match pull_scheduler_dispatch() {
                            Ok(candidate) => candidate,
                            Err(()) => {
                                selection_failed = true;
                                None
                            }
                        }
                    }
                } else {
                    match pull_scheduler_dispatch() {
                        Ok(candidate) => candidate,
                        Err(()) => {
                            selection_failed = true;
                            None
                        }
                    }
                };
                if candidate.is_none() && !selection_failed {
                    if let Some(cur) = current_pid {
                        candidate = pick_user_peer_for_preempt(cur, core)
                            .map(TimerDispatchCandidateV1::Explicit);
                    }
                }
                // Nothing else can run here now: the current user thread
                // keeps the core for a new slice. A failed selection is not
                // an empty one and is retried on the next tick.
                if candidate.is_none()
                    && !selection_failed
                    && linux_user_slice_expired
                    && handoff_target.is_none()
                    && handoff_resume.is_none()
                    && let Some(cur) = current_pid
                {
                    crate::sched::arch::restart_timeslice_without_successor(cur, core, tick);
                }
                let next_pid = candidate.as_ref().map(TimerDispatchCandidateV1::pid);
                if let Some(resume_pid) = handoff_resume_clear_before_switch(
                    considered_resume,
                    checked_resume_candidate,
                    validated_resume,
                    next_pid,
                ) {
                    let _ = crate::arch::aarch64::syscall::handoff_clear_resume_pid(resume_pid);
                }
                if let Some(candidate) = candidate {
                    let next_pid = candidate.pid();
                    if next_pid != 0 && Some(next_pid) != current_pid {
                        let wake_current = linux_user_slice_expired
                            || handoff_target.is_some()
                            || handoff_resume.is_some();
                        let wake = || {
                            if wake_current {
                                if let Some(cur) = current_pid {
                                    return Some(crate::sched::wake_pid_with_outcome(cur));
                                }
                            }
                            None
                        };
                        let _ = crate::sched::arch::queue_return_call(
                            queue_return_publication
                                .filter(|_| wake_current && current_pid.is_some()),
                            tick,
                            next_pid,
                            wake,
                            || {
                                if let Some(cur) = handoff_target {
                                    let sample =
                                        HANDOFF_TIMER_PREEMPT_LOG.fetch_add(1, Ordering::Relaxed);
                                    if sample < 8 || sample.is_power_of_two() {
                                        crate::serial_println!(
                                            "[SCHED][HANDOFF] timer preempt core={} target={} resume={}",
                                            core,
                                            cur,
                                            next_pid
                                        );
                                    }
                                }
                                if let Some(resume_pid) = handoff_resume {
                                    let sample =
                                        HANDOFF_TIMER_RESUME_LOG.fetch_add(1, Ordering::Relaxed);
                                    if sample < 8 || sample.is_power_of_two() {
                                        crate::serial_println!(
                                            "[SCHED][HANDOFF] timer resume core={} current={} resume={}",
                                            core,
                                            current_pid.unwrap_or(0),
                                            resume_pid
                                        );
                                    }
                                }
                                if let Some(frame) = tf {
                                    let ordinary_timeslice = linux_user_slice_expired
                                        && handoff_target.is_none()
                                        && handoff_resume.is_none();
                                    let switch_ret = candidate.switch(frame, ordinary_timeslice);
                                    if let Some(resume_pid) = handoff_resume_clear_after_switch(
                                        considered_resume,
                                        next_pid,
                                        switch_ret,
                                    ) {
                                        let _ =
                                            crate::arch::aarch64::syscall::handoff_clear_resume_pid(
                                                resume_pid,
                                            );
                                    }
                                    Some(switch_ret)
                                } else {
                                    None
                                }
                            },
                        );
                    }
                }
            }
        }
        // The kick carries nothing: the safe point below is the work.
        SGI_EXECUTION_KICK => {}
        1023 => {}
        _ => {
            let handled = unsafe { try_push_irq_event(intid) };
            if !handled {
                let _ = writeln!(UartWriter, "[IRQ] unexpected intid={}", intid);
            }
        }
    }

    unsafe {
        if use_sys {
            // NOTE: HVF(QEMU) 環境では ICC_DIR_EL1 が未実装で assert するケースがあるため、
            // EOImode1 を使わず EOIR のみで EOI/Deactivate を行う。
            asm!(
                "msr ICC_EOIR1_EL1, {val}",
                val = in(reg) iar_sys,
                options(nostack, preserves_flags)
            );
        } else {
            write_reg32(GICC_BASE + GICC_EOIR, iar_mmio);
        }
    }
    // The match above has released every borrow of the frame.
    if let Some(frame) = unsafe { trap_frame_from_addr(tf_ptr as usize) } {
        super::usermode::retirement_safe_point_before_exception_return(origin_core, frame);
    }
    IrqReturnReceiptV1::for_completed_intid(intid).into_raw()
}

/// One selected dispatch from a parked EL1 idle origin. True only after the
/// exact selected PID became current; a mismatched success is terminal.
fn dispatch_from_parked_idle(core: usize, frame: &mut TrapFrame) -> bool {
    crate::proc::image_replacement_observer::timing::cpu_idle_attempt(core);
    let Ok(Some(owner)) = crate::sched::arch::pull_next_dispatch() else {
        return false;
    };
    let expected_pid = owner.pid();
    match super::usermode::switch_selected_dispatch(owner, frame) {
        Ok(super::usermode::SwitchToNextDispatchOutcomeV1::Switched { pid, .. })
            if pid == expected_pid && crate::proc::current_pid_for_core(core) == Some(pid) =>
        {
            true
        }
        Ok(_) => timer_dispatch_fail_stop(),
        Err(_) => false,
    }
}

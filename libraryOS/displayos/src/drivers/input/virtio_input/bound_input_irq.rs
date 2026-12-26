//! One-shot PCI level IRQ custody. This consumes the split BIND_IRQ2 ring,
//! never the legacy common EventRing, and cannot infer delivery from polling.
use abi::pci_irq as a;
use core::sync::atomic::{AtomicU32, Ordering};
use spin::Mutex;
#[path = "graphics_configuration.rs"]
mod graphics_configuration;
#[allow(unused_imports)]
pub(crate) use graphics_configuration::display_events;
pub(crate) use graphics_configuration::{read_scalar_u8, read_scalar_u32};

pub(crate) const CAPACITY: u32 = 64;
/// The exact PCI IRQ control returns `-EBUSY` only before any line, GIC, ring
/// or output effect: the caller's exact address pin, the per-line binding
/// update seal (held by a concurrent delivery or update on another CPU) or a
/// REARM phase check refused entry. Nothing was observed or changed, so the
/// owner keeps its exact state and only its next ordinary pump may ask again.
/// Every other status remains sticky unknown.
pub(crate) const CONTROL_BUSY: &str = "bound_irq_control_busy";
#[repr(C)]
pub(crate) struct RingState {
    pub(crate) write: AtomicU32,
    pub(crate) len: u32,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(crate) struct RingEvent {
    pub(crate) kind: u32,
    pub(crate) intid: u32,
    pub(crate) data: u64,
}
#[repr(C)]
pub(crate) struct Doorbell {
    pub(crate) read: AtomicU32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    Fresh,
    Binding,
    Ready,
    Draining,
    Rearming,
    Unknown,
    Retiring,
    Retired,
}
struct State {
    phase: Phase,
    entry: Option<a::Entry>,
    pid: u32,
    ring: [u64; 3],
    request: a::ControlRequest,
    output: a::LineObservation,
    baseline: Option<a::LineObservation>,
    receipt: Option<a::LineObservation>,
    cursor: u32,
    consumed: u64,
    retire_attempted: bool,
    invalidated: bool,
    /// A drained batch whose REARM was refused with effect-free `-EBUSY`.
    rearm_deferred: bool,
    /// Effect-free control refusals survived by this owner (diagnostic count).
    busy_refusals: u64,
}
pub(crate) struct BoundInputIrqV1(Mutex<State>);
impl BoundInputIrqV1 {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(State {
            phase: Phase::Fresh,
            entry: None,
            pid: 0,
            ring: [0; 3],
            request: a::ControlRequest {
                version: a::VERSION,
                size: 24,
                operation: 0,
                capability: abi::capability::CapToken {
                    res_id: 0,
                    rights: 0,
                    mac: 0,
                },
            },
            output: a::LineObservation {
                version: 0,
                size: 0,
                operation: 0,
                phase: 0,
                owner_pid: 0,
                intid: 0,
                trigger: 0,
                resource_incarnation: 0,
                address_root: 0,
                ring_generation: 0,
                delivered: 0,
                lost: 0,
            },
            baseline: None,
            receipt: None,
            cursor: 0,
            consumed: 0,
            retire_attempted: false,
            invalidated: false,
            rearm_deferred: false,
            busy_refusals: 0,
        }))
    }
    pub(crate) fn bind_with(
        &self,
        entry: a::Entry,
        pid: u32,
        bind: impl FnOnce(&a::Entry, &mut [u64; 3]) -> isize,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<a::LineObservation, &'static str> {
        let mut s = self.0.lock();
        if s.phase != Phase::Fresh
            || !entry.canonical()
            || entry.trigger != 4
            || !abi::proc::exact_pid_identity_is_valid_v1(pid)
        {
            return Err("bound_irq_invalid_preparation");
        }
        s.entry = Some(entry);
        s.pid = pid;
        s.phase = Phase::Binding;
        let State { entry, ring, .. } = &mut *s;
        if bind(entry.as_ref().unwrap(), ring) != 0
            || ring.iter().any(|p| *p == 0 || *p % 4 != 0)
            || ring[0] == ring[1]
            || ring[1] == ring[2]
            || ring[0] == ring[2]
        {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_bind_unknown");
        }
        let observed = match invoke(&mut s, a::OBSERVE_LINE, control) {
            Ok(v) => v,
            Err(e) => {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err(e);
            }
        };
        // No device is enabled yet. A nonempty initial prefix is not silently
        // discarded or rebased into a new input window.
        if observed.phase != a::BOUND || observed.delivered != 0 || observed.lost != 0 {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_initial_delivery_unknown");
        }
        s.baseline = Some(observed);
        s.receipt = Some(observed);
        s.phase = Phase::Ready;
        Ok(observed)
    }
    pub(crate) fn bind(
        &self,
        entry: a::Entry,
        pid: u32,
    ) -> Result<a::LineObservation, &'static str> {
        self.bind_with(entry, pid, native_bind, native_control)
    }
    pub(crate) fn matches_line(&self, entry: &a::Entry) -> bool {
        self.0.lock().entry.is_some_and(|held| {
            held.intid == entry.intid
                && held.trigger == entry.trigger
                && held.controller == entry.controller
                && held.capability == entry.capability
        })
    }
    pub(crate) fn delivery_valid(&self) -> bool {
        !self.0.lock().invalidated
    }
    pub(crate) fn baseline(&self) -> Option<a::LineObservation> {
        self.0.lock().baseline
    }
    pub(crate) fn delivery_snapshot(&self) -> Option<a::LineObservation> {
        let s = self.0.lock();
        (!s.invalidated && matches!(s.phase, Phase::Ready | Phase::Draining | Phase::Retired))
            .then_some(s.receipt)
            .flatten()
    }
    pub(crate) fn observe_current(&self) -> Result<a::LineObservation, &'static str> {
        self.observe_current_with(native_control)
    }
    pub(crate) fn observe_current_with(
        &self,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<a::LineObservation, &'static str> {
        let mut s = self.0.lock();
        if s.invalidated || !matches!(s.phase, Phase::Ready | Phase::Draining) {
            return Err("bound_irq_observe_out_of_order");
        }
        let value = match invoke(&mut s, a::OBSERVE_LINE, control) {
            Ok(value) => value,
            Err(CONTROL_BUSY) => {
                s.busy_refusals = s.busy_refusals.saturating_add(1);
                return Err(CONTROL_BUSY);
            }
            Err(error) => {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err(error);
            }
        };
        if value.lost != 0 || !matches!(value.phase, a::BOUND | a::MASKED) {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_observe_loss");
        }
        s.receipt = Some(value);
        Ok(value)
    }
    pub(crate) fn is_known_retired(&self) -> bool {
        let s = self.0.lock();
        !s.invalidated && s.phase == Phase::Retired
    }
    pub(crate) fn invalidate(&self) {
        let mut s = self.0.lock();
        if s.phase != Phase::Retired {
            s.invalidated = true;
            s.phase = Phase::Unknown;
        }
    }
    /// The caller owns all three mappings for this exact bound lifetime. Read
    /// the entire bounded batch before advancing the doorbell. Any malformed
    /// event keeps the old cursor and permanently prevents REARM.
    pub(crate) unsafe fn drain_with(
        &self,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<bool, &'static str> {
        let mut s = self.0.lock();
        if s.phase != Phase::Ready {
            return Err("bound_irq_not_ready");
        }
        let state = s.ring[0] as *const RingState;
        let events = s.ring[1] as *const RingEvent;
        let door = s.ring[2] as *const Doorbell;
        let len = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*state).len)) };
        let mut write = unsafe { (*state).write.load(Ordering::Acquire) };
        let read = unsafe { (*door).read.load(Ordering::Acquire) };
        let mut count = write.wrapping_sub(s.cursor);
        if len != CAPACITY || read != s.cursor || count > CAPACITY {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_ring_loss");
        }
        let mut control = Some(control);
        let mut observed_after_empty = None;
        if count == 0 {
            let observed = match invoke(&mut s, a::OBSERVE_LINE, control.take().unwrap()) {
                Ok(v) => v,
                // Nothing was observed or changed; the exact Ready owner and
                // cursor stay as they were for the next ordinary pump.
                Err(CONTROL_BUSY) => {
                    s.busy_refusals = s.busy_refusals.saturating_add(1);
                    return Ok(false);
                }
                Err(e) => {
                    s.invalidated = true;
                    s.phase = Phase::Unknown;
                    return Err(e);
                }
            };
            if observed.phase == a::BOUND && observed.delivered == s.consumed && observed.lost == 0
            {
                return Ok(false);
            }
            if observed.phase != a::MASKED || observed.delivered <= s.consumed || observed.lost != 0
            {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err("bound_irq_empty_receipt_mismatch");
            }
            // A complete IRQ publication may follow the empty snapshot and
            // precede OBSERVE. Reuse that exact masked receipt, and consume
            // only a newly acquired real ring snapshot through the same full
            // event/count validation below. No extra control call or REARM.
            let len = unsafe { core::ptr::read_volatile(core::ptr::addr_of!((*state).len)) };
            write = unsafe { (*state).write.load(Ordering::Acquire) };
            let read = unsafe { (*door).read.load(Ordering::Acquire) };
            count = write.wrapping_sub(s.cursor);
            if len != CAPACITY || read != s.cursor || count > CAPACITY {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err("bound_irq_ring_loss");
            }
            observed_after_empty = Some(observed);
        }
        s.phase = Phase::Draining;
        for offset in 0..count {
            let event = unsafe {
                core::ptr::read_volatile(
                    events.add((s.cursor.wrapping_add(offset) % CAPACITY) as usize),
                )
            };
            if event.kind != abi::event::EVENT_TYPE_IRQ
                || event.intid != s.entry.unwrap().intid
                || event.data != 0
            {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err("bound_irq_foreign_or_overflow_event");
            }
        }
        let Some(consumed) = s.consumed.checked_add(u64::from(count)) else {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_counter_exhausted");
        };
        let observation = match observed_after_empty {
            Some(observed) => observed,
            None => match invoke(&mut s, a::OBSERVE_LINE, control.unwrap()) {
                Ok(v) => v,
                // The validated batch stays unconsumed: neither the cursor nor
                // the doorbell moved, so the next pump reads it again.
                Err(CONTROL_BUSY) => {
                    s.busy_refusals = s.busy_refusals.saturating_add(1);
                    s.phase = Phase::Ready;
                    return Ok(false);
                }
                Err(e) => {
                    s.invalidated = true;
                    s.phase = Phase::Unknown;
                    return Err(e);
                }
            },
        };
        if observation.phase != a::MASKED
            || observation.delivered != consumed
            || observation.lost != 0
        {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_delivery_receipt_mismatch");
        }
        unsafe {
            (*door).read.store(write, Ordering::Release);
        }
        s.cursor = write;
        s.consumed = consumed;
        s.receipt = Some(observation);
        Ok(true)
    }
    pub(crate) unsafe fn drain(&self) -> Result<bool, &'static str> {
        unsafe { self.drain_with(native_control) }
    }
    /// Called once after every device sharing this line has read its actual ISR
    /// and drained/requeued its used batch. A device failure invalidates it.
    /// `Ok(false)` means the Kernel refused REARM before any effect; the line
    /// stays masked and only `resume_deferred_rearm_with` may complete it.
    pub(crate) fn rearm_with(
        &self,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<bool, &'static str> {
        let mut s = self.0.lock();
        if s.rearm_deferred {
            return Err("bound_irq_rearm_out_of_order");
        }
        Self::rearm_locked(&mut s, control)
    }
    pub(crate) fn rearm(&self) -> Result<bool, &'static str> {
        self.rearm_with(native_control)
    }
    /// Before the next drain, complete a REARM that was refused with `-EBUSY`
    /// after this line's devices were already drained. The exact masked
    /// receipt is observed again first, so a line the Kernel no longer holds
    /// MASKED at this owner's consumed count becomes sticky unknown instead of
    /// being asked again. `Ok(false)`: still refused before any effect.
    pub(crate) fn resume_deferred_rearm_with(
        &self,
        mut control: impl FnMut(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<bool, &'static str> {
        let mut s = self.0.lock();
        if !s.rearm_deferred {
            return Ok(true);
        }
        if s.invalidated || s.phase != Phase::Draining {
            return Err("bound_irq_rearm_out_of_order");
        }
        let observed = match invoke(&mut s, a::OBSERVE_LINE, &mut control) {
            Ok(v) => v,
            Err(CONTROL_BUSY) => {
                s.busy_refusals = s.busy_refusals.saturating_add(1);
                return Ok(false);
            }
            Err(e) => {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err(e);
            }
        };
        if observed.phase != a::MASKED || observed.delivered != s.consumed || observed.lost != 0 {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_deferred_rearm_receipt_mismatch");
        }
        Self::rearm_locked(&mut s, &mut control)
    }
    pub(crate) fn resume_deferred_rearm(&self) -> Result<bool, &'static str> {
        self.resume_deferred_rearm_with(native_control)
    }
    fn rearm_locked(
        s: &mut State,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<bool, &'static str> {
        if s.phase != Phase::Draining {
            return Err("bound_irq_rearm_out_of_order");
        }
        s.phase = Phase::Rearming;
        let observed = match invoke(s, a::REARM, control) {
            Ok(v) => v,
            Err(CONTROL_BUSY) => {
                s.busy_refusals = s.busy_refusals.saturating_add(1);
                s.rearm_deferred = true;
                s.phase = Phase::Draining;
                return Ok(false);
            }
            Err(e) => {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err(e);
            }
        };
        if observed.phase != a::BOUND || observed.delivered != s.consumed || observed.lost != 0 {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_rearm_unknown");
        }
        s.receipt = Some(observed);
        s.rearm_deferred = false;
        s.phase = Phase::Ready;
        Ok(true)
    }
    /// Effect-free control refusals this owner has survived (diagnostic only).
    pub(crate) fn busy_refusals(&self) -> u64 {
        self.0.lock().busy_refusals
    }
    /// Diagnostic line state bits (`libos_common::vinput_diagnostic::LINE_*`).
    pub(crate) fn diag_state_bits(&self) -> u32 {
        use libos_common::vinput_diagnostic as d;
        let s = self.0.lock();
        (if matches!(s.phase, Phase::Fresh | Phase::Binding) {
            0
        } else {
            d::LINE_BOUND
        }) | (if s.rearm_deferred {
            d::LINE_DEFERRED_REARM
        } else {
            0
        }) | (if s.invalidated {
            d::LINE_INVALIDATED
        } else {
            0
        }) | (if s.phase == Phase::Retired {
            d::LINE_RETIRED
        } else {
            0
        })
    }
    pub(crate) fn retire_with(
        &self,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<(), &'static str> {
        let mut s = self.0.lock();
        if s.phase == Phase::Retired {
            return Ok(());
        }
        if s.entry.is_none()
            || s.retire_attempted
            || matches!(s.phase, Phase::Binding | Phase::Rearming | Phase::Retiring)
        {
            return Err("bound_irq_retire_out_of_order");
        }
        s.retire_attempted = true;
        s.phase = Phase::Retiring;
        let observed = match invoke(&mut s, a::RETIRE_LINE, control) {
            Ok(v) => v,
            Err(e) => {
                s.invalidated = true;
                s.phase = Phase::Unknown;
                return Err(e);
            }
        };
        if observed.phase != a::RETIRED {
            s.invalidated = true;
            s.phase = Phase::Unknown;
            return Err("bound_irq_retire_unknown");
        }
        s.receipt = Some(observed);
        s.phase = Phase::Retired;
        Ok(())
    }
    pub(crate) fn retire(&self) -> Result<(), &'static str> {
        self.retire_with(native_control)
    }
}
fn invoke(
    s: &mut State,
    operation: u32,
    control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
) -> Result<a::LineObservation, &'static str> {
    let entry = s.entry.ok_or("bound_irq_operand_missing")?;
    s.request = a::ControlRequest {
        version: a::VERSION,
        size: 24,
        operation,
        capability: entry.capability,
    };
    s.output = a::LineObservation::default();
    match control(&s.request, &mut s.output) {
        0 => {}
        status if status == -abi::errno::EBUSY => return Err(CONTROL_BUSY),
        _ => return Err("bound_irq_control_unknown"),
    }
    let v = s.output;
    if !v.valid()
        || v.operation != operation
        || v.owner_pid != s.pid
        || v.intid != entry.intid
        || v.trigger != entry.trigger
        || s.baseline.is_some_and(|b| {
            b.resource_incarnation != v.resource_incarnation
                || b.address_root != v.address_root
                || b.ring_generation != v.ring_generation
        })
    {
        return Err("bound_irq_control_scope_changed");
    }
    Ok(v)
}
pub(super) fn native_control(
    request: &a::ControlRequest,
    output: &mut a::LineObservation,
) -> isize {
    unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_PCI_IRQ_CONTROL_V1,
            request as *const _ as usize,
            output as *mut _ as usize,
            0,
        )
    }
}
fn native_bind(entry: &a::Entry, output: &mut [u64; 3]) -> isize {
    let status = unsafe {
        kagiroi_rt::sys::raw_syscall3(
            abi::syscall::SYS_EXO_BIND_IRQ2,
            &entry.capability as *const _ as usize,
            CAPACITY as usize,
            output.as_mut_ptr() as usize,
        )
    };
    let base = 0x0000_0003_3400_0000 + u64::from(entry.intid) * 0x20_000;
    if status == 0 && *output != [base, base + 4096, base + 8192] {
        return -abi::errno::EPERM;
    }
    status
}

// A single GPU participant borrows the actual line owner. No copied baseline
// can reopen a retired/unknown owner, and no Drop can release an unknown device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BorrowPhase {
    Fresh,
    Preparing,
    Active,
    Closing,
    Released,
    Unknown,
}
struct BorrowState {
    phase: BorrowPhase,
    entry: Option<a::Entry>,
    line: usize,
    shared: bool,
    isr: usize,
    used_idx: usize,
    used_observed: u16,
    isr_observed: Option<u8>,
    used_samples: Option<[u16; 2]>,
    owner_identity: usize,
    owner_scope: Option<a::LineObservation>,
    first_failure: Option<libos_common::mac_graphics_frame::IrqFailureObservationV1>,
    display_configuration: Option<graphics_configuration::DisplayConfigurationV1>,
}
impl BorrowState {
    fn fail(
        &mut self,
        cause: libos_common::mac_graphics_frame::IrqFailureCauseV1,
        sampled: bool,
    ) -> &'static str {
        use libos_common::mac_graphics_frame::IrqFailureObservationV1;
        if self.first_failure.is_none() {
            self.first_failure = Some(IrqFailureObservationV1 {
                cause,
                phase: match self.phase {
                    BorrowPhase::Fresh => 0,
                    BorrowPhase::Preparing => 1,
                    BorrowPhase::Active => 2,
                    BorrowPhase::Closing => 3,
                    BorrowPhase::Released => 4,
                    BorrowPhase::Unknown => 5,
                },
                isr_observed: if sampled { self.isr_observed } else { None },
                used_samples: if sampled {
                    self.used_samples
                        .map(|[before, after]| [self.used_observed, before, after])
                } else {
                    None
                },
            });
        }
        self.phase = BorrowPhase::Unknown;
        self.first_failure.unwrap().cause.error()
    }
}
fn same_borrowed_irq_scope(a: a::LineObservation, b: a::LineObservation) -> bool {
    a.owner_pid == b.owner_pid
        && a.intid == b.intid
        && a.trigger == b.trigger
        && a.resource_incarnation == b.resource_incarnation
        && a.address_root == b.address_root
        && a.ring_generation == b.ring_generation
}
pub(crate) struct BoundGraphicsIrqBorrowV1(Mutex<BorrowState>);
impl BoundGraphicsIrqBorrowV1 {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(BorrowState {
            phase: BorrowPhase::Fresh,
            entry: None,
            line: 0,
            shared: false,
            isr: 0,
            used_idx: 0,
            used_observed: 0,
            isr_observed: None,
            used_samples: None,
            owner_identity: 0,
            owner_scope: None,
            first_failure: None,
            display_configuration: None,
        }))
    }
    pub(crate) fn prepare_with(
        &self,
        owner: &BoundInputIrqV1,
        entry: a::Entry,
        line: usize,
        shared: bool,
        isr: usize,
        used_idx: usize,
        queue_size: u16,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<a::LineObservation, &'static str> {
        let mut s = self.0.lock();
        if s.phase != BorrowPhase::Fresh
            || !entry.canonical()
            || entry.vendor_id != 0x1af4
            || entry.device_id != 0x1050
            || isr == 0
            || used_idx == 0
            || used_idx % 2 != 0
            || queue_size < 2
            || !owner.matches_line(&entry)
        {
            return Err("graphics_irq_borrow_invalid");
        }
        s.phase = BorrowPhase::Preparing;
        s.entry = Some(entry);
        s.line = line;
        s.shared = shared;
        s.isr = isr;
        s.used_idx = used_idx;
        s.owner_identity = owner as *const BoundInputIrqV1 as usize;
        let receipt = match owner.observe_current_with(control) {
            Ok(receipt) => receipt,
            Err(error) => {
                s.phase = BorrowPhase::Unknown;
                return Err(error);
            }
        };
        s.owner_scope = Some(receipt);
        s.phase = BorrowPhase::Active;
        Ok(receipt)
    }
    pub(crate) fn prepare(
        &self,
        owner: &BoundInputIrqV1,
        entry: a::Entry,
        line: usize,
        shared: bool,
        isr: usize,
        used_idx: usize,
        queue_size: u16,
    ) -> Result<a::LineObservation, &'static str> {
        self.prepare_with(
            owner,
            entry,
            line,
            shared,
            isr,
            used_idx,
            queue_size,
            native_control,
        )
    }
    /// Rebase only this device's used cursor, never the shared interrupt
    /// token, the input delivery cursor, or the kernel ring generation.
    /// Exclude the ISR sampler across the bounded PCI readback and clear.
    /// The callback must not wait for input, issue queue commands or
    /// call another IRQ operation.
    pub(crate) fn reset_used_with(
        &self,
        entry: a::Entry,
        owner: &BoundInputIrqV1,
        used_idx: usize,
        reset_and_zero: impl FnOnce() -> bool,
    ) -> Result<(), &'static str> {
        use libos_common::mac_graphics_frame::IrqFailureCauseV1 as Cause;
        let mut s = self.0.lock();
        if s.phase != BorrowPhase::Active
            || s.entry != Some(entry)
            || s.used_idx != used_idx
            || s.first_failure.is_some()
            || s.owner_identity != owner as *const BoundInputIrqV1 as usize
        {
            return Err("graphics_irq_rebase_not_owned");
        }
        let current = |s: &BorrowState| {
            owner.matches_line(&entry)
                && owner.delivery_snapshot().is_some_and(|v| {
                    matches!(v.phase, a::BOUND | a::MASKED)
                        && v.lost == 0
                        && s.owner_scope.is_some_and(|b| same_borrowed_irq_scope(b, v))
                })
        };
        if !current(&s) {
            return Err(s.fail(Cause::ParticipantUnknown, false));
        }
        // No subsequent sampler can resume if the callback stops halfway.
        s.phase = BorrowPhase::Unknown;
        if !reset_and_zero() || !current(&s) {
            return Err(s.fail(Cause::ParticipantUnknown, false));
        }
        s.used_observed = 0;
        s.used_samples = None;
        s.isr_observed = None;
        s.phase = BorrowPhase::Active;
        Ok(())
    }
    /// Clear this endpoint's ISR before the shared line is rearmed. Observe the
    /// actual used index without taking GPU lifecycle/RUNTIME locks. This is
    /// IRQ accounting, not a response/fence/frame completion receipt.
    pub(crate) fn acknowledge_with(
        &self,
        line: usize,
        owner: &BoundInputIrqV1,
        read_isr: impl FnOnce(usize) -> u8,
        read_used: impl FnMut(usize) -> u16,
    ) -> Result<(), &'static str> {
        self.acknowledge_configuration_with(
            line,
            owner,
            read_isr,
            read_used,
            |configuration, delivery| configuration.handle(delivery),
        )
    }
    #[cfg(test)]
    pub(crate) fn acknowledge_test_configuration_with(
        &self,
        line: usize,
        owner: &BoundInputIrqV1,
        read_isr: impl FnOnce(usize) -> u8,
        read_used: impl FnMut(usize) -> u16,
        effect: impl FnOnce() -> Result<
            libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1,
            libos_common::mac_graphics_frame::IrqFailureCauseV1,
        >,
    ) -> Result<(), &'static str> {
        self.acknowledge_configuration_with(line, owner, read_isr, read_used, |_, _| effect())
    }
    fn acknowledge_configuration_with(
        &self,
        line: usize,
        owner: &BoundInputIrqV1,
        read_isr: impl FnOnce(usize) -> u8,
        mut read_used: impl FnMut(usize) -> u16,
        configuration_effect: impl FnOnce(
            &mut graphics_configuration::DisplayConfigurationV1,
            u64,
        ) -> Result<
            libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1,
            libos_common::mac_graphics_frame::IrqFailureCauseV1,
        >,
    ) -> Result<(), &'static str> {
        use libos_common::mac_graphics_frame::IrqFailureCauseV1 as Cause;
        let mut s = self.0.lock();
        if matches!(s.phase, BorrowPhase::Fresh | BorrowPhase::Released) || s.line != line {
            return Ok(());
        }
        if s.phase != BorrowPhase::Active
            || s.owner_identity != owner as *const BoundInputIrqV1 as usize
            || !owner.delivery_snapshot().is_some_and(|v| {
                matches!(v.phase, a::BOUND | a::MASKED)
                    && s.owner_scope
                        .is_some_and(|baseline| same_borrowed_irq_scope(baseline, v))
            })
        {
            return Err(s.fail(Cause::ParticipantUnknown, false));
        }
        let isr = read_isr(s.isr);
        core::sync::atomic::fence(Ordering::Acquire);
        let used = read_used(s.used_idx);
        core::sync::atomic::fence(Ordering::Acquire);
        let after = read_used(s.used_idx);
        s.isr_observed = Some(isr);
        s.used_samples = Some([used, after]);
        let before_delta = used.wrapping_sub(s.used_observed);
        let after_delta = after.wrapping_sub(s.used_observed);
        // Completion may race these reads on an INPUT-originated shared IRQ.
        // This cursor is cumulative IRQ accounting, not the control queue's
        // consumer cursor. Synchronous commands may consume/reuse the queue
        // many times while its IRQ is masked. Accept forward u16 progress up
        // to the unambiguous half range; queue-capacity/ownership checks remain
        // in the actual GpuControlqStateV1 consumer. An ISR=0 read
        // never consumes that GPU delivery, so its asserted line remains for
        // the next ordinary drain after REARM.
        let failure = if isr & !3 != 0 {
            Some(Cause::UnexpectedIsr)
        } else if before_delta >= 0x8000 || after_delta >= 0x8000 {
            Some(Cause::UsedAmbiguous)
        } else if after_delta < before_delta {
            Some(Cause::UsedRegressed)
        } else {
            None
        };
        if let Some(cause) = failure {
            return Err(s.fail(cause, true));
        }
        if isr & 2 != 0 {
            let delivery = owner.delivery_snapshot().map_or(0, |v| v.delivered);
            let result = match s.display_configuration.as_mut() {
                Some(configuration) => configuration_effect(configuration, delivery),
                None => Err(Cause::ConfigurationChanged),
            };
            if let Err(cause) = result {
                return Err(s.fail(cause, true));
            }
        }
        // ISR=0 on a sibling's delivery does not claim a GPU used batch.
        if isr & 1 != 0 {
            s.used_observed = after;
        }
        Ok(())
    }
    pub(crate) fn acknowledge(
        &self,
        line: usize,
        owner: &BoundInputIrqV1,
    ) -> Result<(), &'static str> {
        self.acknowledge_with(
            line,
            owner,
            |ptr| unsafe { core::ptr::read_volatile(ptr as *const u8) },
            |ptr| u16::from_le(unsafe { core::ptr::read_volatile(ptr as *const u16) }),
        )
    }
    pub(crate) fn line(&self) -> Option<usize> {
        let s = self.0.lock();
        s.entry.map(|_| s.line)
    }
    pub(crate) fn failure_observation(
        &self,
    ) -> Option<libos_common::mac_graphics_frame::IrqFailureObservationV1> {
        self.0.lock().first_failure
    }
    pub(crate) fn configure_display_with(
        &self,
        entry: abi::graphics_bootinfo::GraphicsTransportEntryV1,
        geometry: [u32; 3],
        read_u8: impl FnMut(usize) -> u8,
        read_u32: impl FnMut(usize) -> u32,
    ) -> Result<(), &'static str> {
        use libos_common::mac_graphics_frame::IrqFailureCauseV1 as Cause;
        let mut s = self.0.lock();
        if s.phase != BorrowPhase::Active
            || s.display_configuration.is_some()
            || !s.entry.is_some_and(|irq| irq.endpoint == entry.endpoint)
            || entry.virtual_start.checked_add(u64::from(entry.isr_offset)) != Some(s.isr as u64)
        {
            s.phase = BorrowPhase::Unknown;
            return Err(Cause::ConfigurationBinding.error());
        }
        match graphics_configuration::DisplayConfigurationV1::prepare_with(
            entry, geometry, read_u8, read_u32,
        ) {
            Ok(configuration) => {
                s.display_configuration = Some(configuration);
                Ok(())
            }
            Err(cause) => {
                s.phase = BorrowPhase::Unknown;
                Err(cause.error())
            }
        }
    }
    pub(crate) fn retirement_permitted(&self) -> bool {
        self.0.lock().phase == BorrowPhase::Released
    }
    pub(crate) fn may_skip_retired_line(&self, line: usize) -> bool {
        let s = self.0.lock();
        s.entry.is_none() || s.line != line || s.phase == BorrowPhase::Released
    }
    pub(crate) fn observe_owner_with(
        &self,
        owner: &BoundInputIrqV1,
        released: bool,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<a::LineObservation, &'static str> {
        self.observe_owner_configuration_with(owner, released, control)
            .map(|v| v.0)
    }
    pub(crate) fn observe_owner_configuration_with(
        &self,
        owner: &BoundInputIrqV1,
        released: bool,
        control: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<
        (
            a::LineObservation,
            Option<libos_common::mac_graphics_frame::DisplayConfigurationReceiptV1>,
        ),
        &'static str,
    > {
        use libos_common::mac_graphics_frame::IrqFailureCauseV1 as Cause;
        let mut s = self.0.lock();
        if let Some(failure) = s.first_failure {
            return Err(failure.cause.error());
        }
        let expected = if released {
            BorrowPhase::Released
        } else {
            BorrowPhase::Active
        };
        if s.phase != expected {
            return Err(s.fail(Cause::ObservationPhase, false));
        }
        if s.owner_identity != owner as *const BoundInputIrqV1 as usize {
            return Err(s.fail(Cause::ObservationIdentity, false));
        }
        if !s.entry.is_some_and(|entry| owner.matches_line(&entry)) {
            return Err(s.fail(Cause::ObservationLine, false));
        }
        let receipt = if released {
            owner
                .delivery_snapshot()
                .ok_or("graphics_irq_released_snapshot_missing")
        } else {
            owner.observe_current_with(control)
        };
        let receipt = match receipt {
            Ok(v) => v,
            // An effect-free refusal observed nothing; the borrow and its
            // live owner stay exactly as they were.
            Err(CONTROL_BUSY) => return Err(CONTROL_BUSY),
            Err(e) => {
                s.phase = BorrowPhase::Unknown;
                return Err(e);
            }
        };
        if !s
            .owner_scope
            .is_some_and(|baseline| same_borrowed_irq_scope(baseline, receipt))
            || receipt.lost != 0
            || if released && !s.shared {
                receipt.phase != a::RETIRED
            } else {
                !matches!(receipt.phase, a::BOUND | a::MASKED)
            }
        {
            s.phase = BorrowPhase::Unknown;
            return Err("graphics_irq_observation_scope_unknown");
        }
        Ok((
            receipt,
            s.display_configuration.as_ref().and_then(|v| v.receipt()),
        ))
    }
    pub(crate) fn release_after_off_with(
        &self,
        entry: a::Entry,
        device_off: bool,
        owner: &BoundInputIrqV1,
        observe: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
        retire: impl FnOnce(&a::ControlRequest, &mut a::LineObservation) -> isize,
    ) -> Result<(), &'static str> {
        let mut s = self.0.lock();
        if s.phase != BorrowPhase::Active || s.entry != Some(entry) || !device_off {
            return Err("graphics_irq_release_out_of_order");
        }
        s.phase = BorrowPhase::Closing;
        if s.owner_identity != owner as *const BoundInputIrqV1 as usize
            || !owner.matches_line(&entry)
        {
            s.phase = BorrowPhase::Unknown;
            return Err("graphics_irq_release_owner_unknown");
        }
        if !owner.observe_current_with(observe).is_ok_and(|v| {
            s.owner_scope
                .is_some_and(|baseline| same_borrowed_irq_scope(baseline, v))
        }) {
            s.phase = BorrowPhase::Unknown;
            return Err("graphics_irq_release_owner_unknown");
        }
        if !s.shared && owner.retire_with(retire).is_err() {
            s.phase = BorrowPhase::Unknown;
            return Err("graphics_irq_retirement_unknown");
        }
        s.phase = BorrowPhase::Released;
        Ok(())
    }
    pub(crate) fn release_after_off(
        &self,
        entry: a::Entry,
        device_off: bool,
        owner: &BoundInputIrqV1,
    ) -> Result<(), &'static str> {
        self.release_after_off_with(entry, device_off, owner, native_control, native_control)
    }
}

#[repr(C)]
pub struct ExoEvent {
    pub type_: u32,
    pub data32: u32,
    pub data64: u64,
}

// (moved to top)

impl ExoEvent {
    pub const fn new(type_: u32, data32: u32, data64: u64) -> Self {
        Self {
            type_,
            data32,
            data64,
        }
    }
}

use alloc::{boxed::Box, vec::Vec};
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use lazy_static::lazy_static;
use x86_64::VirtAddr;

// -----------------------------------------------------------------------------
// evlog! macro must be defined before any use in this module
// -----------------------------------------------------------------------------
macro_rules! evlog {
    ($($arg:tt)*) => {};
}

#[repr(C)]
pub struct EventRing {
    ptr: *mut ExoEvent,
    len: u32,
    write: AtomicU32,
    read: AtomicU32,
}

unsafe impl Send for EventRing {}
unsafe impl Sync for EventRing {}

impl EventRing {
    pub fn buffer_ptr(&self) -> *mut ExoEvent {
        self.ptr
    }

    pub fn len(&self) -> u32 {
        self.len
    }
}

#[repr(C)]
pub struct IrqRingState {
    pub write: AtomicU32,
    pub len: u32,
}

#[repr(C)]
pub struct IrqRingDoorbell {
    pub read: AtomicU32,
}

struct IrqRing2Binding {
    state_kva: AtomicU64,
    buf_kva: AtomicU64,
    doorbell_kva: AtomicU64,
    len: AtomicU32,
    read_cached: AtomicU32,
    state_uva: AtomicU64,
    buf_uva: AtomicU64,
    doorbell_uva: AtomicU64,
}

impl IrqRing2Binding {
    const fn new() -> Self {
        Self {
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

    fn update(
        &self,
        state_kva: u64,
        buf_kva: u64,
        doorbell_kva: u64,
        len: u32,
        state_uva: u64,
        buf_uva: u64,
        doorbell_uva: u64,
    ) {
        self.state_kva.store(state_kva, AtomicOrdering::Release);
        self.buf_kva.store(buf_kva, AtomicOrdering::Release);
        self.doorbell_kva
            .store(doorbell_kva, AtomicOrdering::Release);
        self.len.store(len, AtomicOrdering::Release);
        self.read_cached.store(0, AtomicOrdering::Release);
        self.state_uva.store(state_uva, AtomicOrdering::Release);
        self.buf_uva.store(buf_uva, AtomicOrdering::Release);
        self.doorbell_uva
            .store(doorbell_uva, AtomicOrdering::Release);
    }

    fn snapshot(&self) -> Option<Ring2Snapshot> {
        let state_kva = self.state_kva.load(AtomicOrdering::Acquire);
        let buf_kva = self.buf_kva.load(AtomicOrdering::Acquire);
        let doorbell_kva = self.doorbell_kva.load(AtomicOrdering::Acquire);
        let len = self.len.load(AtomicOrdering::Acquire);
        let state_uva = self.state_uva.load(AtomicOrdering::Acquire);
        let buf_uva = self.buf_uva.load(AtomicOrdering::Acquire);
        let doorbell_uva = self.doorbell_uva.load(AtomicOrdering::Acquire);
        if state_kva == 0
            || buf_kva == 0
            || doorbell_kva == 0
            || len == 0
            || state_uva == 0
            || buf_uva == 0
            || doorbell_uva == 0
        {
            return None;
        }
        Some(Ring2Snapshot {
            state_kva,
            buf_kva,
            doorbell_kva,
            len,
            state_uva,
            buf_uva,
            doorbell_uva,
        })
    }

    fn clear(&self) {
        self.len.store(0, AtomicOrdering::Release);
        self.read_cached.store(0, AtomicOrdering::Release);
        self.state_kva.store(0, AtomicOrdering::Release);
        self.buf_kva.store(0, AtomicOrdering::Release);
        self.doorbell_kva.store(0, AtomicOrdering::Release);
        self.state_uva.store(0, AtomicOrdering::Release);
        self.buf_uva.store(0, AtomicOrdering::Release);
        self.doorbell_uva.store(0, AtomicOrdering::Release);
    }
}

#[derive(Clone, Copy)]
pub struct Ring2Snapshot {
    pub state_kva: u64,
    pub buf_kva: u64,
    pub doorbell_kva: u64,
    pub len: u32,
    pub state_uva: u64,
    pub buf_uva: u64,
    pub doorbell_uva: u64,
}

struct RingBinding {
    ring_ptr: AtomicU64,
    buf_ptr: AtomicU64,
    len: AtomicU32,
}

impl RingBinding {
    const fn new() -> Self {
        Self {
            ring_ptr: AtomicU64::new(0),
            buf_ptr: AtomicU64::new(0),
            len: AtomicU32::new(0),
        }
    }

    fn update(&self, ring_ptr: *mut EventRing, buf_ptr: *mut ExoEvent, len: u32) {
        self.ring_ptr.store(ring_ptr as u64, AtomicOrdering::SeqCst);
        self.buf_ptr.store(buf_ptr as u64, AtomicOrdering::SeqCst);
        self.len.store(len, AtomicOrdering::SeqCst);
    }

    fn clear(&self) {
        self.len.store(0, AtomicOrdering::Release);
        self.buf_ptr.store(0, AtomicOrdering::Release);
        self.ring_ptr.store(0, AtomicOrdering::Release);
    }

    fn push(&self, type_: u32, data32: u32, data64: u64) -> bool {
        let ring_kva = self.ring_ptr.load(AtomicOrdering::Acquire);
        let buf_kva = self.buf_ptr.load(AtomicOrdering::Acquire);
        let len = self.len.load(AtomicOrdering::Acquire);
        if ring_kva == 0 || buf_kva == 0 || len == 0 {
            return false;
        }
        unsafe {
            let ring = ring_kva as *mut EventRing;
            let buf = buf_kva as *mut ExoEvent;
            let write = (*ring).write.load(core::sync::atomic::Ordering::Relaxed);
            let read = (*ring).read.load(core::sync::atomic::Ordering::Acquire);
            if write.wrapping_sub(read) >= len {
                (*ring)
                    .read
                    .store(read.wrapping_add(1), core::sync::atomic::Ordering::Release);
                let slot = (write % len) as usize;
                core::ptr::write_volatile(
                    buf.add(slot),
                    ExoEvent::new(EVENT_TYPE_ABORT_OVERFLOW, 0, 0),
                );
                (*ring)
                    .write
                    .store(write.wrapping_add(1), core::sync::atomic::Ordering::Release);
                return true;
            }
            let slot = (write % len) as usize;
            core::ptr::write_volatile(buf.add(slot), ExoEvent::new(type_, data32, data64));
            (*ring)
                .write
                .store(write.wrapping_add(1), core::sync::atomic::Ordering::Release);
        }
        true
    }

    fn snapshot(&self) -> Option<(*mut EventRing, *mut ExoEvent, u32)> {
        let ring = self.ring_ptr.load(AtomicOrdering::Acquire);
        let buf = self.buf_ptr.load(AtomicOrdering::Acquire);
        let len = self.len.load(AtomicOrdering::Acquire);
        if ring == 0 || buf == 0 || len == 0 {
            return None;
        }
        Some((ring as *mut EventRing, buf as *mut ExoEvent, len))
    }
}

const MAX_IRQ_LINES: usize = 256;
static DEFAULT_RING_BINDING: RingBinding = RingBinding::new();
static PUSH_BINDING_MISS_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static BINDING_SNAPSHOT_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

lazy_static! {
    static ref IRQ_RING_BINDINGS: Box<[RingBinding]> = {
        let mut vec = Vec::with_capacity(MAX_IRQ_LINES);
        for _ in 0..MAX_IRQ_LINES {
            vec.push(RingBinding::new());
        }
        vec.into_boxed_slice()
    };
    static ref IRQ_RING2_BINDINGS: Box<[IrqRing2Binding]> = {
        let mut vec = Vec::with_capacity(MAX_IRQ_LINES);
        for _ in 0..MAX_IRQ_LINES {
            vec.push(IrqRing2Binding::new());
        }
        vec.into_boxed_slice()
    };
}

fn binding_for_irq_line(irq_line: u32) -> &'static RingBinding {
    if irq_line == IRQ_KEYBOARD || irq_line == IRQ_MOUSE {
        &DEFAULT_RING_BINDING
    } else if (irq_line as usize) < MAX_IRQ_LINES {
        &IRQ_RING_BINDINGS[irq_line as usize]
    } else {
        &DEFAULT_RING_BINDING
    }
}

fn binding2_for_irq_line(irq_line: u32) -> Option<&'static IrqRing2Binding> {
    if (irq_line as usize) < MAX_IRQ_LINES {
        Some(&IRQ_RING2_BINDINGS[irq_line as usize])
    } else {
        None
    }
}

pub const EVENT_TYPE_IRQ: u32 = abi::event::EVENT_TYPE_IRQ;
pub const EVENT_TYPE_PGF: u32 = abi::event::EVENT_TYPE_PGF;
pub const EVENT_TYPE_ABORT_OVERFLOW: u32 = abi::event::EVENT_TYPE_ABORT_OVERFLOW;
pub const EVENT_TYPE_RECLAIM: u32 = abi::event::EVENT_TYPE_RECLAIM;
pub const IRQ_KEYBOARD: u32 = abi::event::IRQ_KEYBOARD;
pub const IRQ_MOUSE: u32 = abi::event::IRQ_MOUSE;

use crate::sync::Mutex;

// DisplayOS のUVAを保持し、push時に必要なら親CR3へ切替えて書き込む
static KEYBOARD_RING: Mutex<Option<usize>> = Mutex::new(None);
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

pub fn is_valid_irq_line(irq_line: u32) -> bool {
    (irq_line as usize) < MAX_IRQ_LINES
}

const IRQ_BINDING_FREE: u32 = 0;
const IRQ_BINDING_ACTIVE: u32 = 1;
const IRQ_BINDING_UPDATING: u32 = 2;
const IRQ_BINDING_RETIRED: u32 = 4;
const IRQ_BINDING_QUARANTINED: u32 = 5;

#[inline]
const fn irq_binding_state(owner_pid: u32, phase: u32) -> u64 {
    ((owner_pid as u64) << 32) | phase as u64
}

#[inline]
const fn irq_binding_owner(state: u64) -> u32 {
    (state >> 32) as u32
}

#[inline]
const fn irq_binding_phase(state: u64) -> u32 {
    state as u32
}

#[inline]
fn next_irq_binding_generation(generation: u64) -> Option<u64> {
    generation.checked_add(1)
}

struct IrqBindingLifecycleV1 {
    state: AtomicU64,
    generation: AtomicU64,
    active_operations: AtomicU32,
}

impl IrqBindingLifecycleV1 {
    const fn new() -> Self {
        Self {
            state: AtomicU64::new(irq_binding_state(0, IRQ_BINDING_FREE)),
            generation: AtomicU64::new(0),
            active_operations: AtomicU32::new(0),
        }
    }

    fn quarantine(&self) {
        let owner_pid = irq_binding_owner(self.state.load(AtomicOrdering::Acquire));
        self.state.store(
            irq_binding_state(owner_pid, IRQ_BINDING_QUARANTINED),
            AtomicOrdering::Release,
        );
    }
}

static IRQ_BINDING_LIFECYCLE: [IrqBindingLifecycleV1; MAX_IRQ_LINES] =
    [const { IrqBindingLifecycleV1::new() }; MAX_IRQ_LINES];
static DEFAULT_BINDING_LIFECYCLE: IrqBindingLifecycleV1 = IrqBindingLifecycleV1::new();

static IRQ_AFFINITY_MASK: [AtomicU64; MAX_IRQ_LINES] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; MAX_IRQ_LINES]
};

pub fn is_irq_owner(pid: u32, irq_line: u32) -> bool {
    let Some(control) = IRQ_BINDING_LIFECYCLE.get(irq_line as usize) else {
        return false;
    };
    control.state.load(AtomicOrdering::Acquire) == irq_binding_state(pid, IRQ_BINDING_ACTIVE)
}

pub fn set_irq_affinity_mask(owner_pid: u32, irq_line: u32, mask: u64) -> bool {
    let Some(operation) = begin_irq_binding_operation(irq_line) else {
        return false;
    };
    if operation.owner_pid != owner_pid {
        return false;
    }
    IRQ_AFFINITY_MASK[operation.index].store(mask, AtomicOrdering::Release);
    true
}

pub fn irq_affinity_mask(irq_line: u32) -> u64 {
    if (irq_line as usize) < MAX_IRQ_LINES {
        IRQ_AFFINITY_MASK[irq_line as usize].load(AtomicOrdering::Acquire)
    } else {
        0
    }
}

fn irq_affinity_allows(irq_line: u32) -> bool {
    let mask = irq_affinity_mask(irq_line);
    if mask == 0 {
        return true;
    }
    let core = crate::arch::x86_64::cpu::current_core_id() as u64;
    (mask & (1u64 << core)) != 0
}

fn owner_for_irq(irq_line: u32) -> Option<u32> {
    let control = IRQ_BINDING_LIFECYCLE.get(irq_line as usize)?;
    let state = control.state.load(AtomicOrdering::Acquire);
    if irq_binding_phase(state) == IRQ_BINDING_ACTIVE {
        let owner_pid = irq_binding_owner(state);
        if owner_pid != 0 {
            return Some(owner_pid);
        }
    }
    None
}

struct IrqBindingOperationV1 {
    index: usize,
    owner_pid: u32,
    shared_default: bool,
    _runtime_generation: crate::sched::config::RuntimeGenerationOperationGuardV1,
}

impl Drop for IrqBindingOperationV1 {
    fn drop(&mut self) {
        if self.shared_default {
            DEFAULT_BINDING_LIFECYCLE
                .active_operations
                .fetch_sub(1, AtomicOrdering::Release);
        }
        IRQ_BINDING_LIFECYCLE[self.index]
            .active_operations
            .fetch_sub(1, AtomicOrdering::Release);
    }
}

fn acquire_control_operation(control: &IrqBindingLifecycleV1, expected_state: u64) -> bool {
    let mut active = control.active_operations.load(AtomicOrdering::Acquire);
    loop {
        if active == u32::MAX {
            return false;
        }
        match control.active_operations.compare_exchange_weak(
            active,
            active + 1,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }
    if control.state.load(AtomicOrdering::Acquire) != expected_state {
        control
            .active_operations
            .fetch_sub(1, AtomicOrdering::Release);
        return false;
    }
    true
}

fn begin_irq_binding_operation(irq_line: u32) -> Option<IrqBindingOperationV1> {
    let index = irq_line as usize;
    let control = IRQ_BINDING_LIFECYCLE.get(index)?;
    let state = control.state.load(AtomicOrdering::Acquire);
    if irq_binding_phase(state) != IRQ_BINDING_ACTIVE {
        return None;
    }
    let owner_pid = irq_binding_owner(state);
    let runtime_generation = crate::sched::config::begin_runtime_generation_operation(owner_pid)?;
    if !acquire_control_operation(control, state) {
        return None;
    }
    let shared_default = irq_line == IRQ_KEYBOARD || irq_line == IRQ_MOUSE;
    if shared_default
        && !acquire_control_operation(
            &DEFAULT_BINDING_LIFECYCLE,
            irq_binding_state(owner_pid, IRQ_BINDING_ACTIVE),
        )
    {
        control
            .active_operations
            .fetch_sub(1, AtomicOrdering::Release);
        return None;
    }
    Some(IrqBindingOperationV1 {
        index,
        owner_pid,
        shared_default,
        _runtime_generation: runtime_generation,
    })
}

struct IrqBindingUpdateV1 {
    control: &'static IrqBindingLifecycleV1,
    previous_state: u64,
    active_state: u64,
    next_generation: u64,
    committed: bool,
}

impl IrqBindingUpdateV1 {
    fn commit(&mut self) {
        let updating_state =
            irq_binding_state(irq_binding_owner(self.active_state), IRQ_BINDING_UPDATING);
        if self.control.state.load(AtomicOrdering::Acquire) != updating_state {
            self.control.quarantine();
            irq_binding_terminal_fail_stop();
        }
        self.control
            .generation
            .store(self.next_generation, AtomicOrdering::Release);
        if self
            .control
            .state
            .compare_exchange(
                updating_state,
                self.active_state,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_err()
        {
            self.control.quarantine();
            irq_binding_terminal_fail_stop();
        }
        self.committed = true;
    }
}

impl Drop for IrqBindingUpdateV1 {
    fn drop(&mut self) {
        if !self.committed {
            let updating_state =
                irq_binding_state(irq_binding_owner(self.active_state), IRQ_BINDING_UPDATING);
            if self
                .control
                .state
                .compare_exchange(
                    updating_state,
                    self.previous_state,
                    AtomicOrdering::AcqRel,
                    AtomicOrdering::Acquire,
                )
                .is_err()
            {
                self.control.quarantine();
                irq_binding_terminal_fail_stop();
            }
        }
    }
}

fn begin_control_update(
    control: &'static IrqBindingLifecycleV1,
    owner_pid: u32,
) -> Option<IrqBindingUpdateV1> {
    let previous_state = control.state.load(AtomicOrdering::Acquire);
    let previous_phase = irq_binding_phase(previous_state);
    let previous_owner = irq_binding_owner(previous_state);
    if !matches!(previous_phase, IRQ_BINDING_FREE | IRQ_BINDING_ACTIVE)
        || (previous_owner != 0 && previous_owner != owner_pid)
    {
        return None;
    }
    let next_generation =
        match next_irq_binding_generation(control.generation.load(AtomicOrdering::Acquire)) {
            Some(generation) => generation,
            None => {
                if previous_phase == IRQ_BINDING_FREE {
                    let _ = control.state.compare_exchange(
                        previous_state,
                        irq_binding_state(0, IRQ_BINDING_RETIRED),
                        AtomicOrdering::AcqRel,
                        AtomicOrdering::Acquire,
                    );
                }
                return None;
            }
        };
    let updating_state = irq_binding_state(owner_pid, IRQ_BINDING_UPDATING);
    if control
        .state
        .compare_exchange(
            previous_state,
            updating_state,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        )
        .is_err()
    {
        return None;
    }
    if control.active_operations.load(AtomicOrdering::Acquire) != 0 {
        if control
            .state
            .compare_exchange(
                updating_state,
                previous_state,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_err()
        {
            control.quarantine();
            irq_binding_terminal_fail_stop();
        }
        return None;
    }
    Some(IrqBindingUpdateV1 {
        control,
        previous_state,
        active_state: irq_binding_state(owner_pid, IRQ_BINDING_ACTIVE),
        next_generation,
        committed: false,
    })
}

struct IrqBindingPublicationV1 {
    line: IrqBindingUpdateV1,
    shared_default: Option<IrqBindingUpdateV1>,
    _runtime_generation: crate::sched::config::RuntimeGenerationOperationGuardV1,
}

impl IrqBindingPublicationV1 {
    fn commit(&mut self) {
        if let Some(shared_default) = self.shared_default.as_mut() {
            shared_default.commit();
        }
        self.line.commit();
    }
}

fn begin_irq_binding_publication(owner_pid: u32, irq_line: u32) -> Option<IrqBindingPublicationV1> {
    let index = irq_line as usize;
    let runtime_generation = crate::sched::config::begin_runtime_generation_operation(owner_pid)?;
    let line = begin_control_update(IRQ_BINDING_LIFECYCLE.get(index)?, owner_pid)?;
    let shared_default = if irq_line == IRQ_KEYBOARD || irq_line == IRQ_MOUSE {
        match begin_control_update(&DEFAULT_BINDING_LIFECYCLE, owner_pid) {
            Some(update) => Some(update),
            None => return None,
        }
    } else {
        None
    };
    Some(IrqBindingPublicationV1 {
        line,
        shared_default,
        _runtime_generation: runtime_generation,
    })
}

/// Seals one IRQ binding across every fallible bind step. Binding addresses
/// stay private until the exact-generation RES transfer enters its infallible
/// suffix; owner publication then completes before either admission guard is
/// released.
pub(crate) struct IrqBindingUpdateGuardV1 {
    index: usize,
    observed_owner_pid: u32,
    publication: IrqBindingPublicationV1,
}

impl IrqBindingUpdateGuardV1 {
    pub(crate) fn observed_owner_pid(&self) -> u32 {
        self.observed_owner_pid
    }

    pub(crate) fn ring2_snapshot(&self) -> Option<Ring2Snapshot> {
        IRQ_RING2_BINDINGS[self.index].snapshot()
    }

    pub(crate) fn commit_ring<F, G>(
        mut self,
        ring_kva: *mut EventRing,
        buf_kva: *mut ExoEvent,
        len: u32,
        commit_authority: F,
    ) where
        F: FnOnce() -> G,
    {
        IRQ_RING2_BINDINGS[self.index].clear();
        let binding = if self.index == IRQ_KEYBOARD as usize || self.index == IRQ_MOUSE as usize {
            *KEYBOARD_RING.lock() = Some(ring_kva as usize);
            &DEFAULT_RING_BINDING
        } else {
            &IRQ_RING_BINDINGS[self.index]
        };
        binding.update(ring_kva, buf_kva, len);
        let authority_guard = commit_authority();
        self.publication.commit();
        drop(authority_guard);
        log_binding_snapshot("commit_ring", Some(self.index as u32), binding);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn commit_ring2<F, G>(
        mut self,
        state_kva: u64,
        buf_kva: u64,
        doorbell_kva: u64,
        len: u32,
        state_uva: u64,
        buf_uva: u64,
        doorbell_uva: u64,
        commit_authority: F,
    ) where
        F: FnOnce() -> G,
    {
        let legacy_binding =
            if self.index == IRQ_KEYBOARD as usize || self.index == IRQ_MOUSE as usize {
                *KEYBOARD_RING.lock() = None;
                &DEFAULT_RING_BINDING
            } else {
                &IRQ_RING_BINDINGS[self.index]
            };
        legacy_binding.clear();
        IRQ_RING2_BINDINGS[self.index].update(
            state_kva,
            buf_kva,
            doorbell_kva,
            len,
            state_uva,
            buf_uva,
            doorbell_uva,
        );
        let authority_guard = commit_authority();
        self.publication.commit();
        drop(authority_guard);
    }
}

pub(crate) fn prepare_irq_binding_update(
    irq_line: u32,
    owner_pid: u32,
) -> Option<IrqBindingUpdateGuardV1> {
    if owner_pid == 0 || !is_valid_irq_line(irq_line) {
        return None;
    }
    let publication = begin_irq_binding_publication(owner_pid, irq_line)?;
    let observed_owner_pid = irq_binding_owner(publication.line.previous_state);
    Some(IrqBindingUpdateGuardV1 {
        index: irq_line as usize,
        observed_owner_pid,
        publication,
    })
}

#[cold]
#[track_caller]
fn irq_binding_terminal_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::EventStopReason::X86IrqBindingTerminal,
        &[],
    );
}

/// 強制的なキーボードリング再バインド（rebind時専用）
pub(crate) fn force_rebind_keyboard_ring(
    caller_pid: u32,
    ring_uva: u64,
    physical_memory_offset: VirtAddr,
) -> bool {
    let Some(owner_pid) = owner_for_irq(IRQ_KEYBOARD) else {
        return false;
    };
    if owner_pid != caller_pid {
        return false;
    }
    let Some(binding_update) = prepare_irq_binding_update(IRQ_KEYBOARD, owner_pid) else {
        return false;
    };
    let owner_cr3 = crate::proc::PROC_TABLE
        .lock()
        .get_opt(owner_pid)
        .map(|entry| entry.cr3_phys)
        .unwrap_or(0);
    if owner_cr3 == 0 {
        return false;
    }
    let Ok(address_space) =
        crate::arch::x86_64::paging::acquire_deferred_live_page_table_mutation_authority_v1(
            owner_pid,
        )
    else {
        return false;
    };
    if address_space.root() != owner_cr3 {
        return false;
    }
    let Some(ring_pa) = crate::arch::x86_64::paging::validate_user_writable_contiguous_span_guarded(
        &address_space,
        ring_uva,
        core::mem::size_of::<EventRing>() as u64,
        physical_memory_offset,
    ) else {
        return false;
    };
    let ring = crate::arch::x86_64::paging::phys_to_virt(physical_memory_offset, ring_pa.as_u64())
        .as_mut_ptr::<EventRing>();
    let addr = ring as usize;
    crate::serial_println!(
        "[EVENT] force_rebind_keyboard_ring start ring_ptr=0x{:x}",
        addr
    );
    let buf_uva = unsafe { (*ring).buffer_ptr() as u64 };
    let len = unsafe { (*ring).len() };
    if !(4..=8192).contains(&len) {
        return false;
    }
    let Some(buf_bytes) = (len as u64).checked_mul(core::mem::size_of::<ExoEvent>() as u64) else {
        return false;
    };
    let Some(buf_pa) = crate::arch::x86_64::paging::validate_user_writable_contiguous_span_guarded(
        &address_space,
        buf_uva,
        buf_bytes,
        physical_memory_offset,
    ) else {
        crate::serial_println!(
            "[EVENT] force_rebind_keyboard_ring abort invalid buffer span buf_uva=0x{:x}",
            buf_uva
        );
        return false;
    };
    let buf_kva =
        crate::arch::x86_64::paging::phys_to_virt(physical_memory_offset, buf_pa.as_u64())
            .as_mut_ptr::<ExoEvent>();
    // 割り込みを無効化してアトミックに実行
    use x86_64::instructions::interrupts;
    interrupts::without_interrupts(|| {
        evlog!("[EVENT] force rebind: interrupts disabled");

        // リングをリセット（新しいアドレスで）
        unsafe {
            let ring_ptr = addr as *mut EventRing;
            (*ring_ptr)
                .read
                .store(0, core::sync::atomic::Ordering::Release);
            (*ring_ptr)
                .write
                .store(0, core::sync::atomic::Ordering::Release);
            evlog!("[EVENT] ring reset at new addr: r=0 w=0");
        }

        evlog!("[EVENT] ring reset complete: addr=0x{:x}", addr);
    });
    binding_update.commit_ring(ring, buf_kva, len, || ());

    evlog!("[EVENT] force rebind complete: interrupts re-enabled");
    crate::serial_println!(
        "[EVENT] force_rebind_keyboard_ring finish ring_ptr=0x{:x}",
        addr
    );
    true
}

fn log_binding_snapshot(label: &str, irq: Option<u32>, binding: &RingBinding) {
    let sample = BINDING_SNAPSHOT_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample >= 64 {
        return;
    }
    match binding.snapshot() {
        Some((ring_ptr, buf_ptr, len)) => {
            let read = unsafe { (*ring_ptr).read.load(Ordering::Acquire) };
            let write = unsafe { (*ring_ptr).write.load(Ordering::Acquire) };
            crate::serial_println!(
                "[EVENT] binding snapshot label={} irq={:?} ring=0x{:x} buf=0x{:x} len={} read={} write={}",
                label,
                irq,
                ring_ptr as usize,
                buf_ptr as usize,
                len,
                read,
                write
            );
        }
        None => {
            crate::serial_println!(
                "[EVENT] binding snapshot label={} irq={:?} missing",
                label,
                irq
            );
        }
    }
}

fn push_irq_event_ring2(binding: &IrqRing2Binding, irq_line: u32, data64: u64) -> bool {
    let state_kva = binding.state_kva.load(AtomicOrdering::Acquire);
    let buf_kva = binding.buf_kva.load(AtomicOrdering::Acquire);
    let doorbell_kva = binding.doorbell_kva.load(AtomicOrdering::Acquire);
    let len = binding.len.load(AtomicOrdering::Acquire);
    if state_kva == 0 || buf_kva == 0 || doorbell_kva == 0 || len == 0 {
        return false;
    }
    unsafe {
        let state = state_kva as *mut IrqRingState;
        let doorbell = doorbell_kva as *const IrqRingDoorbell;
        let buf = buf_kva as *mut ExoEvent;
        let write = (*state).write.load(core::sync::atomic::Ordering::Relaxed);
        let mut read = binding
            .read_cached
            .load(core::sync::atomic::Ordering::Relaxed);
        if write.wrapping_sub(read) >= len {
            let new_read = (*doorbell).read.load(core::sync::atomic::Ordering::Acquire);
            binding
                .read_cached
                .store(new_read, core::sync::atomic::Ordering::Release);
            read = new_read;
        }
        let slot = (write % len) as usize;
        if write.wrapping_sub(read) >= len {
            core::ptr::write_volatile(
                buf.add(slot),
                ExoEvent::new(EVENT_TYPE_ABORT_OVERFLOW, 0, data64),
            );
        } else {
            core::ptr::write_volatile(
                buf.add(slot),
                ExoEvent::new(EVENT_TYPE_IRQ, irq_line, data64),
            );
        }
        (*state)
            .write
            .store(write.wrapping_add(1), core::sync::atomic::Ordering::Release);
    }
    true
}

fn push_event_kva(binding: &RingBinding, label: &str, type_: u32, data32: u32, data64: u64) {
    if binding.push(type_, data32, data64) {
        if label == "keyboard" {
            static KEYBOARD_PUSH_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
            let sample = KEYBOARD_PUSH_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
            if sample < 8 {
                if let Some((ring_ptr, _, len)) = binding.snapshot() {
                    let write = unsafe { (*ring_ptr).write.load(Ordering::Acquire) };
                    let read = unsafe { (*ring_ptr).read.load(Ordering::Acquire) };
                    crate::serial_println!(
                        "[EVENT] keyboard push sample={} write={} read={} len={}",
                        sample + 1,
                        write,
                        read,
                        len
                    );
                } else {
                    crate::serial_println!(
                        "[EVENT] keyboard push sample={} binding snapshot missing",
                        sample + 1
                    );
                }
            }
        }
        return;
    }
    let miss_sample = PUSH_BINDING_MISS_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if miss_sample < 32 {
        crate::serial_println!(
            "[EVENT] missing binding for label={} miss={}",
            label,
            miss_sample + 1
        );
        log_binding_snapshot("push_event_kva_miss", None, binding);
    }
    crate::serial_println!(
        "[EVENT] drop {} event type={} data32=0x{:x}",
        label,
        type_,
        data32
    );
}

pub fn push_keyboard_event(scancode: u8) {
    evlog!("[EVENT] push_keyboard_event called sc=0x{:02x}", scancode);
    crate::serial_println!("[KBD] push scancode=0x{:02x}", scancode);
    crate::serial_println!("[SHELL] irq push scancode=0x{:02x}", scancode);
    let Some(operation) = begin_irq_binding_operation(IRQ_KEYBOARD) else {
        return;
    };
    if let Some(binding2) = binding2_for_irq_line(IRQ_KEYBOARD) {
        if push_irq_event_ring2(binding2, IRQ_KEYBOARD, scancode as u64) {
            evlog!("[EVENT] push_keyboard_event completed (ring2)");
            if !irq_affinity_allows(IRQ_KEYBOARD) {
                return;
            }
            crate::sched::waitset::signal(operation.owner_pid, abi::waitset::WAITSET_IRQ_KBD);
            return;
        }
    }
    let binding = binding_for_irq_line(IRQ_KEYBOARD);
    push_event_kva(
        binding,
        "keyboard",
        EVENT_TYPE_IRQ,
        IRQ_KEYBOARD,
        scancode as u64,
    );
    if !irq_affinity_allows(IRQ_KEYBOARD) {
        return;
    }
    crate::sched::waitset::signal(operation.owner_pid, abi::waitset::WAITSET_IRQ_KBD);
    evlog!("[EVENT] push_keyboard_event completed");
}

/// 汎用 IRQ イベントを ring へ push（マウスRAW等で使用）
pub fn push_irq_event(irq_line: u32, data64: u64) {
    evlog!(
        "[EVENT] push_irq_event: irq={} data64=0x{:x}",
        irq_line,
        data64
    );
    let Some(operation) = begin_irq_binding_operation(irq_line) else {
        return;
    };
    if let Some(binding2) = binding2_for_irq_line(irq_line) {
        if push_irq_event_ring2(binding2, irq_line, data64) {
            if !irq_affinity_allows(irq_line) {
                return;
            }
            let mask = match irq_line {
                IRQ_KEYBOARD => abi::waitset::WAITSET_IRQ_KBD,
                IRQ_MOUSE => abi::waitset::WAITSET_IRQ_MOUSE,
                _ => abi::waitset::WAITSET_IRQ_OTHER,
            };
            if mask != 0 {
                crate::sched::waitset::signal(operation.owner_pid, mask);
            }
            return;
        }
    }
    let binding = binding_for_irq_line(irq_line);
    push_event_kva(binding, "irq", EVENT_TYPE_IRQ, irq_line, data64);
    if !irq_affinity_allows(irq_line) {
        return;
    }
    let mask = match irq_line {
        IRQ_KEYBOARD => abi::waitset::WAITSET_IRQ_KBD,
        IRQ_MOUSE => abi::waitset::WAITSET_IRQ_MOUSE,
        _ => abi::waitset::WAITSET_IRQ_OTHER,
    };
    if mask != 0 {
        crate::sched::waitset::signal(operation.owner_pid, mask);
    }
}

/// EXO_ABI的なキーボードリングリセット（より確実な実装）
pub fn exo_reset_keyboard_ring(caller_pid: u32) -> bool {
    crate::serial_println!("[EXO_ABI] exo_reset_keyboard_ring called");
    let Some(operation) = begin_irq_binding_operation(IRQ_KEYBOARD) else {
        return false;
    };
    if operation.owner_pid != caller_pid {
        return false;
    }
    let owner_cr3 = crate::proc::PROC_TABLE
        .lock()
        .get_opt(caller_pid)
        .map(|entry| entry.cr3_phys)
        .unwrap_or(0);
    let Ok(_address_space) =
        crate::arch::x86_64::paging::acquire_deferred_live_page_table_mutation_authority_v1(
            caller_pid,
        )
    else {
        return false;
    };
    if _address_space.root() != owner_cr3 {
        return false;
    }

    if let Some(addr) = *KEYBOARD_RING.lock() {
        crate::serial_println!("[EXO_ABI] resetting ring at KVA=0x{:x}", addr);
        unsafe {
            // KEYBOARD_RING stores a kernel-direct-map pointer. Switching to a
            // mutable compatibility CR3 would weaken exact-owner custody and
            // is unnecessary for this KVA.
            let ring_ptr = addr as *mut EventRing;
            let old_read = (*ring_ptr).read.load(core::sync::atomic::Ordering::Acquire);
            let old_write = (*ring_ptr)
                .write
                .load(core::sync::atomic::Ordering::Acquire);
            crate::serial_println!(
                "[EXO_ABI] before reset read={}, write={}",
                old_read,
                old_write
            );
            (*ring_ptr)
                .read
                .store(0, core::sync::atomic::Ordering::Release);
            (*ring_ptr)
                .write
                .store(0, core::sync::atomic::Ordering::Release);
        }

        crate::serial_println!("[EXO_ABI] ring reset complete");
    } else {
        crate::serial_println!("[EXO_ABI] no keyboard ring bound");
    }
    true
}

pub fn push_page_fault_event(addr: u64, code: u32) {
    let Some(_operation) = begin_irq_binding_operation(IRQ_KEYBOARD) else {
        return;
    };
    // Never fault here: use KVA path only when available
    push_event_kva(
        &DEFAULT_RING_BINDING,
        "page_fault",
        EVENT_TYPE_PGF,
        code,
        addr,
    );
}

pub fn push_reclaim_event(session_id: u32, target_pages: u32) {
    let Some(_operation) = begin_irq_binding_operation(IRQ_KEYBOARD) else {
        return;
    };
    push_event_kva(
        &DEFAULT_RING_BINDING,
        "reclaim",
        EVENT_TYPE_RECLAIM,
        session_id,
        target_pages as u64,
    );
}
// (evlog! macro moved near the top so it's available to all uses above)

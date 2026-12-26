use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::proc::{MAX_ENVS, pid_index};

#[derive(Clone, Copy, Debug, Default)]
pub struct PgfaultConfig {
    pub version: u32,
    pub flags: u32,
    pub handler: u64,
    pub stack_top: u64,
}

impl PgfaultConfig {
    #[inline]
    pub fn is_enabled(&self) -> bool {
        self.handler != 0 && self.stack_top != 0 && self.version != 0
    }
}

#[cfg(target_arch = "x86_64")]
pub type PgfaultContext = crate::arch::x86_64::trapframe::TrapFrame;

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, Debug, Default)]
pub struct PgfaultContext {
    pub regs: [u64; 32],
    pub sp_el0: u64,
    pub elr_el1: u64,
    pub spsr_el1: u64,
    pub tpidr_el0: u64,
}

const fn empty_context() -> PgfaultContext {
    #[cfg(target_arch = "x86_64")]
    {
        crate::arch::x86_64::trapframe::TrapFrame::zeroed()
    }
    #[cfg(target_arch = "aarch64")]
    {
        PgfaultContext {
            regs: [0; 32],
            sp_el0: 0,
            elr_el1: 0,
            spsr_el1: 0,
            tpidr_el0: 0,
        }
    }
}

struct PgfaultSlot {
    owner_pid: AtomicU32,
    handler: AtomicU64,
    stack_top: AtomicU64,
    flags: AtomicU32,
    version: AtomicU32,
    residency: AtomicU32,
    ctx_valid: AtomicBool,
    ctx: UnsafeCell<PgfaultContext>,
}

const PGFAULT_RESIDENCY_IDLE: u32 = 0;
const PGFAULT_RESIDENCY_UPCALL_ACTIVE: u32 = 1;
const PGFAULT_RESIDENCY_TERMINAL_INVALIDATED: u32 = 2;
const PGFAULT_RESIDENCY_CONFIGURING: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PgfaultUpcallTransitionErrorV1 {
    WrongOwner,
    NoActiveUpcall,
    TerminalInvalidated,
    TransitionBusy,
}

unsafe impl Sync for PgfaultSlot {}

impl PgfaultSlot {
    const fn new() -> Self {
        Self {
            owner_pid: AtomicU32::new(0),
            handler: AtomicU64::new(0),
            stack_top: AtomicU64::new(0),
            flags: AtomicU32::new(0),
            version: AtomicU32::new(0),
            residency: AtomicU32::new(PGFAULT_RESIDENCY_IDLE),
            ctx_valid: AtomicBool::new(false),
            ctx: UnsafeCell::new(empty_context()),
        }
    }

    fn claim_or_match_exact_owner(&self, pid: u32) -> bool {
        if pid == 0 {
            return false;
        }
        let owner = self.owner_pid.load(Ordering::Acquire);
        owner == pid
            || (owner == 0
                && self
                    .owner_pid
                    .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok())
    }

    fn owner_is_exact(&self, pid: u32) -> bool {
        pid != 0 && self.owner_pid.load(Ordering::Acquire) == pid
    }

    fn begin_upcall_exact(&self, pid: u32) -> Result<(), PgfaultUpcallTransitionErrorV1> {
        if !self.owner_is_exact(pid) {
            return Err(PgfaultUpcallTransitionErrorV1::WrongOwner);
        }
        match self.residency.compare_exchange(
            PGFAULT_RESIDENCY_IDLE,
            PGFAULT_RESIDENCY_UPCALL_ACTIVE,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            Err(PGFAULT_RESIDENCY_UPCALL_ACTIVE) => {
                Err(PgfaultUpcallTransitionErrorV1::TransitionBusy)
            }
            Err(PGFAULT_RESIDENCY_TERMINAL_INVALIDATED) => {
                Err(PgfaultUpcallTransitionErrorV1::TerminalInvalidated)
            }
            Err(_) => Err(PgfaultUpcallTransitionErrorV1::TransitionBusy),
        }
    }

    fn finish_upcall_exact(&self, pid: u32) -> Result<(), PgfaultUpcallTransitionErrorV1> {
        if !self.owner_is_exact(pid) {
            return Err(PgfaultUpcallTransitionErrorV1::WrongOwner);
        }
        match self.residency.compare_exchange(
            PGFAULT_RESIDENCY_UPCALL_ACTIVE,
            PGFAULT_RESIDENCY_IDLE,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => Ok(()),
            Err(PGFAULT_RESIDENCY_IDLE) => Err(PgfaultUpcallTransitionErrorV1::NoActiveUpcall),
            Err(PGFAULT_RESIDENCY_TERMINAL_INVALIDATED) => {
                Err(PgfaultUpcallTransitionErrorV1::TerminalInvalidated)
            }
            Err(_) => Err(PgfaultUpcallTransitionErrorV1::TransitionBusy),
        }
    }

    fn clear_fields_infallible(&self) {
        self.handler.store(0, Ordering::Release);
        self.stack_top.store(0, Ordering::Release);
        self.flags.store(0, Ordering::Release);
        self.version.store(0, Ordering::Release);
        self.residency
            .store(PGFAULT_RESIDENCY_IDLE, Ordering::Release);
        self.ctx_valid.store(false, Ordering::Release);
    }

    fn clear_terminal_infallible(&self) {
        self.clear_fields_infallible();
        self.owner_pid.store(0, Ordering::Release);
    }
}

static SLOTS: [PgfaultSlot; MAX_ENVS] = [const { PgfaultSlot::new() }; MAX_ENVS];

#[inline]
fn slot(pid: u32) -> Option<&'static PgfaultSlot> {
    let idx = pid_index(pid);
    SLOTS.get(idx)
}

pub fn set_config(pid: u32, cfg: &abi::pgfault::ExoPgfaultConfigV1) {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    let Some(slot) = slot(pid) else {
        return;
    };
    if !slot.claim_or_match_exact_owner(pid)
        || slot
            .residency
            .compare_exchange(
                PGFAULT_RESIDENCY_IDLE,
                PGFAULT_RESIDENCY_CONFIGURING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return;
    }
    slot.version.store(cfg.version, Ordering::Release);
    slot.flags.store(cfg.flags, Ordering::Release);
    slot.handler.store(cfg.handler, Ordering::Release);
    slot.stack_top.store(cfg.stack_top, Ordering::Release);
    slot.ctx_valid.store(false, Ordering::Release);
    slot.residency
        .store(PGFAULT_RESIDENCY_IDLE, Ordering::Release);
}

pub fn set_handler_only(pid: u32, handler: u64) {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    let Some(slot) = slot(pid) else {
        return;
    };
    if !slot.claim_or_match_exact_owner(pid)
        || slot
            .residency
            .compare_exchange(
                PGFAULT_RESIDENCY_IDLE,
                PGFAULT_RESIDENCY_CONFIGURING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return;
    }
    slot.handler.store(handler, Ordering::Release);
    slot.residency
        .store(PGFAULT_RESIDENCY_IDLE, Ordering::Release);
}

pub fn handler(pid: u32) -> u64 {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return 0;
    };
    let Some(slot) = slot(pid) else {
        return 0;
    };
    if !slot.owner_is_exact(pid)
        || !matches!(
            slot.residency.load(Ordering::Acquire),
            PGFAULT_RESIDENCY_IDLE | PGFAULT_RESIDENCY_UPCALL_ACTIVE
        )
    {
        return 0;
    }
    slot.handler.load(Ordering::Acquire)
}

pub fn config(pid: u32) -> PgfaultConfig {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return PgfaultConfig::default();
    };
    let Some(slot) = slot(pid) else {
        return PgfaultConfig::default();
    };
    if !slot.owner_is_exact(pid)
        || !matches!(
            slot.residency.load(Ordering::Acquire),
            PGFAULT_RESIDENCY_IDLE | PGFAULT_RESIDENCY_UPCALL_ACTIVE
        )
    {
        return PgfaultConfig::default();
    }
    PgfaultConfig {
        version: slot.version.load(Ordering::Acquire),
        flags: slot.flags.load(Ordering::Acquire),
        handler: slot.handler.load(Ordering::Acquire),
        stack_top: slot.stack_top.load(Ordering::Acquire),
    }
}

pub fn try_begin(pid: u32) -> bool {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return false;
    };
    let Some(slot) = slot(pid) else {
        return false;
    };
    if !slot.owner_is_exact(pid) {
        return false;
    }
    slot.begin_upcall_exact(pid).is_ok()
}

pub fn end(pid: u32) {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    if let Some(slot) = slot(pid) {
        let _ = slot.finish_upcall_exact(pid);
    }
}

pub fn save_context(pid: u32, ctx: PgfaultContext) {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    let Some(slot) = slot(pid) else {
        return;
    };
    if !slot.owner_is_exact(pid)
        || slot.residency.load(Ordering::Acquire) != PGFAULT_RESIDENCY_UPCALL_ACTIVE
    {
        return;
    }
    unsafe {
        *slot.ctx.get() = ctx;
    }
    slot.ctx_valid.store(true, Ordering::Release);
}

pub fn take_context(pid: u32) -> Option<PgfaultContext> {
    let _generation_operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
    let slot = slot(pid)?;
    if !slot.owner_is_exact(pid) {
        return None;
    }
    if matches!(
        slot.residency.load(Ordering::Acquire),
        PGFAULT_RESIDENCY_TERMINAL_INVALIDATED | PGFAULT_RESIDENCY_CONFIGURING
    ) {
        return None;
    }
    if !slot.ctx_valid.swap(false, Ordering::AcqRel) {
        return None;
    }
    let ctx = unsafe { *slot.ctx.get() };
    Some(ctx)
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86_64 never returns the resources of an ended process"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PgfaultGroupTerminalSealErrorV1 {
    GenerationNotTerminalDrained { pid: u32 },
    WrongOwner { pid: u32, observed_pid: u32 },
    InvalidResidencyState { pid: u32, observed_state: u32 },
    TerminalInvalidationChanged { pid: u32, observed_state: u32 },
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "x86_64 never returns the resources of an ended process"
    )
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PgfaultTerminalInvalidationKindV1 {
    Vacant,
    Quiescent,
    UpcallActiveToTerminalInvalidated,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PgfaultTerminalInvalidationReceiptV1 {
    pid: u32,
    kind: PgfaultTerminalInvalidationKindV1,
}

#[allow(
    dead_code,
    reason = "T3b-1 compositor validation consumes the structured invalidation identity"
)]
impl PgfaultTerminalInvalidationReceiptV1 {
    const EMPTY: Self = Self {
        pid: 0,
        kind: PgfaultTerminalInvalidationKindV1::Vacant,
    };

    pub(crate) const fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) const fn kind(&self) -> PgfaultTerminalInvalidationKindV1 {
        self.kind
    }
}

impl PgfaultSlot {
    #[cfg(target_arch = "aarch64")]
    fn terminal_invalidation_receipt(
        &self,
        pid: u32,
    ) -> Result<PgfaultTerminalInvalidationReceiptV1, PgfaultGroupTerminalSealErrorV1> {
        let observed_pid = self.owner_pid.load(Ordering::Acquire);
        let observed_state = self.residency.load(Ordering::Acquire);
        let kind = if observed_pid == 0 {
            if observed_state != PGFAULT_RESIDENCY_IDLE {
                return Err(PgfaultGroupTerminalSealErrorV1::InvalidResidencyState {
                    pid,
                    observed_state,
                });
            }
            PgfaultTerminalInvalidationKindV1::Vacant
        } else {
            if observed_pid != pid {
                return Err(PgfaultGroupTerminalSealErrorV1::WrongOwner { pid, observed_pid });
            }
            match observed_state {
                PGFAULT_RESIDENCY_IDLE => PgfaultTerminalInvalidationKindV1::Quiescent,
                PGFAULT_RESIDENCY_UPCALL_ACTIVE => {
                    PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated
                }
                _ => {
                    return Err(PgfaultGroupTerminalSealErrorV1::InvalidResidencyState {
                        pid,
                        observed_state,
                    });
                }
            }
        };
        Ok(PgfaultTerminalInvalidationReceiptV1 { pid, kind })
    }

    #[cfg(target_arch = "aarch64")]
    fn apply_terminal_invalidation(
        &self,
        receipt: PgfaultTerminalInvalidationReceiptV1,
    ) -> Result<(), PgfaultGroupTerminalSealErrorV1> {
        if receipt.kind != PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated {
            return self.validate_terminal_invalidation(receipt);
        }
        if !self.owner_is_exact(receipt.pid) {
            return Err(PgfaultGroupTerminalSealErrorV1::WrongOwner {
                pid: receipt.pid,
                observed_pid: self.owner_pid.load(Ordering::Acquire),
            });
        }
        self.residency
            .compare_exchange(
                PGFAULT_RESIDENCY_UPCALL_ACTIVE,
                PGFAULT_RESIDENCY_TERMINAL_INVALIDATED,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .map(|_| ())
            .map_err(|observed_state| {
                PgfaultGroupTerminalSealErrorV1::TerminalInvalidationChanged {
                    pid: receipt.pid,
                    observed_state,
                }
            })
    }

    fn validate_terminal_invalidation(
        &self,
        receipt: PgfaultTerminalInvalidationReceiptV1,
    ) -> Result<(), PgfaultGroupTerminalSealErrorV1> {
        let observed_pid = self.owner_pid.load(Ordering::Acquire);
        let expected_pid = match receipt.kind {
            PgfaultTerminalInvalidationKindV1::Vacant => 0,
            PgfaultTerminalInvalidationKindV1::Quiescent
            | PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated => receipt.pid,
        };
        if observed_pid != expected_pid {
            return Err(PgfaultGroupTerminalSealErrorV1::WrongOwner {
                pid: receipt.pid,
                observed_pid,
            });
        }
        let observed_state = self.residency.load(Ordering::Acquire);
        let expected_state = match receipt.kind {
            PgfaultTerminalInvalidationKindV1::Vacant
            | PgfaultTerminalInvalidationKindV1::Quiescent => PGFAULT_RESIDENCY_IDLE,
            PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated => {
                PGFAULT_RESIDENCY_TERMINAL_INVALIDATED
            }
        };
        if observed_state != expected_state {
            return Err(
                PgfaultGroupTerminalSealErrorV1::TerminalInvalidationChanged {
                    pid: receipt.pid,
                    observed_state,
                },
            );
        }
        Ok(())
    }

    fn restore_terminal_invalidation(&self, receipt: PgfaultTerminalInvalidationReceiptV1) -> bool {
        if receipt.kind != PgfaultTerminalInvalidationKindV1::UpcallActiveToTerminalInvalidated {
            return self.validate_terminal_invalidation(receipt).is_ok();
        }
        self.owner_is_exact(receipt.pid)
            && self
                .residency
                .compare_exchange(
                    PGFAULT_RESIDENCY_TERMINAL_INVALIDATED,
                    PGFAULT_RESIDENCY_UPCALL_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_ok()
    }
}

/// Reversible exact-generation inventory. Scheduler/config owns the admission
/// gate. Active user upcalls are explicitly invalidated after terminal drain;
/// the typed journal remains owned through the terminal commit frontier.
#[cfg(target_arch = "aarch64")]
pub(crate) struct PgfaultGroupTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    receipts: [PgfaultTerminalInvalidationReceiptV1; CAPACITY],
    receipt_count: usize,
    active: bool,
}

#[cfg(target_arch = "aarch64")]
impl<const CAPACITY: usize> PgfaultGroupTerminalSealV1<CAPACITY> {
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn abort(mut self) {
        restore_pgfault_terminal_invalidations(&self.receipts, self.receipt_count);
        self.active = false;
    }

    #[cfg(target_arch = "aarch64")]
    pub(crate) fn arm_terminal_commit(
        mut self,
    ) -> Result<PgfaultGroupTerminalCommitArmedV1<CAPACITY>, (PgfaultGroupTerminalSealErrorV1, Self)>
    {
        if let Err(error) = validate_pgfault_terminal_journal(
            &self.members,
            &self.receipts,
            self.receipt_count,
            |pid| crate::sched::config::runtime_generation_terminal_is_drained(pid),
        ) {
            return Err((error, self));
        }
        let armed = PgfaultGroupTerminalCommitArmedV1 {
            members: self.members,
            receipts: self.receipts,
            receipt_count: self.receipt_count,
            active: true,
        };
        self.active = false;
        Ok(armed)
    }
}

#[cfg(target_arch = "aarch64")]
impl<const CAPACITY: usize> Drop for PgfaultGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        if self.active {
            restore_pgfault_terminal_invalidations(&self.receipts, self.receipt_count);
            self.active = false;
        }
    }
}

/// Armed owner for the no-return suffix. All admission, exact-owner and
/// invalidation journal validation is complete; commit is a bounded atomic
/// clear only.
pub(crate) struct PgfaultGroupTerminalCommitArmedV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    receipts: [PgfaultTerminalInvalidationReceiptV1; CAPACITY],
    receipt_count: usize,
    active: bool,
}

#[allow(
    dead_code,
    reason = "T3b-1 compositor validation consumes exact members and structured invalidation receipts"
)]
impl<const CAPACITY: usize> PgfaultGroupTerminalCommitArmedV1<CAPACITY> {
    pub(crate) fn exact_members(
        &self,
    ) -> &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY> {
        &self.members
    }

    pub(crate) fn invalidation_receipts(&self) -> &[PgfaultTerminalInvalidationReceiptV1] {
        &self.receipts[..self.receipt_count]
    }

    pub(crate) fn abort(mut self) {
        restore_pgfault_terminal_invalidations(&self.receipts, self.receipt_count);
        self.active = false;
    }

    pub(crate) fn commit_infallible(mut self) {
        let members = self.members.as_slice();
        let mut cursor = 0;
        while cursor < members.len() {
            SLOTS[pid_index(members[cursor])].clear_terminal_infallible();
            cursor += 1;
        }
        self.active = false;
    }
}

impl<const CAPACITY: usize> Drop for PgfaultGroupTerminalCommitArmedV1<CAPACITY> {
    fn drop(&mut self) {
        if self.active {
            restore_pgfault_terminal_invalidations(&self.receipts, self.receipt_count);
            self.active = false;
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<PgfaultGroupTerminalSealV1<CAPACITY>, PgfaultGroupTerminalSealErrorV1> {
    let (receipts, receipt_count) = capture_pgfault_terminal_invalidations(&members, |pid| {
        crate::sched::config::runtime_generation_terminal_is_drained(pid)
    })?;
    Ok(PgfaultGroupTerminalSealV1 {
        members,
        receipts,
        receipt_count,
        active: true,
    })
}

#[cfg(target_arch = "aarch64")]
fn capture_pgfault_terminal_invalidations<const CAPACITY: usize>(
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    mut generation_is_terminal: impl FnMut(u32) -> bool,
) -> Result<
    ([PgfaultTerminalInvalidationReceiptV1; CAPACITY], usize),
    PgfaultGroupTerminalSealErrorV1,
> {
    let mut receipts = [PgfaultTerminalInvalidationReceiptV1::EMPTY; CAPACITY];
    let members_slice = members.as_slice();
    let mut cursor = 0;
    while cursor < members_slice.len() {
        let pid = members_slice[cursor];
        if !generation_is_terminal(pid) {
            return Err(PgfaultGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid });
        }
        receipts[cursor] = SLOTS[pid_index(pid)].terminal_invalidation_receipt(pid)?;
        cursor += 1;
    }

    cursor = 0;
    while cursor < members_slice.len() {
        let receipt = receipts[cursor];
        if let Err(error) = SLOTS[pid_index(receipt.pid)].apply_terminal_invalidation(receipt) {
            restore_pgfault_terminal_invalidations(&receipts, cursor);
            return Err(error);
        }
        cursor += 1;
    }
    Ok((receipts, members_slice.len()))
}

#[cfg(target_arch = "aarch64")]
fn validate_pgfault_terminal_journal<const CAPACITY: usize>(
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    receipts: &[PgfaultTerminalInvalidationReceiptV1; CAPACITY],
    receipt_count: usize,
    mut generation_is_terminal: impl FnMut(u32) -> bool,
) -> Result<(), PgfaultGroupTerminalSealErrorV1> {
    if receipt_count != members.as_slice().len() {
        return Err(
            PgfaultGroupTerminalSealErrorV1::TerminalInvalidationChanged {
                pid: 0,
                observed_state: u32::MAX,
            },
        );
    }
    let mut cursor = 0;
    while cursor < receipt_count {
        let receipt = receipts[cursor];
        if members.as_slice()[cursor] != receipt.pid {
            return Err(
                PgfaultGroupTerminalSealErrorV1::TerminalInvalidationChanged {
                    pid: receipt.pid,
                    observed_state: u32::MAX,
                },
            );
        }
        if !generation_is_terminal(receipt.pid) {
            return Err(
                PgfaultGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: receipt.pid },
            );
        }
        SLOTS[pid_index(receipt.pid)].validate_terminal_invalidation(receipt)?;
        cursor += 1;
    }
    Ok(())
}

fn restore_pgfault_terminal_invalidations<const CAPACITY: usize>(
    receipts: &[PgfaultTerminalInvalidationReceiptV1; CAPACITY],
    receipt_count: usize,
) {
    let mut cursor = receipt_count;
    while cursor != 0 {
        cursor -= 1;
        let receipt = receipts[cursor];
        if !SLOTS[pid_index(receipt.pid)].restore_terminal_invalidation(receipt) {
            pgfault_terminal_fail_stop();
        }
    }
}

#[cold]
#[track_caller]
fn pgfault_terminal_fail_stop() -> ! {
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ProcStopReason::PageFaultTerminal,
        &[],
    )
}

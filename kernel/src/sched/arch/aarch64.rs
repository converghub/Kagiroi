use crate::sync::{Mutex, MutexGuard};
use alloc::collections::VecDeque;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

mod run_queue_core;
pub(crate) use run_queue_core::{InitialRunQueuePrepareDetailV1, InitialRunQueuePrepareErrorV1};
use run_queue_core::{
    direct_run_queue_source_is_clear, initial_run_source_uses_slot,
    restore_selected_run_queue_entry_exact, run_queue_owner_is_exact,
};
mod selected_dispatch;
mod wait_wake_core;
pub(crate) use selected_dispatch::select_direct_dispatch;
#[cfg(any(test, kagiroi_linux_personality_active))]
pub(crate) use selected_dispatch::select_runnable_preferred_target;

const MAX_CORES: usize = crate::arch::aarch64::cpu::MAX_CORE;

pub fn max_core() -> usize {
    MAX_CORES
}

pub fn tick_hz() -> u64 {
    1000
}

pub fn tick_count() -> u64 {
    crate::arch::aarch64::tick_count()
}

pub fn online_cpu_bitmap() -> u64 {
    crate::arch::aarch64::cpu::online_cpu_bitmap()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OnlineCpuTopologySnapshotV1 {
    pub bitmap: u64,
    pub generation: u64,
}

pub fn online_cpu_topology_snapshot() -> OnlineCpuTopologySnapshotV1 {
    let (bitmap, generation) = crate::arch::aarch64::cpu::online_cpu_topology_snapshot();
    OnlineCpuTopologySnapshotV1 { bitmap, generation }
}

static RUN_QUEUE: Mutex<VecDeque<u32>> = Mutex::new(VecDeque::new());
// Full generation-tagged PID that currently owns the run-queue entry for each
// process slot. A slot boolean is insufficient because a stale entry from the
// previous generation could otherwise clear or suppress the replacement PID.
static RUN_QUEUE_OWNER: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
static WAKE_PUBLISHER: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
static PENDING_WAKE: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
const _: () = assert!(crate::proc::MAX_ENVS == 64 * 64);
static PENDING_WAKE_GROUPS: run_queue_core::PendingWakeGroups =
    run_queue_core::PendingWakeGroups::new();
static PENDING_WAKE_ANY: AtomicBool = AtomicBool::new(false);
static PREEMPTED_PID: [AtomicU32; MAX_CORES] = [const { AtomicU32::new(0) }; MAX_CORES];
static PREEMPTED_PUBLISHED_TOKEN: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
static PREEMPTED_RESERVED_PID: [AtomicU32; MAX_CORES] = [const { AtomicU32::new(0) }; MAX_CORES];
static PREEMPTED_RESERVATION: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
static PREEMPTED_TAKEN_PID: [AtomicU32; MAX_CORES] = [const { AtomicU32::new(0) }; MAX_CORES];
static PREEMPTED_TAKEN_TOKEN: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
static PREEMPTED_NEXT_TOKEN: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(1) }; MAX_CORES];
static PREEMPTED_QUERY_OWNER_PID: [AtomicU32; MAX_CORES] = [const { AtomicU32::new(0) }; MAX_CORES];
static PREEMPTED_QUERY_EVENT_PID: [AtomicU32; MAX_CORES] = [const { AtomicU32::new(0) }; MAX_CORES];
static PREEMPTED_QUERY_EVENT_TOKEN: [AtomicU64; MAX_CORES] =
    [const { AtomicU64::new(0) }; MAX_CORES];
static PREEMPTED_STATE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(not(feature = "aarch64-live-entry-cycle"))]
static PID_TICKS: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
#[cfg(not(feature = "aarch64-live-entry-cycle"))]
static PID_LAST_RUN_TICK: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
/// Executed time of each PID in counter units. Unlike `PID_TICKS`, which is
/// residency as a core's current process, it excludes every wait window.
#[cfg(not(feature = "aarch64-live-entry-cycle"))]
static PID_CPU_TIME: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
static CORE_CPU_CHARGE: [crate::sched::cpu_time_core::CoreChargeV1; MAX_CORES] =
    [const { crate::sched::cpu_time_core::CoreChargeV1::new() }; MAX_CORES];
/// `PID_CPU_TIME` of each PID when it last entered the run queue at the tail.
/// The wake placement measures a woken PID's precedence budget from here.
#[cfg(not(feature = "aarch64-live-entry-cycle"))]
static WAKE_FAIR_TURN_CPU_TIME: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];

#[cfg(feature = "aarch64-live-entry-cycle")]
use live_accounting::{PID_CPU_TIME, PID_LAST_RUN_TICK, PID_TICKS, WAKE_FAIR_TURN_CPU_TIME};
#[cfg(feature = "aarch64-live-entry-cycle")]
pub(crate) use live_accounting::{live_accounting_layout_valid, migrate_live_accounting};

#[cfg(feature = "aarch64-live-entry-cycle")]
mod live_accounting {
    use super::{AtomicU64, Ordering};
    use crate::proc::MAX_ENVS;

    // Zero selects V1's separate columns. For V2 the four low nibbles
    // locate each logical field within a row. Bits 16..27 permute PID slots.
    #[unsafe(no_mangle)]
    static KAGIROI_ACCOUNTING_V1: [[AtomicU64; MAX_ENVS]; 4] =
        [const { [const { AtomicU64::new(0) }; MAX_ENVS] }; 4];
    #[unsafe(no_mangle)]
    static KAGIROI_ACCOUNTING_V2: [[AtomicU64; 4]; MAX_ENVS] =
        [const { [const { AtomicU64::new(0) }; 4] }; MAX_ENVS];
    static ACTIVE_LAYOUT: AtomicU64 = AtomicU64::new(0);
    // Always in logical PID/field order, including when both layouts use V2.
    // The BSP freezes the whole source before touching any destination cell.
    #[unsafe(no_mangle)]
    static KAGIROI_ACCOUNTING_SNAPSHOT: [[AtomicU64; 4]; MAX_ENVS] =
        [const { [const { AtomicU64::new(0) }; 4] }; MAX_ENVS];

    pub(crate) fn live_accounting_layout_valid(layout: u64) -> bool {
        if layout == 0 {
            return true;
        }
        if layout >> 16 >= MAX_ENVS as u64 {
            return false;
        }
        let mut seen = 0u16;
        for field in 0..4 {
            seen |= 1 << ((layout >> (4 * field)) & 15);
        }
        seen == 0b1111
    }

    pub(super) struct Column(usize);
    pub(super) const PID_TICKS: Column = Column(0);
    pub(super) const PID_LAST_RUN_TICK: Column = Column(1);
    pub(super) const PID_CPU_TIME: Column = Column(2);
    pub(super) const WAKE_FAIR_TURN_CPU_TIME: Column = Column(3);

    impl Column {
        pub(super) const fn len(&self) -> usize {
            MAX_ENVS
        }

        fn cell(&self, layout: u64, slot: usize) -> &'static AtomicU64 {
            if layout == 0 {
                &KAGIROI_ACCOUNTING_V1[self.0][slot]
            } else {
                let row = slot ^ (layout >> 16) as usize;
                let field = ((layout >> (self.0 * 4)) & 15) as usize;
                &KAGIROI_ACCOUNTING_V2[row][field]
            }
        }
    }

    impl core::ops::Index<usize> for Column {
        type Output = AtomicU64;

        fn index(&self, slot: usize) -> &Self::Output {
            self.cell(ACTIVE_LAYOUT.load(Ordering::Acquire), slot)
        }
    }

    // Only the BSP, with all other cores parked outside scheduler operations.
    // Read every slot, including zeroed/recycled ones. On rollback the current
    // generation owns the data, even if the old arrays are still populated.
    pub(crate) fn migrate_live_accounting(source: u64, target: u64) -> [u64; 4] {
        assert_eq!(source, ACTIVE_LAYOUT.load(Ordering::Acquire));
        assert!(live_accounting_layout_valid(source) && live_accounting_layout_valid(target));
        let mut before = 0xcbf29ce484222325u64;
        let mut after = before;
        let mut populated = 0;
        let mut total = 0u64;
        for (slot, row) in KAGIROI_ACCOUNTING_SNAPSHOT.iter().enumerate() {
            let mut occupied = false;
            for (field, cell) in row.iter().enumerate() {
                let value = Column(field).cell(source, slot).load(Ordering::Acquire);
                cell.store(value, Ordering::Relaxed);
                before = (before ^ value).wrapping_mul(0x100000001b3);
                occupied |= value != 0;
                if field == PID_CPU_TIME.0 {
                    total = total.checked_add(value).expect("CPU accounting overflow");
                }
            }
            populated += u64::from(occupied);
        }
        if source != target {
            for (slot, row) in KAGIROI_ACCOUNTING_SNAPSHOT.iter().enumerate() {
                for (field, cell) in row.iter().enumerate() {
                    Column(field)
                        .cell(target, slot)
                        .store(cell.load(Ordering::Relaxed), Ordering::Relaxed);
                }
            }
        }
        // Read back after *all* stores so even a late alias cannot go unnoticed.
        for (slot, row) in KAGIROI_ACCOUNTING_SNAPSHOT.iter().enumerate() {
            for (field, cell) in row.iter().enumerate() {
                let value = Column(field).cell(target, slot).load(Ordering::Relaxed);
                assert_eq!(value, cell.load(Ordering::Relaxed));
                after = (after ^ value).wrapping_mul(0x100000001b3);
            }
        }
        assert_eq!(before, after);
        ACTIVE_LAYOUT.store(target, Ordering::Release);
        [before, after, populated, total]
    }
}

/// Executed time, per ordinary turn, for which a PID woken from a wait enters
/// the queue ahead of the entries still waiting. 0 keeps the plain FIFO order.
const WAKE_FRONT_BUDGET_MICROS: u32 =
    parse_env_u32(option_env!("KAGIROI_SCHED_WAKE_FRONT_BUDGET_US"), 1000);
static PID_STATE_OWNER: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
const PID_STATE_FREE: u32 = 0;
const PID_STATE_ACTIVE: u32 = 1;
const PID_STATE_RESERVED: u32 = 2;
const PID_STATE_COMMITTING: u32 = 3;
static PID_STATE_PHASE: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(PID_STATE_FREE) }; crate::proc::MAX_ENVS];
static PID_STATE_COHORT_ROOT: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
static PID_STATE_COHORT_ROOT_GENERATION: [AtomicU64; crate::proc::MAX_ENVS] =
    [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS];
static PID_ACTIVE_OPERATIONS: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];
#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
static SELECTED_DISPATCH_LEDGER: SelectedDispatchLedgerV1<MAX_CORES> =
    SelectedDispatchLedgerV1::new();
static SCHED_RUNQ_TRACE_COUNT: AtomicU32 = AtomicU32::new(0);

const SCHED_RUNQ_TRACE_ENABLED: bool = option_env!("KAGIROI_SCHED_RUNQ_TRACE").is_some();
const SCHED_RUNQ_TRACE_ALL: bool = option_env!("KAGIROI_SCHED_RUNQ_TRACE_ALL").is_some();
const SCHED_RUNQ_DUP_TRACE_ENABLED: bool = option_env!("KAGIROI_SCHED_RUNQ_DUP_TRACE").is_some();
const SCHED_RUNQ_TRACE_LIMIT: u32 =
    parse_env_u32(option_env!("KAGIROI_SCHED_RUNQ_TRACE_LIMIT"), 16384);

use abi::sched::{ProcSchedAffinityV1, ProcSchedConfigV1};

pub(crate) const DEFAULT_TIME_SLICE_TICKS: u32 = 3;
pub use crate::sched::config::Error as ConfigError;

/// Per-core custody ledger for a PID that has left a runnable source but has
/// not yet been published as that core's current PID. The nonce prevents a
/// stale owner from clearing a later selection of the same exact PID.
#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
struct SelectedDispatchLedgerV1<const CORES: usize> {
    slots: [AtomicU64; CORES],
    pid_slots: [AtomicU64; crate::proc::MAX_ENVS],
    next_nonce: AtomicU32,
}

#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
impl<const CORES: usize> SelectedDispatchLedgerV1<CORES> {
    const fn new() -> Self {
        Self {
            slots: [const { AtomicU64::new(0) }; CORES],
            pid_slots: [const { AtomicU64::new(0) }; crate::proc::MAX_ENVS],
            next_nonce: AtomicU32::new(1),
        }
    }

    fn try_claim(
        &self,
        core_id: usize,
        pid: u32,
    ) -> Result<SelectedDispatchLedgerClaimV1<'_, CORES>, SelectedDispatchLedgerClaimErrorV1> {
        let pid_index = crate::proc::pid_index(pid);
        if pid == 0 || core_id >= CORES || pid_index >= self.pid_slots.len() {
            return Err(SelectedDispatchLedgerClaimErrorV1::InvalidSelection);
        }
        let mut nonce = self.next_nonce.load(Ordering::Acquire);
        loop {
            if nonce == 0 || nonce == u32::MAX {
                return Err(SelectedDispatchLedgerClaimErrorV1::NonceExhausted);
            }
            match self.next_nonce.compare_exchange_weak(
                nonce,
                nonce + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(observed) => nonce = observed,
            }
        }
        let word = ((nonce as u64) << 32) | pid as u64;
        self.pid_slots[pid_index]
            .compare_exchange(0, word, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| SelectedDispatchLedgerClaimErrorV1::PidBusy)?;
        self.slots[core_id]
            .compare_exchange(0, word, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                if self.pid_slots[pid_index]
                    .compare_exchange(word, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    selected_dispatch_fail_stop();
                }
                SelectedDispatchLedgerClaimErrorV1::CoreBusy
            })?;
        Ok(SelectedDispatchLedgerClaimV1 {
            ledger: self,
            core_id,
            pid_index,
            word,
            armed: true,
        })
    }

    // A deferred resident row must not turn a nested selection or an
    // exhausted ledger into an apparently empty run queue.
    fn can_defer_resident(&self, core_id: usize) -> bool {
        let nonce = self.next_nonce.load(Ordering::Acquire);
        nonce != 0 && nonce != u32::MAX && self.slots[core_id].load(Ordering::Acquire) == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SelectedDispatchLedgerClaimErrorV1 {
    InvalidSelection,
    CoreBusy,
    PidBusy,
    NonceExhausted,
}

#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
struct SelectedDispatchLedgerClaimV1<'a, const CORES: usize> {
    ledger: &'a SelectedDispatchLedgerV1<CORES>,
    core_id: usize,
    pid_index: usize,
    word: u64,
    armed: bool,
}

#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
impl<const CORES: usize> SelectedDispatchLedgerClaimV1<'_, CORES> {
    fn is_exact(&self) -> bool {
        self.ledger.slots[self.core_id].load(Ordering::Acquire) == self.word
            && self.ledger.pid_slots[self.pid_index].load(Ordering::Acquire) == self.word
    }

    fn release_exact(&mut self) -> bool {
        if !self.armed {
            return true;
        }
        if self.ledger.slots[self.core_id]
            .compare_exchange(self.word, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.ledger.pid_slots[self.pid_index]
            .compare_exchange(self.word, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
        true
    }
}

impl<const CORES: usize> Drop for SelectedDispatchLedgerClaimV1<'_, CORES> {
    fn drop(&mut self) {
        if !self.release_exact() {
            selected_dispatch_fail_stop();
        }
    }
}

pub(crate) use crate::sched::blocked_wait_dispatch_core::PullNextDispatchErrorV1;

#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
enum SelectedDispatchSourceV1 {
    Direct,
    RunQueue,
    Hint(crate::sched::hint::ProductionHintTakeV1),
    HintAndRunQueue(crate::sched::hint::ProductionHintTakeV1),
}

/// Stable, copyable description of the runnable source whose non-copyable
/// custody is held by [`SelectedDispatchV1`]. This is observation only: it
/// cannot publish current PID state or consume the underlying source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectedDispatchSourceKindV1 {
    Direct,
    RunQueue,
    Hint,
    HintAndRunQueue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectedDispatchIdentityV1 {
    pub dispatch_id: u64,
    pub pid: u32,
    pub core_id: usize,
    pub expected_current_pid: u32,
}

/// A run-queue selection owns every guard needed to bridge destructive source
/// removal to a future architecture-bound switch owner. This type deliberately
/// exposes no current-PID publication API: context, TTBR, registers, and the
/// old executor must be composed before a one-way publication is legal.
/// Dropping it restores the exact generation while both guards remain live.
#[must_use = "selected dispatch must be composed with architecture custody or dropped"]
#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
pub(crate) struct SelectedDispatchV1 {
    pid: u32,
    core_id: usize,
    expected_current_pid: u32,
    ledger: SelectedDispatchLedgerClaimV1<'static, MAX_CORES>,
    execution_introduction:
        crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
    pid_state_operation: PidStateOperationV1,
    source: Option<SelectedDispatchSourceV1>,
    // Diagnostic identity from the exact guard attempt, without source or
    // scheduler authority. Uncovered direct selectors carry None.
    wait_terminal: Option<DispatchWaitTerminalV1>,
    entry_handoff_generation: Option<u32>,
    armed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
impl SelectedDispatchV1 {
    pub(crate) fn bind_handoff_entry_generation(&mut self, generation: u32) -> Result<(), ()> {
        if generation == 0 {
            let _ = DISPATCH_WAIT_RECEIPTS.note_entry_loss(self.pid);
            return Err(());
        }
        // All fallible lease lookup is before the architecture frontier.
        // The selected owner then carries this actual arm identity across it.
        let lease = crate::sched::handoff::lease_snapshot(self.core_id).ok_or(())?;
        if lease.source_pid != self.expected_current_pid
            || lease.target_pid != self.pid
            || lease.generation != generation
            || lease.state != crate::sched::handoff::HandoffState::Armed
        {
            return Err(());
        }
        self.entry_handoff_generation = Some(generation);
        Ok(())
    }
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }

    pub(crate) fn identity(&self) -> SelectedDispatchIdentityV1 {
        SelectedDispatchIdentityV1 {
            dispatch_id: self.ledger.word,
            pid: self.pid,
            core_id: self.core_id,
            expected_current_pid: self.expected_current_pid,
        }
    }

    pub(crate) fn peer_current_is_clear(&self) -> bool {
        !pid_running_elsewhere(self.pid, self.core_id)
    }

    /// Retain the existing explicit timer wake as an actual reversible source.
    /// This runs after readiness, before the context publication frontier.
    pub(crate) fn retain_explicit_runnable_source(self) -> Result<Self, PullNextDispatchErrorV1> {
        selected_dispatch::retain_explicit_runnable_source(self)
    }

    pub(crate) fn source_kind(&self) -> SelectedDispatchSourceKindV1 {
        match self.source.as_ref() {
            Some(SelectedDispatchSourceV1::Direct) => SelectedDispatchSourceKindV1::Direct,
            Some(SelectedDispatchSourceV1::RunQueue) => SelectedDispatchSourceKindV1::RunQueue,
            Some(SelectedDispatchSourceV1::Hint(_)) => SelectedDispatchSourceKindV1::Hint,
            Some(SelectedDispatchSourceV1::HintAndRunQueue(_)) => {
                SelectedDispatchSourceKindV1::HintAndRunQueue
            }
            None => selected_dispatch_fail_stop(),
        }
    }

    pub(crate) fn revalidate_custody(&self) -> bool {
        self.check_selection_custody(0).is_ok()
    }

    fn check_selection_custody(&self, site: u16) -> Result<(), PullNextDispatchErrorV1> {
        let index = crate::proc::pid_index(self.pid);
        let source_is_exact = match self.source.as_ref() {
            Some(SelectedDispatchSourceV1::Direct) => {
                index < RUN_QUEUE_OWNER.len()
                    && direct_run_queue_source_is_clear(
                        &RUN_QUEUE_OWNER[index],
                        &PENDING_WAKE[index],
                    )
            }
            Some(SelectedDispatchSourceV1::RunQueue) => {
                index < RUN_QUEUE_OWNER.len()
                    && run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], self.pid)
            }
            Some(SelectedDispatchSourceV1::Hint(take)) => {
                take.identity().pid() == self.pid && take.revalidate()
            }
            Some(SelectedDispatchSourceV1::HintAndRunQueue(take)) => {
                index < RUN_QUEUE_OWNER.len()
                    && run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], self.pid)
                    && take.identity().pid() == self.pid
                    && take.revalidate()
            }
            None => false,
        };
        // Preserve the exact first failing predicate. All values come from
        // the decision that refused the selection, not a later resampling.
        let check = if current_core_id() != self.core_id {
            1
        } else if !self.ledger.is_exact() {
            2
        } else if self.execution_introduction.pid() != self.pid {
            3
        } else if index >= RUN_QUEUE_OWNER.len() {
            4
        } else if !source_is_exact {
            5
        } else if self.pid == 0 || PID_STATE_OWNER[index].load(Ordering::Acquire) != self.pid {
            6
        } else if PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_ACTIVE {
            7
        } else if !pid_state_generation_is_published_exact(self.pid) {
            8
        } else if self.pid_state_operation.index != index {
            9
        } else if crate::proc::current_pid_for_core(self.core_id).unwrap_or(0)
            != self.expected_current_pid
        {
            10
        } else {
            return Ok(());
        };
        Err(PullNextDispatchErrorV1::SelectionCustodyLost {
            pid: self.pid,
            site,
            check,
        })
    }

    /// Consume source and ledger custody only after exact current publication.
    /// All fallible lookup and validation must finish before the architecture
    /// frontier; any exact ownership loss here is a fail-stop invariant break.
    pub(crate) fn commit_after_current_publication_infallible(&mut self, resume_elr: u64) {
        if !self.armed || !self.ledger.is_exact() {
            selected_dispatch_fail_stop();
        }
        let index = crate::proc::pid_index(self.pid);
        match self.source.take() {
            Some(SelectedDispatchSourceV1::Direct) => {}
            Some(SelectedDispatchSourceV1::RunQueue) => {
                if index >= RUN_QUEUE_OWNER.len()
                    || !release_run_queue_owner_exact(&RUN_QUEUE_OWNER[index], self.pid)
                {
                    selected_dispatch_fail_stop();
                }
            }
            Some(SelectedDispatchSourceV1::Hint(take)) => {
                if take.identity().pid() != self.pid || !take.revalidate() {
                    selected_dispatch_fail_stop();
                }
                take.consume();
            }
            Some(SelectedDispatchSourceV1::HintAndRunQueue(take)) => {
                if index >= RUN_QUEUE_OWNER.len()
                    || !run_queue_owner_is_exact(&RUN_QUEUE_OWNER[index], self.pid)
                    || take.identity().pid() != self.pid
                    || !take.revalidate()
                    || !release_run_queue_owner_exact(&RUN_QUEUE_OWNER[index], self.pid)
                {
                    selected_dispatch_fail_stop();
                }
                take.consume();
            }
            None => selected_dispatch_fail_stop(),
        }
        if !self.ledger.release_exact() {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
        // Actual dispatch/lease custody, independent of the optional retained
        // wait-guard diagnostics below. The final eret suffix starts it once.
        if let Some(generation) = self.entry_handoff_generation {
            if crate::arch::aarch64::timer::publish_handoff_timer_entry(
                self.core_id,
                self.expected_current_pid,
                self.pid,
                generation,
                self.ledger.word,
            )
            .is_err()
            {
                selected_dispatch_fail_stop();
            }
        }
        if let Some(terminal) = self.wait_terminal.take() {
            let publication = match self.entry_handoff_generation {
                None => Ok(None),
                Some(generation) => crate::sched::handoff::attach_entry_publication(
                    self.core_id,
                    self.expected_current_pid,
                    self.pid,
                    generation,
                    terminal.publication_sequence(),
                    self.ledger.word,
                    tick_count(),
                    resume_elr,
                )
                .map(Some),
            };
            terminal.current_published(publication);
        }
    }

    /// NotReady/Skip preserves this exact queue source at the tail. Ordinary
    /// pre-frontier failure and Drop continue to restore the front.
    fn defer_run_queue_to_tail(mut self) {
        if !matches!(self.source, Some(SelectedDispatchSourceV1::RunQueue)) {
            selected_dispatch_fail_stop();
        }
        self.restore_inner_with_tail(true);
    }

    fn restore_inner(&mut self) {
        self.restore_inner_with_tail(false);
    }

    fn restore_inner_with_tail(&mut self, tail: bool) {
        if !self.armed {
            return;
        }
        let index = crate::proc::pid_index(self.pid);
        if !self.ledger.is_exact() || index >= RUN_QUEUE_OWNER.len() {
            selected_dispatch_fail_stop();
        }
        match self.source.take() {
            Some(SelectedDispatchSourceV1::Direct) => {}
            Some(SelectedDispatchSourceV1::RunQueue) => {
                let mut queue = RUN_QUEUE.lock();
                if PENDING_WAKE[index].load(Ordering::Acquire) != 0
                    || !(if tail {
                        run_queue_core::defer_selected_run_queue_entry_exact(
                            &mut queue,
                            &RUN_QUEUE_OWNER[index],
                            self.pid,
                        )
                    } else {
                        restore_selected_run_queue_entry_exact(
                            &mut queue,
                            &RUN_QUEUE_OWNER[index],
                            self.pid,
                        )
                    })
                {
                    selected_dispatch_fail_stop();
                }
                trace_runq_event(
                    "pull-restore",
                    self.pid,
                    if tail {
                        "selected_dispatch_defer"
                    } else {
                        "selected_dispatch_drop"
                    },
                    self.core_id,
                    queue.len(),
                );
            }
            Some(SelectedDispatchSourceV1::Hint(take)) => {
                if take.identity().pid() != self.pid || !take.revalidate() {
                    selected_dispatch_fail_stop();
                }
                drop(take);
                trace_runq_event(
                    "hint-restore",
                    self.pid,
                    "selected_dispatch_drop",
                    self.core_id,
                    0,
                );
            }
            Some(SelectedDispatchSourceV1::HintAndRunQueue(take)) => {
                if take.identity().pid() != self.pid || !take.revalidate() {
                    selected_dispatch_fail_stop();
                }
                let mut queue = RUN_QUEUE.lock();
                if PENDING_WAKE[index].load(Ordering::Acquire) != 0
                    || !restore_selected_run_queue_entry_exact(
                        &mut queue,
                        &RUN_QUEUE_OWNER[index],
                        self.pid,
                    )
                {
                    selected_dispatch_fail_stop();
                }
                drop(queue);
                drop(take);
                trace_runq_event(
                    "hint-runq-restore",
                    self.pid,
                    "selected_dispatch_drop",
                    self.core_id,
                    0,
                );
            }
            None => selected_dispatch_fail_stop(),
        }
        if !self.ledger.release_exact() {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
        // Source restoration and ledger release precede this attempt's
        // diagnostic end. A failed try-update never changes their outcome.
        drop(self.wait_terminal.take());
    }
}

type DispatchWaitTerminalV1 =
    crate::sched::dispatch_wait_observation_core::DispatchWaitTerminalTokenV1<
        'static,
        { crate::proc::MAX_ENVS },
    >;

static DISPATCH_WAIT_RECEIPTS:
    crate::sched::dispatch_wait_observation_core::DispatchWaitReceiptCacheV1<
        { crate::proc::MAX_ENVS },
    > = crate::sched::dispatch_wait_observation_core::DispatchWaitReceiptCacheV1::new();

pub(crate) fn note_el0_exception_entry(core: u32, pid: u32) {
    DISPATCH_WAIT_RECEIPTS.note_el0_exception_entry(core, pid);
}

pub(crate) fn observe_first_memory_fault_call(
    fault: crate::sched::dispatch_wait_observation_core::FirstMemoryFaultV1,
    memory: impl FnOnce() -> bool,
    unhandled: impl FnOnce() -> bool,
) -> (bool, bool) {
    DISPATCH_WAIT_RECEIPTS.first_memory_fault_call(
        fault,
        memory,
        unhandled,
        crate::proc::current_pid,
        tick_count,
    )
}

pub(crate) fn observe_first_el0_entry(
    core: usize,
    pid: u32,
    from_el0: bool,
    sample: impl FnOnce() -> crate::sched::dispatch_wait_observation_core::El0EntryV3,
) {
    let _ = DISPATCH_WAIT_RECEIPTS.sample_first_from_lease(
        from_el0,
        pid,
        || crate::sched::handoff::take_entry_publication(core, pid),
        sample,
    );
}

/// Capture the immutable actual lease before the timer path disarms it.
/// A try-lock failure is diagnostic loss, never a scheduler rejection.
pub(crate) fn take_queue_return_publication(
    core: usize,
    pid: u32,
) -> Option<crate::sched::dispatch_wait_observation_core::EntryPublicationV3> {
    match crate::sched::handoff::take_queue_return_publication(core, pid) {
        Ok(p) => p,
        Err(()) => {
            let _ = DISPATCH_WAIT_RECEIPTS.note_entry_loss(pid);
            None
        }
    }
}

pub(crate) fn queue_return_call(
    publication: Option<crate::sched::dispatch_wait_observation_core::EntryPublicationV3>,
    tick: u64,
    candidate_pid: u32,
    wake: impl FnOnce() -> Option<crate::sched::timer_wake_core::WakePublicationV1>,
    switch: impl FnOnce() -> Option<isize>,
) -> Option<isize> {
    DISPATCH_WAIT_RECEIPTS.queue_return_call(
        publication,
        tick,
        candidate_pid,
        || wake().map(|w| w.diagnostic_fields()),
        switch,
    )
}

pub(crate) fn dispatch_wait_observation(
    pid: u32,
) -> Result<
    abi::dispatch_wait::DispatchWaitObservationV1,
    crate::sched::dispatch_wait_observation_core::DispatchWaitReceiptErrorV1,
> {
    DISPATCH_WAIT_RECEIPTS.read(pid, tick_count)
}

/// Scheduler policy wrapper for the architecture selector. The selector owns
/// only source custody and generic eligibility; Linux wait/futex interpretation
/// remains here, outside `selected_dispatch`.
#[allow(
    dead_code,
    reason = "typed dispatch production callsite migration follows this foundation slice"
)]
pub(crate) fn pull_next_dispatch_matching(
    mut caller_matches: impl FnMut(u32) -> bool,
) -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    // Pending notification duty progresses even with unrelated runnable work.
    // This is before selected_dispatch acquires RUN_QUEUE; completion stays in
    // the existing exact eligibility path below.
    crate::sched::waitset::service_notification_publications();
    let core_id = current_core_id();
    let current_pid = crate::proc::current_pid_for_core(core_id).unwrap_or(0);
    selected_dispatch::pull_next_dispatch_with_eligibility(|pid, source| {
        if pid == current_pid {
            return selected_dispatch::DispatchCandidateEligibilityV1::Skip("current_pid");
        }
        if !caller_matches(pid) {
            return selected_dispatch::DispatchCandidateEligibilityV1::Skip("caller_predicate");
        }
        use crate::sched::blocked_wait_dispatch_core::{
            RegisteredWaitResumeV1, RegisteredWaitSnapshotV1,
            prepare_registered_wait_resume_from_snapshot,
        };
        let input = match crate::sched::waitset::snapshot_exact(pid) {
            crate::sched::waitset::WaitsetAccessOutcomeV1::Applied(state) => {
                Ok(RegisteredWaitSnapshotV1 {
                    blocked: state.blocked,
                    blocked_reason: state.blocked_reason,
                    wait_mask: state.wait_mask,
                    ready_mask: state.ready_mask,
                    deadline_tick: state.deadline_tick,
                })
            }
            crate::sched::waitset::WaitsetAccessOutcomeV1::Rejected(error) => {
                Err(error.dispatch_wait_error_code())
            }
        };
        let decision = prepare_registered_wait_resume_from_snapshot(input, tick_count(), || {
            !crate::sched::waitset::may_hold_wait(pid)
                || crate::sched::waitset::prepare_switch_wait(pid)
        });
        // Diagnostic publication is nonblocking and never changes dispatch
        // eligibility. A dropped writer is invalidated inside the cache.
        let wait_terminal = DISPATCH_WAIT_RECEIPTS
            .record_guard(pid, source, decision)
            .ok();
        match decision.verdict {
            RegisteredWaitResumeV1::StateUnavailable => {
                return selected_dispatch::DispatchCandidateEligibilityV1::Skip(
                    "wait_state_unavailable",
                );
            }
            RegisteredWaitResumeV1::NotReady => {
                return selected_dispatch::DispatchCandidateEligibilityV1::Skip("wait_not_ready");
            }
            RegisteredWaitResumeV1::Pending => {
                return selected_dispatch::DispatchCandidateEligibilityV1::Skip(
                    "wait_blocked_no_resume",
                );
            }
            RegisteredWaitResumeV1::Prepared => {}
        }
        selected_dispatch::DispatchCandidateEligibilityV1::Eligible(wait_terminal)
    })
}

#[allow(
    dead_code,
    reason = "typed dispatch production callsite migration follows this foundation slice"
)]
pub(crate) fn pull_next_dispatch() -> Result<Option<SelectedDispatchV1>, PullNextDispatchErrorV1> {
    pull_next_dispatch_matching(|_| true)
}

impl Drop for SelectedDispatchV1 {
    fn drop(&mut self) {
        self.restore_inner();
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcRuntimeStats {
    pub ticks_total: u64,
    pub last_run_tick: u64,
}

const fn parse_env_u32(raw: Option<&'static str>, fallback: u32) -> u32 {
    match raw {
        Some(s) => {
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return fallback;
            }
            let mut acc: u32 = 0;
            let mut i = 0;
            while i < bytes.len() {
                let b = bytes[i];
                if b < b'0' || b > b'9' {
                    return fallback;
                }
                acc = acc.saturating_mul(10).saturating_add((b - b'0') as u32);
                i += 1;
            }
            if acc == 0 { fallback } else { acc }
        }
        None => fallback,
    }
}

#[inline]
fn trace_runq_event(event: &str, pid: u32, reason: &str, core_id: usize, q_len: usize) {
    if !SCHED_RUNQ_TRACE_ENABLED {
        return;
    }
    let current = crate::proc::current_pid_for_core(core_id).unwrap_or(0);
    if !trace_runq_interesting_pid(pid) && !trace_runq_interesting_pid(current) {
        return;
    }
    let sample = SCHED_RUNQ_TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
    if sample >= SCHED_RUNQ_TRACE_LIMIT {
        return;
    }
    crate::serial_println!(
        "[SCHED][RUNQ] event={} core={} pid={} reason={} q_len={} current={}",
        event,
        core_id,
        pid,
        reason,
        q_len,
        current
    );
}

#[inline]
fn trace_runq_switch(
    prev: u32,
    next: u32,
    core_id: usize,
    predecessor: DirectSwitchPredecessorKindV1,
) {
    if !SCHED_RUNQ_TRACE_ENABLED {
        return;
    }
    if !trace_runq_interesting_pid(prev) && !trace_runq_interesting_pid(next) {
        return;
    }
    let sample = SCHED_RUNQ_TRACE_COUNT.fetch_add(1, Ordering::Relaxed);
    if sample >= SCHED_RUNQ_TRACE_LIMIT {
        return;
    }
    // Passive point observation only: QUERY would claim the event. Never
    // consume/ack a source or acquire a scheduler/Proc lock for this trace.
    let (preempt_source, query_matches) = match observe_preempted_publication(
        core_id,
        &PREEMPTED_PID[core_id],
        &PREEMPTED_PUBLISHED_TOKEN[core_id],
        &PREEMPTED_RESERVED_PID[core_id],
        &PREEMPTED_RESERVATION[core_id],
    ) {
        Ok(PreemptedPublishedObservationV1::Stable(Some(identity))) => {
            let claim = read_preempted_query_claim(core_id);
            (
                if identity.pid == prev {
                    "prev"
                } else {
                    "other"
                },
                claim.owner_pid != 0
                    && claim.event_pid == identity.pid
                    && claim.event_token == identity.token,
            )
        }
        Ok(PreemptedPublishedObservationV1::Stable(None)) => ("none", false),
        Ok(PreemptedPublishedObservationV1::InFlight { .. }) => ("in_flight", false),
        Err(_) => ("unknown", false),
    };
    crate::serial_println!(
        "[SCHED][RUNQ] event=switch core={} prev={} next={} tick={} predecessor={:?} observed_preempt_source={} observed_query_matches={} role=diagnostic_fallback acceptance_eligible=false release_proof=false direct_merge=false",
        core_id,
        prev,
        next,
        crate::arch::aarch64::tick_count(),
        predecessor,
        preempt_source,
        query_matches,
    );
}

#[inline]
fn trace_runq_interesting_pid(pid: u32) -> bool {
    SCHED_RUNQ_TRACE_ALL || (pid != 0 && !crate::proc::is_reserved_pid(pid))
}

pub(crate) fn claim_pid_state_generation(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    if pid == 0
        || idx >= PID_STATE_OWNER.len()
        || PID_STATE_COHORT_ROOT[idx].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT_GENERATION[idx].load(Ordering::Acquire) != 0
    {
        return false;
    }
    if PID_STATE_OWNER[idx]
        .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return false;
    }
    if PID_STATE_PHASE[idx]
        .compare_exchange(
            PID_STATE_FREE,
            PID_STATE_COMMITTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
        || !crate::sched::config::claim_generation(pid)
    {
        PID_STATE_PHASE[idx].store(PID_STATE_FREE, Ordering::Release);
        let _ = release_pid_state_owner_exact(&PID_STATE_OWNER[idx], pid);
        return false;
    }
    PID_STATE_PHASE[idx].store(PID_STATE_RESERVED, Ordering::Release);
    true
}

/// Exact allocation-time ownership, including the non-operational RESERVED
/// phase used while Proc registration assembles every generation domain.
pub(crate) fn pid_state_generation_is_exact(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    pid != 0 && idx < PID_STATE_OWNER.len() && PID_STATE_OWNER[idx].load(Ordering::Acquire) == pid
}

/// The shared AArch64 registration publication marker. Config, waitset and
/// context operations use this predicate in addition to their local phase, so
/// none of them can become operational before the final store below.
pub(crate) fn pid_state_generation_is_published_exact(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    if pid == 0 {
        return false;
    }
    if idx >= PID_STATE_OWNER.len()
        || PID_STATE_OWNER[idx].load(Ordering::Acquire) != pid
        || PID_STATE_PHASE[idx].load(Ordering::Acquire) != PID_STATE_ACTIVE
    {
        return false;
    }
    let root = PID_STATE_COHORT_ROOT[idx].load(Ordering::Acquire);
    let root_generation = PID_STATE_COHORT_ROOT_GENERATION[idx].load(Ordering::Acquire);
    if root == 0 {
        return root_generation == 0;
    }
    root_generation != 0
        && crate::proc::unpublished_generation::
            published_execution_generation_admission_for_pid_root(pid, root)
            .is_some_and(|admission| {
                let identity = admission.identity();
                identity.full_pid() == pid
                    && identity.root_generation() == root_generation
                    && identity.cap_table_owner_generation() == u64::from(pid)
            })
}

pub(crate) fn pid_state_generation_is_reserved_exact(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    pid != 0
        && idx < PID_STATE_OWNER.len()
        && PID_STATE_OWNER[idx].load(Ordering::Acquire) == pid
        && PID_STATE_PHASE[idx].load(Ordering::Acquire) == PID_STATE_RESERVED
}

/// Verify the complete locally published registration graph before exposing
/// the single shared marker. This remains reversible because PID_STATE is
/// still RESERVED and every operation admission path therefore rejects.
pub(crate) fn pid_state_registration_ready_exact(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    pid_state_generation_is_reserved_exact(pid)
        && PID_ACTIVE_OPERATIONS[idx].load(Ordering::Acquire) == 0
        && crate::sched::config::generation_is_locally_published_exact(pid)
        && crate::sched::waitset::generation_is_locally_published_exact(pid)
        && crate::arch::aarch64::usermode::context::context_generation_is_locally_published_exact(
            pid,
        )
}

/// Publish the exact prepared generation with one atomic marker transition.
/// The caller must verify `pid_state_registration_ready_exact` before taking
/// the ProcTable lock; unique registration custody keeps those local owners
/// stable until this lock-free final step makes the slot visible.
pub(crate) fn publish_pid_state_generation_infallible(pid: u32) {
    let idx = crate::proc::pid_index(pid);
    if pid == 0
        || idx >= PID_STATE_OWNER.len()
        || PID_STATE_OWNER[idx].load(Ordering::Acquire) != pid
        || PID_ACTIVE_OPERATIONS[idx].load(Ordering::Acquire) != 0
        || PID_STATE_PHASE[idx]
            .compare_exchange(
                PID_STATE_RESERVED,
                PID_STATE_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        pid_state_terminal_fail_stop();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchPidStateCohortCustodyPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Move-only scheduler publication owner bound to the common selector.
///
/// PID_STATE reaches ACTIVE before the selector CAS, but all operation
/// admission consults `pid_state_generation_is_published_exact`, which rejects
/// the cohort markers until the matching common admission is current.
#[must_use = "cohort PID state custody must be retained, rolled back, or retired"]
pub(crate) struct AarchPidStateCohortCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: AarchPidStateCohortCustodyPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

/// Borrowed proof that every sibling runtime domain for one exact cohort is
/// locally ACTIVE while the common selector still hides the generation.
///
/// The witness deliberately retains the three move-only sibling owners.  It
/// cannot be reconstructed from public atomics or from the selector, and it
/// is consumed by the scheduler's final local phase transition.
#[must_use = "hidden registration witness must be consumed by scheduler staging"]
pub(crate) struct AarchPidStateHiddenRegistrationWitnessV1<'a> {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    context: &'a crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
    config: &'a crate::sched::config::ConfigCohortGenerationCustodyV1,
    waitset: &'a crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

impl AarchPidStateHiddenRegistrationWitnessV1<'_> {
    fn revalidate_exact(&self, scheduler: &AarchPidStateCohortCustodyV1) -> bool {
        let pid = self.identity.full_pid();
        let index = crate::proc::pid_index(pid);
        scheduler.armed
            && scheduler.phase == AarchPidStateCohortCustodyPhaseV1::Claimed
            && scheduler.identity == self.identity
            && pid_state_generation_is_reserved_exact(pid)
            && PID_ACTIVE_OPERATIONS[index].load(Ordering::Acquire) == 0
            && PID_STATE_COHORT_ROOT[index].load(Ordering::Acquire) == self.identity.root()
            && PID_STATE_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                == self.identity.root_generation()
            && self.context.identity() == self.identity
            && crate::arch::aarch64::usermode::context::
                context_generation_is_locally_published_exact(pid)
            && self.config.identity() == self.identity
            && self.config.revalidate_hidden_or_visible_exact()
            && self.waitset.identity() == self.identity
            && self.waitset.revalidate_hidden_or_visible_exact()
    }
}

// Distinct from COMMITTING: this custody cannot authorize PID teardown.
#[cfg(any(test, kagiroi_linux_personality_active))]
const PID_STATE_IMAGE_FROZEN: u32 = 4;

#[cfg(any(test, kagiroi_linux_personality_active))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PidStateImagePrepareError {
    IdentityMismatch,
    OperationInFlight,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
struct PidStateImageReplacementWriterV1 {
    index: usize,
    pid: u32,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PidStateImageReplacementWriterV1 {
    fn try_acquire(pid: u32) -> Result<Self, PidStateImagePrepareError> {
        let index = crate::proc::pid_index(pid);
        let owner = PID_STATE_OWNER
            .get(index)
            .ok_or(PidStateImagePrepareError::IdentityMismatch)?;
        run_queue_core::close_idle_pid_phase(
            owner,
            &PID_STATE_PHASE[index],
            &PID_ACTIVE_OPERATIONS[index],
            pid,
            PID_STATE_ACTIVE,
            PID_STATE_IMAGE_FROZEN,
        )
        .map_err(|e| match e {
            run_queue_core::PidPhaseCloseError::InFlight(_) => {
                PidStateImagePrepareError::OperationInFlight
            }
            _ => PidStateImagePrepareError::IdentityMismatch,
        })?;
        if PID_ACTIVE_OPERATIONS[index].load(Ordering::SeqCst) != 0 {
            if PID_STATE_PHASE[index]
                .compare_exchange(
                    PID_STATE_IMAGE_FROZEN,
                    PID_STATE_ACTIVE,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
            {
                pid_state_terminal_fail_stop();
            }
            return Err(PidStateImagePrepareError::OperationInFlight);
        }
        Ok(Self { index, pid })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PidStateImageReplacementWriterV1 {
    fn drop(&mut self) {
        if PID_STATE_OWNER[self.index].load(Ordering::Acquire) != self.pid
            || PID_STATE_PHASE[self.index]
                .compare_exchange(
                    PID_STATE_IMAGE_FROZEN,
                    PID_STATE_ACTIVE,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_err()
        {
            pid_state_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Reversible transfer of this PID's payload and exact cohort tags. The writer
/// remains held after the owner-local post-CAS move until this wrapper drops.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "resolve the old owner and retain the writer through new resident install"]
pub(crate) struct PreparedAarchPidStateImageReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<AarchPidStateCohortCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    writer: Option<PidStateImageReplacementWriterV1>,
    materialized: bool,
    committed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedAarchPidStateImageReplacementV1 {
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    fn writer_retains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = crate::proc::pid_index(identity.full_pid());
        self.writer
            .as_ref()
            .is_some_and(|writer| writer.index == index && writer.pid == identity.full_pid())
            && PID_STATE_OWNER[index].load(Ordering::Acquire) == identity.full_pid()
            && PID_STATE_PHASE[index].load(Ordering::Acquire) == PID_STATE_IMAGE_FROZEN
            && PID_STATE_COHORT_ROOT[index].load(Ordering::Acquire) == root_tag
            && PID_STATE_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) == generation_tag
    }

    fn set_root_tuple_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = crate::proc::pid_index(identity.full_pid());
        PID_STATE_COHORT_ROOT_GENERATION[index].store(generation_tag, Ordering::Release);
        PID_STATE_COHORT_ROOT[index].store(root_tag, Ordering::Release);
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| pid_state_terminal_fail_stop())
            .identity;
        if self.committed || self.materialized || !self.writer_retains_exact(old) {
            pid_state_terminal_fail_stop();
        }
        self.set_root_tuple_infallible(self.successor);
        self.materialized = true;
    }

    /// Only local ownership moves here: no atomics, allocation, admission or
    /// global revalidation follows the common selector CAS.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> AarchPidStateCohortCustodyV1 {
        if self.committed || !self.materialized {
            pid_state_terminal_fail_stop();
        }
        let mut owner = self
            .old
            .take()
            .unwrap_or_else(|| pid_state_terminal_fail_stop());
        owner.identity = self.successor;
        owner.phase = AarchPidStateCohortCustodyPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    pub(crate) fn rollback_before_selector(mut self) -> AarchPidStateCohortCustodyV1 {
        self.rollback_owner_before_selector()
    }

    /// Return old custody while retaining this exact writer until the old
    /// resident and all rollback resources are installed. Drop releases it.
    pub(crate) fn rollback_owner_before_selector(&mut self) -> AarchPidStateCohortCustodyV1 {
        if self.committed {
            pid_state_terminal_fail_stop();
        }
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| pid_state_terminal_fail_stop())
            .identity;
        let observed = if self.materialized {
            self.successor
        } else {
            old
        };
        if !self.writer_retains_exact(observed) {
            pid_state_terminal_fail_stop();
        }
        if self.materialized {
            self.set_root_tuple_infallible(old);
        }
        let owner = self
            .old
            .take()
            .unwrap_or_else(|| pid_state_terminal_fail_stop());
        self.committed = true;
        self.successor = old;
        self.materialized = false;
        owner
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedAarchPidStateImageReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            // Never discard a live old owner or reopen a partially moved PID.
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            pid_state_terminal_fail_stop();
        }
        if self.writer.is_some() && !self.writer_retains_exact(self.successor) {
            pid_state_terminal_fail_stop();
        }
        drop(self.writer.take());
    }
}

impl AarchPidStateCohortCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: AarchPidStateCohortCustodyPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The binding is comparison evidence; this actual old owner and its
    /// domain writer supply mutation custody. No scalar tuple grants it.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
    ) -> Result<PreparedAarchPidStateImageReplacementV1, (Self, PidStateImagePrepareError)> {
        let identities = (binding.is_shared()
            == (self.phase == AarchPidStateCohortCustodyPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err((self, PidStateImagePrepareError::IdentityMismatch));
        };
        let prepared = self.prepare_image_replacement_bound(old, successor)?;
        if binding.identities_exact() != Some((old, successor)) {
            return Err((
                prepared.rollback_before_selector(),
                PidStateImagePrepareError::IdentityMismatch,
            ));
        }
        Ok(prepared)
    }

    // The same production backend is tested without minting a selector binding.
    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Result<PreparedAarchPidStateImageReplacementV1, (Self, PidStateImagePrepareError)> {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == AarchPidStateCohortCustodyPhaseV1::SharedMember,
        );

        if !self.armed
            || !matches!(
                self.phase,
                AarchPidStateCohortCustodyPhaseV1::VisibleRetained
                    | AarchPidStateCohortCustodyPhaseV1::SharedMember
            )
            || self.identity != old
            || old.full_pid() != successor.full_pid()
            || old.root() == successor.root()
            || old.cap_table_owner_generation() != successor.cap_table_owner_generation()
        {
            return Err((self, PidStateImagePrepareError::IdentityMismatch));
        }
        let index = crate::proc::pid_index(old.full_pid());
        if index >= PID_STATE_OWNER.len()
            || PID_STATE_OWNER[index].load(Ordering::Acquire) != old.full_pid()
            || PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_ACTIVE
            || PID_STATE_COHORT_ROOT[index].load(Ordering::Acquire) != tags.at(old).0
            || PID_STATE_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != tags.at(old).1
        {
            return Err((self, PidStateImagePrepareError::IdentityMismatch));
        }
        let writer = match PidStateImageReplacementWriterV1::try_acquire(old.full_pid()) {
            Ok(writer) => writer,
            Err(reason) => return Err((self, reason)),
        };
        let prepared = PreparedAarchPidStateImageReplacementV1 {
            tags,
            old: Some(self),
            successor,
            writer: Some(writer),
            materialized: false,
            committed: false,
        };
        if !prepared.writer_retains_exact(old) {
            let mut prepared = prepared;
            prepared.committed = true;
            let old = prepared.old.take().unwrap();
            drop(prepared.writer.take());
            return Err((old, PidStateImagePrepareError::IdentityMismatch));
        }
        Ok(prepared)
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact AArch scheduler cohort identity access before the atomic Phase 6 aggregate custody origin"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn prepare_hidden_registration_witness_exact<'a>(
        &self,
        context: &'a crate::arch::aarch64::usermode::context::AarchContextGenerationCohortCustodyV1,
        config: &'a crate::sched::config::ConfigCohortGenerationCustodyV1,
        waitset: &'a crate::sched::waitset::WaitsetCohortGenerationCustodyV1,
    ) -> Option<AarchPidStateHiddenRegistrationWitnessV1<'a>> {
        let witness = AarchPidStateHiddenRegistrationWitnessV1 {
            identity: self.identity,
            context,
            config,
            waitset,
            _not_sync: core::marker::PhantomData,
        };
        witness.revalidate_exact(self).then_some(witness)
    }

    pub(crate) fn finish_hidden_staging_infallible(
        mut self,
        witness: AarchPidStateHiddenRegistrationWitnessV1<'_>,
    ) -> Self {
        let index = crate::proc::pid_index(self.identity.full_pid());
        if !witness.revalidate_exact(&self)
            || PID_STATE_PHASE[index]
                .compare_exchange(
                    PID_STATE_RESERVED,
                    PID_STATE_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            core::mem::forget(self);
            pid_state_terminal_fail_stop();
        }
        self.phase = AarchPidStateCohortCustodyPhaseV1::HiddenResident;
        self
    }

    /// Post-selector-CAS local ownership transition only.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if !self.armed
            || self.phase != AarchPidStateCohortCustodyPhaseV1::HiddenResident
            || !pid_state_generation_is_published_exact(self.identity.full_pid())
        {
            pid_state_terminal_fail_stop();
        }
        self.phase = AarchPidStateCohortCustodyPhaseV1::VisibleRetained;
    }

    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = crate::proc::pid_index(self.identity.full_pid());
        if !self.armed
            || self.phase != AarchPidStateCohortCustodyPhaseV1::VisibleRetained
            || PID_STATE_OWNER[index].load(Ordering::Acquire) != 0
            || PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_FREE
            || PID_STATE_COHORT_ROOT[index]
                .compare_exchange(self.identity.root(), 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            || PID_STATE_COHORT_ROOT_GENERATION[index]
                .compare_exchange(
                    self.identity.root_generation(),
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            core::mem::forget(self);
            pid_state_terminal_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == AarchPidStateCohortCustodyPhaseV1::SharedMember {
            return;
        }
        let pid = self.identity.full_pid();
        let index = crate::proc::pid_index(pid);
        if self.phase == AarchPidStateCohortCustodyPhaseV1::VisibleRetained
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    pid,
                    self.identity.root(),
                )
                .is_some()
            || PID_STATE_OWNER[index].load(Ordering::Acquire) != pid
            || PID_STATE_COHORT_ROOT[index].load(Ordering::Acquire) != self.identity.root()
            || PID_STATE_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                != self.identity.root_generation()
            || PID_ACTIVE_OPERATIONS[index].load(Ordering::Acquire) != 0
        {
            self.armed = false;
            pid_state_terminal_fail_stop();
        }
        let expected_phase = match self.phase {
            AarchPidStateCohortCustodyPhaseV1::Claimed => PID_STATE_RESERVED,
            AarchPidStateCohortCustodyPhaseV1::HiddenResident => PID_STATE_ACTIVE,
            AarchPidStateCohortCustodyPhaseV1::VisibleRetained
            | AarchPidStateCohortCustodyPhaseV1::SharedMember => unreachable!(),
        };
        if PID_STATE_PHASE[index]
            .compare_exchange(
                expected_phase,
                PID_STATE_COMMITTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
            || RUN_QUEUE_OWNER[index].load(Ordering::Acquire) != 0
            || PENDING_WAKE[index].load(Ordering::Acquire) != 0
        {
            self.armed = false;
            pid_state_terminal_fail_stop();
        }
        PID_TICKS[index].store(0, Ordering::Release);
        PID_CPU_TIME[index].store(0, Ordering::Release);
        PID_LAST_RUN_TICK[index].store(0, Ordering::Release);
        PID_STATE_PHASE[index].store(PID_STATE_FREE, Ordering::Release);
        if !release_pid_state_owner_exact(&PID_STATE_OWNER[index], pid)
            || PID_STATE_COHORT_ROOT[index]
                .compare_exchange(self.identity.root(), 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            || PID_STATE_COHORT_ROOT_GENERATION[index]
                .compare_exchange(
                    self.identity.root_generation(),
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            self.armed = false;
            pid_state_terminal_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for AarchPidStateCohortCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

pub(crate) fn bind_pid_state_generation_cohort_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<AarchPidStateCohortCustodyV1> {
    let pid = identity.full_pid();
    let index = crate::proc::pid_index(pid);
    if !pid_state_generation_is_reserved_exact(pid)
        || PID_ACTIVE_OPERATIONS[index].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT[index].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                0,
                identity.root_generation(),
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return None;
    }
    if PID_STATE_COHORT_ROOT[index]
        .compare_exchange(0, identity.root(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if PID_STATE_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            pid_state_terminal_fail_stop();
        }
        return None;
    }
    Some(AarchPidStateCohortCustodyV1 {
        identity,
        phase: AarchPidStateCohortCustodyPhaseV1::Claimed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

/// Roll back the scheduler/config portion of an unpublished registration.
/// Waitset and context are separate exact owners and are returned by Proc in
/// reverse claim order before/after this call.
pub(crate) fn rollback_pid_state_generation_claim(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    if !pid_state_generation_is_reserved_exact(pid)
        || PID_ACTIVE_OPERATIONS[idx].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT[idx].load(Ordering::Acquire) != 0
        || PID_STATE_COHORT_ROOT_GENERATION[idx].load(Ordering::Acquire) != 0
    {
        return false;
    }
    if PID_STATE_PHASE[idx]
        .compare_exchange(
            PID_STATE_RESERVED,
            PID_STATE_COMMITTING,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return false;
    }
    if !crate::sched::config::rollback_generation_claim(pid) {
        PID_STATE_PHASE[idx].store(PID_STATE_RESERVED, Ordering::Release);
        return false;
    }
    PID_TICKS[idx].store(0, Ordering::Release);
    PID_CPU_TIME[idx].store(0, Ordering::Release);
    PID_LAST_RUN_TICK[idx].store(0, Ordering::Release);
    if RUN_QUEUE_OWNER[idx].load(Ordering::Acquire) != 0
        || PENDING_WAKE[idx].load(Ordering::Acquire) != 0
    {
        pid_state_terminal_fail_stop();
    }
    PID_STATE_PHASE[idx].store(PID_STATE_FREE, Ordering::Release);
    if !release_pid_state_owner_exact(&PID_STATE_OWNER[idx], pid) {
        pid_state_terminal_fail_stop();
    }
    true
}

fn mark_pid_active(pid: u32) -> bool {
    let idx = crate::proc::pid_index(pid);
    if idx >= PID_STATE_OWNER.len() {
        return false;
    }
    pid_operation_allowed(
        PID_STATE_OWNER[idx].load(Ordering::Acquire),
        PID_STATE_PHASE[idx].load(Ordering::Acquire),
        pid,
    )
}

#[inline]
fn pid_operation_allowed(owner: u32, phase: u32, pid: u32) -> bool {
    pid != 0
        && owner == pid
        && phase == PID_STATE_ACTIVE
        && pid_state_generation_is_published_exact(pid)
}

struct PidStateOperationV1 {
    index: usize,
    active: bool,
}

impl Drop for PidStateOperationV1 {
    fn drop(&mut self) {
        if self.active {
            PID_ACTIVE_OPERATIONS[self.index].fetch_sub(1, Ordering::Release);
            self.active = false;
        }
    }
}

fn begin_pid_state_operation(pid: u32) -> Option<PidStateOperationV1> {
    let index = crate::proc::pid_index(pid);
    if pid == 0 || index >= PID_STATE_OWNER.len() {
        return None;
    }
    let operations = &PID_ACTIVE_OPERATIONS[index];
    let mut active = operations.load(Ordering::Acquire);
    loop {
        if active >= run_queue_core::PID_PHASE_WRITER - 1 {
            return None;
        }
        match operations.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }
    if !pid_operation_allowed(
        PID_STATE_OWNER[index].load(Ordering::Acquire),
        PID_STATE_PHASE[index].load(Ordering::Acquire),
        pid,
    ) {
        PID_ACTIVE_OPERATIONS[index].fetch_sub(1, Ordering::Release);
        return None;
    }
    Some(PidStateOperationV1 {
        index,
        active: true,
    })
}

#[inline]
fn release_pid_state_owner_exact(owner: &AtomicU32, pid: u32) -> bool {
    owner
        .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

fn pid_running_elsewhere(pid: u32, this_core: usize) -> bool {
    for core in 0..MAX_CORES {
        if core == this_core {
            continue;
        }
        if crate::proc::current_pid_for_core(core) == Some(pid) {
            return true;
        }
    }
    false
}

#[inline]
fn claim_run_queue_owner_exact(owner: &AtomicU32, pid: u32, active_pid: Option<u32>) -> bool {
    if pid == 0 || active_pid != Some(pid) {
        return false;
    }
    let mut observed = owner.load(Ordering::Acquire);
    loop {
        if observed == pid {
            return false;
        }
        // Replacing a non-zero owner is only valid when the process table says
        // `pid` is the current full-generation identity for this slot. This
        // lets a replacement generation evict stale ownership without letting
        // an arbitrary stale wake steal ownership from the current process.
        match owner.compare_exchange_weak(observed, pid, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(current) => observed = current,
        }
    }
}

#[inline]
fn release_run_queue_owner_exact(owner: &AtomicU32, pid: u32) -> bool {
    owner
        .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

/// Restore ownership without consulting ProcTable while a terminal seal is
/// rolling back. The seal's exact PID_STATE_OWNER + COMMITTING pair is the
/// authority; replacing a stale generation owner is safe only under it.
fn ensure_terminal_restore_run_queue_owner_exact(pid: u32) {
    let index = crate::proc::pid_index(pid);
    if pid == 0
        || index >= RUN_QUEUE_OWNER.len()
        || PID_STATE_OWNER[index].load(Ordering::Acquire) != pid
        || PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_COMMITTING
    {
        pid_state_terminal_fail_stop();
    }
    let owner = &RUN_QUEUE_OWNER[index];
    let mut observed = owner.load(Ordering::Acquire);
    loop {
        if observed == pid {
            return;
        }
        match owner.compare_exchange_weak(observed, pid, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return,
            Err(current) => observed = current,
        }
    }
}

/// Borrowed adapter for the consuming Proc installed-pair entry. Publication
/// retains real execution and selection custody; no service policy, deferred
/// wake, or legacy origin is admitted. The installed owner stays armed on error.
pub(crate) fn publish_initial_pair_peer_run_queue_infallible(
    installed: &crate::proc::AarchInitialGenerationPairInstalledReceiptV1,
    boot_pid: u32,
    peer_pid: u32,
) {
    let _irq = crate::arch::aarch64::cpu::reversible_daif_mask()
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    let _boot_introduction = crate::sched::execution_retirement::begin_introduction(boot_pid)
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    let _peer_introduction = crate::sched::execution_retirement::begin_introduction(peer_pid)
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    let _state_operation =
        begin_pid_state_operation(peer_pid).unwrap_or_else(|| pid_state_terminal_fail_stop());
    let _selection = SELECTED_DISPATCH_LEDGER
        .try_claim(current_core_id(), peer_pid)
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    if !installed.revalidate_initial_dispatch_exact(boot_pid, peer_pid)
        || (0..MAX_CORES).any(|core| {
            crate::proc::current_pid_for_core(core).is_some()
                || crate::sched::hint::peek_next_identity(core).map_or(true, |hint| hint.is_some())
                || PREEMPTED_PID[core].load(Ordering::Acquire) != 0
                || PREEMPTED_TAKEN_PID[core].load(Ordering::Acquire) != 0
                || PREEMPTED_RESERVED_PID[core].load(Ordering::Acquire) != 0
        })
    {
        pid_state_terminal_fail_stop();
    }
    let index = crate::proc::pid_index(peer_pid);
    let mut queue = RUN_QUEUE.lock();
    queue
        .try_reserve(1)
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    // All fallible admission and allocation precede the zero->exact owner CAS.
    // The shared suffix returns a structured observation, never authority.
    let publication = run_queue_core::publish_initial_run_queue_exact(
        &mut queue,
        &RUN_QUEUE_OWNER[index],
        &PENDING_WAKE[index],
        peer_pid,
        crate::proc::try_active_pid_for_index(index),
    )
    .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    if publication.pid != peer_pid || publication.queue_depth != queue.len() {
        pid_state_terminal_fail_stop();
    }
    // A waiting core selects the new row once the queue guard below is gone.
    publish_wait_wake(peer_pid);
    // Reverse Drop order: queue, selection, PID operation, introductions, IRQ.
}

/// One initial queue publication, retained until admission and configuration
/// are both published. Unpublished Drop restores only transient custody;
/// capacity growth and consumed monotonic selection nonces are not rolled back.
#[must_use = "initial queue custody must be completed after admission publication"]
pub(crate) struct PreparedInitialRunQueueV1 {
    // Field Drop order is queue -> selection -> PID operation -> IRQ.
    queue: crate::sync::MutexGuard<'static, VecDeque<u32>>,
    selection: SelectedDispatchLedgerClaimV1<'static, MAX_CORES>,
    operation: PidStateOperationV1,
    irq: crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
    binding: crate::sched::bootstrap_initial_image::BootstrapInitialImageBindingV1,
    published: bool,
    complete: bool,
}

/// Take only the real queue mutex before the caller enters the image
/// registry. IRQ masking is revalidated here; no image/source authority is
/// inferred from this guard. A contending publisher can finish Queue->Registry.
pub(crate) fn lock_bootstrap_initial_run_queue_exact(
    irq: &crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
) -> Result<run_queue_core::InitialRunQueueLockV1<'static>, InitialRunQueuePrepareErrorV1> {
    irq.revalidate_masked()
        .map_err(|_| InitialRunQueuePrepareErrorV1::IrqUnavailable)?;
    Ok(run_queue_core::InitialRunQueueLockV1::acquire_with(
        &RUN_QUEUE,
        || {},
    ))
}

pub(crate) fn prepare_initial_run_queue_exact(
    prepared: crate::proc::initial_image::BootstrapInitialImageQueuePrecommitBorrowV1<'_>,
    queue_lock: run_queue_core::InitialRunQueueLockV1<'static>,
    failure_detail: &mut InitialRunQueuePrepareDetailV1,
) -> Result<
    PreparedInitialRunQueueV1,
    (
        InitialRunQueuePrepareErrorV1,
        crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
    ),
> {
    let (binding, irq) = prepared.into_queue_inputs();
    let reserved = (|| {
        let binding = binding.ok_or(InitialRunQueuePrepareErrorV1::InvalidAdmission)?;
        let pid = binding.identity.pid;
        let (queue, selection, operation) =
            prepare_initial_queue_sources_exact(pid, &irq, Some(queue_lock), failure_detail)?;
        Ok((queue, selection, operation, binding))
    })();
    match reserved {
        Ok((queue, selection, operation, binding)) => Ok(PreparedInitialRunQueueV1 {
            queue,
            selection,
            operation,
            irq,
            binding,
            published: false,
            complete: false,
        }),
        // Caller still owns INITIAL_IMAGE_CUSTODY. Return IRQ rather than
        // restoring it here; the registry must be released first.
        Err(error) => Err((error, irq)),
    }
}

// Shared reservation mechanism only. Bootstrap and dynamic authorization
// remain different types. IRQ belongs to the caller and is restored last.
fn prepare_initial_queue_sources_exact(
    pid: u32,
    irq: &crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
    queue_lock: Option<run_queue_core::InitialRunQueueLockV1<'static>>,
    failure_detail: &mut InitialRunQueuePrepareDetailV1,
) -> Result<
    (
        crate::sync::MutexGuard<'static, VecDeque<u32>>,
        SelectedDispatchLedgerClaimV1<'static, MAX_CORES>,
        PidStateOperationV1,
    ),
    InitialRunQueuePrepareErrorV1,
> {
    irq.revalidate_masked()
        .map_err(|_| InitialRunQueuePrepareErrorV1::IrqUnavailable)?;
    let operation =
        begin_pid_state_operation(pid).ok_or(InitialRunQueuePrepareErrorV1::PidUnavailable)?;
    let selection = SELECTED_DISPATCH_LEDGER
        .try_claim(current_core_id(), pid)
        .map_err(|error| {
            failure_detail.subreason = Some(match error {
                SelectedDispatchLedgerClaimErrorV1::InvalidSelection => 1,
                SelectedDispatchLedgerClaimErrorV1::CoreBusy => 2,
                SelectedDispatchLedgerClaimErrorV1::PidBusy => 3,
                SelectedDispatchLedgerClaimErrorV1::NonceExhausted => 4,
            });
            failure_detail.rejected_core = Some(current_core_id() as u32);
            InitialRunQueuePrepareErrorV1::SelectionUnavailable
        })?;
    {
        // Preempt writers hold only fixed atomic transitions and never wait on
        // Queue, Registry, CapTable or lifecycle custody, so both the bootstrap
        // (Queue already held) and the dynamic caller wait for them. A brief
        // peer preemption is not an activation failure.
        let _preempted = PREEMPTED_STATE_LOCK.lock();
        for core in 0..MAX_CORES {
            let hint = if queue_lock.is_some() {
                crate::sched::hint::has_source_matching(core, |observed| {
                    initial_run_source_uses_slot(pid, observed)
                })
            } else {
                // The dynamic caller retains its original publication contract
                // and conservative peek refusal; no bootstrap fence is inferred.
                crate::sched::hint::peek_next_identity(core).map(|hint| {
                    hint.is_some_and(|hint| initial_run_source_uses_slot(pid, hint.pid()))
                })
            }
            .map_err(|error| {
                use crate::sched::hint_core::HintMailboxErrorV1 as E;
                failure_detail.rejected_core = Some(core as u32);
                failure_detail.subreason = Some(match error {
                    E::CoreOutOfRange { .. } => 17,
                    E::InvalidPid => 18,
                    E::EmptyMemberSet => 19,
                    E::UnsortedOrDuplicateMember => 20,
                    E::Busy { phase, .. } => {
                        failure_detail.phase = Some(phase as u32);
                        22
                    }
                    E::StaleIdentity => 23,
                    E::InvalidControl => 24,
                });
                InitialRunQueuePrepareErrorV1::ObservationUnavailable
            })?;
            if crate::proc::current_pid_for_core(core)
                .is_some_and(|current| initial_run_source_uses_slot(pid, current))
                || hint
                || initial_run_source_uses_slot(pid, PREEMPTED_PID[core].load(Ordering::Acquire))
                || initial_run_source_uses_slot(
                    pid,
                    PREEMPTED_TAKEN_PID[core].load(Ordering::Acquire),
                )
                || initial_run_source_uses_slot(
                    pid,
                    PREEMPTED_RESERVED_PID[core].load(Ordering::Acquire),
                )
            {
                return Err(InitialRunQueuePrepareErrorV1::SourcePresent);
            }
        }
    }
    let mut queue = match queue_lock {
        Some(locked) => locked.into_guard(),
        // Dynamic initial publication (sys_exo_initial_image_activate_v1)
        // reaches here after its once claim, holding IRQ mask, CapTable read,
        // lifecycle WIRE/Core, this PID operation and the selection claim.
        // Every RUN_QUEUE holder is a bounded section over queue rows and
        // atomics (dispatch selection, wake, restore, group seal, stats) whose
        // only nested waits are leaf PROC_TABLE/waitset/config/reservation
        // reads; none waits for that custody or for this core. Waiting here
        // keeps the order CapTable -> WIRE -> Core -> Queue. A momentary peer
        // scheduling decision is not an activation failure: refusing it here
        // would close the claimed publication as unknown.
        None => RUN_QUEUE.lock(),
    };
    let index = crate::proc::pid_index(pid);
    if RUN_QUEUE_OWNER[index].load(Ordering::Acquire) != 0
        || PENDING_WAKE[index].load(Ordering::Acquire) != 0
        || queue
            .iter()
            .any(|other| initial_run_source_uses_slot(pid, *other))
    {
        return Err(InitialRunQueuePrepareErrorV1::SourcePresent);
    }
    queue
        .try_reserve(1)
        .map_err(|_| InitialRunQueuePrepareErrorV1::CapacityUnavailable)?;
    Ok((queue, selection, operation))
}

/// Actual initial publication with queue/selection/PID custody still retained.
/// It deliberately does not own or restore the outer IRQ/address/cap guards.
pub(crate) struct PublishedDynamicInitialRunQueueV1 {
    queue: crate::sync::MutexGuard<'static, VecDeque<u32>>,
    selection: SelectedDispatchLedgerClaimV1<'static, MAX_CORES>,
    operation: PidStateOperationV1,
    publication: run_queue_core::InitialRunQueuePublicationV1,
}
impl PublishedDynamicInitialRunQueueV1 {
    /// The exact actual queue and Core-Published borrowed authority stay held
    /// through the final execution-admission opening. No reversible owner of
    /// the opened phase or fallible suffix escapes this method.
    pub(crate) fn open_execution_infallible(
        &self,
        completed: crate::sched::execution_lifecycle::InitialPublicationPublishedBorrowV1<'_>,
    ) {
        let expected = completed.projection();
        if self.observation().0 != expected.target_pid {
            pid_state_terminal_fail_stop();
        }
        crate::sched::execution_retirement::open_endpoint_initial_queue_admission_infallible(
            completed,
        );
    }
    pub(crate) fn observation(&self) -> (u32, usize) {
        if !self.selection.is_exact()
            || !self.operation.active
            || !run_queue_owner_is_exact(
                &RUN_QUEUE_OWNER[self.operation.index],
                self.publication.pid,
            )
            || !self.queue.contains(&self.publication.pid)
        {
            pid_state_terminal_fail_stop();
        }
        (self.publication.pid, self.publication.queue_depth)
    }
}

pub(crate) fn publish_dynamic_initial_queue_exact(
    prepared: crate::sched::execution_lifecycle::InitialPublicationQueueBorrowV1<'_>,
    irq: &crate::arch::aarch64::cpu::ReversibleDaifGuardV1,
    revalidate_authority: impl Fn() -> bool,
) -> Result<PublishedDynamicInitialRunQueueV1, InitialRunQueuePrepareErrorV1> {
    let binding = prepared.projection();
    let pid = binding.target_pid;
    if !abi::proc::is_dynamic_pid_v1(pid)
        || !revalidate_authority()
        || !crate::sched::execution_retirement::creation_admission_matches_exact(
            pid,
            crate::sched::creation_admission_phase::EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1,
        )
        || !crate::sched::config::generation_is_published_exact(pid)
    {
        return Err(InitialRunQueuePrepareErrorV1::InvalidAdmission);
    }
    let (mut queue, selection, operation) = prepare_initial_queue_sources_exact(
        pid,
        irq,
        None,
        &mut InitialRunQueuePrepareDetailV1::default(),
    )?;
    if !selection.is_exact()
        || !operation.active
        || operation.index != crate::proc::pid_index(pid)
        || irq.revalidate_masked().is_err()
        || !revalidate_authority()
        || !crate::sched::execution_retirement::creation_admission_matches_exact(
            pid,
            crate::sched::creation_admission_phase::EXECUTION_INITIAL_RUN_PUBLICATION_PENDING_PHASE_V1,
        )
        || !crate::sched::config::generation_is_published_exact(pid)
    {
        return Err(InitialRunQueuePrepareErrorV1::InvalidAdmission);
    }
    let index = operation.index;
    let publication = run_queue_core::publish_initial_run_queue_exact(
        &mut queue,
        &RUN_QUEUE_OWNER[index],
        &PENDING_WAKE[index],
        pid,
        crate::proc::try_active_pid_for_index(index),
    )
    .unwrap_or_else(|_| pid_state_terminal_fail_stop());
    if publication.pid != pid || publication.queue_depth != queue.len() {
        pid_state_terminal_fail_stop();
    }
    // A waiting core selects the new row once the returned queue guard is gone.
    publish_wait_wake(pid);
    Ok(PublishedDynamicInitialRunQueueV1 {
        queue,
        selection,
        operation,
        publication,
    })
}

impl PreparedInitialRunQueueV1 {
    pub(crate) fn publish_infallible(
        &mut self,
        admission: &crate::proc::initial_image::BootServiceAdmissionOwnerV1,
    ) {
        let pid = self.binding.identity.pid;
        if self.published
            || self.complete
            || admission.initial_run_queue_binding_exact() != Some(self.binding)
            || !self.selection.is_exact()
            || !self.operation.active
            || self.operation.index != crate::proc::pid_index(pid)
            || self.irq.revalidate_masked().is_err()
        {
            pid_state_terminal_fail_stop();
        }
        let index = self.operation.index;
        let publication = run_queue_core::publish_initial_run_queue_exact(
            &mut self.queue,
            &RUN_QUEUE_OWNER[index],
            &PENDING_WAKE[index],
            pid,
            crate::proc::try_active_pid_for_index(index),
        )
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
        self.published = true;
        if publication.pid != pid || publication.queue_depth != self.queue.len() {
            pid_state_terminal_fail_stop();
        }
        // A waiting core selects the new row once this owner's queue guard is gone.
        publish_wait_wake(pid);
    }

    pub(crate) fn complete_after_admission_and_configuration_infallible(
        mut self,
        _permit: crate::proc::initial_image::InitialImageRunAdmissionPublishPermitV1,
    ) {
        let pid = self.binding.identity.pid;
        if !self.published
            || self.complete
            || !self.selection.is_exact()
            || !crate::sched::execution_retirement::creation_admission_matches_exact(
                pid,
                abi::proc::ENV_CREATION_PHASE_COMMITTED,
            )
            || !crate::sched::config::generation_is_published_exact(pid)
            || !run_queue_owner_is_exact(&RUN_QUEUE_OWNER[self.operation.index], pid)
            || !self.queue.contains(&pid)
        {
            pid_state_terminal_fail_stop();
        }
        self.complete = true;
    }
}

impl Drop for PreparedInitialRunQueueV1 {
    fn drop(&mut self) {
        if self.published && !self.complete {
            // A published row is never removed and reclassified as retryable.
            pid_state_terminal_fail_stop();
        }
    }
}

pub fn wake_pid(pid: u32) {
    let _ = wake_pid_with_outcome(pid);
}

// A core that found neither its own completion nor other dispatchable work
// waits on its own sequence instead of repeating the probe and the run-queue
// scan. A publication advances the sequence of the core that currently holds
// the PID. When no core holds it, the publication claims one waiting core and
// advances every sequence only if none is waiting (`wait_wake_core`). It
// interrupts a target that entered WFI. It grants nothing: the woken core
// repeats its exact probe and selection, and each core still rescans after
// its own tick.
static WAIT_WAKE: wait_wake_core::WaitWakeCoresV1<MAX_CORES> =
    wait_wake_core::WaitWakeCoresV1::new();
static WAIT_WAKE_SPIN_UNTIL: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];
// Interrupts taken by each core. A hypervisor may complete WFI without any
// interrupt (QEMU on HVF does not sleep when the next timer deadline is under
// two milliseconds away, which a 1 kHz tick always is). The waiting core then
// resumes WFI instead of repeating its probe and the run-queue scan.
static WAIT_WAKE_INTERRUPTS: [AtomicU64; MAX_CORES] = [const { AtomicU64::new(0) }; MAX_CORES];

/// A reply usually follows its request within this time. A longer wait
/// leaves the core in WFI, where a publication costs one interrupt.
const WAIT_WAKE_SPIN_MICROS: u64 = 200;

/// Sample before the probe and the scan whose negative result precedes a wait.
#[inline]
pub(crate) fn wait_wake_sequence(core_id: usize) -> u64 {
    WAIT_WAKE.sequence(core_id)
}

/// Brackets the wait of a core whose probe and selection found nothing.
/// `wait_wake_begin` precedes the first comparison of the sequence.
#[inline]
pub(crate) fn wait_wake_begin(core_id: usize) {
    WAIT_WAKE.begin_wait(core_id);
}

#[inline]
pub(crate) fn wait_wake_end(core_id: usize) {
    WAIT_WAKE.end_wait(core_id);
}

/// At the return to EL0. A core that a publication claimed and that resumes
/// its own thread without having selected a row passes the claim to another
/// waiting core, which repeats the selection in its place.
#[inline]
pub(crate) fn wait_wake_hand_on_unsettled_claim() {
    let core_id = crate::arch::aarch64::cpu::current_core_id();
    if core_id < MAX_CORES
        && let Some(pid) = WAIT_WAKE.take_unsettled_claim(core_id)
    {
        publish_wait_wake(pid.get());
    }
}

/// Start (or extend) the interval in which this core polls its sequence
/// before it sleeps: at the start of a blocking wait and after each wake.
#[inline]
pub(crate) fn extend_wait_wake_spin(core_id: usize) {
    let interval = crate::arch::aarch64::timer::read_cntfrq().saturating_mul(WAIT_WAKE_SPIN_MICROS)
        / 1_000_000;
    WAIT_WAKE_SPIN_UNTIL[core_id].store(
        crate::arch::aarch64::timer::read_cntvct().saturating_add(interval),
        Ordering::Relaxed,
    );
}

#[inline]
pub(crate) fn wait_wake_spin_deadline(core_id: usize) -> u64 {
    WAIT_WAKE_SPIN_UNTIL[core_id].load(Ordering::Relaxed)
}

/// Called once at each interrupt entry of `core_id`.
#[inline]
pub(crate) fn note_wait_wake_interrupt(core_id: usize) {
    if core_id < MAX_CORES {
        WAIT_WAKE_INTERRUPTS[core_id].fetch_add(1, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn wait_wake_interrupts(core_id: usize) -> u64 {
    WAIT_WAKE_INTERRUPTS[core_id].load(Ordering::Relaxed)
}

/// The caller holds interrupts masked. True when no publication followed
/// `observed`, so the caller may execute WFI; a later publisher sees the flag.
#[inline]
pub(crate) fn wait_wake_begin_sleep(core_id: usize, observed: u64) -> bool {
    WAIT_WAKE.begin_sleep(core_id, observed)
}

#[inline]
pub(crate) fn wait_wake_end_sleep(core_id: usize) {
    WAIT_WAKE.end_sleep(core_id);
}

/// A PID with a run-queue row that no core holds can be taken by any core.
/// The publications below tell the waiting cores when a PID reaches that
/// state by a path other than its own wake: a waiting core resumes WFI until
/// a publication or an interrupt, and would otherwise find the row only after
/// its next tick.
fn pid_has_run_queue_source(pid: u32) -> bool {
    let index = crate::proc::pid_index(pid);
    index < RUN_QUEUE_OWNER.len()
        && (RUN_QUEUE_OWNER[index].load(Ordering::SeqCst) == pid
            || PENDING_WAKE[index].load(Ordering::SeqCst) == pid)
}

/// `pid` just stopped being the current PID of a core. It may have been
/// preempted with its row kept, or woken while it was still current, in which
/// case its wake was published to that core alone.
pub(crate) fn publish_released_current(pid: u32) {
    if pid != 0 && pid_has_run_queue_source(pid) {
        publish_wait_wake(pid);
    }
}

/// After a wake added a row: the publication at the start of the wake reached
/// only the core that held the PID then. If that core has let go of it since,
/// nobody else was told.
fn publish_wait_wake_if_unheld(pid: u32) {
    let online = crate::arch::aarch64::cpu::online_cpu_bitmap();
    let held = (0..MAX_CORES.min(64)).any(|core| {
        online & (1u64 << core) != 0 && crate::proc::current_pid_for_core(core) == Some(pid)
    });
    if !held {
        publish_wait_wake(pid);
    }
}

pub(crate) fn publish_wait_wake(pid: u32) {
    let Some(target) = core::num::NonZeroU32::new(pid) else {
        return;
    };
    let online = crate::arch::aarch64::cpu::online_cpu_bitmap();
    let mut holders = 0u64;
    for core in 0..MAX_CORES.min(64) {
        if online & (1u64 << core) != 0 && crate::proc::current_pid_for_core(core) == Some(pid) {
            holders |= 1u64 << core;
        }
    }
    let current = crate::arch::aarch64::cpu::current_core_id();
    // A waiting core that would refuse the PID is not claimed: it would wait
    // again and leave the row to the next tick. A PID whose wait state is
    // still being completed is judged by its affinity alone.
    let published = WAIT_WAKE.publish(target, online, holders, current, |core| {
        crate::sched::config::pid_allowed_on_core(pid, core) && {
            let eligibility = crate::sched::reservation::run_eligibility_snapshot(pid, core);
            eligibility.waitset_blocked || eligibility.can_run
        }
    });
    if published.kick != 0 {
        crate::arch::aarch64::gic::raise_execution_kick(published.kick);
    }
}

/// Placement of one wake publication. The caller holds the queue lock and
/// the exact owner word of `pid`, whose slot is `idx`.
fn woken_run_queue_placement(idx: usize, pid: u32) -> run_queue_core::WakePlacementV1 {
    let resident = (0..MAX_CORES).any(|core| crate::proc::current_pid_for_core(core) == Some(pid));
    let budget = wake_front_budget_units();
    run_queue_core::wake_placement(
        PID_CPU_TIME[idx].load(Ordering::Relaxed),
        &WAKE_FAIR_TURN_CPU_TIME[idx],
        budget,
        resident,
    )
}

/// `WAKE_FRONT_BUDGET_MICROS` in the counter units of `PID_CPU_TIME`.
#[inline]
fn wake_front_budget_units() -> u64 {
    #[cfg(target_os = "none")]
    {
        crate::arch::aarch64::timer::read_cntfrq()
            .saturating_mul(u64::from(WAKE_FRONT_BUDGET_MICROS))
            / 1_000_000
    }
    #[cfg(not(target_os = "none"))]
    {
        u64::from(WAKE_FRONT_BUDGET_MICROS)
    }
}

pub(crate) fn wake_pid_with_outcome(pid: u32) -> crate::sched::timer_wake_core::WakePublicationV1 {
    use crate::sched::timer_wake_core::{WakePublicationV1 as Wake, WakeRejectReasonV1 as Reject};
    let core_id = current_core_id();
    if pid == 0 {
        trace_runq_event("wake-skip", pid, "zero_pid", core_id, 0);
        return Wake::Rejected(Reject::InvalidPid);
    }
    let idx = crate::proc::pid_index(pid);
    if idx >= RUN_QUEUE_OWNER.len() {
        trace_runq_event("wake-skip", pid, "invalid_pid", core_id, 0);
        return Wake::Rejected(Reject::InvalidPid);
    }
    // The caller already published the state this wake announces. A waiting
    // core must learn of it whether or not a queue row is added below.
    #[cfg(target_os = "none")]
    publish_wait_wake(pid);
    let _execution_introduction = match crate::sched::execution_retirement::begin_introduction(pid)
    {
        Ok(guard) => guard,
        Err(error) => return Wake::Rejected(Reject::Introduction(error)),
    };
    let Some(_state_operation) = begin_pid_state_operation(pid) else {
        return Wake::Rejected(Reject::PidStateUnavailable);
    };
    let active_pid = crate::proc::try_active_pid_for_index(idx);
    if active_pid != Some(pid) {
        return Wake::Rejected(Reject::StaleGeneration);
    }
    let publisher = run_queue_core::WakePublisher::claim(&WAKE_PUBLISHER[idx], pid);
    if publisher.is_none() || !claim_run_queue_owner_exact(&RUN_QUEUE_OWNER[idx], pid, active_pid) {
        if SCHED_RUNQ_DUP_TRACE_ENABLED {
            trace_runq_event("wake-skip", pid, "already_queued", core_id, 0);
        }
        // An owner word can precede publication or belong to a selected
        // dispatch source. Only an actual queue/pending source closes wake debt.
        if run_queue_core::published_wake_source_is_exact(
            None,
            &RUN_QUEUE_OWNER[idx],
            &PENDING_WAKE[idx],
            pid,
        ) {
            return Wake::ExistingSource;
        }
        if let Some(q) = RUN_QUEUE.try_lock() {
            if run_queue_core::published_wake_source_is_exact(
                Some(&q),
                &RUN_QUEUE_OWNER[idx],
                &PENDING_WAKE[idx],
                pid,
            ) {
                return Wake::ExistingSource;
            }
        }
        return Wake::Rejected(Reject::RunQueueOwnerBusy);
    }
    if !mark_pid_active(pid) {
        let _ = release_run_queue_owner_exact(&RUN_QUEUE_OWNER[idx], pid);
        return Wake::Rejected(Reject::ActivationUnavailable);
    }
    if let Some(mut q) = RUN_QUEUE.try_lock() {
        let placement = woken_run_queue_placement(idx, pid);
        run_queue_core::publish_woken_run_queue_entry(&mut q, pid, placement);
        trace_runq_event(
            "wake-enqueue",
            pid,
            match placement {
                run_queue_core::WakePlacementV1::Front => "ready_front",
                run_queue_core::WakePlacementV1::Back => "ready",
            },
            core_id,
            q.len(),
        );
        drop(q);
        #[cfg(target_os = "none")]
        publish_wait_wake_if_unheld(pid);
        return Wake::Queued;
    }
    // IRQ/競合中は deferred で enqueue
    PENDING_WAKE[idx].store(pid, Ordering::Release);
    PENDING_WAKE_GROUPS.mark(run_queue_core::PendingWakeGroups::group(idx));
    PENDING_WAKE_ANY.store(true, Ordering::Release);
    trace_runq_event("wake-defer", pid, "queue_lock_busy", core_id, 0);
    #[cfg(target_os = "none")]
    publish_wait_wake_if_unheld(pid);
    Wake::Deferred
}

#[must_use = "prepared switch bookkeeping must commit immediately before the dispatch frontier"]
pub(crate) struct PreparedDirectSwitchBookkeepingV1 {
    prev: u32,
    next: u32,
    core_id: usize,
    now: u64,
    predecessor: DirectSwitchPredecessorKindV1,
    previous_introduction:
        Option<crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1>,
    previous_state_operation: Option<PidStateOperationV1>,
    next_state_operation: Option<PidStateOperationV1>,
    preempted_publication: Option<PreparedPreemptedPublicationV1>,
    // Drop must cancel the new publication before restoring the old event.
    resumed_preempted: Option<ProductionPreemptedTakeV1>,
    timed_wait: Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>,
    blocked_wait: Option<crate::sched::waitset::BlockedWaitDispatchCustodyV1<'static>>,
}

#[must_use = "committed bookkeeping keeps the previous introduction live through current publication"]
pub(crate) struct CommittedDirectSwitchBookkeepingV1 {
    prev: u32,
    next: u32,
    core_id: usize,
    predecessor: DirectSwitchPredecessorKindV1,
    preempted_publication: Option<PreparedPreemptedPublicationV1>,
    resumed_preempted: Option<ProductionPreemptedTakeV1>,
    _previous_introduction:
        Option<crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1>,
    _previous_state_operation: Option<PidStateOperationV1>,
    _next_state_operation: Option<PidStateOperationV1>,
    _timed_wait: Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>,
    _blocked_wait: Option<crate::sched::waitset::BlockedWaitDispatchCustodyV1<'static>>,
}

/// A description of the intended resume source, never dispatch authority.
/// RunQueue still requires the final retained queue seal before the frontier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DirectSwitchPredecessorKindV1 {
    Idle,
    PreemptEvent,
    TimedWait,
    BlockedWait,
    RunQueue,
}

#[must_use = "release the queue immediately after exact current publication"]
pub(crate) struct RunQueueDispatchSealV1 {
    entry: run_queue_core::RetainedRunQueueEntryV1<MutexGuard<'static, VecDeque<u32>>>,
    core_id: usize,
}

impl RunQueueDispatchSealV1 {
    pub(crate) fn release_after_current_publication(self) -> Result<(), Self> {
        if current_core_id() != self.core_id {
            return Err(self);
        }
        let current = crate::proc::current_pid_for_core(self.core_id).unwrap_or(0);
        self.entry
            .release_after_current_publication(current)
            .map_err(|entry| Self {
                entry,
                core_id: self.core_id,
            })
    }
}

/// Exact identity of a published preemption event. The full generation-tagged
/// PID and monotonic token jointly prevent an old per-core event from being
/// mistaken for a replacement process that reused the same table slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreemptedIdentityV1 {
    pub(crate) core_id: usize,
    pub(crate) pid: u32,
    pub(crate) token: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreemptedStateTransitionErrorV1 {
    IncompleteIdentity,
    IdentityMismatch,
    TakenBusy,
}

fn preempted_identity_from_slots(
    core_id: usize,
    pid_slot: &AtomicU32,
    token_slot: &AtomicU64,
) -> Result<Option<PreemptedIdentityV1>, PreemptedStateTransitionErrorV1> {
    let pid = pid_slot.load(Ordering::Acquire);
    let token = token_slot.load(Ordering::Acquire);
    if (pid == 0) != (token == 0) {
        return Err(PreemptedStateTransitionErrorV1::IncompleteIdentity);
    }
    Ok((pid != 0).then_some(PreemptedIdentityV1 {
        core_id,
        pid,
        token,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreemptedPublishedObservationV1 {
    InFlight {
        reservation_token: u64,
        reserved_pid: u32,
    },
    Stable(Option<PreemptedIdentityV1>),
}

/// Select an existing predecessor contract after the timer has woken current.
/// A contended or in-flight observation defers this tick. No source lock is
/// held into dispatch. Both compositors acquire their own exact custody.
pub(crate) fn timer_needs_queued_predecessor(selected: &SelectedDispatchV1) -> Option<bool> {
    let identity = selected.identity();
    let core = identity.core_id;
    let _state = PREEMPTED_STATE_LOCK.try_lock()?;
    let publication = observe_preempted_publication(
        core,
        &PREEMPTED_PID[core],
        &PREEMPTED_PUBLISHED_TOKEN[core],
        &PREEMPTED_RESERVED_PID[core],
        &PREEMPTED_RESERVATION[core],
    )
    .unwrap_or_else(|_| selected_dispatch_fail_stop());
    match publication {
        PreemptedPublishedObservationV1::InFlight { .. } => None,
        PreemptedPublishedObservationV1::Stable(event) => Some(event.is_some_and(|event| {
            crate::sched::preempt_event_core::timer_preserves_published_event(
                read_preempted_query_claim(core),
                event.pid,
                event.token,
                identity.pid,
            )
        })),
    }
}

/// Observe a published pair only after the reservation is known clear. The
/// post-current publisher is intentionally lock-free so timer IRQ publication
/// cannot deadlock against a same-core interrupted lock holder; while its
/// reservation is live, `(pid, token)` may be transiently incomplete and must
/// not be interpreted by terminal scanners.
fn observe_preempted_publication(
    core_id: usize,
    published_pid: &AtomicU32,
    published_token: &AtomicU64,
    reserved_pid: &AtomicU32,
    reservation: &AtomicU64,
) -> Result<PreemptedPublishedObservationV1, PreemptedStateTransitionErrorV1> {
    let reservation_token = reservation.load(Ordering::Acquire);
    let reserved_pid = reserved_pid.load(Ordering::Acquire);
    if reservation_token != 0 {
        return Ok(PreemptedPublishedObservationV1::InFlight {
            reservation_token,
            reserved_pid,
        });
    }
    if reserved_pid != 0 {
        return Err(PreemptedStateTransitionErrorV1::IncompleteIdentity);
    }
    preempted_identity_from_slots(core_id, published_pid, published_token)
        .map(PreemptedPublishedObservationV1::Stable)
}

fn claim_preempted_identity_exact(
    identity: PreemptedIdentityV1,
    published_pid: &AtomicU32,
    published_token: &AtomicU64,
    taken_pid: &AtomicU32,
    taken_token: &AtomicU64,
) -> Result<(), PreemptedStateTransitionErrorV1> {
    if preempted_identity_from_slots(identity.core_id, taken_pid, taken_token)?.is_some() {
        return Err(PreemptedStateTransitionErrorV1::TakenBusy);
    }
    if preempted_identity_from_slots(identity.core_id, published_pid, published_token)?
        != Some(identity)
    {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    clear_preempted_query_claim(identity.core_id);
    taken_pid.store(identity.pid, Ordering::Release);
    if taken_token
        .compare_exchange(0, identity.token, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
        || published_token
            .compare_exchange(identity.token, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        || published_pid
            .compare_exchange(identity.pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    Ok(())
}

fn restore_preempted_identity_exact(
    identity: PreemptedIdentityV1,
    published_pid: &AtomicU32,
    published_token: &AtomicU64,
    taken_pid: &AtomicU32,
    taken_token: &AtomicU64,
) -> Result<(), PreemptedStateTransitionErrorV1> {
    if preempted_identity_from_slots(identity.core_id, published_pid, published_token)?.is_some()
        || preempted_identity_from_slots(identity.core_id, taken_pid, taken_token)?
            != Some(identity)
    {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    published_pid.store(identity.pid, Ordering::Release);
    published_token.store(identity.token, Ordering::Release);
    release_preempted_taken_identity_exact(identity, taken_pid, taken_token)
}

fn release_preempted_taken_identity_exact(
    identity: PreemptedIdentityV1,
    taken_pid: &AtomicU32,
    taken_token: &AtomicU64,
) -> Result<(), PreemptedStateTransitionErrorV1> {
    if preempted_identity_from_slots(identity.core_id, taken_pid, taken_token)? != Some(identity)
        || taken_token
            .compare_exchange(identity.token, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        || taken_pid
            .compare_exchange(identity.pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    Ok(())
}

fn ack_preempted_published_identity_exact(
    identity: PreemptedIdentityV1,
    published_pid: &AtomicU32,
    published_token: &AtomicU64,
) -> Result<(), PreemptedStateTransitionErrorV1> {
    if preempted_identity_from_slots(identity.core_id, published_pid, published_token)?
        != Some(identity)
    {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    if published_token
        .compare_exchange(identity.token, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
        || published_pid
            .compare_exchange(identity.pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        return Err(PreemptedStateTransitionErrorV1::IncompleteIdentity);
    }
    Ok(())
}

fn clear_preempted_query_claim(core_id: usize) {
    store_preempted_query_claim(
        core_id,
        crate::sched::preempt_event_core::PreemptEventQueryClaimV1::default(),
    );
}

fn preempt_event_consumer_resource(core_id: usize) -> abi::capability::ResId {
    let core_id = u32::try_from(core_id).unwrap_or_else(|_| selected_dispatch_fail_stop());
    abi::sched::preempt_event_consumer_res_id(core_id)
        .unwrap_or_else(|| selected_dispatch_fail_stop())
}

fn read_preempted_query_claim(
    core_id: usize,
) -> crate::sched::preempt_event_core::PreemptEventQueryClaimV1 {
    crate::sched::preempt_event_core::PreemptEventQueryClaimV1 {
        owner_pid: PREEMPTED_QUERY_OWNER_PID[core_id].load(Ordering::Acquire),
        event_pid: PREEMPTED_QUERY_EVENT_PID[core_id].load(Ordering::Acquire),
        event_token: PREEMPTED_QUERY_EVENT_TOKEN[core_id].load(Ordering::Acquire),
    }
}

fn store_preempted_query_claim(
    core_id: usize,
    claim: crate::sched::preempt_event_core::PreemptEventQueryClaimV1,
) {
    PREEMPTED_QUERY_EVENT_PID[core_id].store(claim.event_pid, Ordering::Release);
    PREEMPTED_QUERY_EVENT_TOKEN[core_id].store(claim.event_token, Ordering::Release);
    PREEMPTED_QUERY_OWNER_PID[core_id].store(claim.owner_pid, Ordering::Release);
}

/// Exact resource and capability-generation custody for one bounded QUERY or
/// ACK. Policy remains in libOS; the Kernel only protects the per-core event
/// multiplexing resource against retirement and cross-generation use.
pub(crate) struct PreemptEventConsumerAuthorityV1 {
    core_id: usize,
    consumer_pid: u32,
    _resource: crate::cap::res_table::ResGenerationGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
    _capability: crate::cap::table::CapTableResourceReadGuard,
}

impl PreemptEventConsumerAuthorityV1 {
    fn matches(&self, core_id: usize, consumer_pid: u32) -> bool {
        self.core_id == core_id && self.consumer_pid == consumer_pid
    }
}

pub(crate) fn acquire_preempt_event_consumer_authority(
    core_id: usize,
    consumer_pid: u32,
) -> Result<PreemptEventConsumerAuthorityV1, isize> {
    if core_id >= MAX_CORES || consumer_pid == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let resource = preempt_event_consumer_resource(core_id);
    let authority = crate::cap::res_table::RES_TABLE
        .authority_snapshot_of(resource)
        .ok_or(-abi::errno::EPERM)?;
    if authority.meta.owner != consumer_pid {
        return Err(-abi::errno::EPERM);
    }
    let resident_capability = crate::cap::table::lookup(consumer_pid, resource)
        .map(|slot| slot.cap)
        .filter(|cap| crate::cap::verify_with_authority(cap, authority))
        .ok_or(-abi::errno::EPERM)?;
    let resource_guard = crate::cap::res_table::RES_TABLE
        .reserve_authority(resource, authority)
        .map_err(|error| match error {
            crate::cap::res_table::ResTableError::Locked
            | crate::cap::res_table::ResTableError::DependencyPinned
            | crate::cap::res_table::ResTableError::Race => -abi::errno::EBUSY,
            crate::cap::res_table::ResTableError::NotFound
            | crate::cap::res_table::ResTableError::OwnerMismatch
            | crate::cap::res_table::ResTableError::GenerationExhausted => -abi::errno::EPERM,
        })?;
    let required_rights = (abi::capability::Rights::R | abi::capability::Rights::W).bits();
    let capability_guard = crate::cap::table::acquire_exact_resource_read(
        consumer_pid,
        resident_capability,
        authority,
        required_rights,
    )
    .ok_or(-abi::errno::EPERM)?;
    Ok(PreemptEventConsumerAuthorityV1 {
        core_id,
        consumer_pid,
        _resource: resource_guard,
        _capability: capability_guard,
    })
}

pub(crate) fn release_preempt_event_consumer_resource(
    resource: abi::capability::ResId,
    owner_pid: u32,
) -> Result<(), ()> {
    let authority = crate::cap::res_table::RES_TABLE
        .authority_snapshot_of(resource)
        .ok_or(())?;
    let resident_capability = crate::cap::table::lookup(owner_pid, resource)
        .map(|slot| slot.cap)
        .filter(|cap| crate::cap::verify_with_authority(cap, authority))
        .ok_or(())?;
    release_preempt_event_consumer_resource_exact(
        resource,
        owner_pid,
        authority,
        resident_capability,
    )
    .map(|_| ())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreemptEventConsumerReleaseReceiptV1 {
    pub(crate) resource: abi::capability::ResId,
    pub(crate) owner_pid: u32,
    pub(crate) incarnation: u64,
}

pub(crate) fn release_preempt_event_consumer_resource_exact(
    resource: abi::capability::ResId,
    owner_pid: u32,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    resident_capability: crate::cap::Capability,
) -> Result<PreemptEventConsumerReleaseReceiptV1, ()> {
    if authority.meta.owner != owner_pid
        || resident_capability.res_id != resource.0
        || !crate::cap::verify_with_authority(&resident_capability, authority)
    {
        return Err(());
    }
    let resource_guard = crate::cap::res_table::RES_TABLE
        .reserve_authority(resource, authority)
        .map_err(|_| ())?;
    // RES remains OWNER_LOCKED while CAP_TABLES removes the exact resident
    // token. The release custody keeps owner-operation admission closed until
    // that CapSlot removal commits, so no observer can reuse the RES identity
    // while a stale capability remains resident.
    let capability_removal =
        crate::cap::table::prepare_exact_removal(owner_pid, resident_capability).map_err(|_| ())?;
    let release_custody = release_preempt_event_consumer_with_resource_guard(
        resource,
        owner_pid,
        authority,
        resource_guard,
    )?;
    capability_removal.commit();
    drop(release_custody);
    Ok(PreemptEventConsumerReleaseReceiptV1 {
        resource,
        owner_pid,
        incarnation: authority.incarnation,
    })
}

pub(crate) fn release_preempt_event_consumer_with_resource_guard(
    resource: abi::capability::ResId,
    owner_pid: u32,
    authority: crate::cap::res_table::ResAuthoritySnapshotV1,
    resource_guard: crate::cap::res_table::ResGenerationGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
) -> Result<
    crate::cap::res_table::ResCommittedReleaseGuard<
        'static,
        { crate::cap::res_table::RES_TABLE_SIZE },
    >,
    (),
> {
    let core_id = abi::sched::preempt_event_consumer_core_id(resource)
        .and_then(|core_id| usize::try_from(core_id).ok())
        .filter(|core_id| *core_id < MAX_CORES)
        .ok_or(())?;
    if !resource_guard.matches_authority_exact(resource, authority)
        || authority.meta.owner != owner_pid
    {
        return Err(());
    }
    let state = PREEMPTED_STATE_LOCK.lock();
    let claim_owner = PREEMPTED_QUERY_OWNER_PID[core_id].load(Ordering::Acquire);
    if claim_owner != 0 && claim_owner != owner_pid {
        selected_dispatch_fail_stop();
    }
    if claim_owner == owner_pid {
        clear_preempted_query_claim(core_id);
    }
    drop(state);
    Ok(resource_guard.commit_release_with_custody())
}

pub(crate) fn release_preempt_event_consumer_by_pid(owner_pid: u32) {
    if owner_pid == 0 {
        return;
    }
    for core_id in 0..MAX_CORES {
        let resource = preempt_event_consumer_resource(core_id);
        if crate::cap::res_table::RES_TABLE.owner_of(resource) == Some(owner_pid)
            && release_preempt_event_consumer_resource(resource, owner_pid).is_err()
        {
            selected_dispatch_fail_stop();
        }
    }
}

type PreemptEventResGroupExitReservationV1 = crate::cap::res_table::ResGroupExitReservation<
    'static,
    { crate::cap::res_table::RES_TABLE_SIZE },
>;

fn retire_preempt_event_consumer_claim_cohort_core_v1<
    const CORES: usize,
    ResourceRetires,
    CapContains,
    ReadClaim,
    ClearClaim,
>(
    owner_pids: &[u32],
    mut resource_retires: ResourceRetires,
    mut cap_contains: CapContains,
    mut read_claim: ReadClaim,
    mut clear_claim: ClearClaim,
) -> Result<(), ()>
where
    ResourceRetires: FnMut(u32, usize) -> bool,
    CapContains: FnMut(u32, usize) -> bool,
    ReadClaim: FnMut(usize) -> u32,
    ClearClaim: FnMut(usize),
{
    if owner_pids.is_empty()
        || owner_pids
            .iter()
            .any(|pid| !abi::proc::exact_pid_identity_is_valid_v1(*pid))
        || owner_pids.windows(2).any(|pair| pair[0] >= pair[1])
        || owner_pids.iter().copied().enumerate().any(|(offset, pid)| {
            owner_pids[..offset]
                .iter()
                .any(|prior| abi::proc::pid_slot_v1(*prior) == abi::proc::pid_slot_v1(pid))
        })
    {
        return Err(());
    }
    // Validate the complete cohort before clearing the first claim. A late
    // RES/Cap/nonmember mismatch is therefore mutation-zero.
    for owner_pid in owner_pids.iter().copied() {
        for core_id in 0..CORES {
            let resource_retires = resource_retires(owner_pid, core_id);
            let cap_contains = cap_contains(owner_pid, core_id);
            let claim_owner = read_claim(core_id);
            if resource_retires != cap_contains {
                return Err(());
            }
            if resource_retires {
                if claim_owner != 0 && claim_owner != owner_pid {
                    return Err(());
                }
            } else if claim_owner == owner_pid {
                return Err(());
            }
        }
    }
    for owner_pid in owner_pids.iter().copied() {
        for core_id in 0..CORES {
            if resource_retires(owner_pid, core_id) && read_claim(core_id) == owner_pid {
                clear_claim(core_id);
            }
        }
    }
    Ok(())
}

pub(crate) fn retire_preempt_event_consumer_claims<const CAPACITY: usize>(
    owner_pid: u32,
    res_table: &PreemptEventResGroupExitReservationV1,
    cap_table: &crate::cap::table::CapTableGenerationTerminalArmedV1<CAPACITY>,
) {
    retire_preempt_event_consumer_claim_cohort(
        core::slice::from_ref(&owner_pid),
        res_table,
        cap_table,
    );
}

pub(crate) fn retire_preempt_event_consumer_claim_cohort<const CAPACITY: usize>(
    owner_pids: &[u32],
    res_table: &PreemptEventResGroupExitReservationV1,
    cap_table: &crate::cap::table::CapTableGenerationTerminalArmedV1<CAPACITY>,
) {
    // RES and CapTable custody are already armed. Taking the claim-plane lock
    // last preserves the same RES_TABLE -> CAP_TABLES -> PREEMPTED_STATE_LOCK
    // order as bounded QUERY/ACK authority acquisition.
    let _state = PREEMPTED_STATE_LOCK.lock();
    if retire_preempt_event_consumer_claim_cohort_core_v1::<MAX_CORES, _, _, _, _>(
        owner_pids,
        |owner_pid, core_id| {
            res_table
                .contains_release_for_owner(preempt_event_consumer_resource(core_id), owner_pid)
        },
        |owner_pid, core_id| {
            cap_table.contains_resource(owner_pid, preempt_event_consumer_resource(core_id))
        },
        |core_id| read_preempted_query_claim(core_id).owner_pid,
        clear_preempted_query_claim,
    )
    .is_err()
    {
        selected_dispatch_fail_stop();
    }
}

fn replacement_taken_identity_from_slots(
    core_id: usize,
    replacement_target_pid: u32,
    taken_pid: &AtomicU32,
    taken_token: &AtomicU64,
) -> Result<Option<PreemptedIdentityV1>, PreemptedStateTransitionErrorV1> {
    let identity = preempted_identity_from_slots(core_id, taken_pid, taken_token)?;
    if identity.is_some_and(|identity| identity.pid != replacement_target_pid) {
        return Err(PreemptedStateTransitionErrorV1::IdentityMismatch);
    }
    Ok(identity)
}

/// Reversible, non-copyable custody for one exact preemption event.
///
/// Taking removes the event from the ambient per-core slot so the following
/// context switch can publish the process it preempts into that same slot. A
/// failed switch drops this owner and restores the exact event; a successful
/// switch may consume it only after the architecture current-PID frontier has
/// published `pid` on the same core.
#[must_use = "preempted event custody must reach current publication or restore on drop"]
pub(crate) struct ProductionPreemptedTakeV1 {
    identity: PreemptedIdentityV1,
    execution_introduction:
        crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
    pid_state_operation: PidStateOperationV1,
    armed: bool,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl ProductionPreemptedTakeV1 {
    pub(crate) fn identity(&self) -> PreemptedIdentityV1 {
        self.identity
    }

    pub(crate) fn pid(&self) -> u32 {
        self.identity.pid
    }

    fn revalidate_taken(&self) -> bool {
        let index = crate::proc::pid_index(self.identity.pid);
        self.armed
            && self.identity.core_id < MAX_CORES
            && self.identity.pid != 0
            && self.identity.token != 0
            && PREEMPTED_TAKEN_PID[self.identity.core_id].load(Ordering::Acquire)
                == self.identity.pid
            && PREEMPTED_TAKEN_TOKEN[self.identity.core_id].load(Ordering::Acquire)
                == self.identity.token
            && self.execution_introduction.pid() == self.identity.pid
            && index < PID_STATE_OWNER.len()
            && self.pid_state_operation.index == index
            && pid_operation_allowed(
                PID_STATE_OWNER[index].load(Ordering::Acquire),
                PID_STATE_PHASE[index].load(Ordering::Acquire),
                self.identity.pid,
            )
    }

    /// Consume only on the far side of the architecture current-PID frontier.
    /// The new preemption event for the displaced process may already occupy
    /// the ambient slot; this method clears only this exact taken identity.
    pub(crate) fn consume_after_current_publication_infallible(mut self) {
        if crate::proc::current_pid_for_core(self.identity.core_id).unwrap_or(0)
            != self.identity.pid
        {
            selected_dispatch_fail_stop();
        }
        let _state = PREEMPTED_STATE_LOCK.lock();
        if !self.revalidate_taken()
            || release_preempted_taken_identity_exact(
                self.identity,
                &PREEMPTED_TAKEN_PID[self.identity.core_id],
                &PREEMPTED_TAKEN_TOKEN[self.identity.core_id],
            )
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
    }

    fn restore_inner(&mut self) {
        if !self.armed {
            return;
        }
        let _state = PREEMPTED_STATE_LOCK.lock();
        if !self.revalidate_taken()
            || PREEMPTED_RESERVATION[self.identity.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_RESERVED_PID[self.identity.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_PID[self.identity.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_PUBLISHED_TOKEN[self.identity.core_id].load(Ordering::Acquire) != 0
        {
            selected_dispatch_fail_stop();
        }
        if restore_preempted_identity_exact(
            self.identity,
            &PREEMPTED_PID[self.identity.core_id],
            &PREEMPTED_PUBLISHED_TOKEN[self.identity.core_id],
            &PREEMPTED_TAKEN_PID[self.identity.core_id],
            &PREEMPTED_TAKEN_TOKEN[self.identity.core_id],
        )
        .is_err()
        {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for ProductionPreemptedTakeV1 {
    fn drop(&mut self) {
        self.restore_inner();
    }
}

/// Acquire exact reversible custody of the current core's published
/// preemption event. A closed execution or PID-state generation is not
/// consumed and therefore remains visible to its terminal owner.
pub(crate) fn take_preempted_exact(core_id: usize) -> Option<ProductionPreemptedTakeV1> {
    take_preempted_for_dispatch(core_id, None)
}

fn take_preempted_for_dispatch(
    core_id: usize,
    selected_pid: Option<u32>,
) -> Option<ProductionPreemptedTakeV1> {
    if core_id >= MAX_CORES {
        return None;
    }
    // Observe under the state lock, then acquire generation guards without
    // holding it. TerminalReady takes execution/PID-state ownership before its
    // scheduler seal, so this ordering cannot invert the terminal path. The
    // second locked phase claims only if the exact identity still exists.
    let identity = {
        let _state = PREEMPTED_STATE_LOCK.lock();
        if PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire) != 0
        {
            return None;
        }
        let identity = match preempted_identity_from_slots(
            core_id,
            &PREEMPTED_PID[core_id],
            &PREEMPTED_PUBLISHED_TOKEN[core_id],
        ) {
            Ok(identity) => identity?,
            Err(_) => selected_dispatch_fail_stop(),
        };
        if selected_pid.is_some_and(|pid| {
            !crate::sched::preempt_event_core::unclaimed_preempt_event_matches_dispatch(
                read_preempted_query_claim(core_id),
                identity.pid,
                identity.token,
                pid,
            )
        }) {
            return None;
        }
        identity
    };
    let execution_introduction =
        crate::sched::execution_retirement::begin_introduction(identity.pid).ok()?;
    let pid_state_operation = begin_pid_state_operation(identity.pid)?;
    {
        let _state = PREEMPTED_STATE_LOCK.lock();
        if PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire) != 0
        {
            return None;
        }
        // Generation guards were acquired outside the lock. A newly installed
        // QUERY claim must survive, even when it names this selected process.
        if selected_pid.is_some_and(|pid| {
            !crate::sched::preempt_event_core::unclaimed_preempt_event_matches_dispatch(
                read_preempted_query_claim(core_id),
                identity.pid,
                identity.token,
                pid,
            )
        }) {
            return None;
        }
        match claim_preempted_identity_exact(
            identity,
            &PREEMPTED_PID[core_id],
            &PREEMPTED_PUBLISHED_TOKEN[core_id],
            &PREEMPTED_TAKEN_PID[core_id],
            &PREEMPTED_TAKEN_TOKEN[core_id],
        ) {
            Ok(()) => {}
            Err(PreemptedStateTransitionErrorV1::TakenBusy)
            | Err(PreemptedStateTransitionErrorV1::IdentityMismatch) => return None,
            Err(PreemptedStateTransitionErrorV1::IncompleteIdentity) => {
                selected_dispatch_fail_stop()
            }
        }
    }
    Some(ProductionPreemptedTakeV1 {
        identity,
        execution_introduction,
        pid_state_operation,
        armed: true,
        _not_send_sync: core::marker::PhantomData,
    })
}

#[must_use = "a reserved preempted publication must publish after current CAS or roll back"]
struct PreparedPreemptedPublicationV1 {
    core_id: usize,
    pid: u32,
    reservation_token: u64,
    replaced_taken_pid: u32,
    replaced_taken_token: u64,
    armed: bool,
}

impl PreparedPreemptedPublicationV1 {
    fn publish_after_current_infallible(mut self) {
        if !self.armed
            || PREEMPTED_RESERVATION[self.core_id].load(Ordering::Acquire) != self.reservation_token
            || PREEMPTED_RESERVED_PID[self.core_id].load(Ordering::Acquire) != self.pid
            || PREEMPTED_PID[self.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_PUBLISHED_TOKEN[self.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_TAKEN_PID[self.core_id].load(Ordering::Acquire) != self.replaced_taken_pid
            || PREEMPTED_TAKEN_TOKEN[self.core_id].load(Ordering::Acquire)
                != self.replaced_taken_token
        {
            selected_dispatch_fail_stop();
        }
        PREEMPTED_PID[self.core_id].store(self.pid, Ordering::Release);
        PREEMPTED_PUBLISHED_TOKEN[self.core_id].store(self.reservation_token, Ordering::Release);
        if PREEMPTED_RESERVED_PID[self.core_id]
            .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        if PREEMPTED_RESERVATION[self.core_id]
            .compare_exchange(
                self.reservation_token,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for PreparedPreemptedPublicationV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let _state = PREEMPTED_STATE_LOCK.lock();
        if PREEMPTED_PID[self.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_PUBLISHED_TOKEN[self.core_id].load(Ordering::Acquire) != 0
            || PREEMPTED_TAKEN_PID[self.core_id].load(Ordering::Acquire) != self.replaced_taken_pid
            || PREEMPTED_TAKEN_TOKEN[self.core_id].load(Ordering::Acquire)
                != self.replaced_taken_token
            || PREEMPTED_RESERVED_PID[self.core_id]
                .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            selected_dispatch_fail_stop();
        }
        if PREEMPTED_RESERVATION[self.core_id]
            .compare_exchange(
                self.reservation_token,
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        self.armed = false;
    }
}

fn prepare_preempted_publication(
    core_id: usize,
    pid: u32,
    replacement_target_pid: u32,
) -> Option<PreparedPreemptedPublicationV1> {
    if pid == 0 || core_id >= MAX_CORES {
        return None;
    }
    let _state = PREEMPTED_STATE_LOCK.lock();
    let replaced_taken = replacement_taken_identity_from_slots(
        core_id,
        replacement_target_pid,
        &PREEMPTED_TAKEN_PID[core_id],
        &PREEMPTED_TAKEN_TOKEN[core_id],
    )
    .ok()?;
    let replaced_taken_pid = replaced_taken.map_or(0, |identity| identity.pid);
    let replaced_taken_token = replaced_taken.map_or(0, |identity| identity.token);
    if PREEMPTED_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_PUBLISHED_TOKEN[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire) != 0
    {
        return None;
    }
    let next_token = &PREEMPTED_NEXT_TOKEN[core_id];
    let reservation_token = next_token.load(Ordering::Acquire);
    if reservation_token == 0 || reservation_token == u64::MAX {
        selected_dispatch_fail_stop();
    }
    if next_token
        .compare_exchange(
            reservation_token,
            reservation_token + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
        || PREEMPTED_RESERVED_PID[core_id]
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        selected_dispatch_fail_stop();
    }
    if PREEMPTED_RESERVATION[core_id]
        .compare_exchange(0, reservation_token, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if PREEMPTED_RESERVED_PID[core_id]
            .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            selected_dispatch_fail_stop();
        }
        selected_dispatch_fail_stop();
    }
    Some(PreparedPreemptedPublicationV1 {
        core_id,
        pid,
        reservation_token,
        replaced_taken_pid,
        replaced_taken_token,
        armed: true,
    })
}

pub(crate) fn prepare_direct_switch_bookkeeping(
    prev: u32,
    next: u32,
    core_id: usize,
    timed_wait: Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>,
) -> Option<PreparedDirectSwitchBookkeepingV1> {
    let predecessor = if prev == 0 && timed_wait.is_none() {
        DirectSwitchPredecessorKindV1::Idle
    } else if timed_wait.is_some() {
        DirectSwitchPredecessorKindV1::TimedWait
    } else {
        DirectSwitchPredecessorKindV1::PreemptEvent
    };
    prepare_switch_bookkeeping(prev, next, core_id, timed_wait, None, predecessor)
}

pub(crate) fn prepare_blocked_wait_switch_bookkeeping(
    prev: u32,
    next: u32,
    core_id: usize,
    blocked_wait: crate::sched::waitset::BlockedWaitDispatchCustodyV1<'static>,
) -> Option<PreparedDirectSwitchBookkeepingV1> {
    prepare_switch_bookkeeping(
        prev,
        next,
        core_id,
        None,
        Some(blocked_wait),
        DirectSwitchPredecessorKindV1::BlockedWait,
    )
}

pub(crate) fn prepare_run_queue_switch_bookkeeping(
    selected: &SelectedDispatchV1,
) -> Option<PreparedDirectSwitchBookkeepingV1> {
    let identity = selected.identity();
    if identity.expected_current_pid == 0
        || identity.expected_current_pid == identity.pid
        || !selected.revalidate_custody()
    {
        return None;
    }
    prepare_switch_bookkeeping(
        identity.expected_current_pid,
        identity.pid,
        identity.core_id,
        None,
        None,
        DirectSwitchPredecessorKindV1::RunQueue,
    )
}

fn prepare_switch_bookkeeping(
    prev: u32,
    next: u32,
    core_id: usize,
    timed_wait: Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>,
    blocked_wait: Option<crate::sched::waitset::BlockedWaitDispatchCustodyV1<'static>>,
    predecessor: DirectSwitchPredecessorKindV1,
) -> Option<PreparedDirectSwitchBookkeepingV1> {
    if next == 0
        || core_id >= MAX_CORES
        || current_core_id() != core_id
        || crate::proc::current_pid_for_core(core_id).unwrap_or(0) != prev
        || timed_wait.as_ref().is_some_and(|wait| wait.pid() != prev)
        || blocked_wait.as_ref().is_some_and(|wait| wait.pid() != prev)
    {
        return None;
    }
    let previous_introduction = if prev != 0 && prev != next {
        Some(crate::sched::execution_retirement::begin_introduction(prev).ok()?)
    } else {
        None
    };
    let previous_state_operation = if prev != 0 {
        Some(begin_pid_state_operation(prev)?)
    } else {
        None
    };
    let next_state_operation = Some(begin_pid_state_operation(next)?);
    // Runqueue/hint selection can choose the process still named by the
    // published preemption event. Keep both source owners through the frontier;
    // a failed preparation restores the event through ProductionPreemptedTakeV1.
    let resumed_preempted = if prev != next {
        take_preempted_for_dispatch(core_id, Some(next))
    } else {
        None
    };
    // A registered timer or blocking wait owns its resume source. A voluntary queued dispatch must
    // acquire its real queue seal later; this intent alone cannot cross TTBR.
    // Keep older preemption events intact; no consumer ACK is synthesized.
    let preempted_publication = if prev != 0
        && prev != next
        && predecessor == DirectSwitchPredecessorKindV1::PreemptEvent
    {
        Some(prepare_preempted_publication(core_id, prev, next)?)
    } else {
        None
    };
    Some(PreparedDirectSwitchBookkeepingV1 {
        prev,
        next,
        core_id,
        now: crate::arch::aarch64::tick_count(),
        predecessor,
        previous_introduction,
        previous_state_operation,
        next_state_operation,
        preempted_publication,
        resumed_preempted,
        timed_wait,
        blocked_wait,
    })
}

impl PreparedDirectSwitchBookkeepingV1 {
    pub(crate) fn predecessor_kind(&self) -> DirectSwitchPredecessorKindV1 {
        self.predecessor
    }

    /// The last fallible preparation. Cohort/generation readers run before
    /// taking RUN_QUEUE. The retained introduction and PID operation exclude
    /// retirement while the final atomic identity/queue checks run under it.
    pub(crate) fn seal_run_queue_predecessor(&self) -> Result<Option<RunQueueDispatchSealV1>, ()> {
        if self.predecessor != DirectSwitchPredecessorKindV1::RunQueue {
            return Ok(None);
        }
        let index = crate::proc::pid_index(self.prev);
        if self.prev == 0
            || self.prev == self.next
            || index >= RUN_QUEUE_OWNER.len()
            || current_core_id() != self.core_id
            || self
                .previous_introduction
                .as_ref()
                .is_none_or(|guard| guard.pid() != self.prev)
            || self
                .previous_state_operation
                .as_ref()
                .is_none_or(|operation| !operation.active || operation.index != index)
            || !mark_pid_active(self.prev)
        {
            return Err(());
        }
        let queue = RUN_QUEUE.try_lock().ok_or(())?;
        if current_core_id() != self.core_id
            || PID_STATE_OWNER[index].load(Ordering::Acquire) != self.prev
            || PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_ACTIVE
        {
            return Err(());
        }
        let entry = run_queue_core::retain_existing_run_queue_entry_exact(
            queue,
            &RUN_QUEUE_OWNER[index],
            &PENDING_WAKE[index],
            self.prev,
            self.next,
            crate::proc::current_pid_for_core(self.core_id).unwrap_or(0),
        )
        .ok_or(())?;
        Ok(Some(RunQueueDispatchSealV1 {
            entry,
            core_id: self.core_id,
        }))
    }

    /// Run only after every fallible preparation, including the queue seal.
    /// The existing reservation path acquires an atomic exact slot operation;
    /// it takes no mutex/cohort reader and does not allocate or emit a trace.
    pub(crate) fn account_before_frontier(&self) {
        if let Some(state_operation) = self.previous_state_operation.as_ref() {
            let index = state_operation.index;
            let last = PID_LAST_RUN_TICK[index].load(Ordering::Acquire);
            if last != 0 {
                let delta = self.now.saturating_sub(last);
                PID_TICKS[index].fetch_add(delta, Ordering::AcqRel);
                PID_LAST_RUN_TICK[index].store(self.now, Ordering::Release);
                crate::sched::reservation::account_run_ticks(self.prev, self.core_id, delta);
            } else {
                PID_LAST_RUN_TICK[index].store(self.now, Ordering::Release);
            }
        }
        if let Some(state_operation) = self.next_state_operation.as_ref() {
            PID_LAST_RUN_TICK[state_operation.index].store(self.now, Ordering::Release);
        }
    }

    /// Pure ownership moves after the frontier; no new lookup or admission.
    pub(crate) fn commit_after_frontier(mut self) -> CommittedDirectSwitchBookkeepingV1 {
        CommittedDirectSwitchBookkeepingV1 {
            prev: self.prev,
            next: self.next,
            core_id: self.core_id,
            predecessor: self.predecessor,
            preempted_publication: self.preempted_publication.take(),
            resumed_preempted: self.resumed_preempted.take(),
            _previous_introduction: self.previous_introduction.take(),
            _previous_state_operation: self.previous_state_operation.take(),
            _next_state_operation: self.next_state_operation.take(),
            _timed_wait: self.timed_wait.take(),
            _blocked_wait: self.blocked_wait.take(),
        }
    }
}

impl CommittedDirectSwitchBookkeepingV1 {
    pub(crate) fn complete_after_current_publication_infallible(&mut self) {
        if let Some(preempted_publication) = self.preempted_publication.take() {
            preempted_publication.publish_after_current_infallible();
        }
        if let Some(resumed_preempted) = self.resumed_preempted.take() {
            resumed_preempted.consume_after_current_publication_infallible();
        }
        if self.prev != self.next {
            trace_runq_switch(self.prev, self.next, self.core_id, self.predecessor);
        }
    }

    pub(crate) fn complete_after_source_release(self) {}
}

pub(crate) fn query_preempted_event(
    core_id: usize,
) -> Result<abi::sched::SchedPreemptEventV1, isize> {
    if core_id >= MAX_CORES {
        return Err(-abi::errno::EINVAL);
    }
    let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
    for _ in 0..4 {
        let reservation_before = PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire);
        let reserved_pid = PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire);
        let published = match preempted_identity_from_slots(
            core_id,
            &PREEMPTED_PID[core_id],
            &PREEMPTED_PUBLISHED_TOKEN[core_id],
        ) {
            Ok(identity) => identity,
            Err(_) => continue,
        };
        let reservation_after = PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire);
        if reservation_before != reservation_after {
            continue;
        }
        if reservation_before != 0 {
            let publishing_pid = if reserved_pid != 0 {
                reserved_pid
            } else if let Some(identity) = published {
                if identity.token != reservation_before {
                    continue;
                }
                identity.pid
            } else {
                continue;
            };
            return Ok(abi::sched::SchedPreemptEventV1::with_identity(
                abi::sched::PREEMPT_EVENT_STATE_PUBLISHING,
                core_id as u32,
                publishing_pid,
                reservation_before,
            ));
        }
        if reserved_pid != 0 {
            continue;
        }
        let taken = match preempted_identity_from_slots(
            core_id,
            &PREEMPTED_TAKEN_PID[core_id],
            &PREEMPTED_TAKEN_TOKEN[core_id],
        ) {
            Ok(identity) => identity,
            Err(_) => selected_dispatch_fail_stop(),
        };
        if let Some(identity) = taken {
            return Ok(abi::sched::SchedPreemptEventV1::with_identity(
                abi::sched::PREEMPT_EVENT_STATE_TAKEN,
                core_id as u32,
                identity.pid,
                identity.token,
            ));
        }
        return Ok(published.map_or_else(
            || abi::sched::SchedPreemptEventV1::empty(core_id as u32),
            |identity| {
                abi::sched::SchedPreemptEventV1::with_identity(
                    abi::sched::PREEMPT_EVENT_STATE_PUBLISHED,
                    core_id as u32,
                    identity.pid,
                    identity.token,
                )
            },
        ));
    }
    Err(-abi::errno::EAGAIN)
}

#[must_use = "QUERY claim must commit after user copy or roll back on drop"]
pub(crate) struct PreparedPreemptEventQueryV1 {
    identity: PreemptedIdentityV1,
    previous: crate::sched::preempt_event_core::PreemptEventQueryClaimV1,
    installed: crate::sched::preempt_event_core::PreemptEventQueryClaimV1,
    armed: bool,
}

impl PreparedPreemptEventQueryV1 {
    pub(crate) fn commit(mut self) {
        self.armed = false;
    }

    fn rollback_in_place(&mut self) {
        if !self.armed {
            return;
        }
        let _state = PREEMPTED_STATE_LOCK.lock();
        let current = read_preempted_query_claim(self.identity.core_id);
        let event_still_published =
            PREEMPTED_RESERVATION[self.identity.core_id].load(Ordering::Acquire) == 0
                && PREEMPTED_RESERVED_PID[self.identity.core_id].load(Ordering::Acquire) == 0
                && PREEMPTED_TAKEN_PID[self.identity.core_id].load(Ordering::Acquire) == 0
                && PREEMPTED_TAKEN_TOKEN[self.identity.core_id].load(Ordering::Acquire) == 0
                && match preempted_identity_from_slots(
                    self.identity.core_id,
                    &PREEMPTED_PID[self.identity.core_id],
                    &PREEMPTED_PUBLISHED_TOKEN[self.identity.core_id],
                ) {
                    Ok(identity) => identity == Some(self.identity),
                    Err(_) => selected_dispatch_fail_stop(),
                };
        let restored = crate::sched::preempt_event_core::rollback_preempt_event_query_claim(
            current,
            self.installed,
            self.previous,
            event_still_published,
        )
        .unwrap_or_else(|_| selected_dispatch_fail_stop());
        store_preempted_query_claim(self.identity.core_id, restored);
        self.armed = false;
    }
}

impl Drop for PreparedPreemptEventQueryV1 {
    fn drop(&mut self) {
        self.rollback_in_place();
    }
}

pub(crate) fn prepare_preempted_event_query(
    event: abi::sched::SchedPreemptEventV1,
    authority: &PreemptEventConsumerAuthorityV1,
) -> Result<PreparedPreemptEventQueryV1, isize> {
    let consumer_pid = authority.consumer_pid;
    if !event.is_ack_request() || consumer_pid == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let core_id = usize::try_from(event.core_id).map_err(|_| -abi::errno::EINVAL)?;
    if core_id >= MAX_CORES {
        return Err(-abi::errno::EINVAL);
    }
    if !authority.matches(core_id, consumer_pid) {
        return Err(-abi::errno::EPERM);
    }
    let identity = PreemptedIdentityV1 {
        core_id,
        pid: event.pid,
        token: event.token,
    };
    let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
    if PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_TAKEN_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_TAKEN_TOKEN[core_id].load(Ordering::Acquire) != 0
    {
        return Err(-abi::errno::EBUSY);
    }
    match preempted_identity_from_slots(
        core_id,
        &PREEMPTED_PID[core_id],
        &PREEMPTED_PUBLISHED_TOKEN[core_id],
    ) {
        Ok(Some(current)) if current == identity => {}
        Ok(_) => return Err(-abi::errno::EAGAIN),
        Err(_) => selected_dispatch_fail_stop(),
    }
    let current_claim = read_preempted_query_claim(core_id);
    let claim = crate::sched::preempt_event_core::acquire_preempt_event_query_claim(
        current_claim,
        event,
        consumer_pid,
    )
    .map_err(|error| match error {
        crate::sched::preempt_event_core::PreemptEventClaimErrorV1::ForeignOwner => {
            -abi::errno::EBUSY
        }
        _ => -abi::errno::EINVAL,
    })?;
    store_preempted_query_claim(core_id, claim);
    Ok(PreparedPreemptEventQueryV1 {
        identity,
        previous: current_claim,
        installed: claim,
        armed: true,
    })
}

pub(crate) fn ack_preempted_event(
    event: abi::sched::SchedPreemptEventV1,
    authority: &PreemptEventConsumerAuthorityV1,
) -> Result<(), isize> {
    let consumer_pid = authority.consumer_pid;
    if !event.is_ack_request() || consumer_pid == 0 {
        return Err(-abi::errno::EINVAL);
    }
    let core_id = usize::try_from(event.core_id).map_err(|_| -abi::errno::EINVAL)?;
    if core_id >= MAX_CORES {
        return Err(-abi::errno::EINVAL);
    }
    if !authority.matches(core_id, consumer_pid) {
        return Err(-abi::errno::EPERM);
    }
    let identity = PreemptedIdentityV1 {
        core_id,
        pid: event.pid,
        token: event.token,
    };
    let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
    if PREEMPTED_RESERVATION[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_RESERVED_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_TAKEN_PID[core_id].load(Ordering::Acquire) != 0
        || PREEMPTED_TAKEN_TOKEN[core_id].load(Ordering::Acquire) != 0
    {
        return Err(-abi::errno::EBUSY);
    }
    let claim = read_preempted_query_claim(core_id);
    if crate::sched::preempt_event_core::validate_preempt_event_ack_claim(
        claim,
        event,
        consumer_pid,
    )
    .is_err()
    {
        return Err(-abi::errno::EPERM);
    }
    match ack_preempted_published_identity_exact(
        identity,
        &PREEMPTED_PID[core_id],
        &PREEMPTED_PUBLISHED_TOKEN[core_id],
    ) {
        Ok(()) => {
            clear_preempted_query_claim(core_id);
            Ok(())
        }
        Err(PreemptedStateTransitionErrorV1::IdentityMismatch)
        | Err(PreemptedStateTransitionErrorV1::TakenBusy) => Err(-abi::errno::EAGAIN),
        Err(PreemptedStateTransitionErrorV1::IncompleteIdentity) => selected_dispatch_fail_stop(),
    }
}

/// A slice that expired with no other dispatchable PID starts again from
/// `now_tick`. The elapsed part is charged exactly as a switch would charge
/// it, so run totals and reservations are unchanged; only the next expiry
/// moves. Without this, every later tick repeats the same empty selection.
pub(crate) fn restart_timeslice_without_successor(pid: u32, core_id: usize, now_tick: u64) {
    let Some(operation) = begin_pid_state_operation(pid) else {
        return;
    };
    let index = operation.index;
    let last = PID_LAST_RUN_TICK[index].load(Ordering::Acquire);
    if last == 0 || now_tick <= last {
        return;
    }
    let delta = now_tick - last;
    PID_TICKS[index].fetch_add(delta, Ordering::AcqRel);
    PID_LAST_RUN_TICK[index].store(now_tick, Ordering::Release);
    crate::sched::reservation::account_run_ticks(pid, core_id, delta);
}

/// The counter every core reads in place, also under a hypervisor. No barrier:
/// a few cycles of reordering do not change an accounting interval.
#[inline(always)]
fn cpu_time_counter() -> u64 {
    let now: u64;
    unsafe {
        core::arch::asm!("mrs {now}, cntvct_el0", now = out(reg) now, options(nomem, nostack, preserves_flags));
    }
    now
}

#[inline]
fn charge_cpu_time(pid: u32, elapsed: u64) {
    let index = crate::proc::pid_index(pid);
    // A slot that was retired or reused meanwhile never inherits the charge.
    if pid != 0
        && elapsed != 0
        && index < PID_CPU_TIME.len()
        && PID_STATE_OWNER[index].load(Ordering::Relaxed) == pid
    {
        PID_CPU_TIME[index].fetch_add(elapsed, Ordering::Relaxed);
    }
}

/// This core's current process changed: the interval so far belongs to the
/// predecessor, the next one to the successor. Interrupts are masked.
pub(crate) fn account_current_change(core: usize, previous: u32, next: u32) {
    let Some(charge) = CORE_CPU_CHARGE.get(core) else {
        return;
    };
    let now = cpu_time_counter();
    charge_cpu_time(previous, charge.pause(now));
    if next != 0 {
        charge.resume(now);
    }
}

/// The current process of this core starts a wait window. Its time stops here.
pub(crate) fn pause_cpu_time() {
    let core = current_core_id();
    if let Some(charge) = CORE_CPU_CHARGE.get(core) {
        let elapsed = charge.pause(cpu_time_counter());
        charge_cpu_time(
            crate::proc::current_pid_for_core(core).unwrap_or(0),
            elapsed,
        );
    }
}

/// End of the wait window: whoever is current now is executing again. A core
/// without a current process stays idle.
pub(crate) fn resume_cpu_time() {
    let core = current_core_id();
    if let Some(charge) = CORE_CPU_CHARGE.get(core)
        && crate::proc::current_pid_for_core(core).is_some()
    {
        charge.resume(cpu_time_counter());
    }
}

/// Periodic mark, so that a process which never enters the Kernel is still
/// accounted to within one timer period.
pub(crate) fn mark_cpu_time(core: usize) {
    if let Some(charge) = CORE_CPU_CHARGE.get(core) {
        let elapsed = charge.mark(cpu_time_counter());
        charge_cpu_time(
            crate::proc::current_pid_for_core(core).unwrap_or(0),
            elapsed,
        );
    }
}

/// The process this core executes at this moment; None while it waits or idles.
pub(crate) fn executing_pid_for_core(core: usize) -> Option<u32> {
    if !CORE_CPU_CHARGE.get(core)?.executing() {
        return None;
    }
    crate::proc::current_pid_for_core(core)
}

/// Executed milliseconds of a live PID, the unit of `ProcStatEntryV1`.
pub(crate) fn pid_cpu_millis(pid: u32) -> Option<u64> {
    let operation = begin_pid_state_operation(pid)?;
    let units = PID_CPU_TIME[operation.index].load(Ordering::Relaxed);
    crate::arch::aarch64::timer::counter_units_to_millis(units)
}

/// Executed nanoseconds of a live PID (its CPU-time clock).
pub(crate) fn pid_cpu_nanos(pid: u32) -> Option<u64> {
    let operation = begin_pid_state_operation(pid)?;
    let units = PID_CPU_TIME[operation.index].load(Ordering::Relaxed);
    let frequency = u128::from(crate::arch::aarch64::timer::read_cntfrq().max(1));
    Some((u128::from(units) * 1_000_000_000 / frequency).min(u128::from(u64::MAX)) as u64)
}

/// Executed nanoseconds of the live PIDs sharing `pid`'s address space: its
/// threads (and a vfork child while it borrows the space).
pub(crate) fn address_space_cpu_nanos(pid: u32) -> u64 {
    let owner = crate::memory::proc_mem::shared_vm_owner_for_pid(pid);
    PID_STATE_OWNER
        .iter()
        .map(|slot| slot.load(Ordering::Acquire))
        .filter(|member| {
            *member != 0 && crate::memory::proc_mem::shared_vm_owner_for_pid(*member) == owner
        })
        .fold(0u64, |sum, member| {
            sum.saturating_add(pid_cpu_nanos(member).unwrap_or(0))
        })
}

pub fn pid_runtime_stats(pid: u32) -> Option<ProcRuntimeStats> {
    let operation = begin_pid_state_operation(pid)?;
    let idx = operation.index;
    let ticks_total = PID_TICKS[idx].load(Ordering::Relaxed);
    let last_run_tick = PID_LAST_RUN_TICK[idx].load(Ordering::Acquire);
    Some(ProcRuntimeStats {
        ticks_total,
        last_run_tick,
    })
}

pub fn clear_pid_stats(pid: u32) {
    let idx = crate::proc::pid_index(pid);
    if idx >= PID_TICKS.len() {
        return;
    }
    let mut queue = RUN_QUEUE.lock();
    if run_queue_core::close_idle_pid_phase(
        &PID_STATE_OWNER[idx],
        &PID_STATE_PHASE[idx],
        &PID_ACTIVE_OPERATIONS[idx],
        pid,
        PID_STATE_ACTIVE,
        PID_STATE_COMMITTING,
    )
    .is_err()
    {
        return;
    }
    if PID_ACTIVE_OPERATIONS[idx].load(Ordering::Acquire) != 0 {
        PID_STATE_PHASE[idx].store(PID_STATE_ACTIVE, Ordering::Release);
        return;
    }
    match crate::sched::config::release_generation(pid) {
        crate::sched::config::GenerationReleaseOutcomeV1::Released => {}
        crate::sched::config::GenerationReleaseOutcomeV1::Pending { .. } => {
            PID_STATE_PHASE[idx].store(PID_STATE_ACTIVE, Ordering::Release);
            return;
        }
        crate::sched::config::GenerationReleaseOutcomeV1::Rejected => {
            pid_state_terminal_fail_stop();
        }
    }
    queue.retain(|queued| *queued != pid);
    PID_TICKS[idx].store(0, Ordering::Release);
    PID_CPU_TIME[idx].store(0, Ordering::Release);
    PID_LAST_RUN_TICK[idx].store(0, Ordering::Release);
    let _ = release_run_queue_owner_exact(&RUN_QUEUE_OWNER[idx], pid);
    let _ = PENDING_WAKE[idx].compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire);
    let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
    for (core_id, slot) in PREEMPTED_PID.iter().enumerate() {
        let taken = preempted_identity_from_slots(
            core_id,
            &PREEMPTED_TAKEN_PID[core_id],
            &PREEMPTED_TAKEN_TOKEN[core_id],
        )
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
        if taken.is_some_and(|identity| identity.pid == pid) {
            pid_state_terminal_fail_stop();
        }
        let published = match observe_preempted_publication(
            core_id,
            slot,
            &PREEMPTED_PUBLISHED_TOKEN[core_id],
            &PREEMPTED_RESERVED_PID[core_id],
            &PREEMPTED_RESERVATION[core_id],
        )
        .unwrap_or_else(|_| pid_state_terminal_fail_stop())
        {
            PreemptedPublishedObservationV1::InFlight { reserved_pid, .. } => {
                if reserved_pid == pid {
                    pid_state_terminal_fail_stop();
                }
                continue;
            }
            PreemptedPublishedObservationV1::Stable(published) => published,
        };
        if let Some(identity) = published.filter(|identity| identity.pid == pid) {
            if PREEMPTED_PUBLISHED_TOKEN[core_id]
                .compare_exchange(identity.token, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
                || slot
                    .compare_exchange(identity.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                pid_state_terminal_fail_stop();
            }
        }
    }
    PID_STATE_PHASE[idx].store(PID_STATE_FREE, Ordering::Release);
    if !release_pid_state_owner_exact(&PID_STATE_OWNER[idx], pid) {
        pid_state_terminal_fail_stop();
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SchedGroupTerminalSealErrorV1 {
    InvalidPid { pid: u32 },
    WrongOwner { pid: u32, observed_pid: u32 },
    PhaseUnavailable { pid: u32, phase: u32 },
}

pub(crate) struct SchedGroupTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    config: crate::sched::config::ConfigGroupTerminalSealV1<CAPACITY>,
    queued_members: [bool; CAPACITY],
    preempted_restore: [Option<PreemptedIdentityV1>; MAX_CORES],
    armed: bool,
}

#[allow(
    dead_code,
    reason = "typed operation-drain retry is consumed by the upcoming TerminalCommitFrame connection"
)]
pub(crate) struct SchedGroupTerminalPendingV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    pending_pid: u32,
    active_operations: u32,
    /// The peer core still executing `pending_pid`; `None` for a drain wait.
    executing_core: Option<usize>,
}

pub(crate) enum SchedGroupTerminalArmOutcomeV1<const CAPACITY: usize> {
    Ready(SchedGroupTerminalSealV1<CAPACITY>),
    Pending(SchedGroupTerminalPendingV1<CAPACITY>),
}

#[allow(
    dead_code,
    reason = "typed operation-drain retry is consumed by the upcoming TerminalCommitFrame connection"
)]
impl<const CAPACITY: usize> SchedGroupTerminalPendingV1<CAPACITY> {
    pub(crate) fn abort(self) {}
}

impl<const CAPACITY: usize> SchedGroupTerminalSealV1<CAPACITY> {
    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        let mut restored_pending_groups = 0;
        for (member_index, pid) in self.members.as_slice().iter().copied().enumerate() {
            let pending = &PENDING_WAKE[crate::proc::pid_index(pid)];
            let observed = pending.load(Ordering::Acquire);
            if observed != 0 && observed != pid {
                pid_state_terminal_fail_stop();
            }
            if self.queued_members[member_index] && observed == 0 {
                pending.store(pid, Ordering::Release);
            }
            if self.queued_members[member_index] || observed == pid {
                restored_pending_groups |=
                    run_queue_core::PendingWakeGroups::group(crate::proc::pid_index(pid));
            }
        }
        {
            let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
            let mut core = 0;
            while core < MAX_CORES {
                if let Some(restore) = self.preempted_restore[core] {
                    if restore.core_id != core || restore.pid == 0 || restore.token == 0 {
                        pid_state_terminal_fail_stop();
                    }
                    let taken = preempted_identity_from_slots(
                        core,
                        &PREEMPTED_TAKEN_PID[core],
                        &PREEMPTED_TAKEN_TOKEN[core],
                    )
                    .unwrap_or_else(|_| pid_state_terminal_fail_stop());
                    let (reservation_conflict, observed) = match observe_preempted_publication(
                        core,
                        &PREEMPTED_PID[core],
                        &PREEMPTED_PUBLISHED_TOKEN[core],
                        &PREEMPTED_RESERVED_PID[core],
                        &PREEMPTED_RESERVATION[core],
                    )
                    .unwrap_or_else(|_| pid_state_terminal_fail_stop())
                    {
                        PreemptedPublishedObservationV1::InFlight { reserved_pid, .. } => {
                            if reserved_pid == restore.pid {
                                pid_state_terminal_fail_stop();
                            }
                            (true, None)
                        }
                        PreemptedPublishedObservationV1::Stable(observed) => (false, observed),
                    };
                    if !reservation_conflict && observed.is_none() && taken.is_none() {
                        PREEMPTED_PID[core].store(restore.pid, Ordering::Release);
                        PREEMPTED_PUBLISHED_TOKEN[core].store(restore.token, Ordering::Release);
                    } else if reservation_conflict || observed != Some(restore) || taken.is_some() {
                        ensure_terminal_restore_run_queue_owner_exact(restore.pid);
                        let pending = &PENDING_WAKE[crate::proc::pid_index(restore.pid)];
                        match pending.compare_exchange(
                            0,
                            restore.pid,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        ) {
                            Ok(_) => {}
                            Err(current) if current == restore.pid => {}
                            Err(_) => pid_state_terminal_fail_stop(),
                        }
                        restored_pending_groups |= run_queue_core::PendingWakeGroups::group(
                            crate::proc::pid_index(restore.pid),
                        );
                    }
                }
                core += 1;
            }
        }
        self.config.abort_in_place();
        let members = self.members.as_slice();
        let mut cursor = members.len();
        while cursor != 0 {
            cursor -= 1;
            let pid = members[cursor];
            let index = crate::proc::pid_index(pid);
            if PID_STATE_PHASE[index]
                .compare_exchange(
                    PID_STATE_COMMITTING,
                    PID_STATE_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                pid_state_terminal_fail_stop();
            }
        }
        let restored_pending = PENDING_WAKE_GROUPS.mark(restored_pending_groups);
        if restored_pending {
            PENDING_WAKE_ANY.store(true, Ordering::Release);
        }
        self.armed = false;
    }

    /// Consume the pre-frontier commit-armed custody. The execution terminal
    /// CAS must happen before this method. This suffix does not wait, allocate,
    /// lock, touch VecDeque, look up ProcTable state, validate an owner, branch
    /// on a CAS, or expose a rollback edge.
    pub(crate) fn commit_infallible(mut self) {
        self.config.commit_infallible();
        for pid in self.members.as_slice() {
            let index = crate::proc::pid_index(*pid);
            PID_TICKS[index].store(0, Ordering::Release);
            PID_CPU_TIME[index].store(0, Ordering::Release);
            PID_LAST_RUN_TICK[index].store(0, Ordering::Release);
            RUN_QUEUE_OWNER[index].store(0, Ordering::Release);
            PENDING_WAKE[index].store(0, Ordering::Release);
        }
        for pid in self.members.as_slice() {
            let index = crate::proc::pid_index(*pid);
            PID_STATE_PHASE[index].store(PID_STATE_FREE, Ordering::Release);
            PID_STATE_OWNER[index].store(0, Ordering::Release);
        }
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for SchedGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

pub(crate) fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<SchedGroupTerminalArmOutcomeV1<CAPACITY>, SchedGroupTerminalSealErrorV1> {
    let mut queue = RUN_QUEUE.lock();
    let exact_members = members.as_slice();
    for pid in exact_members.iter().copied() {
        let index = crate::proc::pid_index(pid);
        if pid == 0 || index >= PID_STATE_OWNER.len() {
            return Err(SchedGroupTerminalSealErrorV1::InvalidPid { pid });
        }
        let observed_pid = PID_STATE_OWNER[index].load(Ordering::Acquire);
        if observed_pid != pid {
            return Err(SchedGroupTerminalSealErrorV1::WrongOwner { pid, observed_pid });
        }
        let phase = PID_STATE_PHASE[index].load(Ordering::Acquire);
        if phase != PID_STATE_ACTIVE {
            return Err(SchedGroupTerminalSealErrorV1::PhaseUnavailable { pid, phase });
        }
    }
    for (armed, pid) in exact_members.iter().copied().enumerate() {
        let index = crate::proc::pid_index(pid);
        if let Err(error) = run_queue_core::close_idle_pid_phase(
            &PID_STATE_OWNER[index],
            &PID_STATE_PHASE[index],
            &PID_ACTIVE_OPERATIONS[index],
            pid,
            PID_STATE_ACTIVE,
            PID_STATE_COMMITTING,
        ) {
            rollback_pid_state_terminal_prefix(exact_members, armed);
            return match error {
                run_queue_core::PidPhaseCloseError::InFlight(active_operations) => Ok(
                    SchedGroupTerminalArmOutcomeV1::Pending(SchedGroupTerminalPendingV1 {
                        members,
                        pending_pid: pid,
                        active_operations,
                        executing_core: None,
                    }),
                ),
                run_queue_core::PidPhaseCloseError::WrongOwner(observed_pid) => {
                    Err(SchedGroupTerminalSealErrorV1::WrongOwner { pid, observed_pid })
                }
                run_queue_core::PidPhaseCloseError::PhaseUnavailable(phase) => {
                    Err(SchedGroupTerminalSealErrorV1::PhaseUnavailable { pid, phase })
                }
            };
        }
    }
    // Failed new admissions can briefly own a count before observing the
    // closed phase. Preserve the terminal drain before inspecting peer cores.
    for pid in exact_members {
        let index = crate::proc::pid_index(*pid);
        if PID_STATE_OWNER[index].load(Ordering::Acquire) != *pid
            || PID_STATE_PHASE[index].load(Ordering::Acquire) != PID_STATE_COMMITTING
        {
            pid_state_terminal_fail_stop();
        }
        let active_operations = run_queue_core::pid_operation_count(
            PID_ACTIVE_OPERATIONS[index].load(Ordering::Acquire),
        );
        if active_operations != 0 {
            rollback_pid_state_terminal_prefix(exact_members, exact_members.len());
            return Ok(SchedGroupTerminalArmOutcomeV1::Pending(
                SchedGroupTerminalPendingV1 {
                    members,
                    pending_pid: *pid,
                    active_operations,
                    executing_core: None,
                },
            ));
        }
    }
    // A peer core whose current PID is a member still owns that member's
    // live trap frame, TTBR0 and EL0 return frontier. Sealing it would deny
    // that core the PID operation it needs to switch away, and committing
    // would leave its return frontier naming a retired identity. COMMITTING
    // and the zero operation drain above exclude a new dispatch, so a member
    // absent from every peer here cannot become current later. Only the
    // sealing core's own exiting caller is exempt.
    if let Some((pid, core)) = run_queue_core::first_member_executing_on_peer_core(
        exact_members,
        current_core_id(),
        MAX_CORES,
        crate::proc::current_pid_for_core,
    ) {
        rollback_pid_state_terminal_prefix(exact_members, exact_members.len());
        return Ok(SchedGroupTerminalArmOutcomeV1::Pending(
            SchedGroupTerminalPendingV1 {
                members,
                pending_pid: pid,
                active_operations: 0,
                executing_core: Some(core),
            },
        ));
    }
    let config = match crate::sched::config::arm_group_terminal_seal(members) {
        Ok(config) => config,
        Err(crate::sched::config::ConfigTerminalSealErrorV1::ActiveOperationsPending {
            pid,
            count,
        }) => {
            rollback_pid_state_terminal_prefix(exact_members, exact_members.len());
            return Ok(SchedGroupTerminalArmOutcomeV1::Pending(
                SchedGroupTerminalPendingV1 {
                    members,
                    pending_pid: pid,
                    active_operations: count,
                    executing_core: None,
                },
            ));
        }
        Err(_) => pid_state_terminal_fail_stop(),
    };
    let mut queued_members = [false; CAPACITY];
    for (member_index, pid) in exact_members.iter().copied().enumerate() {
        let queued_count = queue.iter().filter(|queued| **queued == pid).count();
        if queued_count > 1 {
            pid_state_terminal_fail_stop();
        }
        queued_members[member_index] = queued_count == 1;
        let index = crate::proc::pid_index(pid);
        let queue_owner = RUN_QUEUE_OWNER[index].load(Ordering::Acquire);
        let pending = PENDING_WAKE[index].load(Ordering::Acquire);
        let has_published_queue_state = queued_members[member_index] || pending == pid;
        if (pending != 0 && pending != pid)
            || (has_published_queue_state && queue_owner != pid)
            || (!has_published_queue_state && queue_owner != 0)
        {
            pid_state_terminal_fail_stop();
        }
    }
    queue.retain(|queued| !members.contains(*queued));
    drop(queue);

    let _preempted_writer = PREEMPTED_STATE_LOCK.lock();
    let mut preempted_restore = [None; MAX_CORES];
    let mut core = 0;
    while core < MAX_CORES {
        let taken = preempted_identity_from_slots(
            core,
            &PREEMPTED_TAKEN_PID[core],
            &PREEMPTED_TAKEN_TOKEN[core],
        )
        .unwrap_or_else(|_| pid_state_terminal_fail_stop());
        if taken.is_some_and(|identity| members.contains(identity.pid)) {
            // A typed take owns a PID-state operation, so reaching this point
            // with an exact member still taken would violate the operation
            // drain that precedes the preempted-state seal.
            pid_state_terminal_fail_stop();
        }
        let published = match observe_preempted_publication(
            core,
            &PREEMPTED_PID[core],
            &PREEMPTED_PUBLISHED_TOKEN[core],
            &PREEMPTED_RESERVED_PID[core],
            &PREEMPTED_RESERVATION[core],
        )
        .unwrap_or_else(|_| pid_state_terminal_fail_stop())
        {
            PreemptedPublishedObservationV1::InFlight { reserved_pid, .. } => {
                if members.contains(reserved_pid) {
                    pid_state_terminal_fail_stop();
                }
                core += 1;
                continue;
            }
            PreemptedPublishedObservationV1::Stable(published) => published,
        };
        if let Some(identity) = published.filter(|identity| members.contains(identity.pid)) {
            preempted_restore[core] = Some(identity);
            if PREEMPTED_PUBLISHED_TOKEN[core]
                .compare_exchange(identity.token, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
                || PREEMPTED_PID[core]
                    .compare_exchange(identity.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
            {
                pid_state_terminal_fail_stop();
            }
        }
        core += 1;
    }
    drop(_preempted_writer);
    Ok(SchedGroupTerminalArmOutcomeV1::Ready(
        SchedGroupTerminalSealV1 {
            members,
            config,
            queued_members,
            preempted_restore,
            armed: true,
        },
    ))
}

fn rollback_pid_state_terminal_prefix(members: &[u32], armed: usize) {
    let mut cursor = armed;
    while cursor != 0 {
        cursor -= 1;
        let index = crate::proc::pid_index(members[cursor]);
        if PID_STATE_PHASE[index]
            .compare_exchange(
                PID_STATE_COMMITTING,
                PID_STATE_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            pid_state_terminal_fail_stop();
        }
    }
}

#[track_caller]
fn pid_state_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("scheduler terminal invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::PidStateTerminal,
        &[],
    );
}

#[track_caller]
fn selected_dispatch_fail_stop() -> ! {
    #[cfg(test)]
    panic!("selected dispatch custody invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::SchedStopReason::SelectedDispatch,
        &[],
    );
}

fn drain_pending_wake_locked(q: &mut VecDeque<u32>) {
    if !PENDING_WAKE_ANY.swap(false, Ordering::AcqRel) {
        return;
    }
    PENDING_WAKE_GROUPS.visit(|range| {
        let mut retry = false;
        for idx in range {
            let pending = &PENDING_WAKE[idx];
            let pending_pid = pending.load(Ordering::Acquire);
            if pending_pid == 0 {
                continue;
            }
            if !mark_pid_active(pending_pid) {
                retry = true;
                continue;
            }
            if pending
                .compare_exchange(pending_pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                retry = true;
                continue;
            }
            let active_pid = crate::proc::try_active_pid_for_index(idx);
            if crate::sched::execution_retirement_core::exact_pending_wake_is_current(
                pending_pid,
                active_pid,
            ) && run_queue_owner_is_exact(&RUN_QUEUE_OWNER[idx], pending_pid)
            {
                let placement = woken_run_queue_placement(idx, pending_pid);
                run_queue_core::publish_woken_run_queue_entry(q, pending_pid, placement);
                trace_runq_event(
                    "wake-drain",
                    pending_pid,
                    "pending",
                    current_core_id(),
                    q.len(),
                );
            } else {
                let _ = release_run_queue_owner_exact(&RUN_QUEUE_OWNER[idx], pending_pid);
                trace_runq_event(
                    "wake-drop",
                    pending_pid,
                    "pending_stale_generation",
                    current_core_id(),
                    q.len(),
                );
            }
        }
        // An inactive generation remains pending until the next publication,
        // just as in the full scan. Retaining its group does not wake the queue.
        retry
    });
}

pub fn current_core_id() -> usize {
    let core_id = crate::arch::aarch64::cpu::current_core_id();
    if core_id >= MAX_CORES {
        selected_dispatch_fail_stop();
    }
    core_id
}

pub fn config_set(pid: u32, req: &ProcSchedConfigV1) -> Result<(), ConfigError> {
    crate::sched::config::set_config(pid, req)
}

pub fn config_get(pid: u32, out: &mut ProcSchedConfigV1) -> Result<(), ConfigError> {
    crate::sched::config::get_config(pid, out)
}

pub fn affinity_set(pid: u32, req: &ProcSchedAffinityV1) -> Result<(), ConfigError> {
    crate::sched::config::set_affinity(pid, req)
}

pub fn affinity_get(pid: u32, out: &mut ProcSchedAffinityV1) -> Result<(), ConfigError> {
    crate::sched::config::get_affinity(pid, out)
}

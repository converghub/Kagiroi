//! 最小スケジューラライブラリ (L5-5 任意)
//!
//! 目的:
//! - ユーザランドでシンプルなスケジューリング方針を切替可能にする
//! - カーネルは `exo_yield_to(pid)` のみ提供し、方針は本ライブラリが決定
//!
//! 設計方針:
//! - 動的確保せず固定長配列で管理 (no_std)
//! - 単一スレッド前提のため、内部可変は `unsafe` な `static mut` を使用

use core::cmp::Ordering;
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};

use libos_common::scheduler::{self, ProcSchedPolicyV1};

#[cfg(any(
    target_os = "linux",
    target_os = "none",
    target_os = "windows",
    all(target_arch = "wasm32", target_os = "unknown")
))]
use kagiroi_compat_rt as host;

#[cfg(target_os = "macos")]
mod host {
    use libos_common::{Error, Result};

    pub fn sys_sched_set_next(_core_id: usize, _pid: u32) -> Result<()> {
        Err(Error::IOError)
    }
}

#[cfg(not(test))]
use libos_common::query_telemetry as libos_query_telemetry;
use spin::Mutex;

/// 管理できる最大タスク数（各コアあたり）
const MAX_TASKS: usize = 32;
/// 想定最大コア数（後で検出可能にするが、まずは固定上限）
const MAX_CORES: usize = 8;

/// LibOS が管理できる最大コア数（HUD 用などに公開）
pub const MAX_CORES_SUPPORTED: usize = MAX_CORES;
/// 1 コアの runqueue に保持できるタスク数
pub const MAX_TASKS_PER_CORE: usize = MAX_TASKS;

/// スケジューリング方針
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Policy {
    /// 単純ラウンドロビン
    RoundRobin,
    /// niceness に基づく重み付きラウンドロビン (大きい値ほど多く選ばれる)
    Weighted,
}

pub const SCHED_DIFF_RING_CAPACITY: usize = 64;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SchedDiffKind {
    Add,
    Update,
    Remove,
    Policy,
    Mailbox,
    Preempt,
    Migrate,
}

impl SchedDiffKind {
    pub const fn label(self) -> &'static str {
        match self {
            SchedDiffKind::Add => "add",
            SchedDiffKind::Update => "update",
            SchedDiffKind::Remove => "remove",
            SchedDiffKind::Policy => "policy",
            SchedDiffKind::Mailbox => "mailbox",
            SchedDiffKind::Preempt => "preempt",
            SchedDiffKind::Migrate => "migrate",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SchedDiffEntry {
    pub seq: u64,
    pub kind: SchedDiffKind,
    pub core: u8,
    pub pid: u32,
    pub nice: u8,
    pub policy: Policy,
    pub next_hint: Option<u32>,
    pub affinity_mask: u64,
    pub active_len: u8,
}

impl Default for SchedDiffEntry {
    fn default() -> Self {
        SCHED_DIFF_ENTRY_EMPTY
    }
}

const SCHED_DIFF_ENTRY_EMPTY: SchedDiffEntry = SchedDiffEntry {
    seq: 0,
    kind: SchedDiffKind::Add,
    core: u8::MAX,
    pid: 0,
    nice: 0,
    policy: Policy::RoundRobin,
    next_hint: None,
    affinity_mask: 0,
    active_len: 0,
};

struct SchedDiffRing {
    entries: [SchedDiffEntry; SCHED_DIFF_RING_CAPACITY],
    head: usize,
    tail: usize,
}

impl SchedDiffRing {
    const fn new() -> Self {
        Self {
            entries: [SCHED_DIFF_ENTRY_EMPTY; SCHED_DIFF_RING_CAPACITY],
            head: 0,
            tail: 0,
        }
    }

    fn push(&mut self, entry: SchedDiffEntry) {
        self.entries[self.head] = entry;
        self.head = (self.head + 1) % SCHED_DIFF_RING_CAPACITY;
        if self.head == self.tail {
            self.tail = (self.tail + 1) % SCHED_DIFF_RING_CAPACITY;
        }
    }

    fn drain_into(&mut self, out: &mut [SchedDiffEntry]) -> usize {
        let mut count = 0usize;
        while count < out.len() && self.tail != self.head {
            out[count] = self.entries[self.tail];
            self.tail = (self.tail + 1) % SCHED_DIFF_RING_CAPACITY;
            count += 1;
        }
        count
    }
}

static SCHED_DIFF_RING: Mutex<SchedDiffRing> = Mutex::new(SchedDiffRing::new());
static SCHED_DIFF_SEQ: AtomicU64 = AtomicU64::new(1);
static STAGED_TASK_EPOCH: AtomicU64 = AtomicU64::new(1);
static PREEMPT_EVENT_APPLIED_TOKEN: [AtomicU64; MAX_CORES] =
    [const { AtomicU64::new(0) }; MAX_CORES];
static PREEMPT_EVENT_APPLIED_PID: [core::sync::atomic::AtomicU32; MAX_CORES] =
    [const { core::sync::atomic::AtomicU32::new(0) }; MAX_CORES];
pub const SCHED_DIFF_MAX_BATCH: usize = SCHED_DIFF_RING_CAPACITY;

fn record_diff(mut entry: SchedDiffEntry) {
    entry.seq = SCHED_DIFF_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
    let mut ring = SCHED_DIFF_RING.lock();
    ring.push(entry);
}

fn alive_len(core: usize) -> usize {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        let mut count = 0usize;
        for entry in &ENTRIES[c][..LEN[c]] {
            if entry.alive {
                count += 1;
            }
        }
        count
    }
}

fn log_runqueue_diff(kind: SchedDiffKind, core: Option<usize>, pid: u32, nice: u8) {
    let (policy, next_hint, active_len) = core
        .map(|c| {
            let idx = c.min(MAX_CORES - 1);
            let policy = unsafe { POLICY_KIND[idx] };
            let next = peek_next_pid_core(idx);
            let active = alive_len(idx);
            (policy, next, active)
        })
        .unwrap_or((Policy::RoundRobin, None, 0));
    let affinity = if pid != 0 {
        unsafe { affinity_mask_for_pid(pid) }
    } else {
        0
    };
    let entry = SchedDiffEntry {
        seq: 0,
        kind,
        core: core.map(|c| c as u8).unwrap_or(u8::MAX),
        pid,
        nice,
        policy,
        next_hint,
        affinity_mask: affinity,
        active_len: active_len.min(u8::MAX as usize) as u8,
    };
    record_diff(entry);
}

pub fn drain_diff_entries(out: &mut [SchedDiffEntry]) -> usize {
    let mut ring = SCHED_DIFF_RING.lock();
    ring.drain_into(out)
}

pub trait SchedulerPolicy {
    fn name(&self) -> &'static str;
    fn choose_next(&self, core: usize) -> Option<u32>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SchedulerTelemetry {
    pub version: u32,
    pub quantum_preempts: u64,
    pub scheduler_ticks: u64,
    pub user_page_faults: u64,
    pub last_user_page_fault_addr: u64,
    pub last_user_page_fault_code: u32,
    pub last_user_page_fault_pid: u32,
}

#[cfg(not(test))]
pub fn telemetry_snapshot() -> Option<SchedulerTelemetry> {
    libos_query_telemetry().ok().map(|t| SchedulerTelemetry {
        version: t.version,
        quantum_preempts: t.quantum_preempts,
        scheduler_ticks: t.scheduler_ticks,
        user_page_faults: t.user_page_faults,
        last_user_page_fault_addr: t.last_user_page_fault_addr,
        last_user_page_fault_code: t.last_user_page_fault_code,
        last_user_page_fault_pid: t.last_user_page_fault_pid,
    })
}

#[cfg(test)]
pub fn telemetry_snapshot() -> Option<SchedulerTelemetry> {
    None
}

#[derive(Copy, Clone, Debug)]
struct Entry {
    pid: u32,
    nice: u8,   // 0..=10 程度を想定。0 は最低。
    budget: u8, // Weighted 用の残りクォンタム
    alive: bool,
    staged: bool,
    stage_epoch: u64,
}

impl Default for Entry {
    fn default() -> Self {
        Self {
            pid: 0,
            nice: 1,
            budget: 0,
            alive: false,
            staged: false,
            stage_epoch: 0,
        }
    }
}

/// グローバル状態 (単一スレッド前提)
// per-core runqueue
static mut ENTRIES: [[Entry; MAX_TASKS]; MAX_CORES] = [[Entry {
    pid: 0,
    nice: 1,
    budget: 0,
    alive: false,
    staged: false,
    stage_epoch: 0,
}; MAX_TASKS]; MAX_CORES];
static mut LEN: [usize; MAX_CORES] = [0; MAX_CORES];
/// Slots promised to live `TaskSlotReservationV1` owners that have no PID yet.
/// Every insertion counts them as occupied, so a reservation cannot be taken
/// back by a later publication.
static mut RESERVED: [usize; MAX_CORES] = [0; MAX_CORES];
static mut CUR: [usize; MAX_CORES] = [0; MAX_CORES];
static mut POLICY_KIND: [Policy; MAX_CORES] = [Policy::RoundRobin; MAX_CORES];
static mut POLICY_IMPL: [&'static dyn SchedulerPolicy; MAX_CORES] =
    [&ROUND_ROBIN_POLICY as &dyn SchedulerPolicy; MAX_CORES];

fn policy_to_abi(policy: Policy) -> ProcSchedPolicyV1 {
    match policy {
        Policy::RoundRobin => ProcSchedPolicyV1::RoundRobin,
        Policy::Weighted => ProcSchedPolicyV1::Weighted,
    }
}

unsafe fn affinity_mask_for_pid(pid: u32) -> u64 {
    unsafe {
        let mut mask = 0u64;
        for c in 0..MAX_CORES {
            for e in &ENTRIES[c][..LEN[c]] {
                if e.alive && e.pid == pid {
                    mask |= 1u64 << c;
                    break;
                }
            }
        }
        mask
    }
}

fn refresh_kernel_affinity(pid: u32) {
    let mask = unsafe { affinity_mask_for_pid(pid) };
    let effective = if mask == 0 {
        scheduler::get_affinity(Some(pid))
            .map(|aff| aff.mask)
            .unwrap_or_else(|_| scheduler::default_affinity_mask())
    } else {
        mask
    };
    let _ = scheduler::ensure_affinity_mask(Some(pid), effective);
}

fn push_kernel_config(pid: u32, policy: Policy, nice: u8) {
    let abi_policy = policy_to_abi(policy);
    let base_slice = nice.max(1) as u32;
    let _ = scheduler::ensure_config_policy(Some(pid), abi_policy, base_slice, nice as i16);
}

struct RoundRobinPolicy;
struct WeightedPolicy;

static ROUND_ROBIN_POLICY: RoundRobinPolicy = RoundRobinPolicy;
static WEIGHTED_POLICY: WeightedPolicy = WeightedPolicy;

impl SchedulerPolicy for RoundRobinPolicy {
    fn name(&self) -> &'static str {
        "round_robin"
    }

    fn choose_next(&self, core: usize) -> Option<u32> {
        unsafe { choose_round_robin(core) }
    }
}

impl SchedulerPolicy for WeightedPolicy {
    fn name(&self) -> &'static str {
        "weighted"
    }

    fn choose_next(&self, core: usize) -> Option<u32> {
        unsafe { choose_weighted(core) }
    }
}

/// すべての状態を初期化
pub fn reset() {
    unsafe {
        for c in 0..MAX_CORES {
            ENTRIES[c] = [Entry::default(); MAX_TASKS];
            LEN[c] = 0;
            RESERVED[c] = 0;
            CUR[c] = 0;
            POLICY_KIND[c] = Policy::RoundRobin;
            POLICY_IMPL[c] = &ROUND_ROBIN_POLICY;
        }
    }
}

#[cfg(test)]
fn reset_preempt_event_epoch_for_test() {
    for core in 0..MAX_CORES {
        PREEMPT_EVENT_APPLIED_PID[core].store(0, AtomicOrdering::Release);
        PREEMPT_EVENT_APPLIED_TOKEN[core].store(0, AtomicOrdering::Release);
    }
}

/// 既定コア(0)の方針を設定
pub fn set_policy(p: Policy) {
    unsafe {
        set_policy_impl(0, p);
        for e in &ENTRIES[0][..LEN[0]] {
            if e.alive {
                push_kernel_config(e.pid, p, e.nice);
            }
        }
    }
    log_runqueue_diff(SchedDiffKind::Policy, Some(0), 0, 0);
}

/// 指定コアの方針を設定
pub fn set_policy_core(core: usize, p: Policy) {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        set_policy_impl(c, p);
        for e in &ENTRIES[c][..LEN[c]] {
            if e.alive {
                push_kernel_config(e.pid, p, e.nice);
            }
        }
    }
    log_runqueue_diff(SchedDiffKind::Policy, Some(core.min(MAX_CORES - 1)), 0, 0);
}

pub fn register_policy_core(core: usize, policy: &'static dyn SchedulerPolicy) {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        POLICY_KIND[c] = Policy::RoundRobin;
        POLICY_IMPL[c] = policy;
    }
    log_runqueue_diff(SchedDiffKind::Policy, Some(core.min(MAX_CORES - 1)), 0, 0);
}

unsafe fn set_policy_impl(core: usize, policy: Policy) {
    unsafe {
        POLICY_KIND[core] = policy;
        POLICY_IMPL[core] = match policy {
            Policy::RoundRobin => &ROUND_ROBIN_POLICY,
            Policy::Weighted => &WEIGHTED_POLICY,
        };
    }
}

/// タスクを追加。既存 pid があれば上書き
pub fn add_task(pid: u32, nice: u8) -> Result<(), &'static str> {
    add_task_core(pid, nice, 0)
}

/// Runqueue that receives every staged task.
const STAGE_CORE: usize = 0;

/// Why no runqueue slot could be promised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSlotReserveErrorV1 {
    /// Every slot of the staging runqueue is published, staged or promised.
    TableFull {
        core: usize,
        occupied: usize,
        reserved: usize,
    },
    /// The private staging generation counter cannot advance.
    EpochExhausted,
}

impl TaskSlotReserveErrorV1 {
    pub const fn label(self) -> &'static str {
        match self {
            Self::TableFull { .. } => "task_table_full",
            Self::EpochExhausted => "staged_task_epoch_exhausted",
        }
    }
}

/// Why a promised slot could not become a staged task. Each case is an
/// invariant loss of the caller or of this table, never a capacity shortage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskSlotStageErrorV1 {
    InvalidPid,
    AlreadyRegistered,
    ReservationLost,
}

impl TaskSlotStageErrorV1 {
    pub const fn label(self) -> &'static str {
        match self {
            Self::InvalidPid => "invalid_pid",
            Self::AlreadyRegistered => "task_already_registered",
            Self::ReservationLost => "task_slot_reservation_lost",
        }
    }
}

/// Linear custody of one empty runqueue slot, taken before the Kernel creates
/// the process it is for. It names no PID and touches no Kernel state:
/// `stage_exact` turns it into the non-runnable `StagedTask` once the PID
/// exists, and Drop returns the slot.
#[must_use]
pub struct TaskSlotReservationV1 {
    core: usize,
    stage_epoch: u64,
    active: bool,
}

/// Promise one runqueue slot for a process that does not exist yet.
pub fn reserve_task_slot() -> Result<TaskSlotReservationV1, TaskSlotReserveErrorV1> {
    let core = STAGE_CORE;
    unsafe {
        let occupied = LEN[core];
        let reserved = RESERVED[core];
        if occupied.saturating_add(reserved) >= MAX_TASKS {
            return Err(TaskSlotReserveErrorV1::TableFull {
                core,
                occupied,
                reserved,
            });
        }
    }
    let stage_epoch = STAGED_TASK_EPOCH
        .fetch_update(AtomicOrdering::AcqRel, AtomicOrdering::Acquire, |current| {
            current.checked_add(1)
        })
        .map_err(|_| TaskSlotReserveErrorV1::EpochExhausted)?;
    unsafe {
        RESERVED[core] += 1;
    }
    Ok(TaskSlotReservationV1 {
        core,
        stage_epoch,
        active: true,
    })
}

impl TaskSlotReservationV1 {
    /// Bind the promised slot to `pid` as a non-runnable entry. A failure
    /// drops this reservation, which returns the slot.
    pub fn stage_exact(mut self, pid: u32, nice: u8) -> Result<StagedTask, TaskSlotStageErrorV1> {
        if pid == 0 {
            return Err(TaskSlotStageErrorV1::InvalidPid);
        }
        if task_is_registered_exact(pid) {
            // Staging is linear admission custody, not an update operation.
            // Replacing an existing live/staged entry would let the old
            // `StagedTask` Drop remove or overwrite newer scheduler state.
            return Err(TaskSlotStageErrorV1::AlreadyRegistered);
        }
        let core = self.core;
        unsafe {
            if RESERVED[core] == 0 || LEN[core] >= MAX_TASKS {
                return Err(TaskSlotStageErrorV1::ReservationLost);
            }
            let nice = nice.max(1);
            ENTRIES[core][LEN[core]] = Entry {
                pid,
                nice,
                budget: nice,
                alive: false,
                staged: true,
                stage_epoch: self.stage_epoch,
            };
            LEN[core] += 1;
            RESERVED[core] -= 1;
        }
        self.active = false;
        Ok(StagedTask {
            pid,
            stage_epoch: self.stage_epoch,
            active: true,
        })
    }
}

impl Drop for TaskSlotReservationV1 {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            unsafe {
                RESERVED[self.core] = RESERVED[self.core].saturating_sub(1);
            }
        }
    }
}

/// Token proving that a non-runnable runqueue slot was reserved.
#[must_use]
pub struct StagedTask {
    pid: u32,
    stage_epoch: u64,
    active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StagedTaskIdentityV1 {
    pub pid: u32,
    pub stage_epoch: u64,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StagedTaskPublishedReceiptV1 {
    pid: u32,
    stage_epoch: u64,
}

impl StagedTaskPublishedReceiptV1 {
    pub fn identity(&self) -> StagedTaskIdentityV1 {
        StagedTaskIdentityV1 {
            pid: self.pid,
            stage_epoch: self.stage_epoch,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StagedTaskPublishErrorV1 {
    MissingExactStage(StagedTaskIdentityV1),
}

impl StagedTask {
    pub fn identity(&self) -> StagedTaskIdentityV1 {
        StagedTaskIdentityV1 {
            pid: self.pid,
            stage_epoch: self.stage_epoch,
        }
    }

    /// Publish the pre-reserved slot. No allocation or fallible syscall occurs
    /// before the entry becomes runnable; missing state is an internal
    /// invariant violation and therefore fails closed.
    pub fn publish_exact(
        mut self,
    ) -> Result<StagedTaskPublishedReceiptV1, StagedTaskPublishErrorV1> {
        self.publish_exact_retained()
    }

    /// Publish through borrowed custody so an error or unwind leaves the
    /// original owner with the caller. Callers that already crossed Kernel
    /// commit must retain that owner until the publication outcome is known.
    /// Success disarms rollback and returns the exact receipt only once.
    pub fn publish_exact_retained(
        &mut self,
    ) -> Result<StagedTaskPublishedReceiptV1, StagedTaskPublishErrorV1> {
        let identity = self.identity();
        if !self.active || !publish_staged_task_exact(identity) {
            return Err(StagedTaskPublishErrorV1::MissingExactStage(identity));
        }
        self.active = false;
        Ok(StagedTaskPublishedReceiptV1 {
            pid: identity.pid,
            stage_epoch: identity.stage_epoch,
        })
    }
}

impl Drop for StagedTask {
    fn drop(&mut self) {
        if self.active {
            // A staged entry has never reached the kernel scheduler, so exact
            // removal is an infallible local rollback suffix. Matching the
            // full generation-tagged PID prevents an old token from removing
            // a later occupant of the same PID slot.
            let removed = discard_staged_task_exact(self.identity());
            self.active = false;
            if !removed && task_is_registered_exact(self.pid) {
                panic!("exact staged-task custody lost while PID remains registered");
            }
        }
    }
}

fn task_is_registered_exact(pid: u32) -> bool {
    unsafe {
        for core in 0..MAX_CORES {
            if ENTRIES[core][..LEN[core]]
                .iter()
                .any(|entry| (entry.alive || entry.staged) && entry.pid == pid)
            {
                return true;
            }
        }
    }
    false
}

fn discard_staged_task_exact(identity: StagedTaskIdentityV1) -> bool {
    let mut removed = false;
    unsafe {
        for core in 0..MAX_CORES {
            for entry in &mut ENTRIES[core][..LEN[core]] {
                if entry.staged
                    && entry.pid == identity.pid
                    && entry.stage_epoch == identity.stage_epoch
                {
                    entry.staged = false;
                    entry.alive = false;
                    removed = true;
                }
            }
            let mut index = 0;
            while index < LEN[core] {
                if !ENTRIES[core][index].alive && !ENTRIES[core][index].staged {
                    ENTRIES[core][index] = ENTRIES[core][LEN[core] - 1];
                    LEN[core] -= 1;
                } else {
                    index += 1;
                }
            }
            if CUR[core] >= LEN[core] {
                CUR[core] = 0;
            }
        }
    }
    removed
}

/// 指定コアの runqueue へ追加。既存 pid があれば上書き
pub fn add_task_core(pid: u32, nice: u8, core: usize) -> Result<(), &'static str> {
    let c = core.min(MAX_CORES - 1);
    let mut updated = false;
    let mut effective_nice = nice.max(1);
    let policy_kind;
    let mut hint_core: Option<usize> = None;
    let mut diff_kind = SchedDiffKind::Update;
    let mut log_core = c;
    unsafe {
        if pid == 0 {
            return Err("invalid pid(0)");
        }
        policy_kind = POLICY_KIND[c];
        // 既存更新
        for e in &mut ENTRIES[c][..LEN[c]] {
            if (e.alive || e.staged) && e.pid == pid {
                e.nice = nice.max(1);
                e.budget = e.nice;
                e.alive = true;
                e.staged = false;
                e.stage_epoch = 0;
                effective_nice = e.nice;
                updated = true;
                hint_core = Some(c);
                log_core = c;
                break;
            }
        }
        if !updated {
            if LEN[c].saturating_add(RESERVED[c]) >= MAX_TASKS {
                return Err("task table full");
            }
            let was_empty = LEN[c] == 0;
            ENTRIES[c][LEN[c]] = Entry {
                pid,
                nice: nice.max(1),
                budget: nice.max(1),
                alive: true,
                staged: false,
                stage_epoch: 0,
            };
            LEN[c] += 1;
            effective_nice = nice.max(1);
            updated = true;
            diff_kind = SchedDiffKind::Add;
            if was_empty {
                hint_core = Some(c);
                log_core = c;
            }
        }
    }
    if updated {
        refresh_kernel_affinity(pid);
        push_kernel_config(pid, policy_kind, effective_nice);
        log_runqueue_diff(diff_kind, Some(log_core), pid, effective_nice);
        if let Some(c) = hint_core {
            update_core_hint(c);
        }
    }
    Ok(())
}

#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum StagedTaskPublishFaultV1 {
    BeforeMutation,
    AfterMutation,
}

#[cfg(test)]
std::thread_local! {
    static STAGED_TASK_PUBLISH_FAULT_V1: core::cell::Cell<Option<StagedTaskPublishFaultV1>> =
        const { core::cell::Cell::new(None) };
}

#[cfg(test)]
fn inject_staged_task_publish_fault_v1(point: StagedTaskPublishFaultV1) {
    STAGED_TASK_PUBLISH_FAULT_V1.with(|fault| {
        if fault.get() == Some(point) {
            fault.set(None);
            panic!("injected exact staged-task publication unwind");
        }
    });
}

fn publish_staged_task_exact(identity: StagedTaskIdentityV1) -> bool {
    #[cfg(test)]
    inject_staged_task_publish_fault_v1(StagedTaskPublishFaultV1::BeforeMutation);
    let mut published_core = None;
    let mut nice = 1u8;
    unsafe {
        for core in 0..MAX_CORES {
            for entry in &mut ENTRIES[core][..LEN[core]] {
                if entry.staged
                    && entry.pid == identity.pid
                    && entry.stage_epoch == identity.stage_epoch
                {
                    entry.staged = false;
                    entry.alive = true;
                    nice = entry.nice;
                    published_core = Some(core);
                    break;
                }
            }
            if published_core.is_some() {
                break;
            }
        }
    }
    let Some(core) = published_core else {
        return false;
    };
    #[cfg(test)]
    inject_staged_task_publish_fault_v1(StagedTaskPublishFaultV1::AfterMutation);
    // OrchestratorOS has already published and retained the exact QoS receipt
    // before consuming `StagedTask`. Re-applying generic IOOS defaults here
    // would overwrite that policy after it was proven and would turn ignored
    // affinity/config errors into a false scheduler-publication success.
    log_runqueue_diff(SchedDiffKind::Add, Some(core), identity.pid, nice);
    update_core_hint(core);
    true
}

/// タスクを削除
pub fn remove_task(pid: u32) {
    let mut touched: [bool; MAX_CORES] = [false; MAX_CORES];
    let mut removed_nice: [u8; MAX_CORES] = [0; MAX_CORES];
    unsafe {
        for c in 0..MAX_CORES {
            for e in &mut ENTRIES[c][..LEN[c]] {
                if (e.alive || e.staged) && e.pid == pid {
                    e.alive = false;
                    e.staged = false;
                    removed_nice[c] = e.nice;
                    touched[c] = true;
                }
            }
            // 末尾側から詰める (オーダ維持不要)
            let mut i = 0;
            while i < LEN[c] {
                if !ENTRIES[c][i].alive && !ENTRIES[c][i].staged {
                    ENTRIES[c][i] = ENTRIES[c][LEN[c] - 1];
                    LEN[c] -= 1;
                } else {
                    i += 1;
                }
            }
            if CUR[c] >= LEN[c] {
                CUR[c] = 0;
            }
        }
    }
    refresh_kernel_affinity(pid);
    for c in 0..MAX_CORES {
        if touched[c] {
            log_runqueue_diff(SchedDiffKind::Remove, Some(c), pid, removed_nice[c]);
            update_core_hint(c);
        }
    }
}

/// 外部公開用のスナップショット構造体
#[derive(Copy, Clone, Debug, Default)]
pub struct TaskInfo {
    pub pid: u32,
    pub nice: u8,
    pub alive: bool,
}

#[derive(Copy, Clone, Debug)]
pub struct RunqueueCoreSnapshot {
    pub core: usize,
    pub policy: Policy,
    pub active_len: usize,
    pub next_hint: Option<u32>,
    pub tasks: [TaskInfo; MAX_TASKS_PER_CORE],
}

impl Default for RunqueueCoreSnapshot {
    fn default() -> Self {
        Self {
            core: 0,
            policy: Policy::RoundRobin,
            active_len: 0,
            next_hint: None,
            tasks: [TaskInfo::default(); MAX_TASKS_PER_CORE],
        }
    }
}

/// 現在の runqueue 状態を `out` に書き出し、記録したコア数を返す。
pub fn snapshot_runqueues(out: &mut [RunqueueCoreSnapshot]) -> usize {
    let capacity = out.len().min(MAX_CORES_SUPPORTED);
    unsafe {
        for (idx, slot) in out.iter_mut().enumerate().take(capacity) {
            let core = idx.min(MAX_CORES - 1);
            let mut snapshot = RunqueueCoreSnapshot {
                core,
                policy: POLICY_KIND[core],
                next_hint: peek_next_pid_core(core),
                ..Default::default()
            };
            let mut write_idx = 0usize;
            for entry in &ENTRIES[core][..LEN[core]] {
                if entry.alive {
                    if write_idx < MAX_TASKS_PER_CORE {
                        snapshot.tasks[write_idx] = TaskInfo {
                            pid: entry.pid,
                            nice: entry.nice,
                            alive: true,
                        };
                    }
                    write_idx = (write_idx + 1).min(MAX_TASKS_PER_CORE);
                }
            }
            snapshot.active_len = write_idx.min(MAX_TASKS_PER_CORE);
            *slot = snapshot;
        }
    }
    capacity
}

pub fn proc_stats(
    entries: &mut [libos_common::proc::ProcStatEntryV1],
) -> Option<(libos_common::proc::ProcStatsSnapshotV1, usize)> {
    let mut header = libos_common::proc::ProcStatsSnapshotV1::default();
    match libos_common::query_proc_stats(&mut header, entries) {
        Ok(count) => Some((header, count)),
        Err(_) => None,
    }
}

/// 現在のタスク一覧を `out` に書き出し、件数を返す
pub fn collect_tasks(out: &mut [TaskInfo]) -> usize {
    unsafe {
        let mut n = 0usize;
        for c in 0..MAX_CORES {
            for e in &ENTRIES[c][..LEN[c]] {
                if n >= out.len() {
                    break;
                }
                if e.alive {
                    out[n] = TaskInfo {
                        pid: e.pid,
                        nice: e.nice,
                        alive: e.alive,
                    };
                    n += 1;
                }
            }
        }
        n
    }
}

/// 次に選ぶ pid を決める (ホスト呼び出しを伴わないためテスト可能)
pub fn choose_next_pid() -> Option<u32> {
    choose_next_pid_core(0)
}

/// 指定コアの runqueue から次に選ぶ pid を決める
pub fn choose_next_pid_core(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        POLICY_IMPL[c].choose_next(c)
    }
}

fn peek_round_robin(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        if LEN[c] == 0 {
            return None;
        }
        let mut cursor = CUR[c];
        for _ in 0..LEN[c] {
            let idx = cursor % LEN[c];
            cursor = (cursor + 1) % LEN[c];
            let e = ENTRIES[c][idx];
            if e.alive {
                return Some(e.pid);
            }
        }
        None
    }
}

fn peek_weighted(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        let len = LEN[c];
        if len == 0 {
            return None;
        }
        let mut cursor = CUR[c];
        let mut budgets = [0u8; MAX_TASKS];
        for i in 0..len {
            let entry = ENTRIES[c][i];
            budgets[i] = if entry.budget == 0 {
                entry.nice.max(1)
            } else {
                entry.budget
            };
        }

        for _ in 0..(len.saturating_mul(2)) {
            let idx = cursor % len;
            cursor = (cursor + 1) % len;
            let entry = ENTRIES[c][idx];
            if !entry.alive {
                continue;
            }
            match budgets[idx].cmp(&1) {
                Ordering::Greater | Ordering::Equal => return Some(entry.pid),
                Ordering::Less => {}
            }
        }

        for i in 0..len {
            let entry = ENTRIES[c][i];
            if entry.alive {
                budgets[i] = entry.nice.max(1);
            }
        }
        cursor = CUR[c];
        for _ in 0..len {
            let idx = cursor % len;
            cursor = (cursor + 1) % len;
            let entry = ENTRIES[c][idx];
            if entry.alive && budgets[idx] > 0 {
                return Some(entry.pid);
            }
        }
        None
    }
}

fn peek_next_pid_core(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        match POLICY_KIND[c] {
            Policy::RoundRobin => peek_round_robin(c),
            Policy::Weighted => peek_weighted(c),
        }
    }
}

fn update_core_hint_common(core: usize) -> Option<u32> {
    let c = core.min(MAX_CORES - 1);
    let pid = peek_next_pid_core(c);
    if let Some(pid) = pid {
        log_runqueue_diff(SchedDiffKind::Mailbox, Some(c), pid, 0);
    }
    pid
}

#[cfg(any(
    target_os = "linux",
    target_os = "none",
    target_os = "windows",
    target_os = "macos",
    all(target_arch = "wasm32", target_os = "unknown")
))]
fn update_core_hint(core: usize) {
    if let Some(pid) = update_core_hint_common(core) {
        let _ = host::sys_sched_set_next(core.min(MAX_CORES - 1), pid);
    }
}

#[cfg(all(
    test,
    not(any(
        target_os = "linux",
        target_os = "none",
        target_os = "windows",
        target_os = "macos",
        all(target_arch = "wasm32", target_os = "unknown")
    ))
))]
fn update_core_hint(core: usize) {
    let _ = update_core_hint_common(core);
}

unsafe fn choose_round_robin(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        for _ in 0..LEN[c] {
            let idx = CUR[c] % LEN[c];
            CUR[c] = (CUR[c] + 1) % LEN[c];
            let e = ENTRIES[c][idx];
            if e.alive {
                return Some(e.pid);
            }
        }
        None
    }
}

unsafe fn choose_weighted(core: usize) -> Option<u32> {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        for _ in 0..(LEN[c].saturating_mul(2)) {
            let idx = CUR[c] % LEN[c];
            CUR[c] = (CUR[c] + 1) % LEN[c];
            let e = &mut ENTRIES[c][idx];
            if !e.alive {
                continue;
            }
            match e.budget.cmp(&1) {
                Ordering::Greater => {
                    e.budget -= 1;
                    return Some(e.pid);
                }
                Ordering::Equal => {
                    e.budget = 0;
                    return Some(e.pid);
                }
                Ordering::Less => {}
            }
        }
        for e in &mut ENTRIES[c][..LEN[c]] {
            if e.alive {
                e.budget = e.nice;
            }
        }
        for _ in 0..LEN[c] {
            let idx = CUR[c] % LEN[c];
            CUR[c] = (CUR[c] + 1) % LEN[c];
            let e = &mut ENTRIES[c][idx];
            if e.alive && e.budget > 0 {
                e.budget -= 1;
                return Some(e.pid);
            }
        }
        None
    }
}

/// ランキュー間の単純移動
pub fn migrate(pid: u32, dst_core: usize) -> Result<(), &'static str> {
    let dst = dst_core.min(MAX_CORES - 1);
    let mut moved: Option<Entry> = None;
    unsafe {
        let mut core = 0usize;
        while core < MAX_CORES {
            if let Some(entry) = remove_task_from_runqueue_core(pid, core) {
                log_runqueue_diff(SchedDiffKind::Remove, Some(core), pid, entry.nice);
                update_core_hint(core);
                moved = Some(entry);
                break;
            }
            core += 1;
        }
    }
    if let Some(entry) = moved {
        let result = add_task_core(entry.pid, entry.nice, dst_core);
        if result.is_ok() {
            log_runqueue_diff(SchedDiffKind::Migrate, Some(dst), pid, entry.nice);
        }
        result
    } else {
        Err("pid not found")
    }
}

unsafe fn remove_task_from_runqueue_core(pid: u32, core: usize) -> Option<Entry> {
    unsafe {
        let mut idx = 0usize;
        while idx < LEN[core] {
            if ENTRIES[core][idx].alive && ENTRIES[core][idx].pid == pid {
                let entry = ENTRIES[core][idx];
                ENTRIES[core][idx] = ENTRIES[core][LEN[core] - 1];
                LEN[core] -= 1;
                return Some(entry);
            }
            idx += 1;
        }
        None
    }
}

/// 量子切れなどでプリエンプトされたタスクを再整列。
/// - 既存エントリがあれば budget をデクリメント（Weighted の過剰連続実行を抑制）
/// - 見つからなければ最低優先度で追加
pub fn mark_preempted(pid: u32, core: usize) {
    unsafe {
        let c = core.min(MAX_CORES - 1);
        for e in &mut ENTRIES[c][..LEN[c]] {
            if e.alive && e.pid == pid {
                if e.budget > 0 {
                    e.budget = e.budget.saturating_sub(1);
                }
                log_runqueue_diff(SchedDiffKind::Preempt, Some(c), pid, e.nice);
                update_core_hint(c);
                return;
            }
        }
        let _ = add_task_core(pid, 1, c);
        log_runqueue_diff(SchedDiffKind::Preempt, Some(c), pid, 1);
        update_core_hint(c);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreemptEventApplyOutcome {
    Applied,
    Duplicate,
}

/// Apply one exact preemption event before the caller ACKs it to the kernel.
/// The per-core token ledger makes an ACK retry idempotent: a duplicate event
/// never decrements the weighted budget twice.
pub fn apply_preempted_event(
    event: abi::sched::SchedPreemptEventV1,
) -> Result<PreemptEventApplyOutcome, &'static str> {
    if !event.is_ack_request() {
        return Err("preempt event is not published");
    }
    let core = event.core_id as usize;
    if core >= MAX_CORES {
        return Err("preempt event core out of range");
    }
    let applied_token = PREEMPT_EVENT_APPLIED_TOKEN[core].load(AtomicOrdering::Acquire);
    let applied_pid = PREEMPT_EVENT_APPLIED_PID[core].load(AtomicOrdering::Acquire);
    if event.token == applied_token {
        return if event.pid == applied_pid {
            Ok(PreemptEventApplyOutcome::Duplicate)
        } else {
            Err("preempt event token identity conflict")
        };
    }
    if event.token < applied_token {
        return Err("preempt event token regressed");
    }
    mark_preempted(event.pid, core);
    PREEMPT_EVENT_APPLIED_PID[core].store(event.pid, AtomicOrdering::Release);
    PREEMPT_EVENT_APPLIED_TOKEN[core].store(event.token, AtomicOrdering::Release);
    Ok(PreemptEventApplyOutcome::Applied)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, MutexGuard};

    static SCHED_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn sched_test_lock() -> MutexGuard<'static, ()> {
        SCHED_TEST_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn stage_task(pid: u32, nice: u8) -> Result<StagedTask, TaskSlotStageErrorV1> {
        reserve_task_slot()
            .expect("free staging slot")
            .stage_exact(pid, nice)
    }

    fn fill_staging_core(count: usize) {
        for index in 0..count {
            add_task(1_000 + index as u32, 1).expect("publish filler task");
        }
    }

    fn reserved_slots() -> usize {
        unsafe { RESERVED[STAGE_CORE] }
    }

    #[test]
    fn staged_task_is_not_runnable_until_explicit_publish() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        assert_eq!(choose_next_pid(), None);
        assert_eq!(collect_tasks(&mut [TaskInfo::default(); 2]), 0);
        staged.publish_exact().expect("publish exact staged task");
        assert_eq!(choose_next_pid(), Some(77));
        remove_task(77);
        reset();
    }

    #[test]
    fn staged_publication_requires_the_exact_private_epoch() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        let identity = staged.identity();
        assert!(!publish_staged_task_exact(StagedTaskIdentityV1 {
            stage_epoch: identity.stage_epoch + 1,
            ..identity
        }));
        assert_eq!(choose_next_pid(), None);
        let receipt = staged.publish_exact().expect("publish exact epoch");
        assert_eq!(receipt.identity(), identity);
        assert_eq!(choose_next_pid(), Some(77));
        remove_task(77);
        reset();
    }

    #[test]
    fn staging_rejects_existing_live_or_staged_exact_pid_without_mutation() {
        let _guard = sched_test_lock();
        reset();

        add_task(77, 4).expect("publish existing task");
        assert_eq!(
            stage_task(77, 9).err(),
            Some(TaskSlotStageErrorV1::AlreadyRegistered)
        );
        assert_eq!(choose_next_pid(), Some(77));
        assert_eq!(unsafe { ENTRIES[0][0].nice }, 4);
        assert_eq!(reserved_slots(), 0);
        remove_task(77);

        let staged = stage_task(77, 3).expect("reserve exact stage");
        let identity = staged.identity();
        assert_eq!(
            stage_task(77, 8).err(),
            Some(TaskSlotStageErrorV1::AlreadyRegistered)
        );
        assert_eq!(choose_next_pid(), None);
        assert_eq!(unsafe { ENTRIES[0][0].stage_epoch }, identity.stage_epoch);
        staged
            .publish_exact()
            .expect("original exact stage remains publishable");
        assert_eq!(choose_next_pid(), Some(77));
        remove_task(77);
        reset();
    }

    #[test]
    fn missing_exact_stage_is_typed_and_never_panics() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        let identity = staged.identity();
        assert!(discard_staged_task_exact(identity));
        assert_eq!(
            staged.publish_exact(),
            Err(StagedTaskPublishErrorV1::MissingExactStage(identity))
        );
        assert_eq!(choose_next_pid(), None);
        reset();
    }

    #[test]
    fn borrowed_staged_publication_returns_one_receipt_without_dropping_owner() {
        let _guard = sched_test_lock();
        reset();
        let mut staged = stage_task(77, 3).expect("reserve staged task");
        let identity = staged.identity();
        let receipt = staged
            .publish_exact_retained()
            .expect("publish borrowed stage");
        assert_eq!(receipt.identity(), identity);
        assert!(!staged.active);
        assert_eq!(choose_next_pid(), Some(77));
        assert_eq!(
            staged.publish_exact_retained(),
            Err(StagedTaskPublishErrorV1::MissingExactStage(identity))
        );
        drop(staged);
        assert_eq!(choose_next_pid(), Some(77));
        remove_task(77);
        reset();
    }

    #[test]
    fn borrowed_staged_publication_missing_stage_retains_original_owner() {
        let _guard = sched_test_lock();
        reset();
        let mut holder = Some(stage_task(77, 3).expect("reserve staged task"));
        let identity = holder.as_ref().expect("held stage").identity();
        assert!(discard_staged_task_exact(identity));
        assert_eq!(
            holder
                .as_mut()
                .expect("held stage")
                .publish_exact_retained(),
            Err(StagedTaskPublishErrorV1::MissingExactStage(identity))
        );
        let retained = holder
            .as_ref()
            .expect("error must not take the stage owner");
        assert_eq!(retained.identity(), identity);
        assert!(retained.active);
        assert_eq!(choose_next_pid(), None);
        drop(holder);
        reset();
    }

    #[test]
    fn borrowed_staged_publication_unwind_retains_owner_before_and_after_mutation() {
        let _guard = sched_test_lock();
        for point in [
            StagedTaskPublishFaultV1::BeforeMutation,
            StagedTaskPublishFaultV1::AfterMutation,
        ] {
            reset();
            let mut holder = Some(stage_task(77, 3).expect("reserve staged task"));
            let identity = holder.as_ref().expect("held stage").identity();
            STAGED_TASK_PUBLISH_FAULT_V1.with(|fault| fault.set(Some(point)));
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                holder
                    .as_mut()
                    .expect("held stage")
                    .publish_exact_retained()
            }));
            assert!(outcome.is_err());
            let retained = holder
                .as_ref()
                .expect("unwind must not take the stage owner");
            assert_eq!(retained.identity(), identity);
            assert!(retained.active);
            match point {
                StagedTaskPublishFaultV1::BeforeMutation => {
                    assert_eq!(choose_next_pid(), None);
                    let receipt = holder
                        .as_mut()
                        .expect("retained exact stage")
                        .publish_exact_retained()
                        .expect("untouched stage remains publishable");
                    assert_eq!(receipt.identity(), identity);
                }
                StagedTaskPublishFaultV1::AfterMutation => {
                    assert_eq!(choose_next_pid(), Some(77));
                    assert_eq!(
                        holder
                            .as_mut()
                            .expect("retained unknown stage")
                            .publish_exact_retained(),
                        Err(StagedTaskPublishErrorV1::MissingExactStage(identity))
                    );
                    assert!(holder.as_ref().expect("retained unknown stage").active);
                }
            }
            remove_task(77);
            drop(holder);
            reset();
        }
    }

    #[test]
    fn consuming_staged_publication_still_drops_owner_on_unwind() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        STAGED_TASK_PUBLISH_FAULT_V1.with(|fault| {
            fault.set(Some(StagedTaskPublishFaultV1::BeforeMutation));
        });
        let outcome =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| staged.publish_exact()));
        assert!(outcome.is_err());
        assert!(!task_is_registered_exact(77));
        assert_eq!(choose_next_pid(), None);
        reset();
    }

    #[test]
    fn staged_owner_drop_fail_stops_if_same_pid_became_live_without_receipt() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        unsafe {
            ENTRIES[0][0].staged = false;
            ENTRIES[0][0].alive = true;
        }
        let dropped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(staged)));
        assert!(dropped.is_err());
        remove_task(77);
        reset();
    }

    #[test]
    fn dropping_staged_task_removes_exact_non_runnable_entry() {
        let _guard = sched_test_lock();
        reset();
        let staged = stage_task(77, 3).expect("reserve staged task");
        drop(staged);
        assert_eq!(choose_next_pid(), None);
        assert_eq!(collect_tasks(&mut [TaskInfo::default(); 2]), 0);
        stage_task(77, 3)
            .expect("dropped reservation must free the slot")
            .publish_exact()
            .expect("publish replacement exact stage");
        assert_eq!(choose_next_pid(), Some(77));
        remove_task(77);
        reset();
    }

    #[test]
    fn old_generation_drop_cannot_remove_new_generation_staging() {
        let _guard = sched_test_lock();
        reset();
        let old_pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let new_pid = (2 << abi::proc::PID_INDEX_BITS_V1) | 7;
        let old = stage_task(old_pid, 3).expect("old generation");
        let new = stage_task(new_pid, 3).expect("new generation");
        drop(old);
        new.publish_exact().expect("publish new exact generation");
        assert_eq!(choose_next_pid(), Some(new_pid));
        remove_task(new_pid);
        reset();
    }

    #[test]
    fn full_table_refuses_reservation_without_touching_entries() {
        let _guard = sched_test_lock();
        reset();
        fill_staging_core(MAX_TASKS);
        let before = unsafe { (LEN[STAGE_CORE], ENTRIES[STAGE_CORE]) };
        assert_eq!(
            reserve_task_slot().err(),
            Some(TaskSlotReserveErrorV1::TableFull {
                core: STAGE_CORE,
                occupied: MAX_TASKS,
                reserved: 0,
            })
        );
        let after = unsafe { (LEN[STAGE_CORE], ENTRIES[STAGE_CORE]) };
        assert_eq!(before.0, after.0);
        assert!(
            before
                .1
                .iter()
                .zip(after.1.iter())
                .all(|(a, b)| a.pid == b.pid && a.alive == b.alive && a.staged == b.staged)
        );
        assert_eq!(reserved_slots(), 0);
        remove_task(1_000);
        reserve_task_slot()
            .expect("a removed task frees one slot")
            .stage_exact(77, 3)
            .expect("stage into the freed slot")
            .publish_exact()
            .expect("publish freed-slot stage");
        assert!(task_is_registered_exact(77));
        reset();
    }

    #[test]
    fn reservation_keeps_its_slot_against_later_publication() {
        let _guard = sched_test_lock();
        reset();
        fill_staging_core(MAX_TASKS - 1);
        let reservation = reserve_task_slot().expect("last free slot");
        assert!(matches!(
            reserve_task_slot().err(),
            Some(TaskSlotReserveErrorV1::TableFull {
                occupied,
                reserved: 1,
                ..
            }) if occupied == MAX_TASKS - 1
        ));
        assert_eq!(add_task(4_000, 1).err(), Some("task table full"));
        assert!(!task_is_registered_exact(4_000));
        let staged = reservation
            .stage_exact(77, 3)
            .expect("promised slot accepts the created PID");
        assert_eq!(reserved_slots(), 0);
        assert_eq!(unsafe { LEN[STAGE_CORE] }, MAX_TASKS);
        staged.publish_exact().expect("publish promised slot");
        assert!(task_is_registered_exact(77));
        reset();
    }

    #[test]
    fn dropped_or_failed_reservation_returns_its_slot() {
        let _guard = sched_test_lock();
        reset();
        fill_staging_core(MAX_TASKS - 1);
        drop(reserve_task_slot().expect("last free slot"));
        assert_eq!(reserved_slots(), 0);
        assert_eq!(
            reserve_task_slot()
                .expect("dropped reservation returned the slot")
                .stage_exact(0, 3)
                .err(),
            Some(TaskSlotStageErrorV1::InvalidPid)
        );
        assert_eq!(reserved_slots(), 0);
        assert_eq!(
            reserve_task_slot()
                .expect("failed stage returned the slot")
                .stage_exact(1_000, 3)
                .err(),
            Some(TaskSlotStageErrorV1::AlreadyRegistered)
        );
        assert_eq!(reserved_slots(), 0);
        assert_eq!(unsafe { LEN[STAGE_CORE] }, MAX_TASKS - 1);
        let staged = stage_task(77, 3).expect("slot is still free");
        drop(staged);
        assert_eq!(unsafe { LEN[STAGE_CORE] }, MAX_TASKS - 1);
        reset();
    }

    #[test]
    fn duplicate_preempt_event_does_not_decrement_budget_twice() {
        let _guard = sched_test_lock();
        reset_preempt_event_epoch_for_test();
        reset();
        add_task_core(77, 3, 0).expect("add task");
        let event = abi::sched::SchedPreemptEventV1::with_identity(
            abi::sched::PREEMPT_EVENT_STATE_PUBLISHED,
            0,
            77,
            9,
        );
        assert_eq!(
            apply_preempted_event(event),
            Ok(PreemptEventApplyOutcome::Applied)
        );
        let budget_after_first = unsafe { ENTRIES[0][0].budget };
        reset();
        assert_eq!(
            apply_preempted_event(event),
            Ok(PreemptEventApplyOutcome::Duplicate)
        );
        assert_eq!(unsafe { ENTRIES[0][0].budget }, 0);
        assert_ne!(budget_after_first, 0);
        reset_preempt_event_epoch_for_test();
        reset();
    }
}

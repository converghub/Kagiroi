#[cfg(kagiroi_linux_personality_active)]
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[cfg(any(test, target_arch = "aarch64"))]
use crate::proc::image_replacement_observer::timing as notification_stats;
use crate::proc::{MAX_ENVS, pid_index};
use crate::sched::execution_retirement_core::ExactPidSetV1;
#[cfg(any(test, target_arch = "aarch64"))]
use abi::image_replacement_timing::NotificationCounter as NotificationCount;

pub const BLOCK_REASON_NONE: u32 = 0;
pub const BLOCK_REASON_EXO_WAITSET: u32 = 2;
/// A4.2: a parent parked between its clone capture and the clone result.
pub const BLOCK_REASON_EXECUTION_CLONE_ORIGIN: u32 = 3;
// 11 (poll), 16 to 18 (recvmsg, sendmsg, accept) were the Kernel's Linux
// waits of the socket calls and poll; none is left (stages 4b-2, U-3, U-4).
#[cfg(kagiroi_linux_personality_active)]
pub(crate) const BLOCK_REASON_LINUX_LAST_THREAD: u32 = 20;

static READY_MASKS: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

static WAIT_MASKS: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

static WAIT_DEADLINE_TICK: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

static WAIT_OUT_PTR: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

static WAIT_OUT_LEN: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

static BLOCKED: [AtomicBool; MAX_ENVS] = [const { AtomicBool::new(false) }; MAX_ENVS];

static BLOCKED_REASON: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

static BLOCKED_SINCE_TICK: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];

static HANDOFF_TARGET: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

static RESUME_ATTEMPTS: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

static RESUME_SUCCESSES: [AtomicU32; MAX_ENVS] = [const { AtomicU32::new(0) }; MAX_ENVS];

const WAITSET_SLOT_FREE: u32 = 0;
const WAITSET_SLOT_ACTIVE: u32 = 1;
const WAITSET_SLOT_SEALED: u32 = 2;
const WAITSET_SLOT_COMMITTING: u32 = 3;
const WAITSET_SLOT_RESERVED: u32 = 4;
const WAITSET_OPERATION_GATE_CLOSED: u32 = 1 << 31;
const WAITSET_ACTIVE_OPERATION_MASK: u32 = WAITSET_OPERATION_GATE_CLOSED - 1;

#[cfg(any(test, kagiroi_linux_personality_active))]
use abi::image_replacement_observer::{
    DecisionCasObservationV4, WaitsetRejectionKindV4 as ImageWaitsetRejectionKind,
    WaitsetRejectionV4 as ImageWaitsetRejection,
};

struct WaitsetSlotControlV1 {
    owner: AtomicU32,
    phase: AtomicU32,
    active_operations: AtomicU32,
    config_writer: AtomicU32,
    config_sequence: AtomicU32,
    #[cfg(any(target_arch = "aarch64", test))]
    timer_wake: crate::sched::timer_wake_core::TimerWakeSlotV1,
    // Full-PID slot lifetime, deliberately independent of a wait registration
    // or shared-selector visibility during image replacement.
    #[cfg(any(target_arch = "aarch64", test))]
    notification_wake: crate::sched::notification_wake_core::NotificationWakeSlotV1,
    // Completion callbacks need their own config writer. Serialize resumers
    // separately while the active-operation pin excludes slot retirement.
    #[cfg(target_arch = "aarch64")]
    resume_lock: crate::sync::Mutex<()>,
    // Exact full-PID local saved context, published before its pending request.
    // Zero means no stack-local return owner; actual dispatch transfers it.
    #[cfg(target_arch = "aarch64")]
    local_return_revision: AtomicU64,
}

impl WaitsetSlotControlV1 {
    const fn new() -> Self {
        Self {
            owner: AtomicU32::new(0),
            phase: AtomicU32::new(WAITSET_SLOT_FREE),
            active_operations: AtomicU32::new(0),
            config_writer: AtomicU32::new(0),
            config_sequence: AtomicU32::new(0),
            #[cfg(any(target_arch = "aarch64", test))]
            timer_wake: crate::sched::timer_wake_core::TimerWakeSlotV1::new(),
            #[cfg(any(target_arch = "aarch64", test))]
            notification_wake: crate::sched::notification_wake_core::NotificationWakeSlotV1::new(),
            #[cfg(target_arch = "aarch64")]
            resume_lock: crate::sync::Mutex::new(()),
            #[cfg(target_arch = "aarch64")]
            local_return_revision: AtomicU64::new(0),
        }
    }
}

static SLOT_CONTROLS: [WaitsetSlotControlV1; MAX_ENVS] =
    [const { WaitsetSlotControlV1::new() }; MAX_ENVS];

// A slot enters the scan on its first nonzero timer registration. Its bit
// stays set across reuse. Only the writer of a new registration, or the
// exclusive cancellation of that registration, changes its lower bound.
// An expiry clears the live deadline but keeps this bound for wake retries.
struct TimerScanSlots {
    words: [AtomicU64; MAX_ENVS.div_ceil(64)],
    registered_deadline: [AtomicU64; MAX_ENVS],
    marked: AtomicU32,
}

impl TimerScanSlots {
    const fn new() -> Self {
        Self {
            words: [const { AtomicU64::new(0) }; MAX_ENVS.div_ceil(64)],
            registered_deadline: [const { AtomicU64::new(0) }; MAX_ENVS],
            marked: AtomicU32::new(0),
        }
    }

    fn register(&self, slot: usize, deadline: u64) {
        self.registered_deadline[slot].store(deadline, Ordering::Release);
        if deadline != 0 {
            self.mark(slot);
        }
    }

    fn registered_deadline(&self, slot: usize) -> u64 {
        self.registered_deadline[slot].load(Ordering::Acquire)
    }

    fn due(&self, slot: usize, tick: u64) -> bool {
        let not_before = self.registered_deadline(slot);
        not_before != 0 && tick >= not_before
    }

    fn mark(&self, slot: usize) {
        let bit = 1u64 << (slot % 64);
        let word = &self.words[slot / 64];
        if word.load(Ordering::Relaxed) & bit == 0
            && word.fetch_or(bit, Ordering::Release) & bit == 0
        {
            self.marked.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn for_each(&self, mut visit: impl FnMut(usize)) {
        if self.marked.load(Ordering::Relaxed) as usize == MAX_ENVS {
            (0..MAX_ENVS).for_each(visit);
            return;
        }
        for (group, word) in self.words.iter().enumerate() {
            let base = group * 64;
            let mut bits = word.load(Ordering::Acquire);
            if bits == u64::MAX {
                for slot in base..base + 64 {
                    visit(slot);
                }
                continue;
            }
            while bits != 0 {
                visit(base + bits.trailing_zeros() as usize);
                bits &= bits - 1;
            }
        }
    }
}

static TIMER_SCAN_SLOTS: TimerScanSlots = TimerScanSlots::new();

// Caller holds the configuration writer or a fully drained slot. A timer
// wake with outstanding publication debt must not use this setter on expiry.
fn set_registration_deadline(index: usize, deadline: u64) {
    WAIT_DEADLINE_TICK[index].store(deadline, Ordering::Release);
    TIMER_SCAN_SLOTS.register(index, deadline);
}

#[cfg(any(target_arch = "aarch64", test))]
static NOTIFICATION_WORK: crate::sched::notification_wake_core::NotificationWorklistV1<
    { MAX_ENVS.div_ceil(64) },
> = crate::sched::notification_wake_core::NotificationWorklistV1::new();
/// Non-zero only for a cohort-staged generation.  ACTIVE remains locally
/// hidden until the common current selector record contains this exact
/// `(full PID, root)`.
static WAITSET_COHORT_ROOT: [AtomicU64; MAX_ENVS] = [const { AtomicU64::new(0) }; MAX_ENVS];
static WAITSET_COHORT_ROOT_GENERATION: [AtomicU64; MAX_ENVS] =
    [const { AtomicU64::new(0) }; MAX_ENVS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitsetAccessErrorV1 {
    InvalidPid,
    WrongOwner {
        expected_pid: u32,
        observed_pid: u32,
    },
    PhaseUnavailable {
        phase: u32,
    },
    ConfigWriterBusy {
        observed_pid: u32,
    },
    ConfigSnapshotChanged,
    ConfigSequenceCorrupt,
    OperationCounterExhausted,
    #[cfg(any(target_arch = "aarch64", test))]
    WaitRegistrationExhausted,
}

#[cfg(any(test, target_arch = "aarch64"))]
impl WaitsetAccessErrorV1 {
    /// Stable DispatchWaitObservationV1 query rejection codes. Keep the match
    /// exhaustive so a new waitset failure cannot silently become unknown or
    /// fabricated readiness. The DTO carries no protocol interpretation.
    pub(crate) const fn dispatch_wait_error_code(self) -> u16 {
        match self {
            Self::InvalidPid => 1,
            Self::WrongOwner { .. } => 2,
            Self::PhaseUnavailable { .. } => 3,
            // 4 named a refused execution introduction; nothing reports it.
            Self::ConfigWriterBusy { .. } => 5,
            Self::ConfigSnapshotChanged => 6,
            Self::ConfigSequenceCorrupt => 7,
            Self::OperationCounterExhausted => 8,
            #[cfg(any(target_arch = "aarch64", test))]
            Self::WaitRegistrationExhausted => 9,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitsetAccessOutcomeV1<T> {
    Applied(T),
    Rejected(WaitsetAccessErrorV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitsetClaimOutcomeV1 {
    Claimed,
    InvalidPid,
    PhaseBusy { phase: u32 },
    OwnerBusy { owner_pid: u32 },
    ActiveOperationsPending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitsetTerminalSealErrorV1 {
    InvalidPid { pid: u32 },
    WrongOwner { pid: u32, observed_pid: u32 },
    PhaseUnavailable { pid: u32, phase: u32 },
}

struct WaitsetActiveOperationV1<'control> {
    control: &'control WaitsetSlotControlV1,
}

struct WaitsetConfigWriterV1<'control> {
    control: &'control WaitsetSlotControlV1,
    pid: u32,
    _operation: WaitsetActiveOperationV1<'control>,
}

#[cfg(target_arch = "aarch64")]
pub(crate) struct TimedWaitDispatchCustodyV1<'control> {
    inner: crate::sched::timed_wait_dispatch_core::TimedWaitDispatchCustodyV1<
        WaitsetConfigWriterV1<'control>,
    >,
}

#[cfg(target_arch = "aarch64")]
impl TimedWaitDispatchCustodyV1<'_> {
    pub(crate) fn pid(&self) -> u32 {
        self.inner.pid()
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) enum TimedWaitDispatchAttemptV1<'control> {
    Ready(TimedWaitDispatchCustodyV1<'control>),
    AlreadyReady,
}

#[cfg(target_arch = "aarch64")]
impl<'control> TimedWaitDispatchAttemptV1<'control> {
    pub(crate) fn into_wait(self) -> Option<TimedWaitDispatchCustodyV1<'control>> {
        match self {
            Self::Ready(wait) => Some(wait),
            Self::AlreadyReady => None,
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn timed_wait_preparation_is_contended(error: &WaitsetAccessErrorV1) -> bool {
    matches!(error, WaitsetAccessErrorV1::ConfigWriterBusy { .. })
}

#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy)]
pub(crate) struct WaitsetDispatchRegistrationV1 {
    pid: u32,
    generation: u64,
    configuration: crate::sched::timed_wait_dispatch_core::WaitRegistrationV1,
    blocked_reason: u32,
}

#[cfg(any(target_arch = "aarch64", test))]
impl WaitsetDispatchRegistrationV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) const fn deadline_tick(&self) -> u64 {
        self.configuration.deadline_tick
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn same_wait(self, other: Self) -> bool {
        self.pid == other.pid
            && self.generation == other.generation
            && self.blocked_reason == other.blocked_reason
            && self.configuration.wait_mask == other.configuration.wait_mask
            && self.deadline_tick() == other.deadline_tick()
            && self.configuration.out_ptr == other.configuration.out_ptr
            && self.configuration.out_len == other.configuration.out_len
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Minted only after the owned callback and the same exact registration have
/// both been observed under resume exclusion. Notification readiness remains
/// untouched and can never be used as the operation's completion value.
#[cfg(target_arch = "aarch64")]
pub(crate) struct BlockedReturnPendingV1 {
    registration: WaitsetDispatchRegistrationV1,
    snapshot: WaitStateSnapshot,
    callback_pending: bool,
    // Keep another resumer from completing/replacing the callback between its
    // pending verdict and this one dispatch frontier. Both guards are dropped
    // before an Empty/contended caller opens the IRQ window.
    _resume: crate::sync::MutexGuard<'static, ()>,
    _operation: WaitsetActiveOperationV1<'static>,
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
impl BlockedReturnPendingV1 {
    pub(crate) fn snapshot(&self) -> WaitStateSnapshot {
        self.snapshot
    }

    #[cfg(all(test, feature = "host-registered-wait-contract"))]
    fn registered_origin_binding(&self) -> (WaitsetDispatchRegistrationV1, u64) {
        (
            self.registration,
            SLOT_CONTROLS[pid_index(self.registration.pid)]
                .local_return_revision
                .load(Ordering::Acquire),
        )
    }
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
pub(crate) enum BlockedReturnProbeV1 {
    Completed(BlockedReturnCompletedV1),
    RegistrationChanged,
    Pending(BlockedReturnPendingV1),
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
pub(crate) struct BlockedReturnCompletedV1 {
    pid: u32,
    _resume: crate::sync::MutexGuard<'static, ()>,
    _operation: WaitsetActiveOperationV1<'static>,
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
impl BlockedReturnCompletedV1 {
    pub(crate) fn finish_local_return(self, revision: u64) -> bool {
        revision != 0
            && SLOT_CONTROLS[pid_index(self.pid)]
                .local_return_revision
                .compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
}

// An obsolete remote probe can already have sampled BLOCKED before the
// local syscall starts. Only compete for the lock here. The caller still
// holds the exact lifetime pin and has not saved or published any result.
// Never wait indefinitely with an origin or custody lock held.
#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
fn acquire_local_return_lock<T>(mut take: impl FnMut() -> Option<T>) -> Option<T> {
    for _ in 0..64 {
        if let Some(guard) = take() {
            return Some(guard);
        }
        core::hint::spin_loop();
    }
    None
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Start before publishing pending/blocked/notifications. The same exclusion
/// serializes every deferred callback, so its saved result can never precede
/// this syscall's context. No wait is installed or deadline changed here.
#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_local_registered_return(
    pid: u32,
    save_context: impl FnOnce() -> Option<u64>,
) -> Result<u64, BlockedReturnProbeErrorV1> {
    use BlockedReturnProbeErrorV1 as Error;
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || crate::proc::current_pid() != Some(pid) {
        return Err(Error::Wait(WaitsetAccessErrorV1::InvalidPid));
    }
    let _operation = begin_slot_operation(&SLOT_CONTROLS[idx], pid, false).map_err(Error::Wait)?;
    let _resume = acquire_local_return_lock(|| SLOT_CONTROLS[idx].resume_lock.try_lock())
        .ok_or(Error::ResumeBusy)?;
    let state = snapshot_exact(pid);
    if !matches!(state, WaitsetAccessOutcomeV1::Applied(state) if !state.blocked && state.wait_mask == 0)
        || SLOT_CONTROLS[idx]
            .local_return_revision
            .load(Ordering::Acquire)
            != 0
    {
        return Err(Error::InvalidCompletion);
    }
    let revision = save_context()
        .filter(|revision| *revision != 0)
        .ok_or(Error::InvalidCompletion)?;
    SLOT_CONTROLS[idx]
        .local_return_revision
        .store(revision, Ordering::Release);
    Ok(revision)
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn local_registered_return_revision(
    pid: u32,
) -> Result<Option<u64>, WaitsetAccessErrorV1> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    // Absence grants nothing and preserves ordinary non-migrated context
    // saves, including boot participants with no waitset publication yet.
    if SLOT_CONTROLS[idx]
        .local_return_revision
        .load(Ordering::Acquire)
        == 0
    {
        return Ok(None);
    }
    let _operation = begin_slot_operation(&SLOT_CONTROLS[idx], pid, false)?;
    let revision = SLOT_CONTROLS[idx]
        .local_return_revision
        .load(Ordering::Acquire);
    Ok((revision != 0).then_some(revision))
}

/// Capture all fallible slot admission before the dispatch frontier. Rollback
/// drops only this operation pin; the local return owner remains on its stack.
#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_local_registered_return_transfer(
    pid: u32,
) -> Result<Option<LocalRegisteredReturnTransferV1>, WaitsetAccessErrorV1> {
    if pid == 0 {
        return Ok(None);
    }
    let idx = pid_index(pid);
    if idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    if SLOT_CONTROLS[idx]
        .local_return_revision
        .load(Ordering::Acquire)
        == 0
    {
        return Ok(None);
    }
    let operation = begin_slot_operation(&SLOT_CONTROLS[idx], pid, false)?;
    let revision = SLOT_CONTROLS[idx]
        .local_return_revision
        .load(Ordering::Acquire);
    if revision == 0 || crate::proc::current_pid() != Some(pid) {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    Ok(Some(LocalRegisteredReturnTransferV1 {
        pid,
        revision,
        _operation: operation,
    }))
}

#[cfg(target_arch = "aarch64")]
#[must_use]
pub(crate) struct LocalRegisteredReturnTransferV1 {
    pid: u32,
    revision: u64,
    _operation: WaitsetActiveOperationV1<'static>,
}

#[cfg(target_arch = "aarch64")]
impl LocalRegisteredReturnTransferV1 {
    /// The last infallible frontier transfers local context ownership before
    /// publishing a different current PID. The old PID cannot re-enter with an
    /// obsolete local marker. No lookup/admission/allocation occurs here.
    pub(crate) fn commit_at_dispatch_frontier_infallible(self) {
        if SLOT_CONTROLS[pid_index(self.pid)]
            .local_return_revision
            .compare_exchange(self.revision, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            core::mem::forget(self);
            waitset_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Failure before delivery publication: the caller has cleared only its own
/// pending/wait, and still owns the original syscall's ordinary errno return.
#[cfg(target_arch = "aarch64")]
pub(crate) fn cancel_local_registered_return(pid: u32, revision: u64) -> bool {
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || crate::proc::current_pid() != Some(pid) {
        return false;
    }
    let Ok(_operation) = begin_slot_operation(&SLOT_CONTROLS[idx], pid, false) else {
        return false;
    };
    let Some(_resume) = acquire_local_return_lock(|| SLOT_CONTROLS[idx].resume_lock.try_lock())
    else {
        return false;
    };
    if !matches!(snapshot_exact(pid), WaitsetAccessOutcomeV1::Applied(state) if !state.blocked && state.wait_mask == 0)
    {
        return false;
    }
    revision != 0
        && SLOT_CONTROLS[idx]
            .local_return_revision
            .compare_exchange(revision, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockedReturnProbeErrorV1 {
    Wait(WaitsetAccessErrorV1),
    ResumeBusy,
    InvalidCompletion,
    MissingHandler,
    WaitClearedWithoutResult,
    WaitStillBlockedAfterResult,
    CompletedWithPendingHandler,
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
impl BlockedReturnProbeErrorV1 {
    /// Numeric detail for the first per-core stop record. The normal return
    /// path and its ownership checks do not depend on these diagnostics.
    pub(crate) const fn stop_detail(self) -> u64 {
        match self {
            Self::Wait(error) => error.dispatch_wait_error_code() as u64,
            Self::ResumeBusy => 0x100,
            Self::InvalidCompletion => 0x101,
            Self::MissingHandler => 0x102,
            Self::WaitClearedWithoutResult => 0x103,
            Self::WaitStillBlockedAfterResult => 0x104,
            Self::CompletedWithPendingHandler => 0x105,
        }
    }

    pub(crate) fn is_contended(self) -> bool {
        matches!(
            self,
            Self::ResumeBusy | Self::Wait(WaitsetAccessErrorV1::ConfigWriterBusy { .. })
        )
    }
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
fn capture_existing_blocked_wait(
    pid: u32,
) -> Result<Option<(WaitsetDispatchRegistrationV1, WaitStateSnapshot)>, WaitsetAccessErrorV1> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = begin_config_write(&SLOT_CONTROLS[idx], pid)?;
    let snapshot = load_wait_snapshot_fields(idx);
    if !snapshot.blocked {
        return Ok(None);
    }
    let generation = SLOT_CONTROLS[idx]
        .timer_wake
        .current_registration_exact(pid)
        .ok_or(WaitsetAccessErrorV1::ConfigSnapshotChanged)?;
    if snapshot.blocked_reason == BLOCK_REASON_NONE || snapshot.wait_mask == 0 {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    Ok(Some((
        WaitsetDispatchRegistrationV1 {
            pid,
            generation,
            blocked_reason: snapshot.blocked_reason,
            configuration: crate::sched::timed_wait_dispatch_core::WaitRegistrationV1 {
                wait_mask: snapshot.wait_mask,
                // The configuration writer covers both the exact generation and
                // its original deadline. Timer publication disarms the live
                // deadline in the snapshot without replacing this registration.
                deadline_tick: TIMER_SCAN_SLOTS.registered_deadline(idx),
                out_ptr: snapshot.out_ptr,
                out_len: snapshot.out_len,
            },
        },
        snapshot,
    )))
}

// A parked clone origin owns its result until it can publish that result.
// Some(false) keeps the wait owned and excludes generic completion.
#[cfg(kagiroi_linux_personality_active)]
fn prepare_owned_wait_resume(pid: u32) -> Option<bool> {
    has_owned_wait_resume(pid)
        .then(|| crate::sched::execution_clone_origin::prepare_clone_origin_resume(pid))
}

#[cfg(kagiroi_linux_personality_active)]
fn has_owned_wait_resume(pid: u32) -> bool {
    pid != 0
        && pid_index(pid) < MAX_ENVS
        && crate::sched::execution_clone_origin::has_pending_clone_origin(pid)
}

// Without the clone entry there is no result owner outside the generic wait.
#[cfg(all(target_arch = "aarch64", not(kagiroi_linux_personality_active)))]
fn has_owned_wait_resume(_: u32) -> bool {
    false
}

/// Direct-switch admission (`switch_to_pid`): whether `pid` may hold a wait,
/// or an owned pending resume, that must complete before it runs. A refused
/// read of its blocked flag counts as blocked (`may_be_blocked`).
#[cfg(target_arch = "aarch64")]
pub(crate) fn may_hold_wait(pid: u32) -> bool {
    may_be_blocked(pid) || has_owned_wait_resume(pid)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn prepare_switch_wait(pid: u32) -> bool {
    !may_hold_wait(pid) || prepare_resume(pid)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// No registration/timer is installed here. The callback retains its existing
/// protocol ownership and may publish an existing, legitimate replacement;
/// such a replacement invalidates this pass instead of refreshing old custody.
#[cfg(target_arch = "aarch64")]
fn probe_blocked_return_with(
    pid: u32,
    now_tick: u64,
    prepare_owned: impl FnOnce() -> Option<bool>,
) -> Result<BlockedReturnProbeV1, BlockedReturnProbeErrorV1> {
    use BlockedReturnProbeErrorV1 as Error;
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || crate::proc::current_pid() != Some(pid) {
        return Err(Error::Wait(WaitsetAccessErrorV1::InvalidPid));
    }
    let _operation = begin_slot_operation(&SLOT_CONTROLS[idx], pid, false).map_err(Error::Wait)?;
    let _resume = SLOT_CONTROLS[idx]
        .resume_lock
        .try_lock()
        .ok_or(Error::ResumeBusy)?;
    let Some((before, state)) = capture_existing_blocked_wait(pid).map_err(Error::Wait)? else {
        return Ok(BlockedReturnProbeV1::Completed(BlockedReturnCompletedV1 {
            pid,
            _resume,
            _operation,
        }));
    };
    let ready = state.ready_mask & state.wait_mask != 0
        || (state.wait_mask & abi::waitset::WAITSET_TIMER0 != 0
            && state.deadline_tick != 0
            && now_tick >= state.deadline_tick);
    let mut callback_pending = false;
    let mut completed = false;
    if ready {
        RESUME_ATTEMPTS[idx].fetch_add(1, Ordering::AcqRel);
        match prepare_owned() {
            Some(resumed) => {
                completed = resumed;
                callback_pending = !resumed;
            }
            None => return Err(Error::MissingHandler),
        }
    }
    let Some((after, snapshot)) = capture_existing_blocked_wait(pid).map_err(Error::Wait)? else {
        if !completed {
            return Err(Error::WaitClearedWithoutResult);
        }
        RESUME_SUCCESSES[idx].fetch_add(1, Ordering::AcqRel);
        return Ok(BlockedReturnProbeV1::Completed(BlockedReturnCompletedV1 {
            pid,
            _resume,
            _operation,
        }));
    };
    if completed {
        return Err(Error::WaitStillBlockedAfterResult);
    }
    if !before.same_wait(after) {
        return Ok(BlockedReturnProbeV1::RegistrationChanged);
    }
    Ok(BlockedReturnProbeV1::Pending(BlockedReturnPendingV1 {
        registration: after,
        snapshot,
        callback_pending,
        _resume,
        _operation,
    }))
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn probe_current_blocked_return(
    pid: u32,
) -> Result<BlockedReturnProbeV1, BlockedReturnProbeErrorV1> {
    let outcome = probe_blocked_return_with(pid, crate::sched::arch::tick_count(), || {
        prepare_owned_wait_resume(pid)
    })?;
    // A Completed receipt still holds resume exclusion. Its callback must have
    // disposed the pending operation; typed context code need not know it.
    if matches!(&outcome, BlockedReturnProbeV1::Completed(_)) && has_owned_wait_resume(pid) {
        return Err(BlockedReturnProbeErrorV1::CompletedWithPendingHandler);
    }
    Ok(outcome)
}

/// Persistent callback ownership is distinct from registration publication.
/// The stack owns Local, including no-target/error rollback. Only a successful
/// context-save/dispatch receipt may transfer it to a deferred resumer.
/// Its only Kernel owner, the deferred blocking I/O of a Linux transfer, was
/// retired in stage 4b-3 (the libOS waits); the registered-completion tests
/// keep it as their fixture.
#[cfg(test)]
pub(crate) struct RegisteredPendingWaitV1 {
    registration: Option<WaitsetDispatchRegistrationV1>,
    deferred: bool,
}

#[cfg(test)]
impl RegisteredPendingWaitV1 {
    pub(crate) const fn new() -> Self {
        Self {
            registration: None,
            deferred: false,
        }
    }

    pub(crate) fn bind_local(&mut self, registration: WaitsetDispatchRegistrationV1) -> bool {
        if self.registration.is_some() || self.deferred {
            return false;
        }
        self.registration = Some(registration);
        true
    }

    pub(crate) fn transfer_after_dispatch(
        &mut self,
        receipt: WaitsetDispatchRegistrationV1,
    ) -> bool {
        if self.deferred
            || !self
                .registration
                .is_some_and(|local| local.same_wait(receipt))
        {
            return false;
        }
        self.deferred = true;
        true
    }

    pub(crate) fn deferred_receipt(&self) -> Option<WaitsetDispatchRegistrationV1> {
        if self.deferred {
            self.registration
        } else {
            None
        }
    }

    pub(crate) fn local_receipt(&self) -> Option<WaitsetDispatchRegistrationV1> {
        if self.deferred {
            None
        } else {
            self.registration
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn register_waitset_dispatch(
    pid: u32,
    mask: u64,
    deadline_tick: Option<u64>,
    out_ptr: u64,
    out_len: u32,
) -> Result<WaitsetDispatchRegistrationV1, WaitsetAccessErrorV1> {
    register_dispatch_wait(
        pid,
        mask,
        deadline_tick,
        out_ptr,
        out_len,
        BLOCK_REASON_EXO_WAITSET,
    )
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
pub(crate) fn register_blocked_wait_dispatch(
    pid: u32,
    mask: u64,
    deadline_tick: Option<u64>,
    blocked_reason: u32,
) -> Result<WaitsetDispatchRegistrationV1, WaitsetAccessErrorV1> {
    if mask == 0
        || blocked_reason == BLOCK_REASON_NONE
        || (mask & !abi::waitset::WAITSET_TIMER0 == 0 && deadline_tick.unwrap_or(0) == 0)
    {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    register_dispatch_wait(pid, mask, deadline_tick, 0, 0, blocked_reason)
}

#[cfg(target_arch = "aarch64")]
fn register_dispatch_wait(
    pid: u32,
    mask: u64,
    deadline_tick: Option<u64>,
    out_ptr: u64,
    out_len: u32,
    blocked_reason: u32,
) -> Result<WaitsetDispatchRegistrationV1, WaitsetAccessErrorV1> {
    acquire_dispatch_wait_for_current(
        pid,
        mask,
        deadline_tick,
        out_ptr,
        out_len,
        blocked_reason,
        crate::proc::current_pid,
        core::hint::spin_loop,
    )
}

// The initial syscall owns immutable arguments before any registration effect.
// This adapter shares the real one-shot registration body with host fixtures.
#[cfg(any(target_arch = "aarch64", test))]
fn acquire_dispatch_wait_for_current(
    pid: u32,
    mask: u64,
    deadline_tick: Option<u64>,
    out_ptr: u64,
    out_len: u32,
    blocked_reason: u32,
    mut current_pid: impl FnMut() -> Option<u32>,
    mut contended: impl FnMut(),
) -> Result<WaitsetDispatchRegistrationV1, WaitsetAccessErrorV1> {
    loop {
        match register_dispatch_wait_for_current(
            pid,
            current_pid(),
            mask,
            deadline_tick,
            out_ptr,
            out_len,
            blocked_reason,
        ) {
            Err(WaitsetAccessErrorV1::ConfigWriterBusy { observed_pid }) if observed_pid == pid => {
                // begin_config_write released its operation pin and failed
                // before timer_wake.register or configuration publication.
                // Keep the original syscall identity/deadline; no errno retry.
                contended();
            }
            result => return result,
        }
    }
}

// The real writer/registration body is shared with the host connection test;
// only the architecture's current-PID acquisition remains in the wrapper.
#[cfg(any(target_arch = "aarch64", test))]
fn register_dispatch_wait_for_current(
    pid: u32,
    current_pid: Option<u32>,
    mask: u64,
    deadline_tick: Option<u64>,
    out_ptr: u64,
    out_len: u32,
    blocked_reason: u32,
) -> Result<WaitsetDispatchRegistrationV1, WaitsetAccessErrorV1> {
    use crate::sched::timed_wait_dispatch_core::{WaitRegistrationV1, register_wait};
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || current_pid != Some(pid) {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let writer = begin_config_write(&SLOT_CONTROLS[idx], pid)?;
    let generation = SLOT_CONTROLS[idx]
        .timer_wake
        .register(pid, &READY_MASKS[idx])
        .map_err(|()| WaitsetAccessErrorV1::WaitRegistrationExhausted)?;
    let configuration = register_wait(
        WaitRegistrationV1 {
            wait_mask: mask,
            deadline_tick: deadline_tick.unwrap_or(0),
            out_ptr,
            out_len,
        },
        || Ok::<_, WaitsetAccessErrorV1>(writer),
        |configuration| {
            WAIT_MASKS[idx].store(configuration.wait_mask, Ordering::Release);
            set_registration_deadline(idx, configuration.deadline_tick);
            WAIT_OUT_PTR[idx].store(configuration.out_ptr, Ordering::Release);
            WAIT_OUT_LEN[idx].store(configuration.out_len, Ordering::Release);
            // A newly registered wait cannot inherit another wait's preference.
            HANDOFF_TARGET[idx].store(0, Ordering::Release);
            BLOCKED_REASON[idx].store(blocked_reason, Ordering::Release);
            if !BLOCKED[idx].swap(true, Ordering::AcqRel) {
                BLOCKED_SINCE_TICK[idx].store(crate::sched::arch::tick_count(), Ordering::Release);
            }
        },
    )?;
    Ok(WaitsetDispatchRegistrationV1 {
        pid,
        generation,
        configuration,
        blocked_reason,
    })
}

/// Only the current, coherent EXO_WAITSET registration can separate its own
/// blocked state from reservation resource eligibility. The registered writer
/// retains the full-PID/generation owner and serializes legitimate timer/IPC
/// publication while the query runs; replacement cannot grant WFI.
#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisteredWaitReadinessV1 {
    Waiting,
    MatchingReady,
}

#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn with_registered_wait_resource_query<R>(
    registration: &WaitsetDispatchRegistrationV1,
    current_pid: u32,
    query: impl FnOnce(u32, RegisteredWaitReadinessV1) -> R,
) -> Result<R, WaitsetAccessErrorV1> {
    let pid = registration.pid;
    let idx = pid_index(pid);
    if pid == 0 || pid != current_pid || idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let control = &SLOT_CONTROLS[idx];
    let _writer = begin_registered_config_write(control, pid, registration.generation)?;
    let expected = registration.configuration;
    // Expiry publication belongs to this exact registration even when the
    // caller did not request TIMER0 as a returned event. Only the readiness
    // result is masked; masking the expiry witness would reject a valid timeout.
    let published_ready = READY_MASKS[idx].load(Ordering::Acquire);
    let ready = published_ready & expected.wait_mask;
    let deadline = WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire);
    if registration.blocked_reason != BLOCK_REASON_EXO_WAITSET
        || !control
            .timer_wake
            .registration_is_exact(pid, registration.generation)
        || !BLOCKED[idx].load(Ordering::Acquire)
        || BLOCKED_REASON[idx].load(Ordering::Acquire) != BLOCK_REASON_EXO_WAITSET
        || WAIT_MASKS[idx].load(Ordering::Acquire) != expected.wait_mask
        || (deadline != expected.deadline_tick
            && !(deadline == 0 && published_ready & abi::waitset::WAITSET_TIMER0 != 0))
        || WAIT_OUT_PTR[idx].load(Ordering::Acquire) != expected.out_ptr
        || WAIT_OUT_LEN[idx].load(Ordering::Acquire) != expected.out_len
    {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    Ok(query(
        pid,
        if ready == 0 {
            RegisteredWaitReadinessV1::Waiting
        } else {
            RegisteredWaitReadinessV1::MatchingReady
        },
    ))
}

/// Complete only this still-owned registration. Never clear a replacement
/// wait for the same PID, or a reused PID slot, after a stale query error.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn finish_registered_wait(
    registration: &WaitsetDispatchRegistrationV1,
    current_pid: u32,
) -> Result<(), WaitsetAccessErrorV1> {
    let pid = registration.pid;
    let idx = pid_index(pid);
    if pid == 0 || pid != current_pid || idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = begin_registered_config_write(&SLOT_CONTROLS[idx], pid, registration.generation)?;
    if registration.blocked_reason != BLOCK_REASON_EXO_WAITSET
        || BLOCKED_REASON[idx].load(Ordering::Acquire) != BLOCK_REASON_EXO_WAITSET
        || WAIT_MASKS[idx].load(Ordering::Acquire) != registration.configuration.wait_mask
        || WAIT_OUT_PTR[idx].load(Ordering::Acquire) != registration.configuration.out_ptr
        || WAIT_OUT_LEN[idx].load(Ordering::Acquire) != registration.configuration.out_len
    {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    clear_registered_wait_fields(idx);
    Ok(())
}

// The exact writer must be held. Do not clear READY_MASKS here: a producer
// after a caller's final consume must survive, just as before this completion.
fn clear_registered_wait_fields(idx: usize) {
    #[cfg(any(target_arch = "aarch64", test))]
    SLOT_CONTROLS[idx].timer_wake.cancel();
    BLOCKED[idx].store(false, Ordering::Release);
    BLOCKED_REASON[idx].store(BLOCK_REASON_NONE, Ordering::Release);
    BLOCKED_SINCE_TICK[idx].store(0, Ordering::Release);
    HANDOFF_TARGET[idx].store(0, Ordering::Release);
    WAIT_MASKS[idx].store(0, Ordering::Release);
    set_registration_deadline(idx, 0);
    WAIT_OUT_PTR[idx].store(0, Ordering::Release);
    WAIT_OUT_LEN[idx].store(0, Ordering::Release);
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A view available only inside the still-held exact registered writer. Its
/// snapshot/pop primitives never reacquire that writer or infer a new owner.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) struct RegisteredWaitCompletionViewV1 {
    idx: usize,
    wait_mask: u64,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl RegisteredWaitCompletionViewV1 {
    /// Only the registered-completion tests read the whole snapshot since
    /// stage 4b-3 retired the deferred blocking I/O probe.
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> WaitStateSnapshot {
        load_wait_snapshot_fields(self.idx)
    }

    pub(crate) fn pop_ready(&self, mask: u64) -> u64 {
        pop_ready_mask_at_index(self.idx, mask & self.wait_mask)
    }

    /// Return bits this same writer popped but could not act on. Only this
    /// registration's wait bits are restored; no new readiness is minted.
    #[cfg(test)]
    pub(crate) fn restore_ready(&self, mask: u64) {
        let mask = mask & self.wait_mask;
        if mask != 0 {
            READY_MASKS[self.idx].fetch_or(mask, Ordering::AcqRel);
        }
    }

    /// Borrow the local-return marker under this already-held registration
    /// writer. The public reader would try to enter the same slot again.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn local_return_revision(
        &self,
        pid: u32,
    ) -> Result<Option<u64>, WaitsetAccessErrorV1> {
        if pid == 0
            || pid_index(pid) != self.idx
            || SLOT_CONTROLS[self.idx].owner.load(Ordering::Acquire) != pid
        {
            return Err(WaitsetAccessErrorV1::InvalidPid);
        }
        let revision = SLOT_CONTROLS[self.idx]
            .local_return_revision
            .load(Ordering::Acquire);
        Ok((revision != 0).then_some(revision))
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The receipt is immutable identity, not an effect permit. Acquire the exact
/// writer before *any* caller effect; unbound/Busy/replaced waits run none.
/// `None` retains the registration. `Some` clears blocked/configuration under
/// this same writer, after the caller's copyout/unregister, without reacquiring.
/// This is independent of the stricter EXO_WAITSET current-process entry above.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn try_registered_wait_completion<R>(
    pid: u32,
    registration: Option<&WaitsetDispatchRegistrationV1>,
    expected_reason: u32,
    operation: impl FnOnce(&RegisteredWaitCompletionViewV1) -> Option<R>,
) -> Result<Option<R>, WaitsetAccessErrorV1> {
    let registration = registration.ok_or(WaitsetAccessErrorV1::ConfigSnapshotChanged)?;
    let idx = pid_index(pid);
    if pid == 0 || registration.pid != pid || idx >= MAX_ENVS {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = begin_registered_config_write(&SLOT_CONTROLS[idx], pid, registration.generation)?;
    let state = load_wait_snapshot_fields(idx);
    let expected = registration.configuration;
    if expected_reason == BLOCK_REASON_NONE
        || registration.blocked_reason != expected_reason
        || !state.blocked
        || state.blocked_reason != expected_reason
        || state.wait_mask != expected.wait_mask
        || (state.deadline_tick != expected.deadline_tick
            && !(state.deadline_tick == 0 && state.ready_mask & abi::waitset::WAITSET_TIMER0 != 0))
        || state.out_ptr != expected.out_ptr
        || state.out_len != expected.out_len
    {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    let result = operation(&RegisteredWaitCompletionViewV1 {
        idx,
        wait_mask: expected.wait_mask,
    });
    if result.is_some() {
        clear_registered_wait_fields(idx);
    }
    Ok(result)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Return an untransferred registration to this still-executing syscall's
/// stack owners. As in initial registration, contention is retried only before
/// the one effect. A resumer uses try_registered_wait_completion instead.
#[cfg(target_arch = "aarch64")]
pub(crate) fn complete_local_registered_wait<R>(
    pid: u32,
    registration: &WaitsetDispatchRegistrationV1,
    expected_reason: u32,
    operation: impl FnOnce(&RegisteredWaitCompletionViewV1) -> R,
) -> Result<R, WaitsetAccessErrorV1> {
    complete_local_registered_wait_with(
        pid,
        registration,
        expected_reason,
        operation,
        crate::proc::current_pid,
        core::hint::spin_loop,
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
fn complete_local_registered_wait_with<R>(
    pid: u32,
    registration: &WaitsetDispatchRegistrationV1,
    expected_reason: u32,
    operation: impl FnOnce(&RegisteredWaitCompletionViewV1) -> R,
    mut current_pid: impl FnMut() -> Option<u32>,
    mut contended: impl FnMut(),
) -> Result<R, WaitsetAccessErrorV1> {
    let mut operation = Some(operation);
    loop {
        if current_pid() != Some(pid) {
            return Err(WaitsetAccessErrorV1::InvalidPid);
        }
        match try_registered_wait_completion(pid, Some(registration), expected_reason, |view| {
            Some(operation
                .take()
                .unwrap_or_else(|| waitset_terminal_fail_stop())(
                view
            ))
        }) {
            Ok(Some(result)) => return Ok(result),
            Ok(None) => waitset_terminal_fail_stop(),
            Err(WaitsetAccessErrorV1::ConfigWriterBusy { .. }) => contended(),
            Err(error) => return Err(error),
        }
    }
}

#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisteredWaitFailureV1 {
    Busy(WaitsetAccessErrorV1),
    Stale(WaitsetAccessErrorV1),
    Invariant(WaitsetAccessErrorV1),
}

#[cfg(any(target_arch = "aarch64", test))]
fn registered_wait_failure(error: WaitsetAccessErrorV1) -> RegisteredWaitFailureV1 {
    match error {
        WaitsetAccessErrorV1::ConfigWriterBusy { .. } => RegisteredWaitFailureV1::Busy(error),
        WaitsetAccessErrorV1::InvalidPid
        | WaitsetAccessErrorV1::WrongOwner { .. }
        | WaitsetAccessErrorV1::PhaseUnavailable { .. }
        | WaitsetAccessErrorV1::ConfigSnapshotChanged => RegisteredWaitFailureV1::Stale(error),
        _ => RegisteredWaitFailureV1::Invariant(error),
    }
}

#[cfg(any(target_arch = "aarch64", test))]
#[must_use]
pub(crate) enum RegisteredWaitPollV1 {
    Waiting,
    Reevaluate,
    Busy(WaitsetAccessErrorV1),
    Finished(crate::sched::timed_wait_dispatch_core::RegisteredWaitReturnPermitV1),
    Invalidated(RegisteredWaitFailureV1),
}

/// One syscall's logical once owner. Only the existing scoped operations pin
/// slots; nothing is pinned across Busy, WFI or dispatch. Unfinished Drop is
/// an invariant violation, never an implicit fallible cleanup or user return.
#[cfg(any(target_arch = "aarch64", test))]
#[must_use]
pub(crate) struct RegisteredWaitOwnerV1 {
    lifetime: crate::sched::timed_wait_dispatch_core::RegisteredWaitLifetimeV1<
        WaitsetDispatchRegistrationV1,
    >,
}

#[cfg(any(target_arch = "aarch64", test))]
impl RegisteredWaitOwnerV1 {
    pub(crate) fn new(registration: WaitsetDispatchRegistrationV1) -> Self {
        Self {
            lifetime: crate::sched::timed_wait_dispatch_core::RegisteredWaitLifetimeV1::new(
                registration,
            ),
        }
    }
    pub(crate) fn registration(&self) -> &WaitsetDispatchRegistrationV1 {
        self.lifetime.registration()
    }
    #[cfg(test)]
    fn phase(&self) -> crate::sched::timed_wait_dispatch_core::RegisteredWaitPhaseV1 {
        self.lifetime.phase()
    }
    #[track_caller]
    fn invariant_stop(&self, site: u64, detail: u64) -> ! {
        #[cfg(test)]
        {
            let _ = (site, detail);
            waitset_terminal_fail_stop()
        }
        #[cfg(not(test))]
        {
            use crate::stop::{held, held_key as k};
            crate::stop::kernel_stop(
                abi::stop_record::StopClass::Invariant,
                crate::stop::WaitsetStopReason::RegisteredWaitInvariant,
                &[
                    held(k::PID, u64::from(self.registration().pid)),
                    held(k::PHASE, self.lifetime.phase() as u64),
                    held(k::GENERATION, self.registration().generation),
                    held(k::CODE, site),
                    held(k::DETAIL, detail),
                ],
            )
        }
    }
    pub(crate) fn capture_ready(&mut self, events: u64) {
        let completion = crate::sched::timed_wait_dispatch_core::CapturedWaitCompletionV1 {
            events,
            result: events.count_ones() as isize,
        };
        if self.lifetime.capture(completion).is_err() {
            self.invariant_stop(1, events);
        }
    }
    pub(crate) fn capture_dispatch_error(&mut self, result: isize) {
        if result >= 0
            || self
                .lifetime
                .capture(
                    crate::sched::timed_wait_dispatch_core::CapturedWaitCompletionV1 {
                        events: 0,
                        result,
                    },
                )
                .is_err()
        {
            self.invariant_stop(2, result as i64 as u64);
        }
    }
    pub(crate) fn transfer_after_actual_handoff(&mut self) {
        if self.lifetime.transfer_after_actual_handoff().is_err() {
            self.invariant_stop(3, 0);
        }
    }
    pub(crate) fn fail_closed(&self, failure: RegisteredWaitFailureV1) -> ! {
        let (kind, error) = match failure {
            RegisteredWaitFailureV1::Busy(error) => (1u64, error),
            RegisteredWaitFailureV1::Stale(error) => (2, error),
            RegisteredWaitFailureV1::Invariant(error) => (3, error),
        };
        self.invariant_stop(
            4,
            (kind << 32) | u64::from(error.dispatch_wait_error_code()),
        )
    }
    fn failure_poll(error: WaitsetAccessErrorV1) -> RegisteredWaitPollV1 {
        match registered_wait_failure(error) {
            RegisteredWaitFailureV1::Busy(error) => RegisteredWaitPollV1::Busy(error),
            failure => RegisteredWaitPollV1::Invalidated(failure),
        }
    }
    fn poll_finish(&mut self, current_pid: u32) -> RegisteredWaitPollV1 {
        match finish_registered_wait(self.registration(), current_pid) {
            Ok(()) => match self.lifetime.finish_after_exact_cleanup() {
                Ok(permit) => RegisteredWaitPollV1::Finished(permit),
                Err(()) => self.invariant_stop(4, 0),
            },
            Err(error) => Self::failure_poll(error),
        }
    }
    pub(crate) fn poll(
        &mut self,
        current_pid: u32,
        core_id: usize,
        now_tick: u64,
    ) -> RegisteredWaitPollV1 {
        use crate::sched::reservation::RegisteredWaitResourceEligibilityV1 as Eligibility;
        use crate::sched::timed_wait_dispatch_core::{
            RegisteredWaitPhaseV1 as Phase, empty_wait_completion,
        };
        match self.lifetime.phase() {
            Phase::CompletionCaptured => return self.poll_finish(current_pid),
            Phase::Waiting => {}
            _ => {
                return RegisteredWaitPollV1::Invalidated(RegisteredWaitFailureV1::Invariant(
                    WaitsetAccessErrorV1::ConfigSnapshotChanged,
                ));
            }
        }
        // Busy query preserves Waiting; it does not skip resource eligibility.
        let eligibility = match crate::sched::reservation::registered_wait_resource_eligibility(
            self.registration(),
            current_pid,
            core_id,
        ) {
            Ok(eligibility) => eligibility,
            Err(error) => return Self::failure_poll(error),
        };
        // Validate the exact registration and pop/capture under one writer.
        // On Busy here no ready bit was consumed. Finish uses a later scoped
        // writer and may be Busy, but then CompletionCaptured is immutable.
        let captured =
            with_registered_wait_resource_query(self.registration(), current_pid, |pid, _| {
                let registration = self.registration();
                let ready =
                    pop_ready_mask_at_index(pid_index(pid), registration.configuration.wait_mask);
                empty_wait_completion(
                    registration.configuration.wait_mask,
                    ready,
                    (registration.configuration.deadline_tick != 0)
                        .then_some(registration.configuration.deadline_tick),
                    now_tick,
                )
                .or_else(|| (eligibility == Eligibility::Ineligible).then_some(0))
            });
        match captured {
            Err(error) => Self::failure_poll(error),
            Ok(Some(events)) => {
                self.capture_ready(events);
                self.poll_finish(current_pid)
            }
            Ok(None) if eligibility == Eligibility::Eligible => RegisteredWaitPollV1::Waiting,
            Ok(None) => RegisteredWaitPollV1::Reevaluate,
        }
    }
}

#[cfg(any(target_arch = "aarch64", test))]
impl Drop for RegisteredWaitOwnerV1 {
    fn drop(&mut self) {
        use crate::sched::timed_wait_dispatch_core::RegisteredWaitPhaseV1 as Phase;
        if !matches!(
            self.lifetime.phase(),
            Phase::Finished | Phase::OwnershipTransferred
        ) {
            self.invariant_stop(5, 0);
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_timed_wait_dispatch(
    registration: &WaitsetDispatchRegistrationV1,
) -> Result<TimedWaitDispatchAttemptV1<'static>, WaitsetAccessErrorV1> {
    use crate::sched::timed_wait_dispatch_core::{
        TimedWaitDispatchAttemptV1 as Attempt, TimedWaitDispatchErrorV1, TimedWaitStateV1,
        prepare_timed_wait_dispatch,
    };
    let pid = registration.pid;
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || crate::proc::current_pid() != Some(pid) {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    match prepare_timed_wait_dispatch(
        pid,
        registration.configuration,
        || begin_registered_config_write(&SLOT_CONTROLS[idx], pid, registration.generation),
        || TimedWaitStateV1 {
            blocked: BLOCKED[idx].load(Ordering::Acquire),
            is_waitset: BLOCKED_REASON[idx].load(Ordering::Acquire) == BLOCK_REASON_EXO_WAITSET,
            wait_mask: WAIT_MASKS[idx].load(Ordering::Acquire),
            ready_mask: READY_MASKS[idx].load(Ordering::Acquire),
            deadline_tick: WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire),
            out_ptr: WAIT_OUT_PTR[idx].load(Ordering::Acquire),
            out_len: WAIT_OUT_LEN[idx].load(Ordering::Acquire),
        },
    ) {
        Ok(Attempt::Ready(inner)) => Ok(TimedWaitDispatchAttemptV1::Ready(
            TimedWaitDispatchCustodyV1 { inner },
        )),
        Ok(Attempt::AlreadyReady) => Ok(TimedWaitDispatchAttemptV1::AlreadyReady),
        Err(TimedWaitDispatchErrorV1::Acquisition(error)) => Err(error),
        Err(TimedWaitDispatchErrorV1::InvalidState) => {
            Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) struct BlockedWaitDispatchCustodyV1<'control> {
    inner: crate::sched::blocked_wait_dispatch_core::BlockedWaitDispatchCustodyV1<
        WaitsetConfigWriterV1<'control>,
    >,
}

#[cfg(target_arch = "aarch64")]
impl BlockedWaitDispatchCustodyV1<'_> {
    pub(crate) fn pid(&self) -> u32 {
        self.inner.pid()
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) enum BlockedWaitDispatchAttemptV1<'control> {
    Ready(BlockedWaitDispatchCustodyV1<'control>),
    AlreadyReady,
}

#[cfg(target_arch = "aarch64")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockedWaitDispatchFailureV1 {
    Selection(super::blocked_wait_dispatch_core::PullNextDispatchErrorV1),
    Wait(WaitsetAccessErrorV1),
    Publication { errno: isize, site: u32 },
    ReturnAdmissionDeferred,
}

#[cfg(target_arch = "aarch64")]
impl BlockedWaitDispatchFailureV1 {
    pub(crate) fn is_contended(self) -> bool {
        match self {
            Self::Selection(error) => error.is_registered_wait_contention(),
            Self::Wait(WaitsetAccessErrorV1::ConfigWriterBusy { .. })
            | Self::ReturnAdmissionDeferred => true,
            _ => false,
        }
        // CoreAlreadyOwnsSelection is this same core's live ledger owner.
        // Spinning cannot return to the stack that must release that owner.
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Diagnostic fields only. The existing failure classification controls dispatch.
    pub(crate) fn stop_detail(self) -> (u64, u64, u64) {
        use super::blocked_wait_dispatch_core::PullNextDispatchErrorV1 as Selection;
        match self {
            Self::Selection(error) => (
                1,
                match error {
                    Selection::InvalidDirectTarget => 1,
                    Selection::ExecutionIntroductionClosed => 2,
                    Selection::PidStateOperationClosed => 3,
                    Selection::CurrentPidChanged | Selection::SelectionCustodyLost { .. } => 4,
                    Selection::DirectTargetRunningElsewhere => 5,
                    Selection::HintMailboxBusy => 6,
                    Selection::HintIdentityStale(_) => 7,
                    Selection::RunnableSourceInconsistent => 8,
                    Selection::CoreAlreadyOwnsSelection => 9,
                    Selection::PidAlreadySelected => 10,
                    Selection::LedgerNonceExhausted => 11,
                    Selection::WakePublicationPending => 12,
                    Selection::RunnableSourceInFlight => 13,
                },
                match error {
                    Selection::HintIdentityStale(site) => u64::from(site),
                    Selection::SelectionCustodyLost { pid, site, check } => {
                        (u64::from(pid) << 32) | (u64::from(site) << 16) | u64::from(check)
                    }
                    _ => 0,
                },
            ),
            Self::Wait(error) => (2, u64::from(error.dispatch_wait_error_code()), 0),
            Self::Publication { errno, site } => (3, errno.unsigned_abs() as u64, u64::from(site)),
            Self::ReturnAdmissionDeferred => (4, 0, 0),
        }
    }

    pub(crate) fn errno(self) -> isize {
        match self {
            Self::Publication { errno, .. } => errno,
            Self::Selection(_) | Self::Wait(_) | Self::ReturnAdmissionDeferred => {
                -abi::errno::EBUSY
            }
        }
    }
}

#[cfg(target_arch = "aarch64")]
pub(crate) fn prepare_blocked_wait_dispatch(
    registration: &WaitsetDispatchRegistrationV1,
) -> Result<BlockedWaitDispatchAttemptV1<'static>, WaitsetAccessErrorV1> {
    prepare_blocked_wait_dispatch_for_notification(registration, false)
}

#[cfg(all(target_arch = "aarch64", any(test, kagiroi_linux_personality_active)))]
pub(crate) fn prepare_blocked_return_dispatch(
    pending: &BlockedReturnPendingV1,
) -> Result<BlockedWaitDispatchAttemptV1<'static>, WaitsetAccessErrorV1> {
    prepare_blocked_wait_dispatch_for_notification(&pending.registration, pending.callback_pending)
}

#[cfg(target_arch = "aarch64")]
fn prepare_blocked_wait_dispatch_for_notification(
    registration: &WaitsetDispatchRegistrationV1,
    callback_pending: bool,
) -> Result<BlockedWaitDispatchAttemptV1<'static>, WaitsetAccessErrorV1> {
    use crate::sched::blocked_wait_dispatch_core::{
        BlockedWaitDispatchAttemptV1 as Attempt, BlockedWaitDispatchErrorV1, BlockedWaitStateV1,
        prepare_blocked_wait_dispatch, prepare_callback_pending_dispatch,
    };
    use crate::sched::timed_wait_dispatch_core::WaitRegistrationV1;
    let pid = registration.pid;
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS || crate::proc::current_pid() != Some(pid) {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let prepare = if callback_pending {
        prepare_callback_pending_dispatch
    } else {
        prepare_blocked_wait_dispatch
    };
    match prepare(
        pid,
        registration.configuration,
        registration.blocked_reason,
        || begin_registered_config_write(&SLOT_CONTROLS[idx], pid, registration.generation),
        || BlockedWaitStateV1 {
            blocked: BLOCKED[idx].load(Ordering::Acquire),
            reason: BLOCKED_REASON[idx].load(Ordering::Acquire),
            configuration: WaitRegistrationV1 {
                wait_mask: WAIT_MASKS[idx].load(Ordering::Acquire),
                deadline_tick: WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire),
                out_ptr: WAIT_OUT_PTR[idx].load(Ordering::Acquire),
                out_len: WAIT_OUT_LEN[idx].load(Ordering::Acquire),
            },
            ready_mask: READY_MASKS[idx].load(Ordering::Acquire),
        },
    ) {
        Ok(Attempt::Ready(inner)) => Ok(BlockedWaitDispatchAttemptV1::Ready(
            BlockedWaitDispatchCustodyV1 { inner },
        )),
        Ok(Attempt::AlreadyReady) => Ok(BlockedWaitDispatchAttemptV1::AlreadyReady),
        Err(BlockedWaitDispatchErrorV1::Acquisition(error)) => Err(error),
        Err(BlockedWaitDispatchErrorV1::InvalidState) => {
            Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
        }
    }
}

impl Drop for WaitsetActiveOperationV1<'_> {
    fn drop(&mut self) {
        self.control
            .active_operations
            .fetch_sub(1, Ordering::Release);
    }
}

impl Drop for WaitsetConfigWriterV1<'_> {
    fn drop(&mut self) {
        let prior = self.control.config_sequence.fetch_add(1, Ordering::Release);
        if (prior & 1) == 0
            || self
                .control
                .config_writer
                .compare_exchange(self.pid, 0, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            waitset_terminal_fail_stop();
        }
    }
}

fn phase_allows_operation(phase: u32, allow_sealed: bool) -> bool {
    phase == WAITSET_SLOT_ACTIVE || (allow_sealed && phase == WAITSET_SLOT_SEALED)
}

#[inline]
fn shared_generation_claim_is_exact(pid: u32) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        crate::sched::arch::pid_state_generation_is_exact(pid)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        crate::sched::config::generation_claim_is_exact(pid)
    }
}

#[inline]
fn legacy_shared_generation_is_published(pid: u32) -> bool {
    #[cfg(target_arch = "aarch64")]
    {
        crate::sched::arch::pid_state_generation_is_published_exact(pid)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        crate::sched::config::generation_is_published_exact(pid)
    }
}

#[inline]
fn publication_frontier_is_current_exact_with(
    pid: u32,
    cohort_root: u64,
    cohort_root_generation: u64,
    cohort_is_current_exact: impl FnOnce(u32, u64, u64) -> bool,
    legacy_is_published: impl FnOnce(u32) -> bool,
) -> bool {
    if cohort_root == 0 {
        cohort_root_generation == 0 && legacy_is_published(pid)
    } else {
        cohort_root_generation != 0
            && cohort_is_current_exact(pid, cohort_root, cohort_root_generation)
    }
}

#[inline]
fn shared_generation_is_published(pid: u32) -> bool {
    let index = pid_index(pid);
    if pid == 0 || index >= MAX_ENVS {
        return false;
    }
    publication_frontier_is_current_exact_with(
        pid,
        WAITSET_COHORT_ROOT[index].load(Ordering::Acquire),
        WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        |full_pid, root, root_generation| {
            crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_exact(full_pid)
                .is_some_and(|admission| {
                    let identity = admission.identity();
                    identity.full_pid() == full_pid
                        && identity.root() == root
                        && identity.root_generation() == root_generation
                        && identity.cap_table_owner_generation() == u64::from(full_pid)
                })
        },
        legacy_shared_generation_is_published,
    )
}

#[cfg(test)]
fn shared_generation_is_always_published_for_test(_pid: u32) -> bool {
    true
}

fn begin_slot_operation(
    control: &WaitsetSlotControlV1,
    pid: u32,
    allow_sealed: bool,
) -> Result<WaitsetActiveOperationV1<'_>, WaitsetAccessErrorV1> {
    begin_slot_operation_with_publication(
        control,
        pid,
        allow_sealed,
        shared_generation_is_published,
    )
}

fn begin_slot_operation_with_publication(
    control: &WaitsetSlotControlV1,
    pid: u32,
    allow_sealed: bool,
    publication_is_exact: fn(u32) -> bool,
) -> Result<WaitsetActiveOperationV1<'_>, WaitsetAccessErrorV1> {
    begin_slot_operation_with_publication_and_hook(
        control,
        pid,
        allow_sealed,
        publication_is_exact,
        || {},
    )
}

fn begin_slot_operation_with_publication_and_hook(
    control: &WaitsetSlotControlV1,
    pid: u32,
    allow_sealed: bool,
    publication_is_exact: fn(u32) -> bool,
    before_increment: impl FnOnce(),
) -> Result<WaitsetActiveOperationV1<'_>, WaitsetAccessErrorV1> {
    if pid == 0 {
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let owner = control.owner.load(Ordering::Acquire);
    if owner != pid {
        return Err(WaitsetAccessErrorV1::WrongOwner {
            expected_pid: pid,
            observed_pid: owner,
        });
    }
    let phase = control.phase.load(Ordering::Acquire);
    if !phase_allows_operation(phase, allow_sealed) || !publication_is_exact(pid) {
        return Err(WaitsetAccessErrorV1::PhaseUnavailable { phase });
    }

    before_increment(); // production passes no-op; tests schedule the actual phase race here
    let mut active = control.active_operations.load(Ordering::Acquire);
    loop {
        if (active & WAITSET_OPERATION_GATE_CLOSED) != 0 {
            return Err(WaitsetAccessErrorV1::PhaseUnavailable {
                phase: control.phase.load(Ordering::Acquire),
            });
        }
        if (active & WAITSET_ACTIVE_OPERATION_MASK) == WAITSET_ACTIVE_OPERATION_MASK {
            return Err(WaitsetAccessErrorV1::OperationCounterExhausted);
        }
        match control.active_operations.compare_exchange_weak(
            active,
            active + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => active = observed,
        }
    }

    let observed_owner = control.owner.load(Ordering::Acquire);
    let observed_phase = control.phase.load(Ordering::Acquire);
    if observed_owner != pid
        || !phase_allows_operation(observed_phase, allow_sealed)
        || !publication_is_exact(pid)
    {
        control.active_operations.fetch_sub(1, Ordering::Release);
        if observed_owner != pid {
            return Err(WaitsetAccessErrorV1::WrongOwner {
                expected_pid: pid,
                observed_pid: observed_owner,
            });
        }
        return Err(WaitsetAccessErrorV1::PhaseUnavailable {
            phase: observed_phase,
        });
    }

    Ok(WaitsetActiveOperationV1 { control })
}

fn begin_config_write(
    control: &WaitsetSlotControlV1,
    pid: u32,
) -> Result<WaitsetConfigWriterV1<'_>, WaitsetAccessErrorV1> {
    begin_config_write_with_publication(control, pid, shared_generation_is_published)
}

#[cfg(any(target_arch = "aarch64", test))]
fn begin_registered_config_write(
    control: &WaitsetSlotControlV1,
    pid: u32,
    generation: u64,
) -> Result<WaitsetConfigWriterV1<'_>, WaitsetAccessErrorV1> {
    let writer = begin_config_write(control, pid)?;
    if !control.timer_wake.registration_is_exact(pid, generation) {
        return Err(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    Ok(writer)
}

fn begin_config_write_with_publication(
    control: &WaitsetSlotControlV1,
    pid: u32,
    publication_is_exact: fn(u32) -> bool,
) -> Result<WaitsetConfigWriterV1<'_>, WaitsetAccessErrorV1> {
    let operation =
        begin_slot_operation_with_publication(control, pid, false, publication_is_exact)?;
    if let Err(observed_pid) =
        control
            .config_writer
            .compare_exchange(0, pid, Ordering::AcqRel, Ordering::Acquire)
    {
        return Err(WaitsetAccessErrorV1::ConfigWriterBusy { observed_pid });
    }
    let observed_owner = control.owner.load(Ordering::Acquire);
    let observed_phase = control.phase.load(Ordering::Acquire);
    if observed_owner != pid || observed_phase != WAITSET_SLOT_ACTIVE || !publication_is_exact(pid)
    {
        if control
            .config_writer
            .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
        if observed_owner != pid {
            return Err(WaitsetAccessErrorV1::WrongOwner {
                expected_pid: pid,
                observed_pid: observed_owner,
            });
        }
        return Err(WaitsetAccessErrorV1::PhaseUnavailable {
            phase: observed_phase,
        });
    }
    let sequence = control.config_sequence.load(Ordering::Acquire);
    if (sequence & 1) != 0
        || control
            .config_sequence
            .compare_exchange(sequence, sequence + 1, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
    {
        if control
            .config_writer
            .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
        return Err(WaitsetAccessErrorV1::ConfigSequenceCorrupt);
    }
    Ok(WaitsetConfigWriterV1 {
        control,
        pid,
        _operation: operation,
    })
}

fn begin_config_read(
    control: &WaitsetSlotControlV1,
    pid: u32,
) -> Result<(WaitsetActiveOperationV1<'_>, u32), WaitsetAccessErrorV1> {
    begin_config_read_with_publication(control, pid, shared_generation_is_published)
}

fn begin_config_read_with_publication(
    control: &WaitsetSlotControlV1,
    pid: u32,
    publication_is_exact: fn(u32) -> bool,
) -> Result<(WaitsetActiveOperationV1<'_>, u32), WaitsetAccessErrorV1> {
    let operation =
        begin_slot_operation_with_publication(control, pid, true, publication_is_exact)?;
    let sequence = control.config_sequence.load(Ordering::Acquire);
    if (sequence & 1) != 0 {
        return Err(WaitsetAccessErrorV1::ConfigWriterBusy {
            observed_pid: control.config_writer.load(Ordering::Acquire),
        });
    }
    Ok((operation, sequence))
}

fn config_read_is_coherent(control: &WaitsetSlotControlV1, sequence: u32) -> bool {
    control.config_sequence.load(Ordering::Acquire) == sequence
}

fn clear_atomic_wait_fields(idx: usize) {
    // All drain work is before the terminal commit frontier. This shared
    // reset is bounded; config completion/image freeze never calls here.
    #[cfg(any(target_arch = "aarch64", test))]
    {
        let _activity = notification_stats::notification_activity();
        let cancelled = SLOT_CONTROLS[idx]
            .notification_wake
            .retire_closed_infallible();
        notification_stats::notification_add(
            NotificationCount::TerminalCancelledNotifications,
            cancelled,
        );
    }
    #[cfg(target_arch = "aarch64")]
    SLOT_CONTROLS[idx]
        .local_return_revision
        .store(0, Ordering::Release);
    #[cfg(target_arch = "aarch64")]
    SLOT_CONTROLS[idx].timer_wake.cancel();
    READY_MASKS[idx].store(0, Ordering::Release);
    WAIT_MASKS[idx].store(0, Ordering::Release);
    set_registration_deadline(idx, 0);
    WAIT_OUT_PTR[idx].store(0, Ordering::Release);
    WAIT_OUT_LEN[idx].store(0, Ordering::Release);
    BLOCKED[idx].store(false, Ordering::Release);
    BLOCKED_REASON[idx].store(BLOCK_REASON_NONE, Ordering::Release);
    BLOCKED_SINCE_TICK[idx].store(0, Ordering::Release);
    HANDOFF_TARGET[idx].store(0, Ordering::Release);
    RESUME_ATTEMPTS[idx].store(0, Ordering::Release);
    RESUME_SUCCESSES[idx].store(0, Ordering::Release);
}

#[track_caller]
fn waitset_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("waitset terminal invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::WaitsetStopReason::Terminal,
        &[],
    )
}

fn claim_slot_control(
    control: &WaitsetSlotControlV1,
    pid: u32,
    initialize: impl FnOnce(),
) -> WaitsetClaimOutcomeV1 {
    if pid == 0 {
        return WaitsetClaimOutcomeV1::InvalidPid;
    }
    if let Err(phase) = control.phase.compare_exchange(
        WAITSET_SLOT_FREE,
        WAITSET_SLOT_COMMITTING,
        Ordering::AcqRel,
        Ordering::Acquire,
    ) {
        return WaitsetClaimOutcomeV1::PhaseBusy { phase };
    }
    if control.active_operations.load(Ordering::Acquire) != 0 {
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        return WaitsetClaimOutcomeV1::ActiveOperationsPending;
    }
    let owner = control.owner.load(Ordering::Acquire);
    if owner != 0 {
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        return WaitsetClaimOutcomeV1::OwnerBusy { owner_pid: owner };
    }

    control.owner.store(pid, Ordering::Release);
    control.config_writer.store(0, Ordering::Release);
    control.config_sequence.store(0, Ordering::Release);
    initialize();
    #[cfg(any(target_arch = "aarch64", test))]
    if control.notification_wake.claim(pid).is_err() {
        waitset_terminal_fail_stop();
    }
    control
        .phase
        .store(WAITSET_SLOT_RESERVED, Ordering::Release);
    WaitsetClaimOutcomeV1::Claimed
}

fn publish_slot_control(control: &WaitsetSlotControlV1, pid: u32) -> bool {
    publish_slot_control_with_claim(control, pid, shared_generation_claim_is_exact)
}

fn publish_slot_control_with_claim(
    control: &WaitsetSlotControlV1,
    pid: u32,
    claim_is_exact: fn(u32) -> bool,
) -> bool {
    control.owner.load(Ordering::Acquire) == pid
        && pid != 0
        && claim_is_exact(pid)
        && control.active_operations.load(Ordering::Acquire) == 0
        && control.config_writer.load(Ordering::Acquire) == 0
        && (control.config_sequence.load(Ordering::Acquire) & 1) == 0
        && control
            .phase
            .compare_exchange(
                WAITSET_SLOT_RESERVED,
                WAITSET_SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
}

fn rollback_slot_control_claim(control: &WaitsetSlotControlV1, pid: u32, idx: usize) -> bool {
    if pid == 0 || control.owner.load(Ordering::Acquire) != pid {
        return false;
    }
    let phase = control.phase.load(Ordering::Acquire);
    if !matches!(phase, WAITSET_SLOT_RESERVED | WAITSET_SLOT_ACTIVE)
        || (phase == WAITSET_SLOT_ACTIVE && shared_generation_is_published(pid))
        || control.active_operations.load(Ordering::Acquire) != 0
        || control.config_writer.load(Ordering::Acquire) != 0
        || (control.config_sequence.load(Ordering::Acquire) & 1) != 0
        || control
            .phase
            .compare_exchange(
                phase,
                WAITSET_SLOT_COMMITTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
    {
        return false;
    }
    #[cfg(any(target_arch = "aarch64", test))]
    control.notification_wake.close_and_drain();
    clear_atomic_wait_fields(idx);
    if control
        .owner
        .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        waitset_terminal_fail_stop();
    }
    control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
    true
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WaitStateSnapshot {
    pub blocked: bool,
    pub blocked_reason: u32,
    pub blocked_since_tick: u64,
    pub wait_mask: u64,
    pub ready_mask: u64,
    pub deadline_tick: u64,
    pub out_ptr: u64,
    pub out_len: u32,
    pub handoff_target: u32,
    pub resume_attempts: u32,
    pub resume_successes: u32,
}

pub fn claim_pid(pid: u32) -> WaitsetClaimOutcomeV1 {
    if pid == 0 {
        return WaitsetClaimOutcomeV1::InvalidPid;
    }
    let idx = pid_index(pid);
    if idx >= SLOT_CONTROLS.len() {
        return WaitsetClaimOutcomeV1::InvalidPid;
    }
    claim_slot_control(&SLOT_CONTROLS[idx], pid, || clear_atomic_wait_fields(idx))
}

pub(crate) fn publish_pid(pid: u32) -> bool {
    let idx = pid_index(pid);
    pid != 0 && idx < SLOT_CONTROLS.len() && publish_slot_control(&SLOT_CONTROLS[idx], pid)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WaitsetCohortCustodyPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Sole move-only owner for one cohort-bound waitset generation.
#[must_use = "cohort waitset custody must be retained, rolled back, or retired"]
pub(crate) struct WaitsetCohortGenerationCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: WaitsetCohortCustodyPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

// A reversible image writer must never satisfy a terminal phase predicate.
#[cfg(any(test, target_arch = "aarch64"))]
const WAITSET_SLOT_IMAGE_FROZEN: u32 = 5;

#[cfg(any(test, target_arch = "aarch64"))]
const _: () = {
    // V4's diagnostic meanings track these actual phase/gate constants.
    assert!(WAITSET_SLOT_ACTIVE == 1 && WAITSET_SLOT_IMAGE_FROZEN == 5);
    assert!(WAITSET_OPERATION_GATE_CLOSED == 1 << 31);
    assert!(WaitsetCohortCustodyPhaseV1::VisibleRetained as u64 == 2);
};

#[cfg(any(test, kagiroi_linux_personality_active))]
struct WaitsetImageReplacementWriterV1 {
    index: usize,
    pid: u32,
    phase_acquisition: DecisionCasObservationV4,
    active_acquisition: u32,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A long-lived phase-admission owner, not a CPU-affine operation pin or
/// config writer. Closing phase prevents new successful operations; late
/// entrants are rejected by begin_slot_operation's second phase check.
#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) struct WaitsetImageQuiescenceV1 {
    cohort_tags: (u64, u64),
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    index: usize,
    pid: u32,
    phase_acquisition: DecisionCasObservationV4,
    closed: bool,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl WaitsetImageQuiescenceV1 {
    pub(crate) fn poll_ready(&mut self) -> Result<bool, ImageWaitsetRejection> {
        use ImageWaitsetRejectionKind as K;
        let control = &SLOT_CONTROLS[self.index];
        for (kind, expected, observed) in [
            (
                K::SlotOwner,
                u64::from(self.pid),
                u64::from(control.owner.load(Ordering::Acquire)),
            ),
            (
                K::SlotPhase,
                u64::from(WAITSET_SLOT_IMAGE_FROZEN),
                u64::from(control.phase.load(Ordering::Acquire)),
            ),
            (
                K::RootBinding,
                self.cohort_tags.0,
                WAITSET_COHORT_ROOT[self.index].load(Ordering::Acquire),
            ),
            (
                K::RootGenerationBinding,
                self.cohort_tags.1,
                WAITSET_COHORT_ROOT_GENERATION[self.index].load(Ordering::Acquire),
            ),
        ] {
            if expected != observed {
                return Err(ImageWaitsetRejection::comparison(kind, expected, observed));
            }
        }
        if self.closed {
            if control.active_operations.load(Ordering::Acquire) != WAITSET_OPERATION_GATE_CLOSED {
                waitset_terminal_fail_stop();
            }
            return Ok(true);
        }
        // This is the original writer's actual CAS, outside every other
        // domain writer. A nonzero count is pending, never a drain/spin.
        match control.active_operations.compare_exchange(
            0,
            WAITSET_OPERATION_GATE_CLOSED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(0) => {
                self.closed = true;
                Ok(true)
            }
            Ok(_) => unreachable!(),
            Err(active) if active & WAITSET_OPERATION_GATE_CLOSED == 0 => Ok(false),
            Err(_) => waitset_terminal_fail_stop(),
        }
    }
    fn into_writer(mut self) -> Result<WaitsetImageReplacementWriterV1, Self> {
        if !self.armed || !self.closed {
            return Err(self);
        }
        self.armed = false;
        Ok(WaitsetImageReplacementWriterV1 {
            index: self.index,
            pid: self.pid,
            phase_acquisition: self.phase_acquisition,
            // The successful poll CAS above returned exactly zero.
            active_acquisition: 0,
        })
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for WaitsetImageQuiescenceV1 {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let control = &SLOT_CONTROLS[self.index];
        if control.owner.load(Ordering::Acquire) != self.pid
            || control.phase.load(Ordering::Acquire) != WAITSET_SLOT_IMAGE_FROZEN
            || WAITSET_COHORT_ROOT[self.index].load(Ordering::Acquire) != self.cohort_tags.0
            || WAITSET_COHORT_ROOT_GENERATION[self.index].load(Ordering::Acquire)
                != self.cohort_tags.1
        {
            waitset_terminal_fail_stop();
        }
        if self.closed {
            if control
                .active_operations
                .compare_exchange(
                    WAITSET_OPERATION_GATE_CLOSED,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                waitset_terminal_fail_stop();
            }
        } else if control.active_operations.load(Ordering::Acquire) & WAITSET_OPERATION_GATE_CLOSED
            != 0
        {
            waitset_terminal_fail_stop();
        }
        // Pending abort preserves every existing operation count. They own
        // their own decrements; only phase admission is restored here.
        if control
            .phase
            .compare_exchange(
                WAITSET_SLOT_IMAGE_FROZEN,
                WAITSET_SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl WaitsetImageReplacementWriterV1 {
    fn into_quiescence(
        self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        cohort_tags: (u64, u64),
    ) -> WaitsetImageQuiescenceV1 {
        let owner = core::mem::ManuallyDrop::new(self);
        WaitsetImageQuiescenceV1 {
            identity,
            cohort_tags,
            index: owner.index,
            pid: owner.pid,
            phase_acquisition: owner.phase_acquisition,
            closed: true,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for WaitsetImageReplacementWriterV1 {
    fn drop(&mut self) {
        let control = &SLOT_CONTROLS[self.index];
        if control.owner.load(Ordering::Acquire) != self.pid
            || control.phase.load(Ordering::Acquire) != WAITSET_SLOT_IMAGE_FROZEN
            || control
                .active_operations
                .compare_exchange(
                    WAITSET_OPERATION_GATE_CLOSED,
                    0,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            || control
                .phase
                .compare_exchange(
                    WAITSET_SLOT_IMAGE_FROZEN,
                    WAITSET_SLOT_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
        {
            waitset_terminal_fail_stop();
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Reversible transfer of this PID's payload and exact cohort tags. The writer
/// remains held after the owner-local post-CAS move until this wrapper drops.
#[cfg(any(test, target_arch = "aarch64"))]
#[must_use = "resolve the old owner and retain the writer through new resident install"]
pub(crate) struct PreparedWaitsetImageReplacementV1 {
    tags: crate::proc::unpublished_generation::ImageDomainTagsV1,
    old: Option<WaitsetCohortGenerationCustodyV1>,
    successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    writer: Option<WaitsetImageReplacementWriterV1>,
    materialized: bool,
    committed: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedWaitsetImageReplacementV1 {
    fn return_unmaterialized_quiescence(
        mut self,
    ) -> (WaitsetCohortGenerationCustodyV1, WaitsetImageQuiescenceV1) {
        if self.materialized || self.committed {
            waitset_terminal_fail_stop();
        }
        self.committed = true;
        let old = self
            .old
            .take()
            .unwrap_or_else(|| waitset_terminal_fail_stop());
        let gate = self
            .writer
            .take()
            .unwrap_or_else(|| waitset_terminal_fail_stop())
            .into_quiescence(old.identity, self.tags.at(old.identity));
        (old, gate)
    }
    pub(crate) const fn new_identity_exact(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.successor
    }

    /// The caller's own swap (DESIGN-EXEC-1210): the thread runs its own
    /// 221, so none of its waits is registered, blocked or owed a return.
    #[cfg(target_arch = "aarch64")]
    pub(crate) fn validates_own_swap(&self) -> bool {
        let index = pid_index(self.successor.full_pid());
        let identity = self
            .old
            .as_ref()
            .map(|owner| owner.identity)
            .unwrap_or(self.successor);
        self.writer_retains_exact(identity)
            && SLOT_CONTROLS[index]
                .local_return_revision
                .load(Ordering::Acquire)
                == 0
            && !BLOCKED[index].load(Ordering::Acquire)
            && BLOCKED_REASON[index].load(Ordering::Acquire) == BLOCK_REASON_NONE
    }

    fn writer_retains_exact(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> bool {
        self.writer_rejection(identity).is_none()
    }

    /// Shared by the actual preparer and its held checks. Each rejecting load
    /// is read once, in the original short-circuit order, before any rollback.
    fn writer_rejection(
        &self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) -> Option<ImageWaitsetRejection> {
        let (root_tag, generation_tag) = self.tags.at(identity);
        use ImageWaitsetRejectionKind as K;
        let index = pid_index(identity.full_pid());
        let Some(writer) = self.writer.as_ref() else {
            return Some(ImageWaitsetRejection::before_writer(K::WriterMissing));
        };
        let compare = |kind, expected, observed| {
            (expected != observed).then(|| {
                ImageWaitsetRejection::comparison(kind, expected, observed)
                    .with_acquired_writer(writer.phase_acquisition, writer.active_acquisition)
            })
        };
        if let Some(r) = compare(K::WriterIndex, index as u64, writer.index as u64) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::WriterPid,
            u64::from(identity.full_pid()),
            u64::from(writer.pid),
        ) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::WriterOwner,
            u64::from(identity.full_pid()),
            u64::from(SLOT_CONTROLS[index].owner.load(Ordering::Acquire)),
        ) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::WriterPhase,
            u64::from(WAITSET_SLOT_IMAGE_FROZEN),
            u64::from(SLOT_CONTROLS[index].phase.load(Ordering::Acquire)),
        ) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::WriterActiveOperations,
            u64::from(WAITSET_OPERATION_GATE_CLOSED),
            u64::from(
                SLOT_CONTROLS[index]
                    .active_operations
                    .load(Ordering::Acquire),
            ),
        ) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::ConfigWriter,
            0,
            u64::from(SLOT_CONTROLS[index].config_writer.load(Ordering::Acquire)),
        ) {
            return Some(r);
        }
        let sequence = SLOT_CONTROLS[index].config_sequence.load(Ordering::Acquire);
        if sequence & 1 != 0 {
            return Some(
                ImageWaitsetRejection::comparison(K::ConfigSequence, 0, u64::from(sequence))
                    .with_acquired_writer(writer.phase_acquisition, writer.active_acquisition),
            );
        }
        if let Some(r) = compare(
            K::WriterRoot,
            root_tag,
            WAITSET_COHORT_ROOT[index].load(Ordering::Acquire),
        ) {
            return Some(r);
        }
        if let Some(r) = compare(
            K::WriterRootGeneration,
            generation_tag,
            WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
        ) {
            return Some(r);
        }
        None
    }

    fn set_root_tuple_infallible(
        &mut self,
        identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    ) {
        let (root_tag, generation_tag) = self.tags.at(identity);
        let index = pid_index(identity.full_pid());
        WAITSET_COHORT_ROOT_GENERATION[index].store(generation_tag, Ordering::Release);
        WAITSET_COHORT_ROOT[index].store(root_tag, Ordering::Release);
    }

    pub(crate) fn materialize_hidden_infallible(&mut self) {
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| waitset_terminal_fail_stop())
            .identity;
        if self.committed || self.materialized || !self.writer_retains_exact(old) {
            waitset_terminal_fail_stop();
        }
        self.set_root_tuple_infallible(self.successor);
        self.materialized = true;
    }

    /// Only local ownership moves here: no atomics, allocation, admission or
    /// global revalidation follows the common selector CAS.
    pub(crate) fn commit_owner_after_selector_infallible(
        &mut self,
    ) -> WaitsetCohortGenerationCustodyV1 {
        if self.committed || !self.materialized {
            waitset_terminal_fail_stop();
        }
        let mut owner = self
            .old
            .take()
            .unwrap_or_else(|| waitset_terminal_fail_stop());
        owner.identity = self.successor;
        owner.phase = WaitsetCohortCustodyPhaseV1::VisibleRetained;
        self.committed = true;
        owner
    }

    /// Return old custody while retaining this exact writer until the old
    /// resident and all rollback resources are installed. Drop releases it.
    pub(crate) fn rollback_owner_before_selector(&mut self) -> WaitsetCohortGenerationCustodyV1 {
        if self.committed {
            waitset_terminal_fail_stop();
        }
        let old = self
            .old
            .as_ref()
            .unwrap_or_else(|| waitset_terminal_fail_stop())
            .identity;
        let observed = if self.materialized {
            self.successor
        } else {
            old
        };
        if !self.writer_retains_exact(observed) {
            waitset_terminal_fail_stop();
        }
        if self.materialized {
            self.set_root_tuple_infallible(old);
        }
        let owner = self
            .old
            .take()
            .unwrap_or_else(|| waitset_terminal_fail_stop());
        self.committed = true;
        self.successor = old;
        self.materialized = false;
        owner
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedWaitsetImageReplacementV1 {
    fn drop(&mut self) {
        if !self.committed {
            // Never discard a live old owner or reopen a partially moved PID.
            core::mem::forget(self.old.take());
            core::mem::forget(self.writer.take());
            waitset_terminal_fail_stop();
        }
        if self.writer.is_some() && !self.writer_retains_exact(self.successor) {
            waitset_terminal_fail_stop();
        }
        drop(self.writer.take());
    }
}

impl WaitsetCohortGenerationCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: WaitsetCohortCustodyPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// Borrowing this real retained owner is the sole quiescence constructor.
    /// It acquires no config writer and leaves existing operations untouched.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn begin_image_replacement_quiescence(
        &self,
    ) -> Result<WaitsetImageQuiescenceV1, ImageWaitsetRejection> {
        let cohort_tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            self.identity,
            self.phase == WaitsetCohortCustodyPhaseV1::SharedMember,
        )
        .at(self.identity);
        use ImageWaitsetRejectionKind as K;
        if !self.armed {
            return Err(ImageWaitsetRejection::comparison(K::OwnerUnarmed, 1, 0));
        }
        if !matches!(
            self.phase,
            WaitsetCohortCustodyPhaseV1::VisibleRetained
                | WaitsetCohortCustodyPhaseV1::SharedMember
        ) {
            return Err(ImageWaitsetRejection::comparison(
                K::OwnerState,
                WaitsetCohortCustodyPhaseV1::VisibleRetained as u64,
                self.phase as u64,
            ));
        }
        let index = pid_index(self.identity.full_pid());
        let Some(control) = SLOT_CONTROLS.get(index) else {
            return Err(ImageWaitsetRejection::comparison(
                K::SlotIndex,
                SLOT_CONTROLS.len() as u64,
                index as u64,
            ));
        };
        for (kind, expected, observed) in [
            (
                K::SlotOwner,
                u64::from(self.identity.full_pid()),
                u64::from(control.owner.load(Ordering::Acquire)),
            ),
            (
                K::RootBinding,
                cohort_tags.0,
                WAITSET_COHORT_ROOT[index].load(Ordering::Acquire),
            ),
            (
                K::RootGenerationBinding,
                cohort_tags.1,
                WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            ),
        ] {
            if expected != observed {
                return Err(ImageWaitsetRejection::comparison(kind, expected, observed));
            }
        }
        let observed = control.phase.compare_exchange(
            WAITSET_SLOT_ACTIVE,
            WAITSET_SLOT_IMAGE_FROZEN,
            Ordering::AcqRel,
            Ordering::Acquire,
        );
        let phase_acquisition = DecisionCasObservationV4 {
            expected: u64::from(WAITSET_SLOT_ACTIVE),
            desired: u64::from(WAITSET_SLOT_IMAGE_FROZEN),
            observed: u64::from(match observed {
                Ok(v) | Err(v) => v,
            }),
        };
        if observed.is_err() {
            return Err(ImageWaitsetRejection {
                phase_acquisition: Some(phase_acquisition),
                ..ImageWaitsetRejection::before_writer(K::PhaseCompareExchange)
            });
        }
        Ok(WaitsetImageQuiescenceV1 {
            identity: self.identity,
            cohort_tags,
            index,
            pid: self.identity.full_pid(),
            phase_acquisition,
            closed: false,
            armed: true,
            _not_sync: core::marker::PhantomData,
        })
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    /// The binding is comparison evidence; this actual old owner and the
    /// already quiescent gate supply custody. No ordinary public query opens it.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn prepare_image_replacement(
        self,
        binding: &crate::proc::unpublished_generation::ImageRuntimeBindingV1<'_>,
        quiescence: WaitsetImageQuiescenceV1,
    ) -> Result<
        PreparedWaitsetImageReplacementV1,
        (Self, WaitsetImageQuiescenceV1, ImageWaitsetRejection),
    > {
        let identities = (binding.is_shared()
            == (self.phase == WaitsetCohortCustodyPhaseV1::SharedMember))
            .then(|| binding.identities_exact())
            .flatten();
        let Some((old, successor)) = identities else {
            return Err((
                self,
                quiescence,
                ImageWaitsetRejection::before_writer(ImageWaitsetRejectionKind::SelectorBefore),
            ));
        };
        let prepared = self.prepare_image_replacement_bound(old, successor, quiescence)?;
        if binding.identities_exact() != Some((old, successor)) {
            let (old, gate) = prepared.return_unmaterialized_quiescence();
            return Err((
                old,
                gate,
                ImageWaitsetRejection::before_writer(ImageWaitsetRejectionKind::SelectorAfter),
            ));
        }
        Ok(prepared)
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn prepare_image_replacement_bound(
        self,
        old: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        successor: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
        quiescence: WaitsetImageQuiescenceV1,
    ) -> Result<
        PreparedWaitsetImageReplacementV1,
        (Self, WaitsetImageQuiescenceV1, ImageWaitsetRejection),
    > {
        let tags = crate::proc::unpublished_generation::ImageDomainTagsV1::before(
            old,
            self.phase == WaitsetCohortCustodyPhaseV1::SharedMember,
        );

        use ImageWaitsetRejectionKind as K;
        let reject = (|| {
            let compare = |kind, expected, observed| {
                ImageWaitsetRejection::comparison(kind, expected, observed)
            };
            if !self.armed {
                return Some(compare(K::OwnerUnarmed, 1, 0));
            }
            if !matches!(
                self.phase,
                WaitsetCohortCustodyPhaseV1::VisibleRetained
                    | WaitsetCohortCustodyPhaseV1::SharedMember
            ) {
                return Some(compare(
                    K::OwnerState,
                    WaitsetCohortCustodyPhaseV1::VisibleRetained as u64,
                    self.phase as u64,
                ));
            }
            if self.identity != old || quiescence.identity != old {
                return Some(compare(K::OwnerIdentity, 1, 0));
            }
            if old.full_pid() != successor.full_pid() {
                return Some(compare(
                    K::SuccessorPid,
                    u64::from(old.full_pid()),
                    u64::from(successor.full_pid()),
                ));
            }
            if old.root() == successor.root() {
                return Some(compare(K::SuccessorRoot, old.root(), successor.root()));
            }
            if old.cap_table_owner_generation() != successor.cap_table_owner_generation() {
                return Some(compare(
                    K::SuccessorCapGeneration,
                    old.cap_table_owner_generation(),
                    successor.cap_table_owner_generation(),
                ));
            }
            None
        })();
        if let Some(rejected) = reject {
            return Err((self, quiescence, rejected));
        }
        let writer = match quiescence.into_writer() {
            Ok(writer) => writer,
            Err(gate) => {
                return Err((
                    self,
                    gate,
                    ImageWaitsetRejection::before_writer(K::WriterMissing),
                ));
            }
        };
        let prepared = PreparedWaitsetImageReplacementV1 {
            tags,
            old: Some(self),
            successor,
            writer: Some(writer),
            materialized: false,
            committed: false,
        };
        if let Some(rejected) = prepared.writer_rejection(old) {
            let (old, gate) = prepared.return_unmaterialized_quiescence();
            return Err((old, gate, rejected));
        }
        Ok(prepared)
    }

    #[cfg_attr(
        all(not(test), target_arch = "aarch64"),
        allow(
            dead_code,
            reason = "x86_64 Phase 5 validates this waitset identity directly; the AArch64 Phase 6 lifecycle origin is not connected"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    #[cfg(target_arch = "x86_64")]
    pub(crate) fn revalidate_claimed_exact(&self) -> bool {
        self.phase == WaitsetCohortCustodyPhaseV1::Claimed
            && self.slot_generation_matches(WAITSET_SLOT_RESERVED)
    }

    pub(crate) fn revalidate_hidden_or_visible_exact(&self) -> bool {
        self.slot_generation_matches(WAITSET_SLOT_ACTIVE)
    }

    fn slot_generation_matches(&self, slot_phase: u32) -> bool {
        let pid = self.identity.full_pid();
        let index = pid_index(pid);
        self.armed
            && index < SLOT_CONTROLS.len()
            && SLOT_CONTROLS[index].owner.load(Ordering::Acquire) == pid
            && SLOT_CONTROLS[index].phase.load(Ordering::Acquire) == slot_phase
            && WAITSET_COHORT_ROOT[index].load(Ordering::Acquire) == self.identity.root()
            && WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                == self.identity.root_generation()
    }

    /// Performs the last waitset atomic write before the selector CAS.
    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        if self.phase != WaitsetCohortCustodyPhaseV1::Claimed
            || !self.armed
            || WAITSET_COHORT_ROOT[pid_index(self.identity.full_pid())].load(Ordering::Acquire)
                != self.identity.root()
            || WAITSET_COHORT_ROOT_GENERATION[pid_index(self.identity.full_pid())]
                .load(Ordering::Acquire)
                != self.identity.root_generation()
            || !publish_pid(self.identity.full_pid())
        {
            core::mem::forget(self);
            waitset_terminal_fail_stop();
        }
        self.phase = WaitsetCohortCustodyPhaseV1::HiddenResident;
        self
    }

    /// Post-selector-CAS ownership transition only; no table or atomic is
    /// modified.
    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if self.phase != WaitsetCohortCustodyPhaseV1::HiddenResident
            || !self.revalidate_hidden_or_visible_exact()
            || !shared_generation_is_published(self.identity.full_pid())
        {
            waitset_terminal_fail_stop();
        }
        self.phase = WaitsetCohortCustodyPhaseV1::VisibleRetained;
    }

    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = pid_index(self.identity.full_pid());
        if self.phase != WaitsetCohortCustodyPhaseV1::VisibleRetained
            || !self.armed
            || index >= SLOT_CONTROLS.len()
            || SLOT_CONTROLS[index].owner.load(Ordering::Acquire) != 0
            || SLOT_CONTROLS[index].phase.load(Ordering::Acquire) != WAITSET_SLOT_FREE
            || WAITSET_COHORT_ROOT[index].load(Ordering::Acquire) != 0
            || WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire) != 0
        {
            core::mem::forget(self);
            waitset_terminal_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == WaitsetCohortCustodyPhaseV1::SharedMember {
            return;
        }
        let pid = self.identity.full_pid();
        let index = pid_index(pid);
        if self.phase == WaitsetCohortCustodyPhaseV1::VisibleRetained
            || index >= SLOT_CONTROLS.len()
            || shared_generation_is_published(pid)
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    pid,
                    self.identity.root(),
                )
                .is_some()
            || WAITSET_COHORT_ROOT[index].load(Ordering::Acquire) != self.identity.root()
            || WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire)
                != self.identity.root_generation()
        {
            self.armed = false;
            waitset_terminal_fail_stop();
        }
        let expected_phase = match self.phase {
            WaitsetCohortCustodyPhaseV1::Claimed => WAITSET_SLOT_RESERVED,
            WaitsetCohortCustodyPhaseV1::HiddenResident => WAITSET_SLOT_ACTIVE,
            WaitsetCohortCustodyPhaseV1::VisibleRetained
            | WaitsetCohortCustodyPhaseV1::SharedMember => unreachable!(),
        };
        let control = &SLOT_CONTROLS[index];
        if control
            .phase
            .compare_exchange(
                expected_phase,
                WAITSET_SLOT_COMMITTING,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
            || control.active_operations.load(Ordering::Acquire) != 0
            || control.config_writer.load(Ordering::Acquire) != 0
            || (control.config_sequence.load(Ordering::Acquire) & 1) != 0
        {
            self.armed = false;
            waitset_terminal_fail_stop();
        }
        #[cfg(any(target_arch = "aarch64", test))]
        control.notification_wake.close_and_drain();
        clear_atomic_wait_fields(index);
        if WAITSET_COHORT_ROOT[index]
            .compare_exchange(self.identity.root(), 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.armed = false;
            waitset_terminal_fail_stop();
        }
        if WAITSET_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                self.identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            self.armed = false;
            waitset_terminal_fail_stop();
        }
        if control
            .owner
            .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            self.armed = false;
            waitset_terminal_fail_stop();
        }
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        self.armed = false;
    }
}

impl Drop for WaitsetCohortGenerationCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

pub(crate) fn bind_cohort_generation_claim_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<WaitsetCohortGenerationCustodyV1> {
    let pid = identity.full_pid();
    let index = pid_index(pid);
    if index >= SLOT_CONTROLS.len()
        || identity.root() == 0
        || SLOT_CONTROLS[index].owner.load(Ordering::Acquire) != pid
        || SLOT_CONTROLS[index].phase.load(Ordering::Acquire) != WAITSET_SLOT_RESERVED
    {
        return None;
    }
    if WAITSET_COHORT_ROOT_GENERATION[index]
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
    if WAITSET_COHORT_ROOT[index]
        .compare_exchange(0, identity.root(), Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        if WAITSET_COHORT_ROOT_GENERATION[index]
            .compare_exchange(
                identity.root_generation(),
                0,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
        return None;
    }
    Some(WaitsetCohortGenerationCustodyV1 {
        identity,
        phase: WaitsetCohortCustodyPhaseV1::Claimed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

pub(crate) fn rollback_pid_claim(pid: u32) -> bool {
    let idx = pid_index(pid);
    pid != 0
        && idx < SLOT_CONTROLS.len()
        && WAITSET_COHORT_ROOT[idx].load(Ordering::Acquire) == 0
        && WAITSET_COHORT_ROOT_GENERATION[idx].load(Ordering::Acquire) == 0
        && rollback_slot_control_claim(&SLOT_CONTROLS[idx], pid, idx)
}

pub(crate) fn generation_claim_is_exact(pid: u32) -> bool {
    let idx = pid_index(pid);
    if pid == 0 || idx >= SLOT_CONTROLS.len() {
        return false;
    }
    let control = &SLOT_CONTROLS[idx];
    control.owner.load(Ordering::Acquire) == pid
        && matches!(
            control.phase.load(Ordering::Acquire),
            WAITSET_SLOT_RESERVED | WAITSET_SLOT_ACTIVE
        )
}

#[cfg_attr(
    target_arch = "x86_64",
    allow(
        dead_code,
        reason = "AArch64 composite readiness consumes the local waitset publication predicate"
    )
)]
/// Registration preparation, before the shared generation becomes visible.
/// Operation admission separately requires `shared_generation_is_published`.
pub(crate) fn generation_is_locally_published_exact(pid: u32) -> bool {
    let idx = pid_index(pid);
    if pid == 0 || idx >= SLOT_CONTROLS.len() {
        return false;
    }
    let control = &SLOT_CONTROLS[idx];
    control.owner.load(Ordering::Acquire) == pid
        && control.phase.load(Ordering::Acquire) == WAITSET_SLOT_ACTIVE
}

#[inline]
pub fn signal(pid: u32, mask: u64) {
    let _ = signal_exact(pid, mask);
}

#[inline]
pub fn signal_exact(pid: u32, mask: u64) -> WaitsetAccessOutcomeV1<()> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= READY_MASKS.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _operation = match begin_slot_operation(&SLOT_CONTROLS[idx], pid, true) {
        Ok(operation) => operation,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    if mask == 0 {
        return WaitsetAccessOutcomeV1::Applied(());
    }
    READY_MASKS[idx].fetch_or(mask, Ordering::AcqRel);
    // A waiter polls this mask only after a publication or its own tick.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    crate::sched::arch::publish_wait_wake(pid);
    WaitsetAccessOutcomeV1::Applied(())
}

pub fn pop_ready(pid: u32, mask: u64) -> u64 {
    match pop_ready_exact(pid, mask) {
        WaitsetAccessOutcomeV1::Applied(ready) => ready,
        WaitsetAccessOutcomeV1::Rejected(_) => 0,
    }
}

pub fn pop_ready_exact(pid: u32, mask: u64) -> WaitsetAccessOutcomeV1<u64> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= READY_MASKS.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _operation = match begin_slot_operation(&SLOT_CONTROLS[idx], pid, false) {
        Ok(operation) => operation,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    if mask == 0 {
        return WaitsetAccessOutcomeV1::Applied(0);
    }
    WaitsetAccessOutcomeV1::Applied(pop_ready_mask_at_index(idx, mask))
}

fn pop_ready_mask_at_index(idx: usize, mask: u64) -> u64 {
    loop {
        let cur = READY_MASKS[idx].load(Ordering::Acquire);
        let ready = cur & mask;
        if ready == 0 {
            return 0;
        }
        let next = cur & !ready;
        if READY_MASKS[idx]
            .compare_exchange(cur, next, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            return ready;
        }
    }
}

pub fn begin_wait(pid: u32, mask: u64, deadline_tick: Option<u64>, out_ptr: u64, out_len: u32) {
    let _ = begin_wait_exact(pid, mask, deadline_tick, out_ptr, out_len);
}

pub fn begin_wait_exact(
    pid: u32,
    mask: u64,
    deadline_tick: Option<u64>,
    out_ptr: u64,
    out_len: u32,
) -> WaitsetAccessOutcomeV1<()> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= WAIT_MASKS.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = match begin_config_write(&SLOT_CONTROLS[idx], pid) {
        Ok(writer) => writer,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    #[cfg(target_arch = "aarch64")]
    if SLOT_CONTROLS[idx]
        .timer_wake
        .register(pid, &READY_MASKS[idx])
        .is_err()
    {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::WaitRegistrationExhausted);
    }
    WAIT_MASKS[idx].store(mask, Ordering::Release);
    set_registration_deadline(idx, deadline_tick.unwrap_or(0));
    WAIT_OUT_PTR[idx].store(out_ptr, Ordering::Release);
    WAIT_OUT_LEN[idx].store(out_len, Ordering::Release);
    WaitsetAccessOutcomeV1::Applied(())
}

pub fn clear_wait(pid: u32) {
    let _ = clear_wait_exact(pid);
}

pub fn clear_wait_exact(pid: u32) -> WaitsetAccessOutcomeV1<()> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= WAIT_MASKS.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = match begin_config_write(&SLOT_CONTROLS[idx], pid) {
        Ok(writer) => writer,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    // End the wait under the same writer that clears its mask. A separate
    // set_blocked(false) can lose to a timer writer and leave an empty wait
    // marked blocked, allowing the return handoff to lose the current task.
    clear_registered_wait_fields(idx);
    WaitsetAccessOutcomeV1::Applied(())
}

#[inline]
pub fn set_blocked(pid: u32, blocked: bool) {
    let _ = set_blocked_exact(pid, blocked);
}

#[inline]
pub fn set_blocked_exact(pid: u32, blocked: bool) -> WaitsetAccessOutcomeV1<()> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= BLOCKED.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = match begin_config_write(&SLOT_CONTROLS[idx], pid) {
        Ok(writer) => writer,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    let prev = BLOCKED[idx].swap(blocked, Ordering::AcqRel);
    if !blocked {
        #[cfg(target_arch = "aarch64")]
        SLOT_CONTROLS[idx].timer_wake.cancel();
    }
    if blocked {
        if !prev {
            BLOCKED_SINCE_TICK[idx].store(crate::sched::arch::tick_count(), Ordering::Release);
        }
    } else {
        BLOCKED_SINCE_TICK[idx].store(0, Ordering::Release);
        BLOCKED_REASON[idx].store(BLOCK_REASON_NONE, Ordering::Release);
        HANDOFF_TARGET[idx].store(0, Ordering::Release);
    }
    WaitsetAccessOutcomeV1::Applied(())
}

#[inline]
pub fn is_blocked(pid: u32) -> bool {
    match is_blocked_exact(pid) {
        WaitsetAccessOutcomeV1::Applied(blocked) => blocked,
        WaitsetAccessOutcomeV1::Rejected(_) => false,
    }
}

/// Dispatch admission reads the blocked flag through this. A read refused
/// because another execution is writing the slot (a timer publication, a
/// peer's resume) cannot show that no wait is registered, so it answers true
/// and the candidate is judged again later. `is_blocked` answers false there,
/// which let a selector dispatch a waiter whose registration was still live:
/// its syscall returned the saved first argument and the slot stayed blocked.
#[inline]
pub fn may_be_blocked(pid: u32) -> bool {
    match is_blocked_exact(pid) {
        WaitsetAccessOutcomeV1::Applied(blocked) => blocked,
        WaitsetAccessOutcomeV1::Rejected(
            WaitsetAccessErrorV1::ConfigWriterBusy { .. }
            | WaitsetAccessErrorV1::ConfigSnapshotChanged,
        ) => true,
        WaitsetAccessOutcomeV1::Rejected(_) => false,
    }
}

#[inline]
pub fn is_blocked_exact(pid: u32) -> WaitsetAccessOutcomeV1<bool> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= BLOCKED.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let control = &SLOT_CONTROLS[idx];
    let (_operation, sequence) = match begin_config_read(control, pid) {
        Ok(read) => read,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    let blocked = BLOCKED[idx].load(Ordering::Acquire);
    if !config_read_is_coherent(control, sequence) {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    WaitsetAccessOutcomeV1::Applied(blocked)
}

#[inline]
pub fn set_blocked_reason(pid: u32, reason: u32) {
    let _ = set_blocked_reason_exact(pid, reason);
}

#[inline]
pub fn set_blocked_reason_exact(pid: u32, reason: u32) -> WaitsetAccessOutcomeV1<()> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= BLOCKED_REASON.len() {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let _writer = match begin_config_write(&SLOT_CONTROLS[idx], pid) {
        Ok(writer) => writer,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    BLOCKED_REASON[idx].store(reason, Ordering::Release);
    WaitsetAccessOutcomeV1::Applied(())
}

#[inline]
pub fn snapshot_exact(pid: u32) -> WaitsetAccessOutcomeV1<WaitStateSnapshot> {
    let idx = pid_index(pid);
    if pid == 0 || idx >= MAX_ENVS {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::InvalidPid);
    }
    let control = &SLOT_CONTROLS[idx];
    let (_operation, sequence) = match begin_config_read(control, pid) {
        Ok(read) => read,
        Err(error) => return WaitsetAccessOutcomeV1::Rejected(error),
    };
    let snapshot = load_wait_snapshot_fields(idx);
    if !config_read_is_coherent(control, sequence) {
        return WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    WaitsetAccessOutcomeV1::Applied(snapshot)
}

fn load_wait_snapshot_fields(idx: usize) -> WaitStateSnapshot {
    WaitStateSnapshot {
        blocked: BLOCKED[idx].load(Ordering::Acquire),
        blocked_reason: BLOCKED_REASON[idx].load(Ordering::Acquire),
        blocked_since_tick: BLOCKED_SINCE_TICK[idx].load(Ordering::Acquire),
        wait_mask: WAIT_MASKS[idx].load(Ordering::Acquire),
        ready_mask: READY_MASKS[idx].load(Ordering::Acquire),
        deadline_tick: WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire),
        out_ptr: WAIT_OUT_PTR[idx].load(Ordering::Acquire),
        out_len: WAIT_OUT_LEN[idx].load(Ordering::Acquire),
        handoff_target: HANDOFF_TARGET[idx].load(Ordering::Acquire),
        resume_attempts: RESUME_ATTEMPTS[idx].load(Ordering::Acquire),
        resume_successes: RESUME_SUCCESSES[idx].load(Ordering::Acquire),
    }
}

pub struct WaitsetGroupTerminalSealV1<const CAPACITY: usize> {
    members: ExactPidSetV1<CAPACITY>,
    armed: bool,
}

impl<const CAPACITY: usize> WaitsetGroupTerminalSealV1<CAPACITY> {
    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        let members = self.members.as_slice();
        let mut cursor = members.len();
        while cursor != 0 {
            cursor -= 1;
            let pid = members[cursor];
            let idx = pid_index(pid);
            if SLOT_CONTROLS[idx]
                .phase
                .compare_exchange(
                    WAITSET_SLOT_SEALED,
                    WAITSET_SLOT_ACTIVE,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                waitset_terminal_fail_stop();
            }
        }
        self.armed = false;
    }

    pub fn try_arm_commit(mut self) -> WaitsetTerminalCommitPrepareOutcomeV1<CAPACITY> {
        for pid in self.members.as_slice() {
            let control = &SLOT_CONTROLS[pid_index(*pid)];
            if control
                .phase
                .compare_exchange(
                    WAITSET_SLOT_SEALED,
                    WAITSET_SLOT_COMMITTING,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                )
                .is_err()
            {
                waitset_terminal_fail_stop();
            }
        }
        for pid in self.members.as_slice() {
            let control = &SLOT_CONTROLS[pid_index(*pid)];
            if (control
                .active_operations
                .fetch_or(WAITSET_OPERATION_GATE_CLOSED, Ordering::AcqRel)
                & WAITSET_OPERATION_GATE_CLOSED)
                != 0
            {
                waitset_terminal_fail_stop();
            }
            #[cfg(any(target_arch = "aarch64", test))]
            control.notification_wake.begin_close();
        }
        self.armed = false;
        WaitsetGroupTerminalCommitPendingV1 {
            members: self.members,
            armed: true,
        }
        .classify()
    }
}

impl<const CAPACITY: usize> Drop for WaitsetGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

pub enum WaitsetTerminalCommitPrepareOutcomeV1<const CAPACITY: usize> {
    Armed(WaitsetGroupTerminalCommitArmedV1<CAPACITY>),
    Pending(WaitsetGroupTerminalCommitPendingV1<CAPACITY>),
}

pub struct WaitsetGroupTerminalCommitPendingV1<const CAPACITY: usize> {
    members: ExactPidSetV1<CAPACITY>,
    armed: bool,
}

impl<const CAPACITY: usize> WaitsetGroupTerminalCommitPendingV1<CAPACITY> {
    pub fn retry(self) -> WaitsetTerminalCommitPrepareOutcomeV1<CAPACITY> {
        self.classify()
    }

    pub fn abort(mut self) {
        self.abort_inner();
    }

    fn classify(mut self) -> WaitsetTerminalCommitPrepareOutcomeV1<CAPACITY> {
        let mut ready = true;
        for pid in self.members.as_slice() {
            let control = &SLOT_CONTROLS[pid_index(*pid)];
            if control.owner.load(Ordering::Acquire) != *pid
                || control.phase.load(Ordering::Acquire) != WAITSET_SLOT_COMMITTING
                || (control.active_operations.load(Ordering::Acquire)
                    & WAITSET_OPERATION_GATE_CLOSED)
                    == 0
            {
                waitset_terminal_fail_stop();
            }
            if control.active_operations.load(Ordering::Acquire) != WAITSET_OPERATION_GATE_CLOSED
                || control.config_writer.load(Ordering::Acquire) != 0
                || (control.config_sequence.load(Ordering::Acquire) & 1) != 0
            {
                ready = false;
                break;
            }
            #[cfg(any(target_arch = "aarch64", test))]
            if !control.notification_wake.closed_and_drained() {
                ready = false;
                break;
            }
        }
        if !ready {
            return WaitsetTerminalCommitPrepareOutcomeV1::Pending(self);
        }
        self.armed = false;
        WaitsetTerminalCommitPrepareOutcomeV1::Armed(WaitsetGroupTerminalCommitArmedV1 {
            members: self.members,
            armed: true,
        })
    }

    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        abort_terminal_commit_armed(&self.members);
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for WaitsetGroupTerminalCommitPendingV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

pub struct WaitsetGroupTerminalCommitArmedV1<const CAPACITY: usize> {
    members: ExactPidSetV1<CAPACITY>,
    armed: bool,
}

impl<const CAPACITY: usize> WaitsetGroupTerminalCommitArmedV1<CAPACITY> {
    pub fn exact_members(&self) -> &ExactPidSetV1<CAPACITY> {
        &self.members
    }

    pub fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.armed {
            return;
        }
        abort_terminal_commit_armed(&self.members);
        self.armed = false;
    }

    /// Permanently retires the exact generation-tagged owners.
    ///
    /// All fallible close and drain work belongs to `try_arm_commit`/`retry`.
    /// This post-frontier suffix only performs infallible bounded stores.
    pub fn commit_infallible(mut self) {
        for pid in self.members.as_slice() {
            clear_atomic_wait_fields(pid_index(*pid));
        }
        for pid in self.members.as_slice() {
            WAITSET_COHORT_ROOT[pid_index(*pid)].store(0, Ordering::Release);
            WAITSET_COHORT_ROOT_GENERATION[pid_index(*pid)].store(0, Ordering::Release);
        }
        for pid in self.members.as_slice() {
            SLOT_CONTROLS[pid_index(*pid)]
                .owner
                .store(0, Ordering::Release);
        }
        for pid in self.members.as_slice() {
            SLOT_CONTROLS[pid_index(*pid)]
                .active_operations
                .store(0, Ordering::Release);
        }
        for pid in self.members.as_slice() {
            SLOT_CONTROLS[pid_index(*pid)]
                .phase
                .store(WAITSET_SLOT_FREE, Ordering::Release);
        }
        self.armed = false;
    }
}

impl<const CAPACITY: usize> Drop for WaitsetGroupTerminalCommitArmedV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

fn abort_terminal_commit_armed<const CAPACITY: usize>(members: &ExactPidSetV1<CAPACITY>) {
    for pid in members.as_slice() {
        let control = &SLOT_CONTROLS[pid_index(*pid)];
        if control
            .phase
            .compare_exchange(
                WAITSET_SLOT_COMMITTING,
                WAITSET_SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
    }
    for pid in members.as_slice() {
        let control = &SLOT_CONTROLS[pid_index(*pid)];
        if (control
            .active_operations
            .fetch_and(WAITSET_ACTIVE_OPERATION_MASK, Ordering::AcqRel)
            & WAITSET_OPERATION_GATE_CLOSED)
            == 0
        {
            waitset_terminal_fail_stop();
        }
        #[cfg(any(target_arch = "aarch64", test))]
        control.notification_wake.reopen();
    }
}

pub fn arm_group_terminal_seal<const CAPACITY: usize>(
    members: ExactPidSetV1<CAPACITY>,
) -> Result<WaitsetGroupTerminalSealV1<CAPACITY>, WaitsetTerminalSealErrorV1> {
    let exact_members = members.as_slice();
    let mut armed = 0;
    while armed < exact_members.len() {
        let pid = exact_members[armed];
        if pid == 0 {
            rollback_terminal_seal_prefix(exact_members, armed);
            return Err(WaitsetTerminalSealErrorV1::InvalidPid { pid });
        }
        let idx = pid_index(pid);
        if idx >= SLOT_CONTROLS.len() {
            rollback_terminal_seal_prefix(exact_members, armed);
            return Err(WaitsetTerminalSealErrorV1::InvalidPid { pid });
        }
        let control = &SLOT_CONTROLS[idx];
        let owner = control.owner.load(Ordering::Acquire);
        if owner != pid {
            rollback_terminal_seal_prefix(exact_members, armed);
            return Err(WaitsetTerminalSealErrorV1::WrongOwner {
                pid,
                observed_pid: owner,
            });
        }
        if let Err(phase) = control.phase.compare_exchange(
            WAITSET_SLOT_ACTIVE,
            WAITSET_SLOT_SEALED,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            rollback_terminal_seal_prefix(exact_members, armed);
            return Err(WaitsetTerminalSealErrorV1::PhaseUnavailable { pid, phase });
        }
        armed += 1;
    }
    Ok(WaitsetGroupTerminalSealV1 {
        members,
        armed: true,
    })
}

fn rollback_terminal_seal_prefix(members: &[u32], armed: usize) {
    let mut cursor = armed;
    while cursor != 0 {
        cursor -= 1;
        let control = &SLOT_CONTROLS[pid_index(members[cursor])];
        if control
            .phase
            .compare_exchange(
                WAITSET_SLOT_SEALED,
                WAITSET_SLOT_ACTIVE,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_err()
        {
            waitset_terminal_fail_stop();
        }
    }
}

/// One-call observation only; Unknown must retain the original writer path.
#[cfg(any(target_arch = "aarch64", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimerWorkProbeV1 {
    NoWork,
    MaybeWork,
    Unknown(WaitsetAccessErrorV1),
}

#[cfg(any(target_arch = "aarch64", test))]
fn probe_timer_work_exact(pid: u32, now: u64) -> TimerWorkProbeV1 {
    probe_timer_work_with(pid, now, |index| {
        (
            WAIT_DEADLINE_TICK[index].load(Ordering::Acquire),
            SLOT_CONTROLS[index].timer_wake.pending_debt_hint(),
        )
    })
}

/// The read closure executes while the actual slot pin and configuration
/// sequence are held. It cannot create a cached validation or writer permit.
#[cfg(any(target_arch = "aarch64", test))]
fn probe_timer_work_with(
    pid: u32,
    now: u64,
    read: impl FnOnce(usize) -> (u64, bool),
) -> TimerWorkProbeV1 {
    let index = pid_index(pid);
    if pid == 0 || index >= SLOT_CONTROLS.len() {
        return TimerWorkProbeV1::Unknown(WaitsetAccessErrorV1::InvalidPid);
    }
    let control = &SLOT_CONTROLS[index];
    let (_operation, sequence) = match begin_config_read(control, pid) {
        Ok(read) => read,
        Err(error) => return TimerWorkProbeV1::Unknown(error),
    };
    let (deadline, pending_debt) = read(index);
    if !config_read_is_coherent(control, sequence) {
        return TimerWorkProbeV1::Unknown(WaitsetAccessErrorV1::ConfigSnapshotChanged);
    }
    if !pending_debt && (deadline == 0 || now < deadline) {
        TimerWorkProbeV1::NoWork
    } else {
        TimerWorkProbeV1::MaybeWork
    }
}

/// Production timer adapter, also used by the native actual-slot regressions.
/// A coherent NoWork is the only early return. Every other observation is
/// rechecked under the existing writer, including deadline-zero publication debt.
#[cfg(any(target_arch = "aarch64", test))]
fn drive_timer_wake_with(
    pid: u32,
    now: u64,
    observe: impl FnOnce(TimerWorkProbeV1),
    publish: impl FnOnce(u32) -> crate::sched::timer_wake_core::WakePublicationV1,
    stats: &mut abi::image_replacement_timing::TimerMaintenanceLocal,
) -> Result<Option<crate::sched::timer_wake_core::WakePublicationV1>, WaitsetAccessErrorV1> {
    use crate::sched::timer_wake_core::WakePublicationV1 as W;
    use abi::image_replacement_timing::TimerMaintenanceCounter as C;
    use core::cell::Cell;
    stats.add(C::Slots, 1);
    let probe = probe_timer_work_exact(pid, now);
    observe(probe);
    match probe {
        TimerWorkProbeV1::NoWork => stats.add(C::NoWork, 1),
        TimerWorkProbeV1::MaybeWork => stats.add(C::MaybeWork, 1),
        TimerWorkProbeV1::Unknown(reason) => {
            stats.add(C::Unknown, 1);
            match reason {
                WaitsetAccessErrorV1::ConfigWriterBusy { .. } => stats.add(C::ProbeBusy, 1),
                WaitsetAccessErrorV1::ConfigSnapshotChanged => stats.add(C::ProbeChanged, 1),
                _ => {}
            }
        }
    }
    if probe == TimerWorkProbeV1::NoWork {
        return Ok(None);
    }
    let index = pid_index(pid);
    if pid == 0 || index >= SLOT_CONTROLS.len() {
        stats.add(C::DriveErrors, 1);
        return Err(WaitsetAccessErrorV1::InvalidPid);
    }
    let attempted = Cell::new(false);
    let acquired = Cell::new(false);
    let work = Cell::new(None);
    let result = crate::sched::timer_wake_core::drive_timer_wake(
        now,
        pid,
        &SLOT_CONTROLS[index].timer_wake,
        crate::sched::timer_wake_core::TimerWaitFieldsV1 {
            blocked: &BLOCKED[index],
            mask: &WAIT_MASKS[index],
            deadline: &WAIT_DEADLINE_TICK[index],
            ready: &READY_MASKS[index],
        },
        || {
            attempted.set(true);
            let writer = begin_config_write(&SLOT_CONTROLS[index], pid)?;
            acquired.set(true);
            Ok(writer)
        },
        || begin_slot_operation(&SLOT_CONTROLS[index], pid, false),
        |due, debt| work.set(Some((due, debt))),
        publish,
    );
    stats.add(C::WriterAttempts, u64::from(attempted.get()));
    stats.add(C::WritersAcquired, u64::from(acquired.get()));
    stats.add(
        C::WriterErrors,
        u64::from(attempted.get() && !acquired.get()),
    );
    // A returned acquired guard has executed its real odd entry and even Drop.
    // This derives only these completed pairs, not other writers' churn.
    stats.add(
        C::CompletedWriterSequenceSteps,
        2 * u64::from(acquired.get()),
    );
    if let Some((due, debt)) = work.get() {
        stats.add(C::DueUnderWriter, u64::from(due));
        stats.add(C::DebtUnderWriter, u64::from(debt));
        stats.add(C::NoWorkUnderWriter, u64::from(!due && !debt));
    }
    stats.add(
        match &result {
            Ok(Some(W::Queued)) => C::Queued,
            Ok(Some(W::ExistingSource)) => C::ExistingSource,
            Ok(Some(W::Deferred)) => C::Deferred,
            Ok(Some(W::Rejected(_))) => C::WakeRejected,
            Ok(None) => C::NoPublication,
            Err(_) => C::DriveErrors,
        },
        1,
    );
    result
}

pub fn on_tick(now_tick: u64) {
    #[cfg(target_arch = "aarch64")]
    service_notification_publications();
    #[cfg(target_arch = "aarch64")]
    let _timer_activity = notification_stats::timer_tick_activity();
    #[cfg(target_arch = "aarch64")]
    let mut timer_stats = abi::image_replacement_timing::TimerMaintenanceLocal::default();
    #[cfg(target_arch = "aarch64")]
    timer_stats.add(
        abi::image_replacement_timing::TimerMaintenanceCounter::Ticks,
        1,
    );
    TIMER_SCAN_SLOTS.for_each(|idx| {
        if !TIMER_SCAN_SLOTS.due(idx, now_tick) {
            return;
        }
        let pid = SLOT_CONTROLS[idx].owner.load(Ordering::Acquire);
        if pid == 0 {
            return;
        }
        #[cfg(target_arch = "aarch64")]
        let _ = drive_timer_wake_with(
            pid,
            now_tick,
            |_| {},
            crate::sched::wake_pid_with_outcome,
            &mut timer_stats,
        );
        #[cfg(not(target_arch = "aarch64"))]
        {
            let blocked = &BLOCKED[idx];
            // Existing x86 hint publication can replace Available sources.
            // This AArch64 custody repair grants it no durable wake receipt.
            let writer = match begin_config_write(&SLOT_CONTROLS[idx], pid) {
                Ok(writer) => writer,
                Err(_) => return,
            };
            let deadline = WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire);
            if !blocked.load(Ordering::Acquire)
                || deadline == 0
                || now_tick < deadline
                || WAIT_MASKS[idx].load(Ordering::Acquire) == 0
            {
                return;
            }
            set_registration_deadline(idx, 0);
            READY_MASKS[idx].fetch_or(abi::waitset::WAITSET_TIMER0, Ordering::AcqRel);
            drop(writer);
            crate::sched::wake_pid(pid);
        }
    });
    #[cfg(target_arch = "aarch64")]
    notification_stats::timer_tick_publish(&timer_stats);
}

/// Pipe waiters supply only full PID, not an exact wait registration. Capture
/// notification duty under the actual slot lifetime before signal admission.
/// Retired full PIDs need no successor notification. Exhaustion is fail-closed.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn signal_and_publish(pid: u32) {
    signal_and_publish_with(pid, crate::sched::wake_pid_with_outcome);
}

#[cfg(any(target_arch = "aarch64", test))]
fn signal_and_publish_with(
    pid: u32,
    wake: impl FnOnce(u32) -> crate::sched::timer_wake_core::WakePublicationV1,
) {
    use crate::sched::notification_wake_core::{NotificationErrorV1, notify_with};
    let _activity = notification_stats::notification_activity();
    notification_stats::notification_add(NotificationCount::Notifications, 1);
    let index = pid_index(pid);
    if pid == 0 || index >= SLOT_CONTROLS.len() {
        notification_stats::notification_add(NotificationCount::RetiredBeforeRecord, 1);
        return;
    }
    let result = notify_with(
        &SLOT_CONTROLS[index].notification_wake,
        &NOTIFICATION_WORK,
        index,
        pid,
        Some(crate::sched::arch::tick_count()),
        |result| {
            notification_stats::notification_add(
                match result {
                    Ok(()) => NotificationCount::Recorded,
                    Err(NotificationErrorV1::Retired) => NotificationCount::RetiredBeforeRecord,
                    Err(NotificationErrorV1::Exhausted) => NotificationCount::Exhausted,
                    Err(NotificationErrorV1::PublicationClosed) => {
                        unreachable!("record does not need publisher admission")
                    }
                },
                1,
            )
        },
        signal_notification_ready,
        wake,
    );
    match result {
        Ok(report) => {
            #[cfg(all(target_arch = "aarch64", target_os = "none"))]
            if report.acknowledged != 0 {
                // Publish the wake before notifying EL1 waiters on other CPUs.
                // SEV carries no PID, permit, or completion.
                unsafe { core::arch::asm!("dsb ishst", "sev", options(nostack, preserves_flags)) };
            }
            observe_notification_publication(report);
        }
        Err(NotificationErrorV1::PublicationClosed) => {
            notification_stats::notification_add(NotificationCount::PublicationClosed, 1)
        }
        Err(NotificationErrorV1::Exhausted) => waitset_terminal_fail_stop(),
        Err(NotificationErrorV1::Retired) => {}
    }
}

#[cfg(any(target_arch = "aarch64", test))]
fn signal_notification_ready(pid: u32) -> bool {
    notification_stats::notification_add(NotificationCount::SignalAttempts, 1);
    let accepted = matches!(
        signal_exact(pid, abi::waitset::WAITSET_IPC_STOR),
        WaitsetAccessOutcomeV1::Applied(())
    );
    if !accepted {
        notification_stats::notification_add(NotificationCount::SignalRejected, 1);
    }
    accepted
}

#[cfg(any(target_arch = "aarch64", test))]
fn observe_notification_publication(
    report: crate::sched::notification_wake_core::NotificationReportV1,
) {
    use crate::sched::notification_wake_core::NotificationPublicationV1 as P;
    use crate::sched::timer_wake_core::WakePublicationV1 as W;
    if report.age_clock_invalid {
        notification_stats::notification_age_invalid();
    }
    if let Some(age) = report.observed_age_lower_bound_ticks {
        notification_stats::notification_add(NotificationCount::AgeSamples, 1);
        notification_stats::notification_age_max(age);
    }
    match report.outcome {
        P::PublisherBusy => {
            notification_stats::notification_add(NotificationCount::PublisherBusy, 1)
        }
        P::Wake(outcome) => {
            notification_stats::notification_add(
                match outcome {
                    W::Queued => NotificationCount::Queued,
                    W::ExistingSource => NotificationCount::ExistingSource,
                    W::Deferred => NotificationCount::Deferred,
                    W::Rejected(_) => NotificationCount::WakeRejected,
                },
                1,
            );
            if report.acknowledged != 0 {
                notification_stats::notification_add(
                    NotificationCount::AcknowledgedNotifications,
                    report.acknowledged,
                );
                notification_stats::notification_add(
                    if report.observed_age_lower_bound_ticks.is_some() {
                        NotificationCount::AgeCoveredHandoffs
                    } else {
                        NotificationCount::AgeUnobservedHandoffs
                    },
                    1,
                );
            }
        }
        P::Idle | P::SignalDeferred => {}
    }
}

/// No resource/config/queue guard spans wake publication. This service neither
/// clears blocked state nor calls completion/usercopy. The real selector does
/// that later under its existing exact registration/address/resource owners.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn service_notification_publications() {
    service_notification_publications_with(crate::sched::wake_pid_with_outcome);
}

#[cfg(any(target_arch = "aarch64", test))]
fn service_notification_publications_with(
    mut wake: impl FnMut(u32) -> crate::sched::timer_wake_core::WakePublicationV1,
) {
    use crate::sched::notification_wake_core::NotificationErrorV1;
    if !NOTIFICATION_WORK.has_marked_words() {
        // An idle call changes only this counter. It neither publishes a
        // receipt nor enters the group of updates covered by ActiveUpdates.
        notification_stats::notification_add(NotificationCount::ServiceCalls, 1);
        return;
    }
    let _activity = notification_stats::notification_activity();
    notification_stats::notification_add(NotificationCount::ServiceCalls, 1);
    let items = NOTIFICATION_WORK.service(8, 4, |index| {
        let Some(control) = SLOT_CONTROLS.get(index) else {
            return false;
        };
        let pid = control.notification_wake.owner();
        let pin = match control.notification_wake.pin(pid) {
            Ok(pin) => pin,
            Err(NotificationErrorV1::Retired) => return false,
            Err(NotificationErrorV1::PublicationClosed) => {
                notification_stats::notification_add(NotificationCount::PublicationClosed, 1);
                return control.notification_wake.has_work();
            }
            Err(NotificationErrorV1::Exhausted) => waitset_terminal_fail_stop(),
        };
        let report = pin.publish_observed(
            Some(crate::sched::arch::tick_count()),
            true,
            signal_notification_ready,
            &mut wake,
        );
        observe_notification_publication(report);
        control.notification_wake.has_work()
    });
    notification_stats::notification_add(NotificationCount::ServiceItems, items as u64);
}

// The caller pinned the slot. A negative hint can only decline this
// resume attempt. A positive hint never authorizes completion: the exact
// blocked state is rechecked under the lock before a callback may run.
#[cfg(target_arch = "aarch64")]
fn try_blocked_resume_lock<T>(idx: usize, take: impl FnOnce() -> Option<T>) -> Option<T> {
    if !BLOCKED[idx].load(Ordering::Acquire) {
        return None;
    }
    take()
}

#[cfg(target_arch = "aarch64")]
pub fn prepare_resume(pid: u32) -> bool {
    let idx = pid_index(pid);
    if pid == 0 || idx >= WAIT_MASKS.len() {
        return false;
    }
    // Acquire in this order; locals drop the resume lock before the lifetime
    // pin. A second resumer cannot consume the same pending completion.
    let _operation = match begin_slot_operation(&SLOT_CONTROLS[idx], pid, false) {
        Ok(operation) => operation,
        Err(_) => return false,
    };
    let Some(_resume) = try_blocked_resume_lock(idx, || SLOT_CONTROLS[idx].resume_lock.try_lock())
    else {
        return false;
    };
    // A pending record can be installed before its wait registration is armed.
    // Do not complete that transient record (or adopt an inconsistent wait).
    if !is_blocked(pid) {
        return false;
    }
    RESUME_ATTEMPTS[idx].fetch_add(1, Ordering::AcqRel);
    // An owned pending operation must never become a generic bit-count return.
    // Its callback may snapshot/finish this slot, so it runs before our writer.
    #[cfg(kagiroi_linux_personality_active)]
    if let Some(resumed) = prepare_owned_wait_resume(pid) {
        if resumed {
            RESUME_SUCCESSES[idx].fetch_add(1, Ordering::AcqRel);
        }
        return resumed;
    }
    // A waiter current on any core is still inside its own wait syscall and
    // completes it itself; the resume lock held above gates its dispatch.
    let resumed = crate::sched::blocked_wait_dispatch_core::complete_unowned_wait_unless_running(
        pid,
        |pid| {
            (0..crate::sched::arch::max_core())
                .any(|core| crate::proc::current_pid_for_core(core) == Some(pid))
        },
        |pid| prepare_unowned_resume(pid).unwrap_or(false),
    );
    if resumed {
        RESUME_SUCCESSES[idx].fetch_add(1, Ordering::AcqRel);
    }
    resumed
}

#[cfg(target_arch = "aarch64")]
fn prepare_unowned_resume(pid: u32) -> Result<bool, WaitsetAccessErrorV1> {
    use crate::arch::aarch64::usermode::copy_bytes_to_user_for_pid;
    let idx = pid_index(pid);
    let _writer = begin_config_write(&SLOT_CONTROLS[idx], pid)?;
    if !BLOCKED[idx].load(Ordering::Acquire) || has_owned_wait_resume(pid) {
        return Ok(false);
    }
    let mask = WAIT_MASKS[idx].load(Ordering::Acquire);
    if mask == 0 {
        return Ok(false);
    }
    let ready = pop_ready_mask_at_index(idx, mask);
    if ready == 0 {
        return Ok(false);
    }
    let out_ptr = WAIT_OUT_PTR[idx].load(Ordering::Acquire);
    let out_len = WAIT_OUT_LEN[idx].load(Ordering::Acquire);
    if out_ptr != 0 && out_len as usize >= core::mem::size_of::<u64>() {
        let bytes = ready.to_le_bytes();
        // The waiter's address space can be busy on another core. Bits it
        // was not told about go back, and the wait stays as it was: a
        // completed wait with an unwritten mask loses those wakeups.
        if copy_bytes_to_user_for_pid(pid, out_ptr, &bytes).is_err() {
            READY_MASKS[idx].fetch_or(ready, Ordering::AcqRel);
            return Ok(false);
        }
    }
    // The blocked flag keeps other cores from dispatching this waiter:
    // publish its result before the flag is cleared. A dispatch attempt on
    // another core can still hold the saved context for a moment. The wait
    // then stays as it was, with its bits: completed without the value, it
    // returns the caller's first argument as the count.
    use crate::arch::aarch64::usermode::context::try_set_saved_x0;
    let count = ready.count_ones() as u64;
    if try_set_saved_x0(pid, count).is_err() {
        READY_MASKS[idx].fetch_or(ready, Ordering::AcqRel);
        return Ok(false);
    }
    clear_registered_wait_fields(idx);
    crate::sched::perf::record_wait_wakeup(ready);
    Ok(true)
}

#[cfg(test)]
mod tests {

    #[test]
    fn timer_scan_covers_sparse_claims_and_sees_concurrent_marks_on_the_next_tick() {
        let slots = super::TimerScanSlots::new();
        let last = crate::proc::MAX_ENVS - 1;
        slots.for_each(|_| panic!("no slot has been claimed"));
        for slot in [last, 63, 64, 0, 63] {
            slots.mark(slot);
        }
        let mut seen = alloc::vec::Vec::new();
        slots.for_each(|slot| {
            seen.push(slot);
            if slot == 0 {
                slots.mark(1);
                slots.mark(128);
            }
        });
        assert_eq!(seen, [0, 63, 64, 128, last]);
        seen.clear();
        slots.for_each(|slot| seen.push(slot));
        assert_eq!(seen, [0, 1, 63, 64, 128, last]);
        for slot in 0..crate::proc::MAX_ENVS {
            slots.mark(slot);
        }
        seen.clear();
        slots.for_each(|slot| seen.push(slot));
        assert!(seen.into_iter().eq(0..crate::proc::MAX_ENVS));
    }

    #[test]
    fn image_replacement_waitset_backend_preserves_ready_wait_and_writer_ownership() {
        // The production backend owns the actual domain writer. This fixture
        // does not mint the borrowed selector binding or prove a hardware CAS.
        use super::*;
        let pid = 0x1be1;
        let old_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7a00_0000,
            31,
            u64::from(pid),
        )
        .unwrap();
        let new_id = crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
            pid,
            0x7b00_0000,
            32,
            u64::from(pid),
        )
        .unwrap();
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let index = pid_index(pid);
        let control = &SLOT_CONTROLS[index];
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_FREE);
        control.owner.store(pid, Ordering::Release);
        control.phase.store(WAITSET_SLOT_ACTIVE, Ordering::Release);
        WAITSET_COHORT_ROOT[index].store(old_id.root(), Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(old_id.root_generation(), Ordering::Release);
        READY_MASKS[index].store(0x55, Ordering::Release);
        WAIT_MASKS[index].store(0xaa, Ordering::Release);
        WAIT_DEADLINE_TICK[index].store(19, Ordering::Release);
        WAIT_OUT_PTR[index].store(0x1240, Ordering::Release);
        BLOCKED[index].store(true, Ordering::Release);
        let payload = || {
            (
                READY_MASKS[index].load(Ordering::Acquire),
                WAIT_MASKS[index].load(Ordering::Acquire),
                WAIT_DEADLINE_TICK[index].load(Ordering::Acquire),
                WAIT_OUT_PTR[index].load(Ordering::Acquire),
                BLOCKED[index].load(Ordering::Acquire),
            )
        };
        let expected = payload();
        let mut owner = WaitsetCohortGenerationCustodyV1 {
            identity: old_id,
            phase: WaitsetCohortCustodyPhaseV1::VisibleRetained,
            armed: true,
            _not_sync: core::marker::PhantomData,
        };
        let gate = ready_image_gate(&owner);
        owner = match owner.prepare_image_replacement_bound(new_id, old_id, gate) {
            Err((owner, gate, _)) => {
                drop(gate);
                owner
            }
            Ok(_) => panic!("foreign predecessor owner accepted"),
        };
        for wrong in [
            old_id,
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid + 0x1000,
                new_id.root(),
                32,
                u64::from(pid + 0x1000),
            )
            .unwrap(),
        ] {
            let gate = ready_image_gate(&owner);
            owner = match owner.prepare_image_replacement_bound(old_id, wrong, gate) {
                Err((owner, gate, _)) => {
                    drop(gate);
                    owner
                }
                Ok(_) => panic!("foreign/same-root transfer accepted"),
            };
        }
        let operation = begin_slot_operation_with_publication(
            control,
            pid,
            false,
            shared_generation_is_always_published_for_test,
        )
        .unwrap();
        let mut gate = owner
            .begin_image_replacement_quiescence()
            .unwrap_or_else(|_| panic!("actual owner phase gate"));
        assert!(!gate.poll_ready().unwrap());
        assert_eq!(control.active_operations.load(Ordering::Acquire), 1);
        assert_eq!(payload(), expected);
        assert!(
            begin_slot_operation_with_publication(
                control,
                pid,
                false,
                shared_generation_is_always_published_for_test
            )
            .is_err()
        );
        drop(gate); // cancellation with a real reader still active preserves it
        assert_eq!(control.active_operations.load(Ordering::Acquire), 1);
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
        let reentry = begin_slot_operation_with_publication(
            control,
            pid,
            false,
            shared_generation_is_always_published_for_test,
        )
        .unwrap();
        assert_eq!(control.active_operations.load(Ordering::Acquire), 2);
        drop(reentry);
        let mut gate = owner
            .begin_image_replacement_quiescence()
            .unwrap_or_else(|_| panic!("same actual owner"));
        assert!(!gate.poll_ready().unwrap());
        drop(operation);
        assert!(gate.poll_ready().unwrap());
        let mut prepared = match owner.prepare_image_replacement_bound(old_id, new_id, gate) {
            Ok(prepared) => prepared,
            Err(_) => panic!("exact waitset writer"),
        };
        prepared.materialize_hidden_infallible();
        assert_eq!(
            control.phase.load(Ordering::Acquire),
            WAITSET_SLOT_IMAGE_FROZEN
        );
        assert_ne!(WAITSET_SLOT_IMAGE_FROZEN, WAITSET_SLOT_COMMITTING);
        assert!(
            begin_slot_operation_with_publication(
                control,
                pid,
                true,
                shared_generation_is_always_published_for_test
            )
            .is_err()
        );
        assert_eq!(payload(), expected);
        let owner = prepared.rollback_owner_before_selector();
        assert_eq!(
            control.phase.load(Ordering::Acquire),
            WAITSET_SLOT_IMAGE_FROZEN
        );
        assert_eq!(
            control.active_operations.load(Ordering::Acquire),
            WAITSET_OPERATION_GATE_CLOSED
        );
        assert_eq!(payload(), expected);
        drop(prepared);
        assert_eq!(owner.identity(), old_id);
        assert_eq!(
            WAITSET_COHORT_ROOT[index].load(Ordering::Acquire),
            old_id.root()
        );
        assert_eq!(
            WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            old_id.root_generation()
        );
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
        assert_eq!(control.active_operations.load(Ordering::Acquire), 0);
        assert_eq!(payload(), expected);
        // A later architecture preparation can refuse before materializing
        // anything. Return the same real owner and reopen its operation gate
        // after each deferral, preserving readiness and the absolute deadline.
        let mut owner = owner;
        for _ in 0..3 {
            let gate = ready_image_gate(&owner);
            let mut prepared = match owner.prepare_image_replacement_bound(old_id, new_id, gate) {
                Ok(p) => p,
                Err(_) => panic!("same-owner preparation after deferral"),
            };
            owner = prepared.rollback_owner_before_selector();
            assert_eq!(
                control.active_operations.load(Ordering::Acquire),
                WAITSET_OPERATION_GATE_CLOSED
            );
            drop(prepared);
            assert_eq!(owner.identity(), old_id);
            assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
            assert_eq!(control.active_operations.load(Ordering::Acquire), 0);
            assert_eq!(payload(), expected);
        }
        let gate = ready_image_gate(&owner);
        let mut prepared = match owner.prepare_image_replacement_bound(old_id, new_id, gate) {
            Ok(p) => p,
            Err(_) => panic!("same-owner commit"),
        };
        prepared.materialize_hidden_infallible();
        let owner = prepared.commit_owner_after_selector_infallible();
        drop(prepared);
        assert_eq!(owner.identity(), new_id);
        assert_eq!(
            WAITSET_COHORT_ROOT[index].load(Ordering::Acquire),
            new_id.root()
        );
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
        assert_eq!(payload(), expected);
        clear_atomic_wait_fields(index);
        WAITSET_COHORT_ROOT[index].store(0, Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        control.owner.store(0, Ordering::Release);
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        owner.finish_after_terminal_infallible();
    }

    fn ready_image_gate(
        owner: &super::WaitsetCohortGenerationCustodyV1,
    ) -> super::WaitsetImageQuiescenceV1 {
        let mut gate = owner
            .begin_image_replacement_quiescence()
            .unwrap_or_else(|_| panic!("actual retained owner"));
        assert!(gate.poll_ready().unwrap());
        gate
    }

    #[test]
    fn image_replacement_waitset_actual_writer_reports_original_phase_cas_zero() {
        use super::*;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = 0x1be2;
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x7c00_0000,
                33,
                u64::from(pid),
            )
            .unwrap();
        let index = pid_index(pid);
        let control = &SLOT_CONTROLS[index];
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_FREE);
        let owner = WaitsetCohortGenerationCustodyV1 {
            identity,
            phase: WaitsetCohortCustodyPhaseV1::VisibleRetained,
            armed: true,
            _not_sync: core::marker::PhantomData,
        };
        WAITSET_COHORT_ROOT[index].store(identity.root(), Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(identity.root_generation(), Ordering::Release);
        let rejected = match owner.begin_image_replacement_quiescence() {
            Err(r) => r,
            Ok(_) => panic!("unowned slot"),
        };
        assert_eq!(rejected.kind, ImageWaitsetRejectionKind::SlotOwner);
        assert_eq!(rejected.comparison.unwrap().observed, 0);
        control.owner.store(pid, Ordering::Release);
        let rejected = match owner.begin_image_replacement_quiescence() {
            Err(r) => r,
            Ok(_) => panic!("free phase"),
        };
        control.phase.store(WAITSET_SLOT_ACTIVE, Ordering::Release);
        assert_eq!(
            rejected.kind,
            ImageWaitsetRejectionKind::PhaseCompareExchange
        );
        assert_eq!(rejected.phase_acquisition.unwrap().observed, 0);
        assert!(rejected.encode(1, [7; 32]).is_ok());
        let gate = ready_image_gate(&owner);
        let writer = match gate.into_writer() {
            Ok(w) => w,
            Err(_) => panic!("quiescent writer"),
        };
        assert_eq!(writer.active_acquisition, 0);
        assert_eq!(rejected.phase_acquisition.unwrap().observed, 0);
        drop(writer);
        WAITSET_COHORT_ROOT[index].store(0, Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        control.owner.store(0, Ordering::Release);
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        owner.finish_after_terminal_infallible();
    }

    #[test]
    fn image_replacement_quiescence_rejects_a_late_admission_and_allows_cancelled_reentry() {
        use super::*;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = 0x1be3;
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x7d00_0000,
                34,
                u64::from(pid),
            )
            .unwrap();
        let index = pid_index(pid);
        let control = &SLOT_CONTROLS[index];
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_FREE);
        control.owner.store(pid, Ordering::Release);
        control.phase.store(WAITSET_SLOT_ACTIVE, Ordering::Release);
        WAITSET_COHORT_ROOT[index].store(identity.root(), Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(identity.root_generation(), Ordering::Release);
        let owner = WaitsetCohortGenerationCustodyV1 {
            identity,
            phase: WaitsetCohortCustodyPhaseV1::VisibleRetained,
            armed: true,
            _not_sync: core::marker::PhantomData,
        };
        for close_counter in [false, true] {
            let mut gate = None;
            let late = begin_slot_operation_with_publication_and_hook(
                control,
                pid,
                false,
                shared_generation_is_always_published_for_test,
                || {
                    let mut actual = owner
                        .begin_image_replacement_quiescence()
                        .unwrap_or_else(|_| panic!("real close after first phase read"));
                    if close_counter {
                        assert!(actual.poll_ready().unwrap());
                    }
                    gate = Some(actual);
                },
            );
            assert!(matches!(
                late,
                Err(WaitsetAccessErrorV1::PhaseUnavailable {
                    phase: WAITSET_SLOT_IMAGE_FROZEN
                })
            ));
            assert_eq!(
                control.active_operations.load(Ordering::Acquire),
                if close_counter {
                    WAITSET_OPERATION_GATE_CLOSED
                } else {
                    0
                }
            );
            let mut gate = gate.unwrap();
            assert!(gate.poll_ready().unwrap());
            assert_eq!(
                control.active_operations.load(Ordering::Acquire),
                WAITSET_OPERATION_GATE_CLOSED
            );
            drop(gate);
            assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
            assert_eq!(control.active_operations.load(Ordering::Acquire), 0);
            let reentry = begin_slot_operation_with_publication(
                control,
                pid,
                false,
                shared_generation_is_always_published_for_test,
            )
            .unwrap();
            assert_eq!(control.active_operations.load(Ordering::Acquire), 1);
            drop(reentry);
            assert_eq!(control.active_operations.load(Ordering::Acquire), 0);
        }
        WAITSET_COHORT_ROOT[index].store(0, Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        control.owner.store(0, Ordering::Release);
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        owner.finish_after_terminal_infallible();
    }

    use super::{
        SLOT_CONTROLS, WAITSET_COHORT_ROOT, WAITSET_COHORT_ROOT_GENERATION, WAITSET_SLOT_ACTIVE,
        WAITSET_SLOT_COMMITTING, WAITSET_SLOT_FREE, WAITSET_SLOT_RESERVED, WaitsetAccessErrorV1,
        WaitsetClaimOutcomeV1, WaitsetSlotControlV1, begin_slot_operation_with_publication,
        bind_cohort_generation_claim_exact, claim_pid, claim_slot_control,
        clear_atomic_wait_fields, generation_is_locally_published_exact,
        publish_slot_control_with_claim, shared_generation_is_always_published_for_test,
    };
    use core::sync::atomic::{AtomicU64, Ordering};

    const OLD_PID: u32 = 0x0000_1007;
    static COHORT_WAITSET_TEST_LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

    #[cfg(feature = "host-registered-wait-contract")]
    struct RegisteredEmptyWaitFixture(u32);

    #[cfg(feature = "host-registered-wait-contract")]
    impl RegisteredEmptyWaitFixture {
        fn new(pid: u32) -> Self {
            assert!(crate::sched::config::claim_generation(pid));
            assert!(crate::sched::config::publish_generation(pid));
            assert!(crate::proc::publish_registered_wait_fixture(pid));
            assert_eq!(super::claim_pid(pid), WaitsetClaimOutcomeV1::Claimed);
            assert!(super::publish_pid(pid));
            Self(pid)
        }
        fn register(&self) -> super::WaitsetDispatchRegistrationV1 {
            super::register_dispatch_wait_for_current(
                self.0,
                Some(self.0),
                abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_TIMER0,
                Some(101),
                0,
                0,
                super::BLOCK_REASON_EXO_WAITSET,
            )
            .unwrap()
        }
    }

    #[cfg(feature = "host-registered-wait-contract")]
    impl Drop for RegisteredEmptyWaitFixture {
        fn drop(&mut self) {
            assert!(crate::proc::retire_registered_wait_fixture(self.0));
            let _ = crate::sched::config::release_generation(self.0);
            let _ = super::rollback_pid_claim(self.0);
        }
    }

    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    #[test]
    fn empty_resume_does_not_contend_with_the_first_clone_save() {
        use super::BlockedReturnProbeErrorV1;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x06b3 << abi::proc::PID_INDEX_BITS_V1) | 0x0f59;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let idx = crate::proc::pid_index(pid);
        let control = &SLOT_CONTROLS[idx];

        // A caller scanning an unblocked PID must not compete for its
        // saved return. The old lock-first implementation took this lock.
        assert!(
            super::try_blocked_resume_lock::<()>(idx, || panic!(
                "empty resume must not try the lock"
            ))
            .is_none()
        );
        let mut stale = control.resume_lock.try_lock();
        assert!(stale.is_some());
        assert_eq!(
            super::prepare_local_registered_return(pid, || panic!("no effect while contended")),
            Err(BlockedReturnProbeErrorV1::ResumeBusy)
        );
        assert_eq!(super::local_registered_return_revision(pid), Ok(None));
        let mut attempts = 0;
        let guard = super::acquire_local_return_lock(|| {
            attempts += 1;
            if attempts == 3 {
                drop(stale.take());
            }
            control.resume_lock.try_lock()
        })
        .unwrap();
        assert_eq!(attempts, 3);
        drop(guard);
        let revision = super::prepare_local_registered_return(pid, || Some(17)).unwrap();
        assert!(super::cancel_local_registered_return(pid, revision));
        fixture.register();
        let guard = super::try_blocked_resume_lock(idx, || control.resume_lock.try_lock()).unwrap();
        assert!(super::try_blocked_resume_lock(idx, || control.resume_lock.try_lock()).is_none());
        drop(guard);
        assert!(super::is_blocked(pid));
    }

    #[test]
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn clone_origin_wait_requires_its_own_reason_and_exact_return_revision() {
        use super::{BLOCK_REASON_EXECUTION_CLONE_ORIGIN as REASON, BlockedReturnProbeV1};
        use abi::waitset::WAITSET_EXECUTION_LIFECYCLE as BIT;

        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x06b2 << abi::proc::PID_INDEX_BITS_V1) | 0x0f5a;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let revision = super::prepare_local_registered_return(pid, || Some(19)).unwrap();
        let wait = super::register_blocked_wait_dispatch(pid, BIT, None, REASON).unwrap();
        super::signal(pid, BIT);
        assert_eq!(
            super::try_registered_wait_completion(
                pid,
                Some(&wait),
                super::BLOCK_REASON_EXO_WAITSET,
                |_| -> Option<()> { panic!("a generic completion cannot consume a clone") },
            ),
            Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
        );

        let result = super::probe_blocked_return_with(pid, 0, || {
            let done = super::try_registered_wait_completion(pid, Some(&wait), REASON, |view| {
                assert_eq!(view.local_return_revision(pid), Ok(Some(revision)));
                assert_eq!(view.pop_ready(BIT), BIT);
                Some(())
            })
            .unwrap();
            Some(done.is_some())
        })
        .unwrap();
        let BlockedReturnProbeV1::Completed(completed) = result else {
            panic!("the exact clone completion must release its wait");
        };
        assert!(completed.finish_local_return(revision));
        assert_eq!(super::local_registered_return_revision(pid), Ok(None));
        assert!(!super::is_blocked(pid));
    }

    /// Reasons that a caller outside the waitset gives; the waitset only stores
    /// and compares them.
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    const CALLER_WAIT_REASON: u32 = 12;
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    const OTHER_CALLER_WAIT_REASON: u32 = 13;

    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn poll_recheck_snapshot(pid: u32) -> super::WaitStateSnapshot {
        match super::snapshot_exact(pid) {
            super::WaitsetAccessOutcomeV1::Applied(value) => value,
            super::WaitsetAccessOutcomeV1::Rejected(error) => panic!("snapshot: {error:?}"),
        }
    }

    #[cfg(all(
        test,
        feature = "host-registered-wait-contract",
        target_arch = "aarch64"
    ))]
    include!("waitset_poll_readiness_tests.rs");

    #[cfg(all(
        test,
        feature = "host-registered-wait-contract",
        target_arch = "aarch64"
    ))]
    include!("waitset_registered_completion_tests.rs");

    #[test]
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn timer_scan_reloads_a_reused_slots_full_pid_and_deadline() {
        use abi::waitset::{WAITSET_EVENTFD, WAITSET_TIMER0};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let slot = 0xf89;
        let old = (0x5d1 << abi::proc::PID_INDEX_BITS_V1) | slot;
        let new = (0x5d2 << abi::proc::PID_INDEX_BITS_V1) | slot;
        let mask = WAITSET_EVENTFD | WAITSET_TIMER0;
        {
            let _fixture = RegisteredEmptyWaitFixture::new(old);
            super::register_blocked_wait_dispatch(
                old,
                mask,
                Some(250),
                super::BLOCK_REASON_EXO_WAITSET,
            )
            .unwrap();
            super::clear_wait(old);
            super::set_blocked(old, false);
        }
        let _fixture = RegisteredEmptyWaitFixture::new(new);
        super::register_blocked_wait_dispatch(
            new,
            mask,
            Some(500),
            super::BLOCK_REASON_EXO_WAITSET,
        )
        .unwrap();
        super::on_tick(250);
        assert_eq!(poll_recheck_snapshot(new).ready_mask & WAITSET_TIMER0, 0);
        assert!(matches!(
            super::snapshot_exact(old),
            super::WaitsetAccessOutcomeV1::Rejected(WaitsetAccessErrorV1::WrongOwner {
                expected_pid, observed_pid
            }) if expected_pid == old && observed_pid == new
        ));
        super::on_tick(500);
        assert_eq!(super::pop_ready(new, mask), WAITSET_TIMER0);
        super::clear_wait(new);
        super::set_blocked(new, false);
    }

    #[test]
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn registered_wait_finite_deadline_delivers_the_timer_exactly_once() {
        use super::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        use abi::waitset::{WAITSET_EVENTFD, WAITSET_TIMER0};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x05d2 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd2;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let mask = WAITSET_EVENTFD | WAITSET_TIMER0;
        let wait = super::register_waitset_dispatch(pid, mask, Some(250), 0, 0).unwrap();
        let mut owner = RegisteredWaitOwnerV1::new(wait);
        let before = poll_recheck_snapshot(pid);
        assert_eq!(before.deadline_tick, 250);
        assert_eq!(before.wait_mask, mask);
        super::on_tick(249);
        assert!(matches!(
            owner.poll(pid, 0, 249),
            RegisteredWaitPollV1::Waiting
        ));
        assert!(super::is_blocked(pid));
        super::on_tick(250);
        assert_eq!(poll_recheck_snapshot(pid).ready_mask & mask, WAITSET_TIMER0);
        let RegisteredWaitPollV1::Finished(permit) = owner.poll(pid, 0, 250) else {
            panic!("the registered deadline must complete the wait");
        };
        let completion = permit.into_completion();
        assert_eq!(completion.events, WAITSET_TIMER0);
        assert_eq!(completion.result, 1);
        assert!(!super::is_blocked(pid));
        super::on_tick(251);
        assert_eq!(super::pop_ready(pid, mask), 0);
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn initial_wait_acquisition_pid_drift_is_not_another_busy_retry() {
        use core::cell::{Cell, RefCell};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x05b2 << abi::proc::PID_INDEX_BITS_V1) | 0x0fc2;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let idx = crate::proc::pid_index(pid);
        let before = SLOT_CONTROLS[idx]
            .timer_wake
            .registration_identity_for_test();
        let held = RefCell::new(Some(
            super::begin_config_write(&SLOT_CONTROLS[idx], pid).unwrap(),
        ));
        let current = Cell::new(Some(pid));
        let busy = Cell::new(0);
        let result = super::acquire_dispatch_wait_for_current(
            pid,
            abi::waitset::WAITSET_TIMER0,
            Some(101),
            0,
            0,
            super::BLOCK_REASON_EXO_WAITSET,
            || current.get(),
            || {
                busy.set(busy.get() + 1);
                drop(held.borrow_mut().take());
                current.set(Some(pid + 1));
            },
        );
        assert!(matches!(result, Err(WaitsetAccessErrorV1::InvalidPid)));
        assert_eq!(busy.get(), 1);
        assert_eq!(
            SLOT_CONTROLS[idx]
                .timer_wake
                .registration_identity_for_test(),
            before
        );
        assert!(!super::BLOCKED[idx].load(Ordering::Acquire));
        assert_eq!(super::WAIT_MASKS[idx].load(Ordering::Acquire), 0);
        let result = super::acquire_dispatch_wait_for_current(
            pid,
            abi::waitset::WAITSET_TIMER0,
            Some(101),
            0,
            0,
            super::BLOCK_REASON_EXO_WAITSET,
            || None,
            || panic!("invalid owner cannot become Busy"),
        );
        assert!(matches!(result, Err(WaitsetAccessErrorV1::InvalidPid)));
        drop(fixture);
    }

    #[test]
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn image_request_initial_registration_and_queue_error_finish_the_same_wait_once() {
        use core::cell::{Cell, RefCell};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0673 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb3;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let idx = crate::proc::pid_index(pid);
        let saves = Cell::new(0);
        let revision = super::prepare_local_registered_return(pid, || {
            saves.set(saves.get() + 1);
            Some(19)
        })
        .unwrap();
        let initial = SLOT_CONTROLS[idx]
            .timer_wake
            .registration_identity_for_test();
        let mask = abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_TIMER0;
        let held = RefCell::new(Some(
            super::begin_config_write(&SLOT_CONTROLS[idx], pid).unwrap(),
        ));
        let registration_busy = Cell::new(0);
        let registration = super::acquire_dispatch_wait_for_current(
            pid,
            mask,
            Some(101),
            0,
            0,
            super::BLOCK_REASON_EXO_WAITSET,
            || Some(pid),
            || {
                registration_busy.set(registration_busy.get() + 1);
                assert_eq!(
                    SLOT_CONTROLS[idx]
                        .timer_wake
                        .registration_identity_for_test(),
                    initial
                );
                assert_eq!(super::WAIT_MASKS[idx].load(Ordering::Acquire), 0);
                assert!(!super::BLOCKED[idx].load(Ordering::Acquire));
                assert_eq!(
                    SLOT_CONTROLS[idx]
                        .local_return_revision
                        .load(Ordering::Acquire),
                    revision
                );
                assert_eq!(saves.get(), 1);
                drop(held.borrow_mut().take());
            },
        )
        .unwrap();
        assert_eq!(registration_busy.get(), 1);
        assert_eq!(registration.generation, initial.1 + 1);
        assert_eq!(registration.configuration.deadline_tick, 101);
        assert_eq!(registration.configuration.out_ptr, 0);
        assert_eq!(registration.configuration.out_len, 0);
        super::signal(pid, abi::waitset::WAITSET_IPC_STOR);
        let held = RefCell::new(Some(
            super::begin_registered_config_write(&SLOT_CONTROLS[idx], pid, registration.generation)
                .unwrap(),
        ));
        let cleanup_busy = Cell::new(0);
        let cleanup_effects = Cell::new(0);
        super::complete_local_registered_wait_with(
            pid,
            &registration,
            super::BLOCK_REASON_EXO_WAITSET,
            |view| {
                cleanup_effects.set(cleanup_effects.get() + 1);
                let state = view.snapshot();
                assert!(state.blocked);
                assert_eq!(state.wait_mask, mask);
                assert_eq!(state.deadline_tick, 101);
                assert_eq!(view.local_return_revision(pid), Ok(Some(revision)));
                assert!(super::begin_config_write(&SLOT_CONTROLS[idx], pid).is_err());
            },
            || Some(pid),
            || {
                cleanup_busy.set(cleanup_busy.get() + 1);
                assert_eq!(cleanup_effects.get(), 0);
                assert!(super::BLOCKED[idx].load(Ordering::Acquire));
                assert_eq!(super::WAIT_MASKS[idx].load(Ordering::Acquire), mask);
                assert_eq!(super::WAIT_DEADLINE_TICK[idx].load(Ordering::Acquire), 101);
                assert_eq!(
                    SLOT_CONTROLS[idx]
                        .local_return_revision
                        .load(Ordering::Acquire),
                    revision
                );
                drop(held.borrow_mut().take());
            },
        )
        .unwrap();
        assert_eq!(cleanup_busy.get(), 1);
        assert_eq!(cleanup_effects.get(), 1);
        let state = poll_recheck_snapshot(pid);
        assert!(!state.blocked);
        assert_eq!(
            (
                state.wait_mask,
                state.deadline_tick,
                state.out_ptr,
                state.out_len
            ),
            (0, 0, 0, 0)
        );
        assert_eq!(state.ready_mask & mask, abi::waitset::WAITSET_IPC_STOR);
        assert_eq!(
            super::local_registered_return_revision(pid),
            Ok(Some(revision))
        );
        assert!(super::cancel_local_registered_return(pid, revision));
        assert!(!super::cancel_local_registered_return(pid, revision));
        assert_eq!(saves.get(), 1);
        drop(fixture);
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_wait_lifetime_query_busy_cannot_return_with_live_registration() {
        use super::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        use crate::sched::timed_wait_dispatch_core::RegisteredWaitPhaseV1;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let mut owner = RegisteredWaitOwnerV1::new(fixture.register());
        let held = super::begin_registered_config_write(
            &SLOT_CONTROLS[crate::proc::pid_index(pid)],
            pid,
            owner.registration().generation,
        )
        .unwrap();
        assert!(matches!(
            owner.poll(pid, 0, 100),
            RegisteredWaitPollV1::Busy(WaitsetAccessErrorV1::ConfigWriterBusy { .. })
        ));
        assert_eq!(owner.phase(), RegisteredWaitPhaseV1::Waiting);
        drop(held);
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(true)
        );
        let RegisteredWaitPollV1::Finished(permit) = owner.poll(pid, 0, 101) else {
            panic!("exact finish after release")
        };
        let value = permit.into_completion();
        assert_eq!(value.events, abi::waitset::WAITSET_TIMER0);
        assert_eq!(value.result, 1);
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(false)
        );
        assert!(matches!(
            owner.poll(pid, 0, 102),
            RegisteredWaitPollV1::Invalidated(super::RegisteredWaitFailureV1::Invariant(_))
        ));
    }

    #[test]
    #[cfg(all(feature = "host-registered-wait-contract", target_arch = "aarch64"))]
    fn registered_timed_prepare_contention_restores_selected_and_keeps_waiting() {
        use super::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        use crate::sched::timed_wait_dispatch_core::{
            RegisteredWaitPhaseV1, TimedWaitDispatchFailureV1, dispatch_prepared_timed_wait,
        };
        use core::cell::Cell;
        struct SelectedSource<'a>(&'a Cell<u32>, &'a Cell<bool>);
        impl Drop for SelectedSource<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
                self.1.set(true);
            }
        }
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let mut owner = RegisteredWaitOwnerV1::new(fixture.register());
        let generation = owner.registration().generation;
        let mask = owner.registration().configuration.wait_mask;
        let held = super::begin_registered_config_write(
            &SLOT_CONTROLS[crate::proc::pid_index(pid)],
            pid,
            generation,
        )
        .unwrap();
        let restores = Cell::new(0);
        let source_available = Cell::new(false);
        let result = dispatch_prepared_timed_wait(
            SelectedSource(&restores, &source_available),
            super::prepare_timed_wait_dispatch(owner.registration())
                .map(super::TimedWaitDispatchAttemptV1::into_wait),
            super::timed_wait_preparation_is_contended,
            (),
            |_, _| panic!("contention cannot publish a context"),
        );
        let waiting = owner.phase();
        assert_eq!(owner.registration().generation, generation);
        assert_eq!(owner.registration().configuration.wait_mask, mask);
        drop(held);
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(true)
        );
        super::signal(pid, abi::waitset::WAITSET_IPC_STOR);
        let RegisteredWaitPollV1::Finished(permit) = owner.poll(pid, 0, 100) else {
            panic!("original wait finishes once after the writer releases")
        };
        assert_eq!(permit.into_completion().result, 1);
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(false)
        );
        assert_eq!(restores.get(), 1);
        assert!(source_available.get());
        assert_eq!(waiting, RegisteredWaitPhaseV1::Waiting);
        assert_eq!(result, Err(TimedWaitDispatchFailureV1::Contended));
        // The restoration fixture models SelectedDispatch's Drop; the real
        // source rollback and privileged context are covered by wiring/guest.
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_wait_lifetime_finish_busy_preserves_one_captured_completion() {
        use super::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        use crate::sched::timed_wait_dispatch_core::RegisteredWaitPhaseV1;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let mut owner = RegisteredWaitOwnerV1::new(fixture.register());
        super::signal(pid, abi::waitset::WAITSET_IPC_STOR);
        let captured = super::pop_ready(pid, owner.registration().configuration.wait_mask);
        owner.capture_ready(captured);
        let held = super::begin_registered_config_write(
            &SLOT_CONTROLS[crate::proc::pid_index(pid)],
            pid,
            owner.registration().generation,
        )
        .unwrap();
        for _contention in 0..100 {
            assert!(matches!(
                owner.poll(pid, 0, 100),
                RegisteredWaitPollV1::Busy(_)
            ));
            assert_eq!(owner.phase(), RegisteredWaitPhaseV1::CompletionCaptured);
        }
        drop(held);
        assert_eq!(
            super::pop_ready(pid, owner.registration().configuration.wait_mask),
            0
        );
        let RegisteredWaitPollV1::Finished(permit) = owner.poll(pid, 0, 100) else {
            panic!("retained completion")
        };
        let value = permit.into_completion();
        assert_eq!(value.events, captured);
        assert_eq!(value.result, 1);
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(false)
        );
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_wait_lifetime_stale_never_clears_a_replacement() {
        use super::{RegisteredWaitFailureV1, RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let mut owner = RegisteredWaitOwnerV1::new(fixture.register());
        owner.capture_dispatch_error(-abi::errno::EPERM);
        let replacement = fixture.register();
        assert!(matches!(
            owner.poll(pid, 0, 100),
            RegisteredWaitPollV1::Invalidated(RegisteredWaitFailureV1::Stale(_))
        ));
        assert_eq!(
            super::is_blocked_exact(pid),
            super::WaitsetAccessOutcomeV1::Applied(true)
        );
        // The host model retains a logical invalidated owner without invoking
        // production's non-returning invariant stop. It carries no active pin.
        core::mem::forget(owner);
        assert_eq!(super::finish_registered_wait(&replacement, pid), Ok(()));
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_empty_wait_real_readiness_deadline_and_stale_registration() {
        use crate::sched::reservation::{
            RegisteredWaitResourceEligibilityV1 as Eligibility,
            registered_wait_resource_eligibility as eligible,
        };
        use crate::sched::timed_wait_dispatch_core::empty_wait_completion;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let old = fixture.register();
        let mask = old.configuration.wait_mask;
        for _irq in 0..100 {
            super::signal(pid, abi::waitset::WAITSET_FUTEX);
            let ready = super::pop_ready(pid, mask);
            assert_eq!(empty_wait_completion(mask, ready, Some(101), 100), None);
            assert_eq!(eligible(&old, pid, 0), Ok(Eligibility::Eligible));
            assert!(!crate::sched::reservation::can_run(pid, 0));
        }
        super::signal(pid, abi::waitset::WAITSET_IPC_STOR);
        assert_eq!(
            empty_wait_completion(mask, super::pop_ready(pid, mask), Some(101), 100),
            Some(abi::waitset::WAITSET_IPC_STOR)
        );
        assert_eq!(
            empty_wait_completion(mask, 0, Some(101), 101),
            Some(abi::waitset::WAITSET_TIMER0)
        );
        assert_eq!(
            eligible(&old, pid + 1, 0),
            Err(WaitsetAccessErrorV1::InvalidPid)
        );
        let current = fixture.register();
        assert_eq!(
            eligible(&old, pid, 0),
            Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
        );
        assert_eq!(eligible(&current, pid, 0), Ok(Eligibility::Eligible));
        assert_eq!(
            eligible(&current, pid, crate::sched::arch::max_core()),
            Ok(Eligibility::Ineligible)
        );
        // The registered writer keeps this generation stable. A concurrent
        // registration writer is rejected rather than replacing our tuple.
        assert_eq!(
            super::with_registered_wait_resource_query(&current, pid, |_, _| {
                assert!(matches!(
                    super::register_dispatch_wait_for_current(
                        pid,
                        Some(pid),
                        mask,
                        Some(101),
                        0,
                        0,
                        super::BLOCK_REASON_EXO_WAITSET
                    ),
                    Err(WaitsetAccessErrorV1::ConfigWriterBusy { .. })
                ));
            }),
            Ok(())
        );
        assert_eq!(
            super::finish_registered_wait(&old, pid),
            Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
        );
        assert!(
            matches!(super::snapshot_exact(pid), super::WaitsetAccessOutcomeV1::Applied(snapshot) if snapshot.blocked && snapshot.wait_mask == mask)
        );
        drop(fixture);
        let replacement =
            RegisteredEmptyWaitFixture::new(pid + (1 << abi::proc::PID_INDEX_BITS_V1));
        let _new = replacement.register();
        assert!(eligible(&current, pid, 0).is_err());
        assert!(super::finish_registered_wait(&current, pid).is_err());
        assert!(
            matches!(super::snapshot_exact(replacement.0), super::WaitsetAccessOutcomeV1::Applied(snapshot) if snapshot.blocked && snapshot.wait_mask == mask)
        );
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_timeout_without_timer_mask_preserves_actual_expiry_and_requested_events() {
        use super::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        for concurrent_ipc in [false, true] {
            let fixture = RegisteredEmptyWaitFixture::new(pid);
            let mask = abi::waitset::WAITSET_IPC_STOR;
            let registration = super::register_dispatch_wait_for_current(
                pid,
                Some(pid),
                mask,
                Some(101),
                0,
                0,
                super::BLOCK_REASON_EXO_WAITSET,
            )
            .unwrap();
            let mut stats = abi::image_replacement_timing::TimerMaintenanceLocal::default();
            assert_eq!(
                super::drive_timer_wake_with(
                    pid,
                    101,
                    |_| {},
                    |_| { crate::sched::timer_wake_core::WakePublicationV1::Queued },
                    &mut stats
                ),
                Ok(Some(
                    crate::sched::timer_wake_core::WakePublicationV1::Queued
                ))
            );
            let index = crate::proc::pid_index(pid);
            assert_eq!(super::WAIT_DEADLINE_TICK[index].load(Ordering::Acquire), 0);
            assert_ne!(
                super::READY_MASKS[index].load(Ordering::Acquire) & abi::waitset::WAITSET_TIMER0,
                0
            );
            if concurrent_ipc {
                super::signal(pid, mask);
            }
            assert_eq!(
                super::with_registered_wait_resource_query(&registration, pid, |_, _| ()),
                Ok(())
            );
            let mut owner = RegisteredWaitOwnerV1::new(registration);
            let completion = match owner.poll(pid, 0, 101) {
                RegisteredWaitPollV1::Finished(permit) => permit.into_completion(),
                _ => {
                    core::mem::forget(owner);
                    panic!("actual expiry must complete this registration once");
                }
            };
            assert_eq!(completion.events, if concurrent_ipc { mask } else { 0 });
            assert_eq!(completion.result, if concurrent_ipc { 1 } else { 0 });
            assert_eq!(completion.events & abi::waitset::WAITSET_TIMER0, 0);
            assert_eq!(
                super::is_blocked_exact(pid),
                super::WaitsetAccessOutcomeV1::Applied(false)
            );
            let replacement = fixture.register();
            assert_eq!(
                super::with_registered_wait_resource_query(owner.registration(), pid, |_, _| ()),
                Err(WaitsetAccessErrorV1::ConfigSnapshotChanged)
            );
            assert_eq!(super::finish_registered_wait(&replacement, pid), Ok(()));
        }
    }

    #[test]
    #[cfg(feature = "host-registered-wait-contract")]
    fn registered_empty_wait_rechecks_real_reservation_core_and_throttle() {
        let _topology = crate::sched::arch::two_online_cores();
        use crate::sched::reservation::{
            RegisteredWaitResourceEligibilityV1 as Eligibility,
            registered_wait_resource_eligibility as eligible,
        };
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0389 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let registration = fixture.register();
        crate::cap::init_secret(&[0x43; 32]);
        let spec = abi::sched::SchedReservationV1 {
            version: abi::sched::RESERVATION_VERSION_V1,
            flags: 0,
            period_ns: 20_000_000,
            budget_ns: 5_000_000,
            deadline_ns: 20_000_000,
            core_mask: 1,
        };
        let choice = abi::sched::ProcSchedAffinityV1 {
            version: abi::sched::AFFINITY_VERSION_V1,
            reserved: 0,
            mask: 3,
        };
        crate::sched::config::set_affinity(pid, &choice).unwrap();
        assert_eq!(crate::sched::config::current_affinity(pid), Some(3));
        let cap = crate::sched::reservation::create(pid, &spec).unwrap();
        crate::sched::reservation::attach(pid, &cap, pid).unwrap();
        assert_eq!(crate::sched::config::current_affinity(pid), Some(1));
        assert_eq!(crate::sched::reservation::cpu_mask(pid), 1);
        let other_generation = pid + (1 << abi::proc::PID_INDEX_BITS_V1);
        assert_eq!(crate::sched::reservation::cpu_mask(other_generation), 0);
        // Neither order of configuration may strand the execution.
        let assign = |mask| {
            crate::sched::config::set_affinity(
                pid,
                &abi::sched::ProcSchedAffinityV1 { mask, ..choice },
            )
        };
        assert_eq!(assign(2), Err(crate::sched::config::Error::InvalidMask));
        let alternate = abi::sched::SchedReservationV1 {
            core_mask: 2,
            ..spec
        };
        let try_move = || crate::sched::reservation::update(pid, &cap, &alternate);
        let blocked = Err(crate::sched::reservation::Error::Busy);
        assign(1).unwrap();
        assert_eq!(try_move(), blocked);
        assert_eq!(crate::sched::config::current_affinity(pid), Some(1));
        assign(3).unwrap();
        crate::sched::config::select_cpus(pid, 1).unwrap();
        assert_eq!(try_move(), blocked);
        assert_eq!(crate::sched::config::current_affinity(pid), Some(1));
        assign(3).unwrap();
        try_move().unwrap();
        assert_eq!(crate::sched::config::current_affinity(pid), Some(2));
        crate::sched::reservation::update(pid, &cap, &spec).unwrap();
        assert_eq!(crate::sched::config::current_affinity(pid), Some(1));
        assert_eq!(eligible(&registration, pid, 0), Ok(Eligibility::Eligible));
        assert_eq!(eligible(&registration, pid, 1), Ok(Eligibility::Ineligible));
        // Change the actual reservation after the first loop's query; the
        // second query sees exhaustion instead of a cached eligibility bool.
        crate::sched::reservation::account_run_ticks(pid, 0, 5);
        assert_eq!(eligible(&registration, pid, 0), Ok(Eligibility::Ineligible));
        assert!(!crate::sched::reservation::can_run(pid, 0));
        // Throttling is temporary; the CPU allocation is unchanged.
        assert_eq!(crate::sched::config::current_affinity(pid), Some(1));
        let res = crate::cap::resid::ResId::new(cap.res_id);
        let authority = crate::RES_TABLE.authority_snapshot_of(res).unwrap();
        let guard = crate::RES_TABLE.reserve_authority(res, authority).unwrap();
        drop(
            crate::sched::reservation::destroy_with_resource_guard(res, pid, authority, guard)
                .unwrap(),
        );
        assert_eq!(crate::sched::config::current_affinity(pid), Some(3));
    }

    #[test]
    fn hidden_cohort_waitset_drop_restores_exact_free_slot() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x03f5 << abi::proc::PID_INDEX_BITS_V1) | 0x0fd5;
        // Production has already claimed the architecture generation before
        // staging this component. The real host adapter needs that same
        // unpublicized environment precondition, not config-derived authority.
        #[cfg(feature = "host-registered-wait-contract")]
        {
            assert!(crate::sched::config::claim_generation(pid));
            assert!(!crate::sched::config::generation_is_locally_published_exact(pid));
        }
        let index = crate::proc::pid_index(pid);
        let control = &SLOT_CONTROLS[index];
        control.owner.store(0, Ordering::Release);
        control.phase.store(WAITSET_SLOT_FREE, Ordering::Release);
        control.active_operations.store(0, Ordering::Release);
        control.config_writer.store(0, Ordering::Release);
        control.config_sequence.store(0, Ordering::Release);
        WAITSET_COHORT_ROOT[index].store(0, Ordering::Release);
        WAITSET_COHORT_ROOT_GENERATION[index].store(0, Ordering::Release);
        clear_atomic_wait_fields(index);
        let identity =
            crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1::try_new(
                pid,
                0x75_0000,
                37,
                u64::from(pid),
            )
            .expect("valid cohort waitset identity");
        assert_eq!(claim_pid(pid), WaitsetClaimOutcomeV1::Claimed);
        let custody = bind_cohort_generation_claim_exact(identity)
            .expect("bind exact cohort waitset claim")
            .finish_hidden_staging_infallible();
        assert!(generation_is_locally_published_exact(pid));
        assert!(!generation_is_locally_published_exact(
            pid + (1 << abi::proc::PID_INDEX_BITS_V1)
        ));
        assert!(!super::shared_generation_is_published(pid));
        assert!(matches!(
            super::signal_exact(pid, 0x40),
            super::WaitsetAccessOutcomeV1::Rejected(_),
        ));
        drop(custody);
        assert_eq!(control.owner.load(Ordering::Acquire), 0);
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_FREE);
        assert_eq!(WAITSET_COHORT_ROOT[index].load(Ordering::Acquire), 0);
        assert_eq!(
            WAITSET_COHORT_ROOT_GENERATION[index].load(Ordering::Acquire),
            0
        );
        #[cfg(feature = "host-registered-wait-contract")]
        assert!(crate::sched::config::rollback_generation_claim(pid));
    }

    #[test]
    fn claim_initializes_fields_before_publishing_active() {
        let control = WaitsetSlotControlV1::new();
        let field = AtomicU64::new(u64::MAX);

        let outcome = claim_slot_control(&control, OLD_PID, || {
            assert_eq!(
                control.phase.load(Ordering::Acquire),
                WAITSET_SLOT_COMMITTING
            );
            assert_eq!(control.owner.load(Ordering::Acquire), OLD_PID);
            field.store(0, Ordering::Release);
        });

        assert_eq!(outcome, WaitsetClaimOutcomeV1::Claimed);
        assert_eq!(field.load(Ordering::Acquire), 0);
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_RESERVED);
        assert_eq!(
            begin_slot_operation_with_publication(&control, OLD_PID, false, |_| false).err(),
            Some(WaitsetAccessErrorV1::PhaseUnavailable {
                phase: WAITSET_SLOT_RESERVED,
            })
        );
        assert!(publish_slot_control_with_claim(
            &control,
            OLD_PID,
            shared_generation_is_always_published_for_test,
        ));
        assert_eq!(control.phase.load(Ordering::Acquire), WAITSET_SLOT_ACTIVE);
    }
}

#[cfg(kagiroi_linux_personality_active)]
#[inline]
fn prepare_target_resume(waiter_pid: u32) -> bool {
    prepare_resume(waiter_pid)
}

#[cfg(kagiroi_linux_personality_active)]
fn normalize_targets(targets: &mut Vec<u32>) {
    targets.sort_unstable();
    targets.dedup();
    {
        let proc_guard = crate::proc::PROC_TABLE.lock();
        targets.retain(|pid| {
            *pid != 0 && (crate::proc::is_reserved_pid(*pid) || proc_guard.get_opt(*pid).is_some())
        });
    }
}

#[cfg(kagiroi_linux_personality_active)]
fn publish_normalized_targets(targets: &[u32], mask: u64) -> usize {
    let mut resumed = 0usize;
    for waiter_pid in targets.iter().copied() {
        signal(waiter_pid, mask);
        if prepare_target_resume(waiter_pid) {
            resumed = resumed.saturating_add(1);
        }
        crate::sched::wake_pid(waiter_pid);
    }
    resumed
}

#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn publish_targets(mut targets: Vec<u32>, mask: u64) -> usize {
    if targets.is_empty() || mask == 0 {
        return 0;
    }
    normalize_targets(&mut targets);
    publish_normalized_targets(targets.as_slice(), mask)
}

use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};

use libos_common::{Error, Result, spawn_policy};

use crate::orchestrator;
use crate::orchestrator::consumer_observation;

/// Raw results of handoffs per fixed service PID (diagnostic only): the latest
/// attempt and the first attempt that returned an errno.
static HANDOFF_ATTEMPTS: consumer_observation::HandoffAttemptLogV1 =
    consumer_observation::HandoffAttemptLogV1::new();

/// The recorded handoff attempts to `pid`, read by the bounded consumer
/// diagnostic. Never reissues a handoff.
pub(crate) fn handoff_attempts(pid: u32) -> consumer_observation::HandoffAttemptsV1 {
    HANDOFF_ATTEMPTS.attempts(pid)
}

const MAX_PROGRESS_SLOTS: usize = 16;
const PROGRESS_LOG_BURST: u32 = 2;
const PROGRESS_LOG_INTERVAL: u32 = 2048;
const PROGRESS_STALE_GUARD_MS: u64 = 500;
const PROGRESS_SLOT_IDLE_EVICT_MS: u64 = 250;
const PROGRESS_SLOT_PENDING_EVICT_MS: u64 = 750;
const PROGRESS_THROTTLE_BACKOFF_BASE_MS: u64 = 2;
const PROGRESS_THROTTLE_BACKOFF_MAX_MS: u64 = 32;
const PROGRESS_BOOTSTRAP_BACKOFF_MAX_MS: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressResult {
    Progressed,
    Deferred(ProgressDeferred),
    Rejected(ProgressReject),
    Backpressured(ProgressBackpressure),
    Error(Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressDeferred {
    Reentrant,
    Interval,
    Backoff,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressReject {
    QueueFull,
    InvalidTarget,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressBackpressure {
    KernelThrottle,
    KernelBusy,
}

impl ProgressResult {
    pub(crate) fn ran(&self) -> bool {
        matches!(self, ProgressResult::Progressed)
    }

    fn would_block(&self) -> bool {
        matches!(
            self,
            ProgressResult::Deferred(_)
                | ProgressResult::Backpressured(_)
                | ProgressResult::Error(Error::WouldBlock | Error::IOError)
        )
    }

    fn to_result(self) -> Result<()> {
        match self {
            ProgressResult::Progressed => Ok(()),
            ProgressResult::Deferred(_) | ProgressResult::Backpressured(_) => {
                Err(Error::WouldBlock)
            }
            ProgressResult::Rejected(ProgressReject::QueueFull) => Err(Error::IOError),
            ProgressResult::Rejected(ProgressReject::InvalidTarget) => Err(Error::InvalidArgument),
            ProgressResult::Error(err) => Err(err),
        }
    }
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressTarget {
    RawPid(u32),
    Service(ServiceId),
    LinuxRuntime(u32),
    WaylandRuntime(u32),
    IpcSeq(u64),
    StorageSeq(u64),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServiceId {
    Orchestrator,
    Display,
    Storage,
    Network,
    Diagnostics,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressReason {
    StorageIdentify,
    StorageMount,
    OrchestratorSpawn,
    WaylandBootstrap,
    GtkBootLead,
    GtkBootAux,
    GtkBootAux2,
    DbusAuthHandoff,
    RuntimeCensus,
    NetworkBootstrap,
    DiagnosticsQuery,
    Legacy(&'static str),
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressAction {
    ReadyHint,
    Handoff { budget: u32 },
    RuntimeProgress { budget: u32 },
    RuntimeBootstrap { budget: u32 },
    StorageProgress { budget: u32 },
    StorageBootstrap { budget: u32 },
    ServiceKick,
    WaitResume,
    IpcContinue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BackoffProfile {
    Default,
    Bootstrap,
}

#[allow(dead_code)]
impl ProgressReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::StorageIdentify => "storage_identify",
            Self::StorageMount => "storage_mount",
            Self::OrchestratorSpawn => "orchestrator_spawn",
            Self::WaylandBootstrap => "wayland_bootstrap",
            Self::GtkBootLead => "gtk_boot_lead",
            Self::GtkBootAux => "gtk_boot_aux",
            Self::GtkBootAux2 => "gtk_boot_aux2",
            Self::DbusAuthHandoff => "dbus_auth_handoff",
            Self::RuntimeCensus => "runtime_census",
            Self::NetworkBootstrap => "network_bootstrap",
            Self::DiagnosticsQuery => "diagnostics_query",
            Self::Legacy(reason) => reason,
        }
    }

    pub(crate) fn from_legacy(reason: &'static str) -> Self {
        if reason == "storage_identify" {
            Self::StorageIdentify
        } else if reason == "storage_mount" {
            Self::StorageMount
        } else if reason == "orchestrator_spawn" {
            Self::OrchestratorSpawn
        } else if reason == "wayland_bootstrap" {
            Self::WaylandBootstrap
        } else if reason == "gtk_boot_lead" {
            Self::GtkBootLead
        } else if reason == "gtk_boot_aux" {
            Self::GtkBootAux
        } else if reason == "gtk_boot_aux2" {
            Self::GtkBootAux2
        } else if reason == "dbus_auth_handoff" {
            Self::DbusAuthHandoff
        } else if reason == "runtime_census" {
            Self::RuntimeCensus
        } else if reason == "network_bootstrap" {
            Self::NetworkBootstrap
        } else if reason == "diagnostics_query" {
            Self::DiagnosticsQuery
        } else {
            Self::Legacy(reason)
        }
    }
}

fn backoff_profile(reason: ProgressReason) -> BackoffProfile {
    match reason {
        ProgressReason::WaylandBootstrap
        | ProgressReason::GtkBootLead
        | ProgressReason::GtkBootAux
        | ProgressReason::GtkBootAux2 => BackoffProfile::Bootstrap,
        _ => BackoffProfile::Default,
    }
}

fn backoff_max_ms(reason: ProgressReason) -> u64 {
    match backoff_profile(reason) {
        BackoffProfile::Bootstrap => PROGRESS_BOOTSTRAP_BACKOFF_MAX_MS,
        BackoffProfile::Default => PROGRESS_THROTTLE_BACKOFF_MAX_MS,
    }
}

impl ServiceId {
    pub(crate) fn as_pid(self) -> u32 {
        // Transitional resolver for reserved services during the RUNFOR primary
        // migration. Keep fixed pid knowledge centralized here until the
        // OrchestratorOS service graph becomes the service identity source.
        match self {
            ServiceId::Orchestrator => spawn_policy::ORCHESTRATOROS_PID,
            ServiceId::Display => spawn_policy::DISPLAYOS_PID,
            ServiceId::Storage => spawn_policy::STORAGEOS_PID,
            ServiceId::Network => spawn_policy::NETWORKOS_PID,
            ServiceId::Diagnostics => spawn_policy::DIAGNOSTICSOS_PID,
        }
    }
}

fn resolve_target_pid(target: ProgressTarget) -> Option<u32> {
    match target {
        ProgressTarget::RawPid(pid) => Some(pid),
        ProgressTarget::Service(service) => Some(service.as_pid()),
        ProgressTarget::LinuxRuntime(pid) => Some(pid),
        ProgressTarget::WaylandRuntime(pid) => Some(pid),
        ProgressTarget::IpcSeq(_) => None,
        ProgressTarget::StorageSeq(_) => None,
    }
}

pub(crate) fn try_progress_now(
    target: ProgressTarget,
    action: ProgressAction,
    min_interval_ms: u64,
    reason: ProgressReason,
    label: &'static str,
) -> ProgressResult {
    let pid = match resolve_target_pid(target) {
        Some(pid) => pid,
        None => return ProgressResult::Rejected(ProgressReject::InvalidTarget),
    };
    match action {
        ProgressAction::ReadyHint => {
            ready_hint_now(pid, min_interval_ms, reason, label, "ready_hint")
        }
        ProgressAction::Handoff { budget } => {
            progress_handoff_now(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        ProgressAction::RuntimeProgress { budget } => {
            progress_handoff_now(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        ProgressAction::RuntimeBootstrap { budget } => {
            progress_handoff_now(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        ProgressAction::StorageProgress { budget } => {
            progress_handoff_now(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        ProgressAction::StorageBootstrap { budget } => {
            progress_handoff_now(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        ProgressAction::ServiceKick => {
            ready_hint_now(pid, min_interval_ms, reason, label, "service_kick")
        }
        ProgressAction::WaitResume | ProgressAction::IpcContinue => {
            if should_log(&PROGRESS_RUN_LOG) {
                crate::serial_println!(
                    "[SCHED][PROGRESS] action={:?} pid={} reason={} label={}",
                    action,
                    pid,
                    reason.as_str(),
                    label
                );
            }
            handoff_or_continue(pid, min_interval_ms, reason.as_str(), label)
        }
    }
}

fn ready_hint_now(
    pid: u32,
    min_interval_ms: u64,
    reason: ProgressReason,
    label: &'static str,
    action_label: &'static str,
) -> ProgressResult {
    let now_ms = orchestrator::monotonic_ms();
    let last_run_ms = {
        let mut slots = PROGRESS_SLOTS.lock();
        let Some(slot) = ensure_slot(&mut slots, pid, 1, min_interval_ms, reason.as_str(), now_ms)
        else {
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][PROGRESS][drop] {} queue_full pid={} reason={} label={}",
                    action_label,
                    pid,
                    reason.as_str(),
                    label
                );
            }
            return ProgressResult::Rejected(ProgressReject::QueueFull);
        };
        slot.last_reason = reason.as_str();
        slot.last_run_ms
    };
    let due = last_run_ms == 0 || now_ms.wrapping_sub(last_run_ms) >= min_interval_ms;
    if !due {
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][PROGRESS][skip] {} interval pid={} min_ms={} reason={} label={}",
                action_label,
                pid,
                min_interval_ms,
                reason.as_str(),
                label
            );
        }
        return ProgressResult::Deferred(ProgressDeferred::Interval);
    }
    let _ = kagiroi_rt::process::sched_ready_hint(pid);
    mark_last_run(pid, now_ms);
    if should_log(&PROGRESS_RUN_LOG) {
        crate::serial_println!(
            "[SCHED][PROGRESS] {} pid={} reason={} label={}",
            action_label,
            pid,
            reason.as_str(),
            label
        );
    }
    ProgressResult::Progressed
}

pub(crate) fn try_progress_now_result(
    target: ProgressTarget,
    action: ProgressAction,
    min_interval_ms: u64,
    reason: ProgressReason,
    label: &'static str,
) -> Result<()> {
    try_progress_now(target, action, min_interval_ms, reason, label).to_result()
}

pub(crate) fn request_progress(
    target: ProgressTarget,
    action: ProgressAction,
    min_interval_ms: u64,
    reason: ProgressReason,
    label: &'static str,
) -> ProgressResult {
    match action {
        ProgressAction::Handoff { budget }
        | ProgressAction::RuntimeProgress { budget }
        | ProgressAction::RuntimeBootstrap { budget }
        | ProgressAction::StorageProgress { budget }
        | ProgressAction::StorageBootstrap { budget } => {
            let Some(pid) = resolve_target_pid(target) else {
                return ProgressResult::Rejected(ProgressReject::InvalidTarget);
            };
            progress_handoff_or_request(pid, budget, min_interval_ms, reason.as_str(), label)
        }
        _ => try_progress_now(target, action, min_interval_ms, reason, label),
    }
}

pub(crate) fn request_deferred_progress(
    target: ProgressTarget,
    action: ProgressAction,
    min_interval_ms: u64,
    reason: ProgressReason,
) {
    let Some(pid) = resolve_target_pid(target) else {
        return;
    };
    match action {
        ProgressAction::Handoff { budget }
        | ProgressAction::RuntimeProgress { budget }
        | ProgressAction::RuntimeBootstrap { budget }
        | ProgressAction::StorageProgress { budget }
        | ProgressAction::StorageBootstrap { budget } => {
            request_handoff(pid, budget, min_interval_ms, reason.as_str());
        }
        ProgressAction::ReadyHint => {
            let _ = ready_hint_now(pid, min_interval_ms, reason, "deferred", "ready_hint");
        }
        ProgressAction::ServiceKick => {
            let _ = ready_hint_now(pid, min_interval_ms, reason, "deferred", "service_kick");
        }
        ProgressAction::WaitResume | ProgressAction::IpcContinue => {
            request_handoff(pid, 1, min_interval_ms, reason.as_str());
        }
    }
}

fn handoff_or_continue(
    pid: u32,
    min_interval_ms: u64,
    reason: &'static str,
    label: &'static str,
) -> ProgressResult {
    // Compatibility path for legacy callers during progress migration.
    // Keep this helper small and explicit to avoid broad behavior
    // changes before the full ProgressEngine migration.
    progress_handoff_or_request(pid, 1, min_interval_ms, reason, label)
}

#[derive(Clone, Copy, Debug)]
struct ProgressSlot {
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    last_request_ms: u64,
    last_run_ms: u64,
    throttle_until_ms: u64,
    throttle_streak: u8,
    pending: bool,
    last_reason: &'static str,
}

impl ProgressSlot {
    fn new(
        pid: u32,
        quantum: u32,
        min_interval_ms: u64,
        reason: &'static str,
        now_ms: u64,
    ) -> Self {
        Self {
            pid,
            quantum: quantum.max(1),
            min_interval_ms,
            last_request_ms: now_ms,
            last_run_ms: 0,
            throttle_until_ms: 0,
            throttle_streak: 0,
            pending: true,
            last_reason: reason,
        }
    }
}

static PROGRESS_ACTIVE: AtomicBool = AtomicBool::new(false);
static PROGRESS_ACTIVE_SINCE_MS: AtomicU64 = AtomicU64::new(0);
static PROGRESS_REQ_LOG: AtomicU32 = AtomicU32::new(0);
static PROGRESS_SKIP_LOG: AtomicU32 = AtomicU32::new(0);
static PROGRESS_RUN_LOG: AtomicU32 = AtomicU32::new(0);
static PROGRESS_CURSOR: AtomicUsize = AtomicUsize::new(0);
static PROGRESS_SLOTS: Mutex<Vec<ProgressSlot>> = Mutex::new(Vec::new());

fn rt_status_to_error(status: kagiroi_rt::Status) -> Error {
    match status.errno {
        x if x == abi::errno::EPERM as i32 || x == abi::errno::EACCES as i32 => {
            Error::PermissionDenied
        }
        x if x == abi::errno::ENOENT as i32 => Error::NotFound,
        x if x == abi::errno::EINVAL as i32 => Error::InvalidArgument,
        x if x == abi::errno::EAGAIN as i32 => Error::WouldBlock,
        _ => Error::IOError,
    }
}

pub(crate) fn clear(pid: u32) {
    if pid == 0 {
        return;
    }
    let mut slots = PROGRESS_SLOTS.lock();
    slots.retain(|slot| slot.pid != pid);
}

/// handoff 呼び出し元へ通常 return せず resume_point/resume_quick へ遷移した場合、
/// 再入ガードを明示的に解除する。
pub(crate) fn clear_reentry_guard(label: &'static str) {
    let was_active = PROGRESS_ACTIVE.swap(false, AtomicOrdering::AcqRel);
    PROGRESS_ACTIVE_SINCE_MS.store(0, AtomicOrdering::Release);
    if was_active && should_log(&PROGRESS_RUN_LOG) {
        crate::serial_println!("[SCHED][HANDOFF] clear_reentry_guard label={}", label);
    }
}

fn try_acquire_guard(now_ms: u64) -> bool {
    if PROGRESS_ACTIVE
        .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
        .is_ok()
    {
        PROGRESS_ACTIVE_SINCE_MS.store(now_ms, AtomicOrdering::Release);
        return true;
    }

    let since = PROGRESS_ACTIVE_SINCE_MS.load(AtomicOrdering::Acquire);
    let stale = since != 0 && now_ms.wrapping_sub(since) >= PROGRESS_STALE_GUARD_MS;
    if stale {
        PROGRESS_ACTIVE.store(false, AtomicOrdering::Release);
        PROGRESS_ACTIVE_SINCE_MS.store(0, AtomicOrdering::Release);
        if PROGRESS_ACTIVE
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_ok()
        {
            PROGRESS_ACTIVE_SINCE_MS.store(now_ms, AtomicOrdering::Release);
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][warn] stale_guard_reset elapsed_ms={}",
                    now_ms.wrapping_sub(since)
                );
            }
            return true;
        }
    }
    false
}

fn should_log(counter: &AtomicU32) -> bool {
    let n = counter.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    n <= PROGRESS_LOG_BURST || n.is_multiple_of(PROGRESS_LOG_INTERVAL)
}

fn find_slot(slots: &mut [ProgressSlot], pid: u32) -> Option<&mut ProgressSlot> {
    slots.iter_mut().find(|slot| slot.pid == pid)
}

fn ensure_slot<'a>(
    slots: &'a mut Vec<ProgressSlot>,
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    reason: &'static str,
    now_ms: u64,
) -> Option<&'a mut ProgressSlot> {
    if let Some(pos) = slots.iter().position(|slot| slot.pid == pid) {
        let slot = &mut slots[pos];
        slot.quantum = slot.quantum.max(quantum.max(1));
        slot.min_interval_ms = slot.min_interval_ms.max(min_interval_ms);
        slot.last_request_ms = now_ms;
        slot.last_reason = reason;
        return Some(slot);
    }
    if slots.len() >= MAX_PROGRESS_SLOTS {
        let evicted = reclaim_inactive_slot(slots, now_ms)?;
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][HANDOFF][reclaim] evicted_pid={} new_pid={} pending={} last_request_ms={} last_run_ms={} reason={} evicted_reason={} role=displayos_progress_slot_reclaim acceptance_eligible=0 direct_merge=0 release_proof=0",
                evicted.pid,
                pid,
                evicted.pending as u8,
                evicted.last_request_ms,
                evicted.last_run_ms,
                reason,
                evicted.last_reason
            );
        }
    }
    slots.push(ProgressSlot::new(
        pid,
        quantum,
        min_interval_ms,
        reason,
        now_ms,
    ));
    slots.last_mut()
}

fn reclaim_inactive_slot(slots: &mut Vec<ProgressSlot>, now_ms: u64) -> Option<ProgressSlot> {
    if !progress_reclaim_guard_available(now_ms) {
        return None;
    }
    let mut best: Option<(usize, u64)> = None;
    for (idx, slot) in slots.iter().enumerate() {
        if slot.pending {
            continue;
        }
        let idle_ms = if slot.last_run_ms == 0 {
            PROGRESS_SLOT_IDLE_EVICT_MS
        } else {
            now_ms.wrapping_sub(slot.last_run_ms)
        };
        if idle_ms < PROGRESS_SLOT_IDLE_EVICT_MS {
            continue;
        }
        match best {
            Some((_, best_idle_ms)) if best_idle_ms >= idle_ms => {}
            _ => best = Some((idx, idle_ms)),
        }
    }
    if let Some((idx, _)) = best {
        return Some(slots.remove(idx));
    }

    let mut pending_best: Option<(usize, u64)> = None;
    for (idx, slot) in slots.iter().enumerate() {
        if !slot.pending {
            continue;
        }
        let pending_age_ms = now_ms.wrapping_sub(slot.last_request_ms);
        if pending_age_ms < PROGRESS_SLOT_PENDING_EVICT_MS {
            continue;
        }
        match pending_best {
            Some((_, best_age_ms)) if best_age_ms >= pending_age_ms => {}
            _ => pending_best = Some((idx, pending_age_ms)),
        }
    }
    pending_best.map(|(idx, _)| slots.remove(idx))
}

fn progress_reclaim_guard_available(now_ms: u64) -> bool {
    if !PROGRESS_ACTIVE.load(AtomicOrdering::Acquire) {
        return true;
    }
    let since = PROGRESS_ACTIVE_SINCE_MS.load(AtomicOrdering::Acquire);
    let stale = since != 0 && now_ms.wrapping_sub(since) >= PROGRESS_STALE_GUARD_MS;
    if !stale {
        return false;
    }
    PROGRESS_ACTIVE.store(false, AtomicOrdering::Release);
    PROGRESS_ACTIVE_SINCE_MS.store(0, AtomicOrdering::Release);
    if should_log(&PROGRESS_SKIP_LOG) {
        crate::serial_println!(
            "[SCHED][HANDOFF][warn] stale_guard_reclaim_reset elapsed_ms={} role=displayos_progress_slot_reclaim acceptance_eligible=0 direct_merge=0 release_proof=0",
            now_ms.wrapping_sub(since)
        );
    }
    true
}

fn mark_last_run(pid: u32, now_ms: u64) {
    let mut slots = PROGRESS_SLOTS.lock();
    if let Some(slot) = find_slot(&mut slots, pid) {
        slot.last_run_ms = now_ms;
        slot.throttle_until_ms = 0;
        slot.throttle_streak = 0;
    }
}

fn mark_backoff(
    pid: u32,
    now_ms: u64,
    reason: &'static str,
    label: &'static str,
    outcome: ProgressResult,
) {
    let progress_reason = ProgressReason::from_legacy(reason);
    let mut slots = PROGRESS_SLOTS.lock();
    if let Some(slot) = find_slot(&mut slots, pid) {
        let mut streak = slot.throttle_streak.saturating_add(1);
        if streak > 6 {
            streak = 6;
        }
        slot.throttle_streak = streak;
        let shift = core::cmp::min(streak as u32, 4);
        let mut backoff_ms = PROGRESS_THROTTLE_BACKOFF_BASE_MS << shift;
        let max_backoff_ms = backoff_max_ms(progress_reason);
        if backoff_ms > max_backoff_ms {
            backoff_ms = max_backoff_ms;
        }
        slot.throttle_until_ms = now_ms.saturating_add(backoff_ms);
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][HANDOFF][backoff] pid={} outcome={:?} streak={} backoff_ms={} max_ms={} until_ms={} reason={} label={}",
                pid,
                outcome,
                slot.throttle_streak,
                backoff_ms,
                max_backoff_ms,
                slot.throttle_until_ms,
                reason,
                label
            );
        }
    }
}

fn requeue(pid: u32) {
    let mut slots = PROGRESS_SLOTS.lock();
    if let Some(slot) = find_slot(&mut slots, pid) {
        slot.pending = true;
    }
}

fn should_requeue(outcome: ProgressResult) -> bool {
    outcome.would_block()
}

fn request_handoff(pid: u32, quantum: u32, min_interval_ms: u64, reason: &'static str) {
    if pid == 0 {
        return;
    }
    let now_ms = orchestrator::monotonic_ms();
    let mut slots = PROGRESS_SLOTS.lock();
    match ensure_slot(&mut slots, pid, quantum, min_interval_ms, reason, now_ms) {
        Some(slot) => {
            slot.pending = true;
            slot.last_reason = reason;
        }
        None => {
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][drop] queue_full pid={} quantum={} reason={}",
                    pid,
                    quantum,
                    reason
                );
            }
            return;
        }
    }
    if should_log(&PROGRESS_REQ_LOG) {
        crate::serial_println!(
            "[SCHED][HANDOFF] request pid={} quantum={} min_ms={} reason={}",
            pid,
            quantum,
            min_interval_ms,
            reason
        );
    }
}

pub(crate) fn drain_pending(label: &'static str) {
    let now_ms = orchestrator::monotonic_ms();
    let (pid, quantum, min_interval_ms, reason, last_run_ms, has_pending) = {
        let mut slots = PROGRESS_SLOTS.lock();
        let len = slots.len();
        if len == 0 {
            return;
        }
        let mut selected: Option<ProgressSlot> = None;
        let mut selected_idx: Option<usize> = None;
        let start = PROGRESS_CURSOR.load(AtomicOrdering::Relaxed) % len;
        for offset in 0..len {
            let idx = (start + offset) % len;
            let slot = &mut slots[idx];
            if !slot.pending {
                continue;
            }
            if slot.throttle_until_ms != 0 && now_ms < slot.throttle_until_ms {
                continue;
            }
            let due = slot.last_run_ms == 0
                || now_ms.wrapping_sub(slot.last_run_ms) >= slot.min_interval_ms;
            if !due {
                continue;
            }
            slot.pending = false;
            selected = Some(*slot);
            selected_idx = Some(idx);
            break;
        }
        if let Some(idx) = selected_idx {
            PROGRESS_CURSOR.store((idx + 1) % len, AtomicOrdering::Relaxed);
        }
        if let Some(slot) = selected {
            (
                slot.pid,
                slot.quantum,
                slot.min_interval_ms,
                slot.last_reason,
                slot.last_run_ms,
                true,
            )
        } else {
            (0, 0, 0, "", 0, false)
        }
    };
    if !has_pending {
        return;
    }
    let outcome = execute_progress_handoff(
        pid,
        quantum,
        min_interval_ms,
        reason,
        label,
        now_ms,
        last_run_ms,
    );
    match outcome {
        ProgressResult::Progressed => {
            mark_last_run(pid, now_ms);
        }
        ProgressResult::Backpressured(_) => {
            mark_backoff(pid, now_ms, reason, label, outcome);
            requeue(pid);
        }
        other if should_requeue(other) => requeue(pid),
        _ => {}
    }
}

fn progress_handoff_now(
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    reason: &'static str,
    label: &'static str,
) -> ProgressResult {
    if pid == 0 {
        return ProgressResult::Rejected(ProgressReject::InvalidTarget);
    }
    let now_ms = orchestrator::monotonic_ms();
    let (last_run_ms, throttle_until_ms, throttle_streak) = {
        let mut slots = PROGRESS_SLOTS.lock();
        let Some(slot) = ensure_slot(&mut slots, pid, quantum, min_interval_ms, reason, now_ms)
        else {
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][drop] queue_full pid={} quantum={} reason={} label={}",
                    pid,
                    quantum,
                    reason,
                    label
                );
            }
            return ProgressResult::Rejected(ProgressReject::QueueFull);
        };
        slot.last_reason = reason;
        (
            slot.last_run_ms,
            slot.throttle_until_ms,
            slot.throttle_streak,
        )
    };
    if throttle_until_ms != 0 && now_ms < throttle_until_ms {
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][HANDOFF][skip] backoff pid={} quantum={} remain_ms={} streak={} reason={} label={}",
                pid,
                quantum,
                throttle_until_ms.saturating_sub(now_ms),
                throttle_streak,
                reason,
                label
            );
        }
        return ProgressResult::Deferred(ProgressDeferred::Backoff);
    }
    let outcome = execute_progress_handoff(
        pid,
        quantum,
        min_interval_ms,
        reason,
        label,
        now_ms,
        last_run_ms,
    );
    match outcome {
        ProgressResult::Progressed => {
            mark_last_run(pid, now_ms);
        }
        ProgressResult::Backpressured(_) => {
            mark_backoff(pid, now_ms, reason, label, outcome);
        }
        ProgressResult::Error(err) => {
            if err != Error::PermissionDenied && should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][err] pid={} quantum={} err={:?} reason={} label={}",
                    pid,
                    quantum,
                    err,
                    reason,
                    label
                );
            }
        }
        _ => {}
    }
    outcome
}

fn progress_handoff_or_request(
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    reason: &'static str,
    label: &'static str,
) -> ProgressResult {
    let outcome = progress_handoff_now(pid, quantum, min_interval_ms, reason, label);
    if should_requeue(outcome) {
        request_handoff(pid, quantum, min_interval_ms, reason);
    }
    outcome
}

fn execute_progress_handoff(
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    reason: &'static str,
    label: &'static str,
    now_ms: u64,
    last_run_ms: u64,
) -> ProgressResult {
    if !try_acquire_guard(now_ms) {
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][HANDOFF][skip] reenter pid={} quantum={} reason={} label={}",
                pid,
                quantum,
                reason,
                label
            );
        }
        return ProgressResult::Deferred(ProgressDeferred::Reentrant);
    }

    let due = last_run_ms == 0 || now_ms.wrapping_sub(last_run_ms) >= min_interval_ms;
    if !due {
        PROGRESS_ACTIVE.store(false, AtomicOrdering::Release);
        PROGRESS_ACTIVE_SINCE_MS.store(0, AtomicOrdering::Release);
        if should_log(&PROGRESS_SKIP_LOG) {
            crate::serial_println!(
                "[SCHED][HANDOFF][skip] interval pid={} quantum={} min_ms={} reason={} label={}",
                pid,
                quantum,
                min_interval_ms,
                reason,
                label
            );
        }
        return ProgressResult::Deferred(ProgressDeferred::Interval);
    }

    if should_log(&PROGRESS_RUN_LOG) {
        crate::serial_println!(
            "[SCHED][HANDOFF] run pid={} quantum={} reason={} label={}",
            pid,
            quantum,
            reason,
            label
        );
    }

    #[cfg(target_arch = "aarch64")]
    if pid == crate::runtime::tasks::NETWORKOS_PID {
        // NetworkOS の初動を確実にするため、handoff の直前に scheduler hint も併用する。
        let _ = kagiroi_rt::process::sched_set_next(0, pid);
        let _ = kagiroi_rt::process::sched_set_next(1, pid);
    }

    // The attempt identity is reserved before the syscall and its own errno is
    // kept before the result is folded into Error/KernelBusy (diagnostic only).
    let attempt = HANDOFF_ATTEMPTS.begin(pid, now_ms);
    let result = kagiroi_rt::process::sched_handoff_to(pid, quantum.max(1));
    PROGRESS_ACTIVE.store(false, AtomicOrdering::Release);
    PROGRESS_ACTIVE_SINCE_MS.store(0, AtomicOrdering::Release);
    if let Some(attempt) = attempt {
        HANDOFF_ATTEMPTS.finish(attempt, consumer_observation::handoff_errno(&result));
    }

    match result {
        // Successful handoff is the result. Diagnostic observation must not
        // acquire a preemption consumer claim without a real apply/ACK owner.
        Ok(()) => ProgressResult::Progressed,
        Err(err) if rt_status_to_error(err) == Error::WouldBlock => {
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][skip] kernel_throttle pid={} quantum={} reason={} label={}",
                    pid,
                    quantum,
                    reason,
                    label
                );
            }
            ProgressResult::Backpressured(ProgressBackpressure::KernelThrottle)
        }
        Err(err) if rt_status_to_error(err) == Error::IOError => {
            if should_log(&PROGRESS_SKIP_LOG) {
                crate::serial_println!(
                    "[SCHED][HANDOFF][skip] kernel_busy pid={} quantum={} reason={} label={}",
                    pid,
                    quantum,
                    reason,
                    label
                );
            }
            ProgressResult::Backpressured(ProgressBackpressure::KernelBusy)
        }
        Err(err) => ProgressResult::Error(rt_status_to_error(err)),
    }
}

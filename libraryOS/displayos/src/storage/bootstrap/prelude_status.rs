use core::num::NonZeroU64;
use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};

use alloc::format;
use crate::util::sync::Mutex;

use crate::LibOsFlavor;
use crate::STORAGE_SWAPTEST_PENDING;
use crate::drivers::{framebuffer, keyboard};
use crate::orchestrator::spawn as orch_spawn;
use crate::orchestrator::{
    self, ORCH_CAP_STORAGE_NAMESPACE, ORCH_CAP_STORAGE_QUEUE, ORCH_NODE_DISPLAY, ORCH_NODE_NETWORK,
    ORCH_NODE_STORAGE,
};
use crate::runtime::progress;
use crate::shell::commands::unlock_shell_commands;
use crate::shell_gate::{
    DEFERRED_COMMAND_QUEUE, GateState, drive_enter_backlog_commands, gate_is_open, gate_set,
    log_enter_backlog_queue_snapshot, set_enter_backlog_bypass,
};
use crate::shell_storage_log;
use crate::storage_queue_guard;
use crate::syscall;
use crate::ui;
use crate::ui::runtime as ui_runtime;
use crate::ui::runtime::RenderRequest;
use abi::namespace::NamespaceId;
use abi::storage;
use core::cmp;
use core::panic::Location;
use ioos::sched;
use kagiroi_compat_rt::{
    DEFAULT_STORAGE_CAPACITY, mount_global_logfs, storage_client,
    storage_queue_dma_info as linux_storage_queue_dma_info, sys_sched_set_next,
    unmount_global_logfs, wait,
};
use libos_common::Error;
use libos_common::task::{
    Poll as TaskPoll, StepResult as TaskStepResult, Task, TaskRuntime, WaitSet,
};

const STORAGE_PROGRESS_QUANTUM: u32 = 4;
const STORAGE_PROGRESS_INTERVAL_MS: u64 = 5;

static IDENT_FORCE_START_MS: AtomicU64 = AtomicU64::new(0);
const FORCE_IDENT_TIMEOUT_MS: u64 = if cfg!(target_arch = "aarch64") {
    15_000
} else {
    4_000
};
static STORAGE_BOOTSTRAP_DISABLED: AtomicBool = AtomicBool::new(false);
static STORAGE_SPAWN_INFLIGHT: AtomicBool = AtomicBool::new(false);
static STORAGE_DMA_INFO_ERR_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static STORAGE_PREFLIGHT_MISSING_SINCE_MS: AtomicU64 = AtomicU64::new(0);

struct SpawnInflightGuard;

impl Drop for SpawnInflightGuard {
    fn drop(&mut self) {
        STORAGE_SPAWN_INFLIGHT.store(false, AtomicOrdering::Release);
    }
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(crate) enum StorageDegradedReason {
    GrantFailed,
    QueueRemapFailed,
    IdentifyFailed,
    MountFailed,
    Unknown,
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(crate) enum StorageBootstrapStatus {
    Cold,
    WaitNamespace,
    GrantQueues,
    DetectDevice,
    MountRoot,
    NoDevice,
    Ready,
    Degraded(StorageDegradedReason),
}

pub(crate) fn storage_degraded_reason_label(reason: StorageDegradedReason) -> &'static str {
    match reason {
        StorageDegradedReason::GrantFailed => "grant_failed",
        StorageDegradedReason::QueueRemapFailed => "queue_remap_failed",
        StorageDegradedReason::IdentifyFailed => "identify_failed",
        StorageDegradedReason::MountFailed => "mount_failed",
        StorageDegradedReason::Unknown => "unknown",
    }
}

pub(crate) fn storage_bootstrap_status_label(status: StorageBootstrapStatus) -> &'static str {
    match status {
        StorageBootstrapStatus::Cold => "cold",
        StorageBootstrapStatus::WaitNamespace => "wait_ns",
        StorageBootstrapStatus::GrantQueues => "grant_queues",
        StorageBootstrapStatus::DetectDevice => "detect_device",
        StorageBootstrapStatus::MountRoot => "mount_root",
        StorageBootstrapStatus::NoDevice => "no_device",
        StorageBootstrapStatus::Ready => "ready",
        StorageBootstrapStatus::Degraded(reason) => storage_degraded_reason_label(reason),
    }
}

pub(crate) fn storage_bootstrap_status_tag(status: StorageBootstrapStatus) -> u8 {
    match status {
        StorageBootstrapStatus::Cold => StorageStatusTag::Cold as u8,
        StorageBootstrapStatus::WaitNamespace => StorageStatusTag::WaitNamespace as u8,
        StorageBootstrapStatus::GrantQueues => StorageStatusTag::GrantQueues as u8,
        StorageBootstrapStatus::DetectDevice => StorageStatusTag::DetectDevice as u8,
        StorageBootstrapStatus::MountRoot => StorageStatusTag::MountRoot as u8,
        StorageBootstrapStatus::NoDevice => StorageStatusTag::NoDevice as u8,
        StorageBootstrapStatus::Ready => StorageStatusTag::Ready as u8,
        StorageBootstrapStatus::Degraded(_) => StorageStatusTag::Degraded as u8,
    }
}

#[repr(u8)]
enum StorageStatusTag {
    Cold = 0,
    WaitNamespace = 1,
    GrantQueues = 2,
    DetectDevice = 3,
    MountRoot = 4,
    NoDevice = 5,
    Ready = 6,
    Degraded = 7,
}

#[repr(u8)]
enum StorageDegradedTag {
    Unknown = 0,
    GrantFailed = 1,
    QueueRemapFailed = 2,
    IdentifyFailed = 3,
    MountFailed = 4,
}

static STORAGE_BOOTSTRAP_STATUS_KIND: AtomicU8 = AtomicU8::new(StorageStatusTag::Cold as u8);
static STORAGE_BOOTSTRAP_STATUS_REASON: AtomicU8 = AtomicU8::new(StorageDegradedTag::Unknown as u8);

fn status_from_tags(kind: u8, reason: u8) -> StorageBootstrapStatus {
    match kind {
        x if x == StorageStatusTag::Cold as u8 => StorageBootstrapStatus::Cold,
        x if x == StorageStatusTag::WaitNamespace as u8 => StorageBootstrapStatus::WaitNamespace,
        x if x == StorageStatusTag::GrantQueues as u8 => StorageBootstrapStatus::GrantQueues,
        x if x == StorageStatusTag::DetectDevice as u8 => StorageBootstrapStatus::DetectDevice,
        x if x == StorageStatusTag::MountRoot as u8 => StorageBootstrapStatus::MountRoot,
        x if x == StorageStatusTag::NoDevice as u8 => StorageBootstrapStatus::NoDevice,
        x if x == StorageStatusTag::Ready as u8 => StorageBootstrapStatus::Ready,
        _ => StorageBootstrapStatus::Degraded(match reason {
            r if r == StorageDegradedTag::GrantFailed as u8 => StorageDegradedReason::GrantFailed,
            r if r == StorageDegradedTag::QueueRemapFailed as u8 => {
                StorageDegradedReason::QueueRemapFailed
            }
            r if r == StorageDegradedTag::IdentifyFailed as u8 => {
                StorageDegradedReason::IdentifyFailed
            }
            r if r == StorageDegradedTag::MountFailed as u8 => StorageDegradedReason::MountFailed,
            _ => StorageDegradedReason::Unknown,
        }),
    }
}

fn set_status(status: StorageBootstrapStatus) {
    match status {
        StorageBootstrapStatus::Cold => {
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::Cold as u8, AtomicOrdering::Release);
        }
        StorageBootstrapStatus::WaitNamespace => {
            STORAGE_BOOTSTRAP_STATUS_KIND.store(
                StorageStatusTag::WaitNamespace as u8,
                AtomicOrdering::Release,
            );
        }
        StorageBootstrapStatus::GrantQueues => {
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::GrantQueues as u8, AtomicOrdering::Release);
        }
        StorageBootstrapStatus::DetectDevice => {
            STORAGE_BOOTSTRAP_STATUS_KIND.store(
                StorageStatusTag::DetectDevice as u8,
                AtomicOrdering::Release,
            );
        }
        StorageBootstrapStatus::MountRoot => {
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::MountRoot as u8, AtomicOrdering::Release);
        }
        StorageBootstrapStatus::NoDevice => {
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::NoDevice as u8, AtomicOrdering::Release);
        }
        StorageBootstrapStatus::Ready => {
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::Ready as u8, AtomicOrdering::Release);
        }
        StorageBootstrapStatus::Degraded(reason) => {
            let reason_tag = match reason {
                StorageDegradedReason::GrantFailed => StorageDegradedTag::GrantFailed,
                StorageDegradedReason::QueueRemapFailed => StorageDegradedTag::QueueRemapFailed,
                StorageDegradedReason::IdentifyFailed => StorageDegradedTag::IdentifyFailed,
                StorageDegradedReason::MountFailed => StorageDegradedTag::MountFailed,
                StorageDegradedReason::Unknown => StorageDegradedTag::Unknown,
            } as u8;
            STORAGE_BOOTSTRAP_STATUS_REASON.store(reason_tag, AtomicOrdering::Release);
            STORAGE_BOOTSTRAP_STATUS_KIND
                .store(StorageStatusTag::Degraded as u8, AtomicOrdering::Release);
        }
    }
    ui::compositor::mark_dirty_tag("storage-status");
    ui_runtime::request_render(RenderRequest::dirty("storage-status"));
}

pub(crate) fn storage_bootstrap_status() -> StorageBootstrapStatus {
    let kind = STORAGE_BOOTSTRAP_STATUS_KIND.load(AtomicOrdering::Acquire);
    let reason = STORAGE_BOOTSTRAP_STATUS_REASON.load(AtomicOrdering::Acquire);
    status_from_tags(kind, reason)
}

pub(crate) fn storage_bootstrap_reset_after_unmount(reason: &'static str) {
    let cleared = storage_client::completion_cache_clear(reason);
    STORAGE_BOOTSTRAP_PENDING.store(false, AtomicOrdering::SeqCst);
    STORAGE_BOOTSTRAP_DONE.store(false, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_FORCE.store(false, AtomicOrdering::SeqCst);
    STORAGE_DEVICE_MISSING.store(false, AtomicOrdering::Relaxed);
    STORAGE_BOOTSTRAP_MOUNTED_FASTPATH.store(false, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.store(0, AtomicOrdering::Release);
    STORAGE_NS_WAIT_START_MS.store(0, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_START_MS.store(0, AtomicOrdering::Release);
    IDENT_FORCE_START_MS.store(0, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_IDLE_SPIN.store(0, AtomicOrdering::Relaxed);
    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::Idle;
        ctx.wait_attempts = 0;
    }
    set_status(StorageBootstrapStatus::Cold);
    shell_storage_log("storage_unmount", |log| {
        log.note("reason", reason);
        log.dec("cache_cleared", cleared as u64);
    });
    crate::serial_println!(
        "[FS] storage bootstrap reset after unmount reason={} cache_cleared={}",
        reason,
        cleared
    );
}

pub(crate) fn storage_unmount(reason: &'static str) -> core::result::Result<bool, Error> {
    let changed = unmount_global_logfs()?;
    storage_bootstrap_reset_after_unmount(reason);
    unlock_shell_commands(reason);
    gate_set(GateState::Open);
    crate::serial_println!(
        "[FS] storage unmount changed={} reason={}",
        changed as u8,
        reason
    );
    Ok(changed)
}

pub(crate) fn storage_bootstrap_disabled() -> bool {
    STORAGE_BOOTSTRAP_DISABLED.load(AtomicOrdering::Acquire)
}

/// 起動中のストレージの段階を、デスクトップより前のテキストコンソールにだけ出す。
/// デスクトップでは Services パネルが状態を示し、詳細は各呼び出し元が serial に残す。
/// シェルの端末には書かない（起動中は端末が保留されるため、最初のプロンプトの直後に
/// 「[storage] no device; skipping mount」などが残っていた）。
fn storage_status_print(msg: &str) {
    if !framebuffer::text_console_enabled() {
        return;
    }
    framebuffer::write_str(msg);
    ui_runtime::request_render(RenderRequest::dirty("storage-status-print"));
    // 起動がここで止まると、この行が画面上の唯一の手掛かりになるため、即座に 1 枚だけ描画を進める。
    crate::runtime::tasks::drain_render_pending_once("storage-status-print");
}

fn storage_bootstrap_disable_if_missing(reason: &'static str) -> bool {
    if crate::drivers::virtio::block_device_present() {
        STORAGE_PREFLIGHT_MISSING_SINCE_MS.store(0, AtomicOrdering::Release);
        if STORAGE_BOOTSTRAP_DISABLED.swap(false, AtomicOrdering::SeqCst) {
            STORAGE_BOOTSTRAP_DONE.store(false, AtomicOrdering::Release);
            STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
            STORAGE_BOOTSTRAP_START_MS.store(orchestrator::monotonic_ms(), AtomicOrdering::Release);
            if let Some(mut ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                if matches!(ctx.phase, StorageBootstrapPhase::Idle) {
                    ctx.phase = StorageBootstrapPhase::Grant;
                }
                ctx.wait_attempts = 0;
            }
            set_status(StorageBootstrapStatus::Cold);
            crate::serial_println!("[FS] storage bootstrap re-enabled: block device detected");
        }
        return false;
    }
    if storage_bootstrap_disabled() {
        return true;
    }
    let now_ms = orchestrator::monotonic_ms();
    let first_miss = STORAGE_PREFLIGHT_MISSING_SINCE_MS.load(AtomicOrdering::Acquire);
    let first_miss = if first_miss == 0 {
        STORAGE_PREFLIGHT_MISSING_SINCE_MS.store(now_ms, AtomicOrdering::Release);
        now_ms
    } else {
        first_miss
    };
    let elapsed_ms = now_ms.saturating_sub(first_miss);
    if elapsed_ms < STORAGE_BOOTSTRAP_PREFLIGHT_GRACE_MS {
        static PREFLIGHT_MISS_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
        let n = PREFLIGHT_MISS_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[FSDBG] storage bootstrap preflight waiting for block device elapsed_ms={} grace_ms={} reason={}",
                elapsed_ms,
                STORAGE_BOOTSTRAP_PREFLIGHT_GRACE_MS,
                reason
            );
        }
        return false;
    }
    if STORAGE_BOOTSTRAP_DISABLED
        .compare_exchange(false, true, AtomicOrdering::SeqCst, AtomicOrdering::SeqCst)
        .is_ok()
    {
        set_status(StorageBootstrapStatus::NoDevice);
        STORAGE_BOOTSTRAP_DONE.store(true, AtomicOrdering::Release);
        STORAGE_BOOTSTRAP_PENDING.store(false, AtomicOrdering::SeqCst);
        STORAGE_BOOTSTRAP_START_MS.store(0, AtomicOrdering::Release);
        if let Some(mut ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            ctx.phase = StorageBootstrapPhase::Idle;
            ctx.wait_attempts = 0;
            storage_bootstrap_log_pending_seq(reason, None, ctx.phase, ctx.wait_attempts);
        }
        crate::serial_println!(
            "[FS] storage bootstrap disabled: no block device reason={} elapsed_ms={} grace_ms={}",
            reason,
            elapsed_ms,
            STORAGE_BOOTSTRAP_PREFLIGHT_GRACE_MS
        );
        shell_storage_log("storage_bootstrap_disabled", |log| {
            log.note("reason", reason);
        });
        // Storage 不在時は Runtime へ進め、入力ゲートを解放する（Runtime の報告は
        // unlock_shell_commands が行う）。
        orchestrator::record_mount_complete("storage_absent");
        unlock_shell_commands("storage_absent");
    }
    true
}

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(crate) enum StorageBootstrapPhase {
    Idle,
    WaitNamespace,
    Grant,
    Identify { pending: NonZeroU64 },
    IdentifyWait { pending: NonZeroU64 },
    IdentifyBackoff { pending: NonZeroU64 },
    Mount,
}

impl StorageBootstrapPhase {
    pub(crate) fn from_u8(value: u8) -> StorageBootstrapPhase {
        match value {
            0 => StorageBootstrapPhase::Idle,
            1 => StorageBootstrapPhase::WaitNamespace,
            2 => StorageBootstrapPhase::Grant,
            3 => StorageBootstrapPhase::Identify {
                pending: NonZeroU64::new(1).unwrap(),
            },
            4 => StorageBootstrapPhase::IdentifyWait {
                pending: NonZeroU64::new(1).unwrap(),
            },
            5 => StorageBootstrapPhase::IdentifyBackoff {
                pending: NonZeroU64::new(1).unwrap(),
            },
            6 => StorageBootstrapPhase::Mount,
            _ => StorageBootstrapPhase::Idle,
        }
    }

    #[inline]
    pub(crate) fn pending_seq(&self) -> Option<NonZeroU64> {
        match self {
            StorageBootstrapPhase::Identify { pending }
            | StorageBootstrapPhase::IdentifyWait { pending }
            | StorageBootstrapPhase::IdentifyBackoff { pending } => Some(*pending),
            _ => None,
        }
    }
}

pub(crate) fn storage_bootstrap_phase_label(phase: StorageBootstrapPhase) -> &'static str {
    match phase {
        StorageBootstrapPhase::Idle => "idle",
        StorageBootstrapPhase::WaitNamespace => "wait_namespace",
        StorageBootstrapPhase::Grant => "grant",
        StorageBootstrapPhase::Identify { .. } => "identify",
        StorageBootstrapPhase::IdentifyWait { .. } => "identify_wait",
        StorageBootstrapPhase::IdentifyBackoff { .. } => "identify_backoff",
        StorageBootstrapPhase::Mount => "mount",
    }
}

#[inline]
pub(crate) const fn storage_phase_tag(phase: StorageBootstrapPhase) -> u8 {
    match phase {
        StorageBootstrapPhase::Idle => 0,
        StorageBootstrapPhase::WaitNamespace => 1,
        StorageBootstrapPhase::Grant => 2,
        StorageBootstrapPhase::Identify { .. } => 3,
        StorageBootstrapPhase::IdentifyWait { .. } => 4,
        StorageBootstrapPhase::IdentifyBackoff { .. } => 5,
        StorageBootstrapPhase::Mount => 6,
    }
}

pub(crate) struct StorageBootstrapContext {
    pub(crate) phase: StorageBootstrapPhase,
    pub(crate) wait_attempts: usize,
}

impl StorageBootstrapContext {
    pub(crate) fn pending_seq_value(&self) -> u64 {
        ctx_pending_seq_u64(self)
    }
}

pub(crate) static STORAGE_BOOTSTRAP_CTX: Mutex<StorageBootstrapContext> =
    Mutex::new(StorageBootstrapContext {
        phase: StorageBootstrapPhase::Idle,
        wait_attempts: 0,
    });

pub(crate) static STORAGE_BOOTSTRAP_PENDING: AtomicBool = AtomicBool::new(false);
pub(crate) static STORAGE_BOOTSTRAP_PHASE_SEEN: AtomicU8 = AtomicU8::new(0);
pub(crate) static STORAGE_BOOTSTRAP_IDENTIFY_WAIT_COUNT: AtomicU32 = AtomicU32::new(0);
static STORAGE_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);
static STORAGE_BOOTSTRAP_IDLE_SPIN: AtomicUsize = AtomicUsize::new(0);
static STORAGE_DEVICE_MISSING: AtomicBool = AtomicBool::new(false);
static STORAGE_BOOTSTRAP_TASK_ID: AtomicU64 = AtomicU64::new(1);
static STORAGE_BOOTSTRAP_MOUNTED_FASTPATH: AtomicBool = AtomicBool::new(false);
static STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ: AtomicU64 = AtomicU64::new(0);
static STORAGE_NS_WAIT_START_MS: AtomicU64 = AtomicU64::new(0);
static STORAGE_BOOTSTRAP_DONE: AtomicBool = AtomicBool::new(false);
static STORAGE_BOOTSTRAP_FORCE: AtomicBool = AtomicBool::new(false);
static STORAGE_BOOTSTRAP_ALLOW_BLOCKING: AtomicBool = AtomicBool::new(true);
static STORAGE_BOOTSTRAP_START_MS: AtomicU64 = AtomicU64::new(0);
static STORAGE_PROGRESS_DENIED_PID: AtomicU32 = AtomicU32::new(0);

const STORAGE_BOOTSTRAP_NO_DEVICE_TIMEOUT_MS: u64 = 5000;
const STORAGE_BOOTSTRAP_PREFLIGHT_GRACE_MS: u64 = if cfg!(target_arch = "aarch64") {
    8000
} else {
    3000
};

pub(crate) fn storage_bootstrap_set_blocking(allow: bool) {
    STORAGE_BOOTSTRAP_ALLOW_BLOCKING.store(allow, AtomicOrdering::Release);
}

#[inline]
fn storage_bootstrap_allow_blocking() -> bool {
    STORAGE_BOOTSTRAP_ALLOW_BLOCKING.load(AtomicOrdering::Acquire)
}

pub(crate) fn storage_bootstrap_blocking_allowed() -> bool {
    storage_bootstrap_allow_blocking()
}

#[inline]
pub(crate) fn storage_identify_pending_seq_single_flight_live_with_snapshot(
    pending_seq: Option<NonZeroU64>,
    elapsed_ms: Option<u64>,
    watchdog_ms: u64,
    alias_seq: u64,
    last_complete_seq: u64,
    wait_guard_stats: storage_client::WaitGuardStatsSnapshot,
) -> bool {
    storage_identify_single_flight_decision_with_snapshot(
        pending_seq,
        last_complete_seq,
        alias_seq,
        wait_guard_stats.wait_seq,
        wait_guard_stats.wait_active,
        elapsed_ms,
        watchdog_ms,
    )
    .pending_live
}

#[inline]
fn storage_progress_target(pid: u32) -> progress::ProgressTarget {
    if pid == progress::ServiceId::Storage.as_pid() {
        progress::ProgressTarget::Service(progress::ServiceId::Storage)
    } else {
        progress::ProgressTarget::RawPid(pid)
    }
}

#[inline]
fn storage_request_progress(
    pid: u32,
    quantum: u32,
    min_interval_ms: u64,
    reason: &'static str,
    label: &'static str,
) -> Option<progress::ProgressResult> {
    if pid == 0 {
        return None;
    }
    let target = storage_progress_target(pid);
    if storage_progress_needs_fresh_slot(reason) {
        // Identify bootstrap must not inherit another storage progress slot's
        // interval/backoff state, or seq=1 can starve forever at IdentifyWait.
        progress::clear(pid);
    }
    if STORAGE_PROGRESS_DENIED_PID.load(AtomicOrdering::Acquire) == pid {
        progress::request_deferred_progress(
            target,
            progress::ProgressAction::StorageBootstrap { budget: quantum },
            min_interval_ms,
            progress::ProgressReason::from_legacy(reason),
        );
        if !storage_bootstrap_allow_blocking() {
            let _ = sys_sched_set_next(0, pid);
            let _ = sys_sched_set_next(1, pid);
        }
        return Some(progress::ProgressResult::Backpressured(
            progress::ProgressBackpressure::KernelBusy,
        ));
    }
    // PID がまだ生存していない場合は同期 progress drive を避ける。
    if !storage_pid_alive(pid) {
        progress::request_deferred_progress(
            target,
            progress::ProgressAction::StorageBootstrap { budget: quantum },
            min_interval_ms,
            progress::ProgressReason::from_legacy(reason),
        );
        if !storage_bootstrap_allow_blocking() {
            let _ = sys_sched_set_next(0, pid);
            let _ = sys_sched_set_next(1, pid);
        }
        return Some(progress::ProgressResult::Rejected(
            progress::ProgressReject::InvalidTarget,
        ));
    }
    let outcome = progress::request_progress(
        target,
        progress::ProgressAction::StorageBootstrap { budget: quantum },
        min_interval_ms,
        progress::ProgressReason::from_legacy(reason),
        label,
    );
    if matches!(
        outcome,
        progress::ProgressResult::Error(Error::PermissionDenied)
    ) {
        STORAGE_PROGRESS_DENIED_PID.store(pid, AtomicOrdering::Release);
        progress::request_deferred_progress(
            target,
            progress::ProgressAction::StorageBootstrap { budget: quantum },
            min_interval_ms,
            progress::ProgressReason::from_legacy(reason),
        );
        wait::cooperate_nohang(Some(pid), WaitSet::IPC_STOR | WaitSet::TIMER0);
        if !storage_bootstrap_allow_blocking() {
            let _ = sys_sched_set_next(0, pid);
            let _ = sys_sched_set_next(1, pid);
        }
        return Some(progress::ProgressResult::Backpressured(
            progress::ProgressBackpressure::KernelBusy,
        ));
    }
    if matches!(
        outcome,
        progress::ProgressResult::Backpressured(progress::ProgressBackpressure::KernelBusy)
    ) {
        let _ = sys_sched_set_next(0, pid);
        let _ = sys_sched_set_next(1, pid);
        wait::cooperate_nohang(Some(pid), WaitSet::IPC_STOR | WaitSet::TIMER0);
    }
    if !storage_bootstrap_allow_blocking() {
        let _ = sys_sched_set_next(0, pid);
        let _ = sys_sched_set_next(1, pid);
    }
    Some(outcome)
}

#[inline]
fn storage_progress_needs_fresh_slot(reason: &'static str) -> bool {
    matches!(reason, "identify_sync" | "identify_wait")
}

fn storage_bootstrap_mark_no_device_done(now_ms: u64, reason: &'static str) -> bool {
    let start_ident = IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire);
    let start_fallback = STORAGE_BOOTSTRAP_START_MS.load(AtomicOrdering::Acquire);
    let start = if start_ident != 0 {
        start_ident
    } else {
        start_fallback
    };
    let elapsed = if start == 0 {
        0
    } else {
        now_ms.saturating_sub(start)
    };
    storage_status_print("[storage] no device; skipping mount\n");
    crate::serial_println!(
        "[FS] storage device missing (timeout) elapsed_ms={} reason={}",
        elapsed,
        reason
    );
    STORAGE_BOOTSTRAP_START_MS.store(0, AtomicOrdering::Release);
    STORAGE_DEVICE_MISSING.store(true, AtomicOrdering::Relaxed);
    STORAGE_BOOTSTRAP_DONE.store(true, AtomicOrdering::Release);
    storage_queue_guard::mark_missing(now_ms, reason);
    if let Some(mut ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
        ctx.phase = StorageBootstrapPhase::Idle;
        ctx.wait_attempts = 0;
    }
    set_status(StorageBootstrapStatus::NoDevice);
    orchestrator::record_mount_complete(reason);
    unlock_shell_commands(reason);
    gate_set(GateState::Open);
    log_storage_phase_transition("device_missing_timeout", StorageBootstrapPhase::Idle);
    storage_bootstrap_update_pending(true, reason)
}

fn storage_bootstrap_mark_no_device_step(now_ms: u64, reason: &'static str) -> StepOutcome {
    let done = storage_bootstrap_mark_no_device_done(now_ms, reason);
    StepOutcome::from_done(done, None)
}

fn storage_bootstrap_check_no_device(phase: StorageBootstrapPhase) -> Option<StepOutcome> {
    if matches!(
        phase,
        StorageBootstrapPhase::Idle | StorageBootstrapPhase::Mount
    ) {
        return None;
    }
    if storage_queue_guard::is_present() {
        return None;
    }
    let start = STORAGE_BOOTSTRAP_START_MS.load(AtomicOrdering::Acquire);
    if start == 0 {
        return None;
    }
    let now_ms = orchestrator::monotonic_ms();
    let elapsed = now_ms.wrapping_sub(start);
    if elapsed < STORAGE_BOOTSTRAP_NO_DEVICE_TIMEOUT_MS {
        return None;
    }
    Some(storage_bootstrap_mark_no_device_step(
        now_ms,
        "storage_device_missing_timeout",
    ))
}

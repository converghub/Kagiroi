extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::mem::size_of;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::util::sync::Mutex;
#[cfg(target_arch = "aarch64")]
use abi::spawn::SPAWN_ENTRY_STATUS_READY;
#[cfg(target_arch = "aarch64")]
use abi::spawn::SpawnRingEntryV2;
use abi::spawn::{
    SPAWN_CONTROL_REQUEST_ABI_V1, SPAWN_CTRL_NODE_DIAGNOSTICS, SPAWN_CTRL_NODE_DISPLAY_CORE,
    SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE, SPAWN_CTRL_NODE_NETWORK, SPAWN_CTRL_NODE_STORAGE,
    SPAWN_CTRL_NODE_WAYLAND_SESSION, SPAWN_CTRL_OP_BIND_STDOUT_SINK, SPAWN_CTRL_OP_HEARTBEAT,
    SPAWN_CTRL_OP_MARK_SPAWNED, SPAWN_CTRL_OP_ORCH_EVENT, SPAWN_MSG_KIND_REQUEST,
    SPAWN_MSG_KIND_RESPONSE, SPAWN_RESP_STATUS_OK, SPAWN_RESP_STATUS_TIMEOUT,
    SPAWN_RING_OWNER_DISPLAYOS, SPAWN_TRACE_ID_VALUE_MASK,
    SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED, SpawnControlRequestV1, SpawnResponseV2,
    SpawnRingHeaderV2, SpawnStdoutSinkBindRequestV2, validate_spawn_request_v3,
};
use kagiroi_compat_rt as lc_orch_spawn;
use libos_common::cap::{Capability, Perm};
use libos_common::eventtx;
use libos_common::spawn_policy;
use libos_common::spawn_transport::{
    SPAWN_RING_ENTRY_COUNT, SPAWN_RING_ENTRY_STRIDE, SpawnRing, SpawnRingConsumeDecisionV2,
    SpawnRingConsumeResultV2, SpawnRingConsumeSinkV2, SpawnRingCpuMappingV1, SpawnRingEntryView,
    SpawnRingError, SpawnRingLaneV2, publish_doorbell_cap, select_spawn_ring_caps_from_bootinfo,
    spawn_request_base, spawn_response_base, spawn_ring_header_ready, try_load_doorbell_cap,
};
use libos_common::xchan::{DoorbellDecision, DoorbellGovernor, DoorbellGovernorConfig};

use super::runtime_report;
use crate::log_mesh;
use crate::orchestrator;
use crate::runtime::progress;
use crate::runtime::tasks::{LibOsFlavor, spawn_request_payload_for_flavor};

#[path = "gpu_observation_channel.rs"]
mod gpu_observation_channel;

const SPAWN_CLIENT_QUEUE_CAP: usize = 8;
const SPAWN_TRACKED_RESPONSE_MAILBOX_CAP: usize = 4;
const SPAWN_TRACKED_RESPONSE_LOST_CAP: usize = 4;
const SPAWN_TRACKED_RESPONSE_HISTORY_CAP: usize = 64;
const SPAWN_TRACKED_LATE_RESPONSE_CAP: usize = SPAWN_TRACKED_HANDLE_CAP;
const SPAWN_TRACKED_HANDLE_CAP: usize = 64;
/// How long a request waits for its answer before the transport calls it
/// overdue (it still takes a late answer).
pub(crate) const SPAWN_TIMEOUT_MS_DEFAULT: u64 = 12_000;
const ORCH_PROGRESS_MIN_INTERVAL_MS: u64 = 0;
static ORCH_RUN_PENDING: AtomicBool = AtomicBool::new(false);
static SPAWN_EXPECTED_APP_ID_SKIP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn orch_run_pending_take() -> bool {
    ORCH_RUN_PENDING.swap(false, Ordering::AcqRel)
}

fn request_orchestrator_run(reason: &'static str) {
    ORCH_RUN_PENDING.store(true, Ordering::Release);
    let _ = crate::runtime::service_kick::service_kick_legacy(
        progress::ServiceId::Orchestrator,
        reason,
    );
    if !crate::storage_bootstrap::storage_bootstrap_blocking_allowed() {
        return;
    }
    if cfg!(feature = "task-permit-runner") {
        // PermitRunner 中でも spawn 応答を確実に進めるため、1 ステップだけ即時 drive する。
        let _ = progress::request_progress(
            progress::ProgressTarget::Service(progress::ServiceId::Orchestrator),
            progress::ProgressAction::IpcContinue,
            ORCH_PROGRESS_MIN_INTERVAL_MS,
            progress::ProgressReason::from_legacy(reason),
            "spawn_req_orch",
        );
    } else {
        let _ = progress::request_progress(
            progress::ProgressTarget::Service(progress::ServiceId::Orchestrator),
            progress::ProgressAction::ServiceKick,
            ORCH_PROGRESS_MIN_INTERVAL_MS,
            progress::ProgressReason::from_legacy(reason),
            "spawn_req_orch",
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnServiceKind {
    User,
    Storage,
    Network,
    Diagnostics,
    Orchestrator,
    Control,
}

pub(crate) const WAYLAND_PROBE_DIAGNOSTIC_SOURCE: &str = "shell_wayland_probe_xdg_toplevel";
pub(crate) const WAYLAND_PROBE_SPAWN_RESULT_EFFECT_CODE_V1: u32 = 0x5750_0002;
pub(crate) const WAYLAND_PROBE_TERMINAL_EFFECT_CODE_V1: u32 = 0x5750_0003;
pub(crate) const WAYLAND_PROBE_PROC_SAMPLE_EFFECT_CODE_V1: u32 = 0x5750_0004;
pub(crate) const WAYLAND_PROBE_INITIAL_DISPATCH_EFFECT_CODE_V1: u32 = 0x5750_0005;
pub(crate) const WAYLAND_PROBE_REQUEST_DISPATCH_EFFECT_CODE_V1: u32 = 0x5750_0006;
/// REQUEST_DISPATCH status: the request's own publication-time doorbell
/// (EventTx -> Kernel IPC_STOR, on which the Orchestrator loop blocks). The
/// detail is that publication's doorbell outcome; it is an observation bound
/// to `request_seq`, never a dispatch receipt.
pub(crate) const WAYLAND_PROBE_REQUEST_DOORBELL_STATUS_V1: u32 = 17;
/// The doorbell was signalled for this publication.
pub(crate) const WAYLAND_PROBE_DOORBELL_SIGNALLED_V1: u32 = 1;
/// The lane was already non-empty: the earlier edge signal still owes the
/// consumer pass that also reads this request.
pub(crate) const WAYLAND_PROBE_DOORBELL_COALESCED_V1: u32 = 2;
/// Signalling failed, including after the rebind.
pub(crate) const WAYLAND_PROBE_DOORBELL_SIGNAL_FAILED_V1: u32 = 3;
/// No request doorbell capability was available.
pub(crate) const WAYLAND_PROBE_DOORBELL_UNAVAILABLE_V1: u32 = 4;
pub(crate) const WAYLAND_PROBE_REQUEST_CURSOR_EFFECT_CODE_V1: u32 = 0x5750_0007;
/// Bounded sample while a dispatched probe request still has no spawn result:
/// the Display response-lane fill, whether the request is still in flight and
/// the consumer's scheduler state. Diagnostic only; it never retries or wakes.
pub(crate) const WAYLAND_PROBE_RESPONSE_WAIT_EFFECT_CODE_V1: u32 = 0x5750_0008;
const WAYLAND_PROBE_RESPONSE_WAIT_SAMPLE_MAX_V1: u32 = 3;
const WAYLAND_PROBE_RESPONSE_WAIT_INTERVAL_MS_V1: u64 = 5_000;
static WAYLAND_PROBE_DISPATCHED_SEQ: AtomicU64 = AtomicU64::new(0);
static WAYLAND_PROBE_RESPONSE_WAIT_SAMPLES: AtomicU32 = AtomicU32::new(0);
static WAYLAND_PROBE_RESPONSE_WAIT_NEXT_MS: AtomicU64 = AtomicU64::new(0);

/// Clock-independent progress counters of the shell step and the spawn
/// transport tick, read out while a dispatched probe request still has no
/// spawn result. Diagnostic only: plain relaxed increments, no wait or wake.
pub(crate) const SHELL_PHASE_IDLE_V1: u32 = 0;
pub(crate) const SHELL_PHASE_TICK_V1: u32 = 1;
pub(crate) const SHELL_PHASE_INPUT_V1: u32 = 2;
pub(crate) const SHELL_PHASE_RENDER_V1: u32 = 3;
pub(crate) const SHELL_PHASE_WAIT_V1: u32 = 4;
pub(crate) const WAYLAND_PROBE_SHELL_COUNTERS_EFFECT_CODE_V1: u32 = 0x5750_0009;
pub(crate) const WAYLAND_PROBE_SPAWN_TICK_ENTRY_EFFECT_CODE_V1: u32 = 0x5750_000a;
pub(crate) const WAYLAND_PROBE_SPAWN_TICK_PROGRESS_EFFECT_CODE_V1: u32 = 0x5750_000b;
const WAYLAND_PROBE_PROGRESS_SNAPSHOT_MAX_V1: u32 = 16;
static SHELL_STEP_ENTER: AtomicU64 = AtomicU64::new(0);
static SHELL_STEP_EXIT: AtomicU64 = AtomicU64::new(0);
static SHELL_PHASE: AtomicU32 = AtomicU32::new(SHELL_PHASE_IDLE_V1);
static SPAWN_TICK_ENTER: AtomicU64 = AtomicU64::new(0);
static SPAWN_TICK_AFTER_TERMINAL: AtomicU64 = AtomicU64::new(0);
static SPAWN_TICK_LOCK_BUSY: AtomicU64 = AtomicU64::new(0);
static SPAWN_TICK_AFTER_RESPONSE_POLL: AtomicU64 = AtomicU64::new(0);
static SPAWN_TICK_EXIT: AtomicU64 = AtomicU64::new(0);
static WAYLAND_PROBE_PROGRESS_SNAPSHOTS: AtomicU32 = AtomicU32::new(0);

pub(crate) fn observe_shell_step_enter() {
    SHELL_STEP_ENTER.fetch_add(1, Ordering::Relaxed);
    SHELL_PHASE.store(SHELL_PHASE_TICK_V1, Ordering::Relaxed);
}

pub(crate) fn observe_shell_phase(phase: u32) {
    SHELL_PHASE.store(phase, Ordering::Relaxed);
}

pub(crate) fn observe_shell_step_exit() {
    SHELL_PHASE.store(SHELL_PHASE_IDLE_V1, Ordering::Relaxed);
    SHELL_STEP_EXIT.fetch_add(1, Ordering::Relaxed);
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProbeProgressCountersV1 {
    shell_enter: u64,
    shell_exit: u64,
    phase: u32,
    tick_enter: u64,
    tick_after_terminal: u64,
    tick_lock_busy: u64,
    tick_after_response_poll: u64,
    tick_exit: u64,
}

fn read_probe_progress_counters() -> ProbeProgressCountersV1 {
    ProbeProgressCountersV1 {
        shell_enter: SHELL_STEP_ENTER.load(Ordering::Relaxed),
        shell_exit: SHELL_STEP_EXIT.load(Ordering::Relaxed),
        phase: SHELL_PHASE.load(Ordering::Relaxed),
        tick_enter: SPAWN_TICK_ENTER.load(Ordering::Relaxed),
        tick_after_terminal: SPAWN_TICK_AFTER_TERMINAL.load(Ordering::Relaxed),
        tick_lock_busy: SPAWN_TICK_LOCK_BUSY.load(Ordering::Relaxed),
        tick_after_response_poll: SPAWN_TICK_AFTER_RESPONSE_POLL.load(Ordering::Relaxed),
        tick_exit: SPAWN_TICK_EXIT.load(Ordering::Relaxed),
    }
}

/// `status` of the shell-counter event: the shell phase in the low byte and
/// 1 << 8 when the counters changed between two reads of one snapshot.
fn wayland_probe_progress_shell_status(phase: u32, torn: bool) -> u32 {
    (phase & 0xff) | (u32::from(torn) << 8)
}

/// Reads the counters while a dispatched probe request has no spawn result
/// yet: at most `WAYLAND_PROBE_PROGRESS_SNAPSHOT_MAX_V1` numbered snapshots,
/// three events each. A missing index means a lost record. Called by a
/// publisher that runs independently of whether the spawn tick runs.
pub(crate) fn observe_wayland_probe_progress_counters() {
    let seq = WAYLAND_PROBE_DISPATCHED_SEQ.load(Ordering::Acquire);
    if seq == 0 || WAYLAND_PROBE_ACTIVE_PID.load(Ordering::Acquire) != 0 {
        return;
    }
    let index = WAYLAND_PROBE_PROGRESS_SNAPSHOTS.fetch_add(1, Ordering::AcqRel);
    if index >= WAYLAND_PROBE_PROGRESS_SNAPSHOT_MAX_V1 {
        return;
    }
    let first = read_probe_progress_counters();
    let second = read_probe_progress_counters();
    let torn = first != second;
    let low = |value: u64| value.min(u64::from(u32::MAX)) as u32;
    crate::trace::klog2::emit_app_effect_observed(
        second.shell_enter,
        WAYLAND_PROBE_SHELL_COUNTERS_EFFECT_CODE_V1,
        wayland_probe_progress_shell_status(second.phase, torn),
        index,
        low(second.shell_exit),
    );
    crate::trace::klog2::emit_app_effect_observed(
        second.tick_enter,
        WAYLAND_PROBE_SPAWN_TICK_ENTRY_EFFECT_CODE_V1,
        low(second.tick_lock_busy),
        index,
        low(second.tick_after_terminal),
    );
    crate::trace::klog2::emit_app_effect_observed(
        second.tick_after_response_poll,
        WAYLAND_PROBE_SPAWN_TICK_PROGRESS_EFFECT_CODE_V1,
        low(seq),
        index,
        low(second.tick_exit),
    );
}
const SPAWN_UNPUBLISHED_BACKPRESSURE_EFFECT_CODE_V1: u32 = 0x5350_0001;
/// Diagnostic only: one stage of a tracked (binding-required) spawn pair with
/// the shell step counter at that moment. line = trace, status = low 32 bits of
/// the ring sequence (0 when not published), target = stage, flags = low 32
/// bits of the shell step counter. It never publishes, retries or reorders.
pub(crate) const TRACKED_SPAWN_STAGE_EFFECT_CODE_V1: u32 = 0x5350_000e;
/// Diagnostic only: when a tracked pair member is refused by the one-entry
/// lane, the last request this producer published on that lane. line = that
/// request's trace, status = low 32 bits of its ring sequence, target = low 32
/// bits of the refused trace, flags = low 32 bits of the shell step counter.
/// It names the latest local publication, not a consumer-side occupant proof.
pub(crate) const TRACKED_SPAWN_LANE_LAST_PUBLISHED_EFFECT_CODE_V1: u32 = 0x5350_000f;
pub(crate) const TRACKED_SPAWN_STAGE_QUEUED_V1: u32 = 1;
pub(crate) const TRACKED_SPAWN_STAGE_CONTROL_PUBLISHED_V1: u32 = 2;
pub(crate) const TRACKED_SPAWN_STAGE_SPAWN_PUBLISHED_V1: u32 = 3;
pub(crate) const TRACKED_SPAWN_STAGE_RESPONSE_V1: u32 = 4;
/// Upper bound on stage and lane records per DisplayOS lifetime.
const TRACKED_SPAWN_STAGE_EVENT_CAP_V1: u32 = 64;
static TRACKED_SPAWN_STAGE_EVENTS: AtomicU32 = AtomicU32::new(0);
static TRACKED_SPAWN_REFUSAL_OBSERVED_TRACE: AtomicU64 = AtomicU64::new(0);
static SPAWN_LANE_LAST_PUBLISHED_TRACE: AtomicU64 = AtomicU64::new(0);
static SPAWN_LANE_LAST_PUBLISHED_SEQ: AtomicU64 = AtomicU64::new(0);
/// One bounded sample of the Display request lane's consumer (OrchestratorOS)
/// while a request cannot be published. Diagnostic only: it records what the
/// scheduler reports and never retries, wakes or bypasses the request path.
const SPAWN_CONSUMER_PROC_SAMPLE_EFFECT_CODE_V1: u32 = 0x5350_0002;
const SPAWN_CONSUMER_PROC_SAMPLE_MAX_V1: u32 = 3;
const SPAWN_CONSUMER_PROC_SAMPLE_INTERVAL_MS_V1: u64 = 10_000;
static SPAWN_UNPUBLISHED_BACKPRESSURE_TRACE: AtomicU64 = AtomicU64::new(0);
static SPAWN_CONSUMER_PROC_SAMPLES: AtomicU32 = AtomicU32::new(0);
static SPAWN_CONSUMER_NEXT_SAMPLE_MS: AtomicU64 = AtomicU64::new(0);
static WAYLAND_PROBE_DIAGNOSTIC_PENDING: AtomicBool = AtomicBool::new(false);
static WAYLAND_PROBE_ACTIVE_PID: AtomicU32 = AtomicU32::new(0);
static WAYLAND_PROBE_PROC_SAMPLES: AtomicU32 = AtomicU32::new(0);
static WAYLAND_PROBE_NEXT_SAMPLE_MS: AtomicU64 = AtomicU64::new(0);
static WAYLAND_PROBE_INITIAL_DISPATCH_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static WAYLAND_PROBE_PENDING_REQUEST_SEQ: AtomicU64 = AtomicU64::new(0);
static WAYLAND_PROBE_PUBLISHED_HEAD: AtomicU32 = AtomicU32::new(0);
static WAYLAND_PROBE_PUBLISHED_TAIL: AtomicU32 = AtomicU32::new(0);
static WAYLAND_PROBE_PUBLISHED_DOORBELL: AtomicU32 = AtomicU32::new(0);

fn wayland_probe_request_cursor_status(
    published_head: u32,
    published_tail: u32,
    observed_head: Option<u32>,
) -> (u32, u32) {
    let needed = published_tail.wrapping_sub(published_head);
    let Some(observed_head) = observed_head else {
        return (16, 0);
    };
    let advanced = observed_head.wrapping_sub(published_head);
    let capacity = SPAWN_RING_ENTRY_COUNT / 2;
    if needed == 0 || needed > capacity || advanced > capacity {
        (16, 0)
    } else if advanced >= needed {
        (14, 0)
    } else {
        (15, needed - advanced)
    }
}

fn wayland_probe_needs_initial_dispatch(sample_index: u32, last_run_tick: u64) -> bool {
    sample_index == 0 && last_run_tick == 0
}

pub(crate) fn reserve_wayland_probe_diagnostic() -> bool {
    WAYLAND_PROBE_DIAGNOSTIC_PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
}

pub(crate) fn release_unqueued_wayland_probe_diagnostic() {
    WAYLAND_PROBE_DIAGNOSTIC_PENDING.store(false, Ordering::Release);
}

fn observe_wayland_probe_terminal(now_ms: u64) {
    let pid = WAYLAND_PROBE_ACTIVE_PID.load(Ordering::Acquire);
    if pid == 0 {
        return;
    }
    let terminal = match crate::runtime::tasks::uproc::wait(pid, true) {
        Ok(Some(status)) => Some((6, status as u32)),
        Ok(None) => {
            observe_wayland_probe_proc_sample(pid, now_ms);
            None
        }
        Err(_) => Some((7, 0)),
    };
    let Some((status_code, flags)) = terminal else {
        return;
    };
    if WAYLAND_PROBE_ACTIVE_PID
        .compare_exchange(pid, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if status_code == 6 {
        WAYLAND_PROBE_DIAGNOSTIC_PENDING.store(false, Ordering::Release);
    }
    crate::trace::klog2::emit_app_effect_observed(
        pid as u64,
        WAYLAND_PROBE_TERMINAL_EFFECT_CODE_V1,
        status_code,
        pid,
        flags,
    );
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
}

fn observe_wayland_probe_proc_sample(pid: u32, now_ms: u64) {
    let samples = WAYLAND_PROBE_PROC_SAMPLES.load(Ordering::Acquire);
    if samples >= 2 || now_ms < WAYLAND_PROBE_NEXT_SAMPLE_MS.load(Ordering::Acquire) {
        return;
    }
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 32];
    let observed = ioos::sched::proc_stats(&mut entries).and_then(|(_meta, count)| {
        let mut matching = entries.iter().take(count).filter(|entry| entry.pid == pid);
        let first = matching.next().copied()?;
        matching.next().is_none().then_some(first)
    });
    let (status_code, last_run_tick, state) = observed
        .map(|entry| (8, entry.last_run_tick, entry.state as u32))
        .unwrap_or((9, 0, 0));
    crate::trace::klog2::emit_app_effect_observed(
        last_run_tick,
        WAYLAND_PROBE_PROC_SAMPLE_EFFECT_CODE_V1,
        status_code,
        pid,
        state,
    );
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    WAYLAND_PROBE_PROC_SAMPLES.store(samples + 1, Ordering::Release);
    WAYLAND_PROBE_NEXT_SAMPLE_MS.store(now_ms.saturating_add(10_000), Ordering::Release);
    if status_code == 8
        && wayland_probe_needs_initial_dispatch(samples, last_run_tick)
        && !WAYLAND_PROBE_INITIAL_DISPATCH_ATTEMPTED.swap(true, Ordering::AcqRel)
    {
        // The successful asynchronous spawn response only carries a ready
        // hint. On aarch64 that hint has no scheduler effect (ENOSYS). Use the
        // existing bounded progress path once, outside the spawn-state lock,
        // then require a later exact-PID proc sample or presentable-surface edge as evidence.
        let outcome = progress::try_progress_now(
            progress::ProgressTarget::RawPid(pid),
            progress::ProgressAction::RuntimeBootstrap { budget: 1 },
            0,
            progress::ProgressReason::WaylandBootstrap,
            "wayland_probe_initial_dispatch",
        );
        let (status, detail) = match outcome {
            progress::ProgressResult::Progressed => (10, 0),
            progress::ProgressResult::Deferred(_) => (11, 1),
            progress::ProgressResult::Backpressured(_) => (11, 2),
            progress::ProgressResult::Rejected(_) => (11, 3),
            progress::ProgressResult::Error(_) => (11, 4),
        };
        crate::trace::klog2::emit_app_effect_observed(
            pid as u64,
            WAYLAND_PROBE_INITIAL_DISPATCH_EFFECT_CODE_V1,
            status,
            pid,
            detail,
        );
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    }
}

impl SpawnServiceKind {
    fn label(self) -> &'static str {
        match self {
            SpawnServiceKind::User => "user",
            SpawnServiceKind::Storage => "storage",
            SpawnServiceKind::Network => "network",
            SpawnServiceKind::Diagnostics => "diagnostics",
            SpawnServiceKind::Orchestrator => "orchestrator",
            SpawnServiceKind::Control => "control",
        }
    }

    fn flavor(self) -> Option<LibOsFlavor> {
        match self {
            SpawnServiceKind::Storage => Some(LibOsFlavor::Storage),
            SpawnServiceKind::Network => Some(LibOsFlavor::Network),
            SpawnServiceKind::Diagnostics => Some(LibOsFlavor::Diagnostics),
            SpawnServiceKind::Orchestrator => Some(LibOsFlavor::Orchestrator),
            SpawnServiceKind::User | SpawnServiceKind::Control => None,
        }
    }
}

struct SpawnQueued {
    payload: Vec<u8>,
    service: SpawnServiceKind,
    source: &'static str,
    deadline_ms: u64,
    trace_id: u64,
    tracked: bool,
}

impl Drop for SpawnQueued {
    fn drop(&mut self) {
        for byte in self.payload.iter_mut() {
            unsafe { core::ptr::write_volatile(byte, 0) };
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
        self.payload.clear();
    }
}

struct SpawnInFlight {
    seq: u64,
    service: SpawnServiceKind,
    source: &'static str,
    deadline_ms: u64,
    trace_id: u64,
    expected_app_id: Option<String>,
    expected_app_id_source: Option<&'static str>,
    timed_out: bool,
    tracked: bool,
    ordinary_heartbeat_text: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnRequestHandle {
    trace_id: u64,
}

impl SpawnRequestHandle {
    pub(crate) const fn trace_id(self) -> u64 {
        self.trace_id
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnTrackedResponse {
    pub(crate) handle: SpawnRequestHandle,
    pub(crate) response: SpawnResponseV2,
    pub(crate) gio_probe_identity: Option<libos_common::gio_probe::SpawnIdentityV1>,
    pub(crate) linux_compat_ready: Option<abi::spawn::LinuxCompatReadyV1>,
    #[cfg(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    ))]
    pub(crate) supervisor: Option<abi::supervisor_turn::Receipt>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnTrackedResponsePoll {
    Pending,
    Ready(SpawnTrackedResponse),
    Lost,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnTrackedEnqueueError {
    InvalidHandle,
    InvalidSink,
    QueueFull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SpawnTrackedLateReason {
    ResponseAfterLost,
    MailboxOverflow,
    Duplicate,
    Conflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SpawnTrackedLateResponse {
    pub(crate) handle: SpawnRequestHandle,
    pub(crate) response: SpawnResponseV2,
    pub(crate) conflicting_response: Option<SpawnResponseV2>,
    pub(crate) reason: SpawnTrackedLateReason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SpawnTrackedResponseHistory {
    handle: SpawnRequestHandle,
    req_seq: u64,
    trace_id: u64,
    response: Option<SpawnResponseV2>,
}

struct SpawnTrackedHandleRegistry {
    reserved: VecDeque<SpawnRequestHandle>,
    active: VecDeque<SpawnRequestHandle>,
    recent: VecDeque<SpawnRequestHandle>,
}

impl SpawnTrackedHandleRegistry {
    const fn new() -> Self {
        Self {
            reserved: VecDeque::new(),
            active: VecDeque::new(),
            recent: VecDeque::new(),
        }
    }
}

struct SpawnTransportState {
    req_ring: Option<SpawnRing>,
    resp_ring: Option<SpawnRing>,
    client_queue: VecDeque<SpawnQueued>,
    inflight: Vec<SpawnInFlight>,
    tracked_responses: VecDeque<SpawnTrackedResponse>,
    tracked_response_lost: VecDeque<SpawnRequestHandle>,
    tracked_response_history: VecDeque<SpawnTrackedResponseHistory>,
    tracked_response_max_req_seq: u64,
    tracked_late_responses: VecDeque<SpawnTrackedLateResponse>,
    gpu_observation: gpu_observation_channel::Channel,
    gpu_retirement_binding: Option<(u64, u64, u32)>,
    tracked_response_poisoned: bool,
    req_governor: DoorbellGovernor,
    resp_governor: DoorbellGovernor,
    req_doorbell: Option<Capability>,
    resp_doorbell: Option<Capability>,
    initialized: bool,
    mapping: SpawnRingCpuMappingV1,
    bootstrap_attempted: bool,
}

impl SpawnTransportState {
    const fn new() -> Self {
        Self {
            req_ring: None,
            resp_ring: None,
            client_queue: VecDeque::new(),
            inflight: Vec::new(),
            tracked_responses: VecDeque::new(),
            tracked_response_lost: VecDeque::new(),
            tracked_response_history: VecDeque::new(),
            tracked_response_max_req_seq: 0,
            tracked_late_responses: VecDeque::new(),
            gpu_observation: gpu_observation_channel::Channel::new(),
            gpu_retirement_binding: None,
            tracked_response_poisoned: false,
            req_governor: DoorbellGovernor::new(DoorbellGovernorConfig::conservative()),
            resp_governor: DoorbellGovernor::new(DoorbellGovernorConfig::conservative()),
            req_doorbell: None,
            resp_doorbell: None,
            initialized: false,
            mapping: SpawnRingCpuMappingV1::new(),
            bootstrap_attempted: false,
        }
    }
}

static SPAWN_STATE: Mutex<SpawnTransportState> = Mutex::new(SpawnTransportState::new());
static SPAWN_DEFERRED_QUEUE: Mutex<VecDeque<SpawnQueued>> = Mutex::new(VecDeque::new());
static SPAWN_TRACKED_HANDLES: Mutex<SpawnTrackedHandleRegistry> =
    Mutex::new(SpawnTrackedHandleRegistry::new());
static STORAGE_SPAWN_PENDING: AtomicU32 = AtomicU32::new(0);
static NETWORK_SPAWN_PENDING: AtomicU32 = AtomicU32::new(0);
static DIAG_SPAWN_PENDING: AtomicU32 = AtomicU32::new(0);
static ORCH_SPAWN_PENDING: AtomicU32 = AtomicU32::new(0);
static SPAWN_REQ_DEBUG_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_CAPS_LOGGED: AtomicBool = AtomicBool::new(false);
static SPAWN_RESP_OBS_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_RESP_OBS_LAST_MS: AtomicU64 = AtomicU64::new(0);
static SPAWN_TRACE_ID_SEQ: AtomicU64 = AtomicU64::new(0);
static SPAWN_REQ_SIGNAL_FAIL_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_STATE_BUSY_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_DEFERRED_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_CONTROL_HEARTBEAT_COALESCE_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_CONTROL_HEARTBEAT_SUCCESS_LOG: AtomicU32 = AtomicU32::new(0);
static SPAWN_RESPONSE_DRAIN_HEAD_WAIT_LOG: AtomicU32 = AtomicU32::new(0);

#[cfg(target_arch = "aarch64")]
fn spawn_ring_entry_offset(idx: u32) -> usize {
    libos_common::spawn_transport::SPAWN_RING_HEADER_BYTES + idx as usize * SPAWN_RING_ENTRY_STRIDE
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SpawnTraceIdError {
    Exhausted,
}

fn allocate_spawn_trace_id(sequence: &AtomicU64) -> Result<u64, SpawnTraceIdError> {
    let mut current = sequence.load(Ordering::Acquire);
    loop {
        let next = current
            .checked_add(1)
            .filter(|trace_id| *trace_id != 0 && (*trace_id & !SPAWN_TRACE_ID_VALUE_MASK) == 0)
            .ok_or(SpawnTraceIdError::Exhausted)?;
        match sequence.compare_exchange_weak(current, next, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return Ok(next),
            Err(observed) => current = observed,
        }
    }
}

fn next_spawn_trace_id() -> Result<u64, SpawnTraceIdError> {
    allocate_spawn_trace_id(&SPAWN_TRACE_ID_SEQ)
}

pub(crate) fn spawn_reserve_tracked_handle() -> SpawnRequestHandle {
    reserve_tracked_handle(true)
}

fn reserve_tracked_handle(bind_stdout: bool) -> SpawnRequestHandle {
    let Ok(trace_id) = next_spawn_trace_id() else {
        return SpawnRequestHandle { trace_id: 0 };
    };
    let handle = SpawnRequestHandle {
        trace_id: if bind_stdout {
            trace_id | SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED
        } else {
            trace_id
        },
    };
    let mut registry = SPAWN_TRACKED_HANDLES.lock();
    if registry
        .reserved
        .len()
        .saturating_add(registry.active.len())
        >= SPAWN_TRACKED_HANDLE_CAP
    {
        return SpawnRequestHandle { trace_id: 0 };
    }
    registry.reserved.push_back(handle);
    handle
}

fn activate_tracked_handle(handle: SpawnRequestHandle) -> bool {
    let mut registry = SPAWN_TRACKED_HANDLES.lock();
    let Some(pos) = registry.reserved.iter().position(|item| *item == handle) else {
        return false;
    };
    let _ = registry.reserved.remove(pos);
    if registry.active.iter().any(|item| *item == handle)
        || registry.recent.iter().any(|item| *item == handle)
    {
        return false;
    }
    registry.active.push_back(handle);
    true
}

fn retire_tracked_handle(handle: SpawnRequestHandle) {
    let mut registry = SPAWN_TRACKED_HANDLES.lock();
    if let Some(pos) = registry.reserved.iter().position(|item| *item == handle) {
        let _ = registry.reserved.remove(pos);
    }
    if let Some(pos) = registry.active.iter().position(|item| *item == handle) {
        let _ = registry.active.remove(pos);
    }
    if registry.recent.iter().any(|item| *item == handle) {
        return;
    }
    if registry.recent.len() >= SPAWN_TRACKED_HANDLE_CAP {
        let _ = registry.recent.pop_front();
    }
    registry.recent.push_back(handle);
}

pub(crate) fn spawn_pending_storage() -> bool {
    STORAGE_SPAWN_PENDING.load(Ordering::Acquire) != 0
}

pub(crate) fn spawn_pending_network() -> bool {
    NETWORK_SPAWN_PENDING.load(Ordering::Acquire) != 0
}

fn spawn_pending_inc(service: SpawnServiceKind) {
    match service {
        SpawnServiceKind::Storage => {
            STORAGE_SPAWN_PENDING.fetch_add(1, Ordering::AcqRel);
        }
        SpawnServiceKind::Network => {
            NETWORK_SPAWN_PENDING.fetch_add(1, Ordering::AcqRel);
        }
        SpawnServiceKind::Diagnostics => {
            DIAG_SPAWN_PENDING.fetch_add(1, Ordering::AcqRel);
        }
        SpawnServiceKind::Orchestrator => {
            ORCH_SPAWN_PENDING.fetch_add(1, Ordering::AcqRel);
        }
        SpawnServiceKind::User | SpawnServiceKind::Control => {}
    }
}

fn spawn_pending_dec(service: SpawnServiceKind) {
    let counter = match service {
        SpawnServiceKind::Storage => &STORAGE_SPAWN_PENDING,
        SpawnServiceKind::Network => &NETWORK_SPAWN_PENDING,
        SpawnServiceKind::Diagnostics => &DIAG_SPAWN_PENDING,
        SpawnServiceKind::Orchestrator => &ORCH_SPAWN_PENDING,
        SpawnServiceKind::User | SpawnServiceKind::Control => return,
    };
    let _ = counter.fetch_update(Ordering::AcqRel, Ordering::Acquire, |val| {
        Some(val.saturating_sub(1))
    });
}

pub(crate) fn spawn_pending_reset(service: SpawnServiceKind) {
    match service {
        SpawnServiceKind::Storage => STORAGE_SPAWN_PENDING.store(0, Ordering::Release),
        SpawnServiceKind::Network => NETWORK_SPAWN_PENDING.store(0, Ordering::Release),
        SpawnServiceKind::Diagnostics => DIAG_SPAWN_PENDING.store(0, Ordering::Release),
        SpawnServiceKind::Orchestrator => ORCH_SPAWN_PENDING.store(0, Ordering::Release),
        SpawnServiceKind::User | SpawnServiceKind::Control => {}
    }
}

fn control_node_id(node: &str) -> Option<u32> {
    match node {
        orchestrator::ORCH_NODE_STORAGE => Some(SPAWN_CTRL_NODE_STORAGE),
        orchestrator::ORCH_NODE_DISPLAY_CORE => Some(SPAWN_CTRL_NODE_DISPLAY_CORE),
        orchestrator::ORCH_NODE_DISPLAY_INTERACTIVE => Some(SPAWN_CTRL_NODE_DISPLAY_INTERACTIVE),
        orchestrator::ORCH_NODE_WAYLAND_SESSION => Some(SPAWN_CTRL_NODE_WAYLAND_SESSION),
        orchestrator::ORCH_NODE_NETWORK => Some(SPAWN_CTRL_NODE_NETWORK),
        orchestrator::ORCH_NODE_DIAGNOSTICS => Some(SPAWN_CTRL_NODE_DIAGNOSTICS),
        _ => None,
    }
}

fn build_control_mark_spawned_payload(node: &str, pid: u32) -> Option<Vec<u8>> {
    let node = control_node_id(node)?;
    let req = SpawnControlRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: SPAWN_CTRL_OP_MARK_SPAWNED,
        node,
        pid,
        reserved0: 0,
        reserved1: 0,
    };
    let mut payload: Vec<u8> = alloc::vec![0; size_of::<SpawnControlRequestV1>()];
    unsafe {
        core::ptr::write_unaligned(payload.as_mut_ptr().cast::<SpawnControlRequestV1>(), req);
    }
    Some(payload)
}

fn build_control_heartbeat_payload(node: &str, now_ms: u64) -> Option<Vec<u8>> {
    let node = control_node_id(node)?;
    let req = SpawnControlRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: SPAWN_CTRL_OP_HEARTBEAT,
        node,
        pid: 0,
        reserved0: now_ms as u32,
        reserved1: (now_ms >> 32) as u32,
    };
    let mut payload: Vec<u8> = alloc::vec![0; size_of::<SpawnControlRequestV1>()];
    unsafe {
        core::ptr::write_unaligned(payload.as_mut_ptr().cast::<SpawnControlRequestV1>(), req);
    }
    Some(payload)
}

fn build_control_orch_event_payload(event: u32, arg0: u32, now_ms: u64) -> Vec<u8> {
    let req = SpawnControlRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: SPAWN_CTRL_OP_ORCH_EVENT,
        node: event,
        pid: arg0,
        reserved0: now_ms as u32,
        reserved1: (now_ms >> 32) as u32,
    };
    let mut payload: Vec<u8> = alloc::vec![0; size_of::<SpawnControlRequestV1>()];
    unsafe {
        core::ptr::write_unaligned(payload.as_mut_ptr().cast::<SpawnControlRequestV1>(), req);
    }
    payload
}

fn build_control_stdout_sink_bind_payload(
    handle: SpawnRequestHandle,
    capability: abi::log::LogSinkCapabilityV1,
) -> Vec<u8> {
    let req = SpawnStdoutSinkBindRequestV2 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: SPAWN_CTRL_OP_BIND_STDOUT_SINK,
        capability,
        spawn_trace_id: handle.trace_id,
    };
    let mut payload: Vec<u8> = alloc::vec![0; size_of::<SpawnStdoutSinkBindRequestV2>()];
    unsafe {
        core::ptr::write_unaligned(
            payload.as_mut_ptr().cast::<SpawnStdoutSinkBindRequestV2>(),
            req,
        );
    }
    payload
}

pub(crate) fn spawn_enqueue_control_mark_spawned(
    node: &'static str,
    pid: u32,
    source: &'static str,
) -> bool {
    let Some(payload) = build_control_mark_spawned_payload(node, pid) else {
        crate::serial_println!(
            "[ORCH][SPAWN] control build failed node={} pid={} source={}",
            node,
            pid,
            source
        );
        return false;
    };
    enqueue_payload(payload, SpawnServiceKind::Control, source, None, |_| {})
}

pub(crate) fn spawn_enqueue_control_heartbeat(
    node: &'static str,
    now_ms: u64,
    source: &'static str,
) -> bool {
    let Some(payload) = build_control_heartbeat_payload(node, now_ms) else {
        crate::serial_println!(
            "[ORCH][SPAWN] control heartbeat build failed node={} now_ms={} source={}",
            node,
            now_ms,
            source
        );
        return false;
    };
    enqueue_payload(payload, SpawnServiceKind::Control, source, None, |_| {})
}

pub(crate) fn spawn_enqueue_control_orch_event(
    event: u32,
    arg0: u32,
    now_ms: u64,
    source: &'static str,
) -> bool {
    let payload = build_control_orch_event_payload(event, arg0, now_ms);
    let enqueued = enqueue_payload(payload, SpawnServiceKind::Control, source, None, |_| {});
    if !enqueued {
        crate::serial_println!(
            "[ORCH][SPAWN] control orch_event enqueue failed event={} arg0={} source={}",
            event,
            arg0,
            source
        );
    }
    enqueued
}

/// Ask OrchestratorOS to power the machine off or to restart it. It refuses
/// the request after `deadline_ms` of the common monotonic clock.
pub(crate) fn spawn_enqueue_control_machine_power(
    operation: u32,
    deadline_ms: u64,
    source: &'static str,
) -> bool {
    let req = SpawnControlRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: abi::spawn::SPAWN_CTRL_OP_MACHINE_POWER,
        node: operation,
        pid: 0,
        reserved0: deadline_ms as u32,
        reserved1: (deadline_ms >> 32) as u32,
    };
    let mut payload: Vec<u8> = alloc::vec![0; size_of::<SpawnControlRequestV1>()];
    unsafe {
        core::ptr::write_unaligned(payload.as_mut_ptr().cast::<SpawnControlRequestV1>(), req);
    }
    enqueue_payload(
        payload,
        SpawnServiceKind::Control,
        source,
        Some(deadline_ms),
        |_| {},
    )
}

fn enqueue_deferred(req: SpawnQueued) -> bool {
    let service = req.service;
    let payload_len = req.payload.len();
    let trace_id = req.trace_id;
    let mut deferred = SPAWN_DEFERRED_QUEUE.lock();
    if deferred.len() >= SPAWN_CLIENT_QUEUE_CAP {
        let ticket = SPAWN_DEFERRED_LOG.fetch_add(1, Ordering::Relaxed);
        if ticket < 4 || ticket.is_power_of_two() {
            crate::serial_println!(
                "[ORCH][SPAWN] deferred queue full drop service={} payload={}B trace_id={}",
                service.label(),
                payload_len,
                trace_id
            );
        }
        return false;
    }
    deferred.push_back(req);
    let qlen = deferred.len();
    drop(deferred);
    spawn_pending_inc(service);
    request_orchestrator_run("spawn_enqueue_deferred");
    let ticket = SPAWN_DEFERRED_LOG.fetch_add(1, Ordering::Relaxed);
    if ticket < 4 || ticket.is_power_of_two() {
        crate::serial_println!(
            "[ORCH][SPAWN] deferred enqueue service={} qlen={} trace_id={}",
            service.label(),
            qlen,
            trace_id
        );
    }
    true
}

fn drain_deferred_queue(state: &mut SpawnTransportState) {
    if state.client_queue.len() >= SPAWN_CLIENT_QUEUE_CAP {
        return;
    }
    let mut deferred = SPAWN_DEFERRED_QUEUE.lock();
    while state.client_queue.len() < SPAWN_CLIENT_QUEUE_CAP {
        let Some(req) = deferred.pop_front() else {
            break;
        };
        state.client_queue.push_back(req);
    }
}

fn enqueue_request_for_retry(
    state: &mut SpawnTransportState,
    req: SpawnQueued,
    payload_len: usize,
    request_reason: &'static str,
) -> bool {
    let service = req.service;
    let trace_id = req.trace_id;
    if state.client_queue.len() < SPAWN_CLIENT_QUEUE_CAP {
        state.client_queue.push_back(req);
        spawn_pending_inc(service);
        request_orchestrator_run(request_reason);
        return true;
    }
    if service == SpawnServiceKind::User {
        crate::serial_println!(
            "[ORCH][SPAWN] queue full defer service={} payload={}B trace_id={}",
            service.label(),
            payload_len,
            trace_id
        );
        return enqueue_deferred(req);
    }
    crate::serial_println!(
        "[ORCH][SPAWN] queue full drop service={} payload={}B trace_id={}",
        service.label(),
        payload_len,
        trace_id
    );
    false
}

fn is_coalescible_control_heartbeat(service: SpawnServiceKind, source: &'static str) -> bool {
    service == SpawnServiceKind::Control
        && matches!(
            source,
            "diag_heartbeat" | "display_heartbeat" | "network_heartbeat"
        )
}

fn deferred_control_heartbeat_pending(source: &'static str) -> bool {
    let deferred = SPAWN_DEFERRED_QUEUE.lock();
    deferred
        .iter()
        .any(|req| req.service == SpawnServiceKind::Control && req.source == source)
}

fn control_heartbeat_pending_for_source(state: &SpawnTransportState, source: &'static str) -> bool {
    state
        .client_queue
        .iter()
        .any(|req| req.service == SpawnServiceKind::Control && req.source == source)
        || state
            .inflight
            .iter()
            .any(|req| req.service == SpawnServiceKind::Control && req.source == source)
        || deferred_control_heartbeat_pending(source)
}

fn log_control_heartbeat_coalesced(source: &'static str, reason: &'static str) {
    let sample = SPAWN_CONTROL_HEARTBEAT_COALESCE_LOG.fetch_add(1, Ordering::Relaxed);
    if sample < 4 || sample.is_power_of_two() {
        crate::serial_println!(
            "[ORCH][SPAWN] control heartbeat coalesced source={} reason={}",
            source,
            reason
        );
    }
}

fn log_resp_ring_state(state: &SpawnTransportState, now_ms: u64) {
    if state.inflight.is_empty() {
        return;
    }
    const OBS_INTERVAL_MS: u64 = 2_000;
    let last = SPAWN_RESP_OBS_LAST_MS.load(Ordering::Acquire);
    if last != 0 && now_ms.saturating_sub(last) < OBS_INTERVAL_MS {
        return;
    }
    SPAWN_RESP_OBS_LAST_MS.store(now_ms, Ordering::Release);
    let sample = SPAWN_RESP_OBS_LOG.fetch_add(1, Ordering::Relaxed);
    if !(sample < 8 || sample.is_power_of_two()) {
        return;
    }

    let (mut resp_head, mut resp_tail, mut resp_fill) = (0u32, 0u32, 0u32);
    if let Some(resp_ring) = state.resp_ring.as_ref() {
        let hdr = unsafe { &*resp_ring.header_ptr() };
        resp_head = hdr.head.load(Ordering::Acquire);
        resp_tail = hdr.tail.load(Ordering::Acquire);
        resp_fill = resp_ring
            .lane_fill_len(SpawnRingLaneV2::DisplayOs)
            .unwrap_or(0);
    }
    let (mut req_head, mut req_tail, mut req_fill) = (0u32, 0u32, 0u32);
    if let Some(req_ring) = state.req_ring.as_ref() {
        let hdr = unsafe { &*req_ring.header_ptr() };
        req_head = hdr.head.load(Ordering::Acquire);
        req_tail = hdr.tail.load(Ordering::Acquire);
        req_fill = req_ring
            .lane_fill_len(SpawnRingLaneV2::DisplayOs)
            .unwrap_or(0);
    }
    crate::serial_println!(
        "[ORCH][SPAWN] resp_obs inflight={} resp_head={} resp_tail={} resp_fill={} req_head={} req_tail={} req_fill={} now_ms={}",
        state.inflight.len(),
        resp_head,
        resp_tail,
        resp_fill,
        req_head,
        req_tail,
        req_fill,
        now_ms
    );
}

fn source_pending_in_state(state: &SpawnTransportState, source: &str) -> bool {
    state.client_queue.iter().any(|req| req.source == source)
        || state.inflight.iter().any(|req| req.source == source)
}

fn source_pending_in_deferred(source: &str) -> bool {
    let deferred = SPAWN_DEFERRED_QUEUE.lock();
    deferred.iter().any(|req| req.source == source)
}

fn source_pending(source: &str) -> bool {
    source_pending_in_deferred(source)
        || SPAWN_STATE
            .try_lock()
            .map(|state| source_pending_in_state(&state, source))
            .unwrap_or(true)
}

#[derive(Clone, Copy, Debug)]
struct SpawnResponseDrainHead {
    req_seq: u64,
    trace_id: u64,
    owner: u32,
}

#[cfg(target_arch = "aarch64")]
fn response_head_pop_eligible_in_state(
    state: &SpawnTransportState,
) -> Option<SpawnResponseDrainHead> {
    let resp_ring = state.resp_ring.as_ref()?;
    let head = resp_ring.front_slot(SpawnRingLaneV2::DisplayOs).ok()??;

    let entry_ptr =
        (spawn_response_base() + spawn_ring_entry_offset(head)) as *const SpawnRingEntryV2;
    let entry = unsafe { &*entry_ptr };
    if entry.status.load(Ordering::Acquire) != SPAWN_ENTRY_STATUS_READY {
        return None;
    }

    let payload_len = unsafe { core::ptr::read_volatile(&(*entry_ptr).payload_len) as usize }
        .min(resp_ring.payload_capacity());
    let kind = unsafe { core::ptr::read_volatile(&(*entry_ptr).kind) };
    let flags = unsafe { core::ptr::read_volatile(&(*entry_ptr).flags) };
    let trace_id = unsafe { core::ptr::read_volatile(&(*entry_ptr).reserved1) };
    let owner = abi::spawn::spawn_ring_entry_owner(flags);

    if kind != SPAWN_MSG_KIND_RESPONSE || payload_len < size_of::<SpawnResponseV2>() {
        return Some(SpawnResponseDrainHead {
            req_seq: 0,
            trace_id,
            owner,
        });
    }

    let payload_ptr = unsafe { (entry_ptr as *const u8).add(size_of::<SpawnRingEntryV2>()) };
    let payload = unsafe { core::slice::from_raw_parts(payload_ptr, payload_len) };
    let resp = unsafe { read_unaligned::<SpawnResponseV2>(payload, 0) };
    if owner != SPAWN_RING_OWNER_DISPLAYOS {
        return None;
    }

    Some(SpawnResponseDrainHead {
        req_seq: resp.req_seq,
        trace_id,
        owner,
    })
}

#[cfg(not(target_arch = "aarch64"))]
fn response_head_pop_eligible_in_state(
    _state: &SpawnTransportState,
) -> Option<SpawnResponseDrainHead> {
    None
}

fn response_head_pop_eligible() -> Option<SpawnResponseDrainHead> {
    SPAWN_STATE
        .try_lock()
        .and_then(|state| response_head_pop_eligible_in_state(&state))
}

fn log_response_head_drain_wait(source: &str, head: SpawnResponseDrainHead, elapsed_ms: u64) {
    let sample = SPAWN_RESPONSE_DRAIN_HEAD_WAIT_LOG.fetch_add(1, Ordering::Relaxed);
    if sample < 8 || sample.is_power_of_two() {
        crate::serial_println!(
            "[ORCH][SPAWN] source response drain wait source={} req_seq={} trace_id={} owner={} elapsed_ms={} role=spawn_response_drain acceptance_eligible=0 direct_merge=0 release_proof=0",
            source,
            head.req_seq,
            head.trace_id,
            head.owner,
            elapsed_ms
        );
    }
}

pub(crate) fn spawn_drain_source_response(source: &'static str, timeout_ms: u64) -> bool {
    let start_ms = orchestrator::monotonic_ms();
    let deadline_ms = start_ms.saturating_add(timeout_ms);
    loop {
        let now_ms = orchestrator::monotonic_ms();
        spawn_transport_tick(now_ms);
        if !source_pending(source) {
            if let Some(head) = response_head_pop_eligible() {
                log_response_head_drain_wait(source, head, now_ms.saturating_sub(start_ms));
            } else {
                crate::serial_println!(
                    "[ORCH][SPAWN] source response drained source={} elapsed_ms={} role=spawn_response_drain acceptance_eligible=0 direct_merge=0 release_proof=0",
                    source,
                    now_ms.saturating_sub(start_ms)
                );
                return true;
            }
        }
        if now_ms >= deadline_ms {
            crate::serial_println!(
                "[ORCH][SPAWN] source response drain timeout source={} elapsed_ms={} role=spawn_response_drain acceptance_eligible=0 direct_merge=0 release_proof=0",
                source,
                now_ms.saturating_sub(start_ms)
            );
            return false;
        }
        request_orchestrator_run("spawn_source_response_drain");
        kagiroi_rt::wait::wait_nohang(
            abi::waitset::WaitSetFlags::IPC_STOR | abi::waitset::WaitSetFlags::TIMER0,
        );
    }
}

pub(crate) fn spawn_transport_tick(now_ms: u64) {
    #[cfg(feature = "mac-graphics-workload")]
    crate::runtime::tasks::mac_graphics_keymap_owner::observe_spawn_tick(
        true,
        orchestrator::frame_clock_ms,
    );
    spawn_transport_tick_inner(now_ms);
    #[cfg(feature = "gtk-cold-search119")]
    crate::runtime::tasks::gtk_cold_search119::tick();
    #[cfg(feature = "mac-graphics-workload")]
    crate::runtime::tasks::mac_graphics_keymap_owner::observe_spawn_tick(
        false,
        orchestrator::frame_clock_ms,
    );
}
/// Consume existing Display response-lane entries at a guard-free Wayland
/// dependency boundary. No queue publication, expiry, init, kick or handoff.
#[cfg(feature = "mac-graphics-workload")]
pub(crate) fn consume_keymap_dependency_responses(now_ms: u64) {
    crate::runtime::tasks::mac_graphics_keymap_owner::observe_spawn_tick(
        true,
        orchestrator::frame_clock_ms,
    );
    if let Some(mut state) = SPAWN_STATE.try_lock() {
        if state.initialized {
            poll_client_responses(&mut state, now_ms);
        }
    }
    crate::runtime::tasks::mac_graphics_keymap_owner::observe_spawn_tick(
        false,
        orchestrator::frame_clock_ms,
    );
}

fn spawn_transport_tick_inner(now_ms: u64) {
    SPAWN_TICK_ENTER.fetch_add(1, Ordering::Relaxed);
    observe_wayland_probe_terminal(now_ms);
    SPAWN_TICK_AFTER_TERMINAL.fetch_add(1, Ordering::Relaxed);
    observe_wayland_probe_response_wait(now_ms);
    let mut state = match SPAWN_STATE.try_lock() {
        Some(guard) => guard,
        None => {
            SPAWN_TICK_LOCK_BUSY.fetch_add(1, Ordering::Relaxed);
            let ticket = SPAWN_STATE_BUSY_LOG.fetch_add(1, Ordering::Relaxed);
            if ticket < 4 || ticket.is_power_of_two() {
                crate::serial_println!("[ORCH][SPAWN] tick skip (state busy)");
            }
            return;
        }
    };
    if !state.initialized {
        if let Err(err) = spawn_transport_init(&mut state) {
            let ticket = state.inflight.len();
            if ticket < 2 || ticket.is_power_of_two() {
                crate::serial_println!("[ORCH][SPAWN] init pending err={:?}", err);
            }
            bootstrap_orchestrator_if_needed(&mut state);
            return;
        }
    }
    drain_deferred_queue(&mut state);
    refresh_req_doorbell(&mut state);
    refresh_resp_doorbell(&mut state);
    flush_client_queue(&mut state, now_ms);
    poll_client_responses(&mut state, now_ms);
    SPAWN_TICK_AFTER_RESPONSE_POLL.fetch_add(1, Ordering::Relaxed);
    resolve_inflight_fallbacks(&mut state, now_ms);
    log_resp_ring_state(&state, now_ms);
    expire_inflight(&mut state, now_ms);
    if !state.inflight.is_empty() || !state.client_queue.is_empty() {
        request_orchestrator_run("spawn_tick");
    }
    drop(state);
    let probe_request_seq = WAYLAND_PROBE_PENDING_REQUEST_SEQ.swap(0, Ordering::AcqRel);
    if probe_request_seq != 0 {
        // The request was published with the spawn request doorbell, on which
        // the Orchestrator loop blocks; no handoff, hint or yield stands in
        // for it. Record that publication's doorbell outcome, bound to this
        // request_seq. A missing response remains a diagnostic failure.
        crate::trace::klog2::emit_app_effect_observed(
            probe_request_seq,
            WAYLAND_PROBE_REQUEST_DISPATCH_EFFECT_CODE_V1,
            WAYLAND_PROBE_REQUEST_DOORBELL_STATUS_V1,
            spawn_policy::ORCHESTRATOROS_PID,
            WAYLAND_PROBE_PUBLISHED_DOORBELL.load(Ordering::Acquire),
        );
        WAYLAND_PROBE_DISPATCHED_SEQ.store(probe_request_seq, Ordering::Release);
        WAYLAND_PROBE_PROGRESS_SNAPSHOTS.store(0, Ordering::Release);
        WAYLAND_PROBE_RESPONSE_WAIT_SAMPLES.store(0, Ordering::Release);
        WAYLAND_PROBE_RESPONSE_WAIT_NEXT_MS.store(
            orchestrator::monotonic_ms().saturating_add(WAYLAND_PROBE_RESPONSE_WAIT_INTERVAL_MS_V1),
            Ordering::Release,
        );
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        let observed_head = SPAWN_STATE.try_lock().and_then(|state| {
            state
                .req_ring
                .as_ref()
                .map(|ring| unsafe { (&*ring.header_ptr()).head.load(Ordering::Acquire) })
        });
        let (cursor_status, remaining) = wayland_probe_request_cursor_status(
            WAYLAND_PROBE_PUBLISHED_HEAD.load(Ordering::Acquire),
            WAYLAND_PROBE_PUBLISHED_TAIL.load(Ordering::Acquire),
            observed_head,
        );
        crate::trace::klog2::emit_app_effect_observed(
            probe_request_seq,
            WAYLAND_PROBE_REQUEST_CURSOR_EFFECT_CODE_V1,
            cursor_status,
            spawn_policy::ORCHESTRATOROS_PID,
            remaining,
        );
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        if let Some(mut state) = SPAWN_STATE.try_lock() {
            poll_client_responses(&mut state, orchestrator::monotonic_ms());
        }
    }
    // A response can be the final DisplayOS transport tick in a stalled
    // bootstrap. Observe the exact new PID before waiting for another tick.
    let probe_pid = WAYLAND_PROBE_ACTIVE_PID.load(Ordering::Acquire);
    if probe_pid != 0 {
        observe_wayland_probe_proc_sample(probe_pid, orchestrator::monotonic_ms());
    }
    SPAWN_TICK_EXIT.fetch_add(1, Ordering::Relaxed);
}

/// `on_trace` learns the request's trace before the request can be sent, so
/// that whoever follows it misses no answer. Bookkeeping only.
fn enqueue_payload(
    payload: Vec<u8>,
    service: SpawnServiceKind,
    source: &'static str,
    deadline_ms: Option<u64>,
    on_trace: impl FnOnce(u64),
) -> bool {
    #[cfg(feature = "mac-graphics-interaction12")]
    super::retirement::producer(
        libos_common::control_retirement_probe::Stage::Enqueued,
        &payload,
        0,
        0,
    );
    let coalescible_control_heartbeat = is_coalescible_control_heartbeat(service, source);
    if coalescible_control_heartbeat && deferred_control_heartbeat_pending(source) {
        #[cfg(feature = "mac-graphics-interaction12")]
        super::retirement::producer(
            libos_common::control_retirement_probe::Stage::Coalesced,
            &payload,
            0,
            0,
        );
        log_control_heartbeat_coalesced(source, "deferred_pending");
        return true;
    }
    let trace_id = match next_spawn_trace_id() {
        Ok(trace_id) => trace_id,
        Err(err) => {
            crate::serial_println!(
                "[ORCH][SPAWN] enqueue rejected error={:?} role=spawn_trace_sequence acceptance_eligible=0 direct_merge=0 release_proof=0",
                err
            );
            return false;
        }
    };
    on_trace(trace_id);
    let deadline = deadline_ms.unwrap_or(SPAWN_TIMEOUT_MS_DEFAULT);
    let req = SpawnQueued {
        payload,
        service,
        source,
        deadline_ms: orchestrator::monotonic_ms().saturating_add(deadline),
        trace_id,
        tracked: false,
    };
    let payload_len = req.payload.len();
    let mut state = match SPAWN_STATE.try_lock() {
        Some(guard) => guard,
        None => {
            #[cfg(feature = "mac-graphics-interaction12")]
            super::retirement::producer(
                libos_common::control_retirement_probe::Stage::ProducerLockUnavailable,
                &req.payload,
                req.trace_id,
                0,
            );
            if coalescible_control_heartbeat && deferred_control_heartbeat_pending(source) {
                #[cfg(feature = "mac-graphics-interaction12")]
                super::retirement::producer(
                    libos_common::control_retirement_probe::Stage::Coalesced,
                    &req.payload,
                    req.trace_id,
                    0,
                );
                log_control_heartbeat_coalesced(source, "state_busy_deferred_pending");
                return true;
            }
            let ticket = SPAWN_STATE_BUSY_LOG.fetch_add(1, Ordering::Relaxed);
            if ticket < 4 || ticket.is_power_of_two() {
                crate::serial_println!(
                    "[ORCH][SPAWN] enqueue defer (state busy) service={} trace_id={}",
                    service.label(),
                    req.trace_id
                );
            }
            return enqueue_deferred(req);
        }
    };
    if coalescible_control_heartbeat && control_heartbeat_pending_for_source(&state, source) {
        #[cfg(feature = "mac-graphics-interaction12")]
        super::retirement::producer(
            libos_common::control_retirement_probe::Stage::Coalesced,
            &req.payload,
            req.trace_id,
            0,
        );
        log_control_heartbeat_coalesced(source, "pending");
        return true;
    }
    if !state.initialized && spawn_transport_init(&mut state).is_err() {
        return enqueue_request_for_retry(&mut state, req, payload_len, "spawn_enqueue_init");
    }
    drain_deferred_queue(&mut state);
    refresh_req_doorbell(&mut state);
    // One-entry lane, FIFO: requests already queued are published first and
    // a new request never overtakes them; it waits behind them instead.
    flush_client_queue(&mut state, orchestrator::monotonic_ms());
    if !state.client_queue.is_empty() {
        return enqueue_request_for_retry(&mut state, req, payload_len, "spawn_enqueue_fifo");
    }
    match try_send_request(&mut state, &req) {
        Ok(_) => {
            spawn_pending_inc(service);
            true
        }
        Err(error @ (SpawnRingError::Full | SpawnRingError::ConsumerStalled)) => {
            // The single lane may still be owned by the previous consumer.
            // Neither error has allocated a sequence or published this request.
            observe_unpublished_spawn_backpressure(&req, error);
            enqueue_request_for_retry(&mut state, req, payload_len, "spawn_enqueue")
        }
        Err(err) => {
            crate::serial_println!(
                "[ORCH][SPAWN] push failed err={:?} payload={}B trace_id={}",
                err,
                payload_len,
                req.trace_id
            );
            false
        }
    }
}

fn resolve_wayland_expected_app_id_from_spawn_payload(
    payload: &[u8],
) -> Result<(Option<String>, &'static str, usize, usize), ()> {
    let req = validate_spawn_request_v3(payload).map_err(|_| ())?;
    let wayland_app_id = req.str_slice(req.header.wayland.app_id).trim();
    let package_app_id = req.str_slice(req.header.package_ref.app_id).trim();
    let wayland_required =
        (req.header.wayland.flags & abi::spawn::WAYLAND_SESSION_FLAG_REQUIRED) != 0;
    let (app_id, hint_source) = if !wayland_required {
        (None, "none")
    } else if is_valid_expected_app_id(wayland_app_id) {
        (Some(String::from(wayland_app_id)), "wayland")
    } else if is_valid_expected_app_id(package_app_id) {
        (Some(String::from(package_app_id)), "package_ref")
    } else {
        (None, "none")
    };
    Ok((
        app_id,
        hint_source,
        wayland_app_id.len(),
        package_app_id.len(),
    ))
}

fn maybe_notify_wayland_expected_app_id_from_spawn_payload(
    payload: &[u8],
    service: SpawnServiceKind,
    source: &str,
    trace_id: u64,
    seq: u64,
) -> Option<(String, &'static str)> {
    if service != SpawnServiceKind::User {
        return None;
    }
    let (app_id, hint_source, wayland_len, package_len) =
        match resolve_wayland_expected_app_id_from_spawn_payload(payload) {
            Ok(resolved) => resolved,
            Err(()) => {
                let ticket = SPAWN_EXPECTED_APP_ID_SKIP_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                if ticket < 4 || ticket.is_power_of_two() {
                    crate::serial_println!(
                        "[ORCH][SPAWN] wayland expected_app_id skip reason=invalid_v3 source={} trace_id={} seq={}",
                        source,
                        trace_id,
                        seq
                    );
                }
                return None;
            }
        };
    let Some(app_id) = app_id else {
        let ticket = SPAWN_EXPECTED_APP_ID_SKIP_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if ticket < 4 || ticket.is_power_of_two() {
            crate::serial_println!(
                "[ORCH][SPAWN] wayland expected_app_id skip reason=empty source={} trace_id={} seq={} wayland_len={} package_len={}",
                source,
                trace_id,
                seq,
                wayland_len,
                package_len
            );
        }
        return None;
    };
    crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id.as_str());
    crate::serial_println!(
        "[ORCH][SPAWN] wayland expected_app_id source={} hint_source={} trace_id={} seq={} app_id={}",
        source,
        hint_source,
        trace_id,
        seq,
        app_id.as_str()
    );
    Some((app_id, hint_source))
}

fn is_valid_expected_app_id(app_id: &str) -> bool {
    !app_id.is_empty() && app_id.is_ascii() && !app_id.contains(char::is_whitespace)
}

pub(crate) fn spawn_enqueue_request(
    flavor: LibOsFlavor,
    source: &'static str,
    deadline_ms: Option<u64>,
) -> bool {
    enqueue_flavor(flavor, source, deadline_ms, |_| {})
}

/// `spawn_enqueue_request` for a launch that is followed (`launch_report`).
pub(crate) fn spawn_enqueue_request_reported(
    flavor: LibOsFlavor,
    source: &'static str,
    on_trace: impl FnOnce(u64),
) -> bool {
    enqueue_flavor(flavor, source, None, on_trace)
}

fn enqueue_flavor(
    flavor: LibOsFlavor,
    source: &'static str,
    deadline_ms: Option<u64>,
    on_trace: impl FnOnce(u64),
) -> bool {
    let payload = match spawn_request_payload_for_flavor(flavor) {
        Ok(buf) => buf,
        Err(err) => {
            crate::serial_println!(
                "[ORCH][SPAWN] build request failed flavor={} err={:?}",
                flavor.log_tag(),
                err
            );
            return false;
        }
    };
    let service = match flavor {
        LibOsFlavor::Storage => SpawnServiceKind::Storage,
        LibOsFlavor::Network => SpawnServiceKind::Network,
        LibOsFlavor::Diagnostics => SpawnServiceKind::Diagnostics,
        LibOsFlavor::Orchestrator => SpawnServiceKind::Orchestrator,
        _ => SpawnServiceKind::User,
    };
    enqueue_payload(payload, service, source, deadline_ms, on_trace)
}

pub(crate) fn spawn_enqueue_payload(
    payload: Vec<u8>,
    source: &'static str,
    deadline_ms: Option<u64>,
) -> bool {
    enqueue_payload(payload, SpawnServiceKind::User, source, deadline_ms, |_| {})
}

/// Experimental (`WAYLAND_SESSION_FLAG_CHANNEL_V1`): queues the typed binding
/// of the channel pages' tokens and then the spawn request, under one trace
/// id, so the creator can map pages it holds by delegation but cannot claim.
/// The tokens never enter the spawn request or the child's environment; the
/// queued payloads are wiped when dropped.
pub(crate) fn spawn_enqueue_payload_with_wayland_channel(
    payload: Vec<u8>,
    pages: [abi::capability::CapToken; abi::spawn::WAYLAND_CHANNEL_PAGES_V1],
    source: &'static str,
    register_introduction: impl FnOnce(u64, u64),
) -> bool {
    let Ok(trace_id) = next_spawn_trace_id() else {
        return false;
    };
    let request = abi::spawn::SpawnWaylandChannelBindRequestV1 {
        abi_version: SPAWN_CONTROL_REQUEST_ABI_V1,
        op: abi::spawn::SPAWN_CTRL_OP_BIND_WAYLAND_CHANNEL_V1,
        spawn_trace_id: trace_id,
        pages,
    };
    let mut binding: Vec<u8> =
        alloc::vec![0; size_of::<abi::spawn::SpawnWaylandChannelBindRequestV1>()];
    unsafe {
        core::ptr::write_unaligned(
            binding
                .as_mut_ptr()
                .cast::<abi::spawn::SpawnWaylandChannelBindRequestV1>(),
            request,
        );
    }
    let deadline_ms = orchestrator::monotonic_ms().saturating_add(SPAWN_TIMEOUT_MS_DEFAULT);
    let control = SpawnQueued {
        payload: binding,
        service: SpawnServiceKind::Control,
        // Its own source: the binding's answer is not the launch's answer.
        source: "wayland_channel_binding",
        deadline_ms,
        trace_id,
        tracked: false,
    };
    let spawn = SpawnQueued {
        payload,
        service: SpawnServiceKind::User,
        source,
        deadline_ms,
        trace_id,
        tracked: false,
    };
    let mut deferred = SPAWN_DEFERRED_QUEUE.lock();
    if deferred.len().saturating_add(2) > SPAWN_CLIENT_QUEUE_CAP {
        return false;
    }
    // Register the response's destination before a consumer can see either
    // packet. The introduction callback performs no capability operations.
    register_introduction(trace_id, deadline_ms);
    deferred.push_back(control);
    deferred.push_back(spawn);
    drop(deferred);
    request_orchestrator_run("spawn_enqueue_wayland_channel");
    true
}

/// `spawn_enqueue_payload` for a launch that is followed (`launch_report`).
pub(crate) fn spawn_enqueue_payload_reported(
    payload: Vec<u8>,
    source: &'static str,
    on_trace: impl FnOnce(u64),
) -> bool {
    enqueue_payload(payload, SpawnServiceKind::User, source, None, on_trace)
}

fn tracked_handle_pending_in_state(
    state: &SpawnTransportState,
    handle: SpawnRequestHandle,
) -> bool {
    state
        .client_queue
        .iter()
        .any(|req| req.tracked && req.trace_id == handle.trace_id)
        || state
            .inflight
            .iter()
            .any(|req| req.tracked && req.trace_id == handle.trace_id)
}

fn tracked_handle_pending_in_deferred(handle: SpawnRequestHandle) -> bool {
    SPAWN_DEFERRED_QUEUE
        .lock()
        .iter()
        .any(|req| req.tracked && req.trace_id == handle.trace_id)
}

fn enqueue_tracked_pair_deferred(
    control: SpawnQueued,
    spawn: SpawnQueued,
    queued: impl FnOnce(),
) -> Result<(), SpawnTrackedEnqueueError> {
    let mut deferred = SPAWN_DEFERRED_QUEUE.lock();
    if deferred
        .iter()
        .any(|req| req.tracked && req.trace_id == spawn.trace_id)
    {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    if deferred.len().saturating_add(2) > SPAWN_CLIENT_QUEUE_CAP {
        return Err(SpawnTrackedEnqueueError::QueueFull);
    }
    let trace_id = spawn.trace_id;
    deferred.push_back(control);
    deferred.push_back(spawn);
    // Observation only: bounded bookkeeping under the same queue guard.
    queued();
    drop(deferred);
    observe_tracked_spawn_stage(trace_id, TRACKED_SPAWN_STAGE_QUEUED_V1, 0);
    request_orchestrator_run("spawn_enqueue_tracked_deferred");
    Ok(())
}

fn finalize_tracked_enqueue(
    handle: SpawnRequestHandle,
    result: Result<(), SpawnTrackedEnqueueError>,
) -> Result<(), SpawnTrackedEnqueueError> {
    if result.is_err() {
        retire_tracked_handle(handle);
    }
    result
}

/// Queue a typed stdout-sink binding immediately before one tracked user spawn.
///
/// Both records use the same reserved trace handle and are inserted as one
/// ordered pair.  OrchestratorOS treats the high-bit trace namespace as
/// binding-required, so a missing/rejected control packet cannot silently fall
/// back to the parent's output route.
pub(crate) fn spawn_enqueue_payload_tracked(
    handle: SpawnRequestHandle,
    payload: Vec<u8>,
    source: &'static str,
    deadline_ms: Option<u64>,
    stdout_sink_capability: abi::log::LogSinkCapabilityV1,
) -> Result<(), SpawnTrackedEnqueueError> {
    spawn_enqueue_payload_tracked_observed(
        handle,
        payload,
        source,
        deadline_ms,
        stdout_sink_capability,
        || {},
    )
}

/// Same queue operation, with one non-reentrant, non-blocking observation
/// after both insertions and before the existing kick. Not a progress hook.
pub(crate) fn spawn_enqueue_payload_tracked_observed(
    handle: SpawnRequestHandle,
    payload: Vec<u8>,
    source: &'static str,
    deadline_ms: Option<u64>,
    stdout_sink_capability: abi::log::LogSinkCapabilityV1,
    queued: impl FnOnce(),
) -> Result<(), SpawnTrackedEnqueueError> {
    if !abi::spawn::spawn_trace_requires_stdout_sink_binding(handle.trace_id) {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    if !stdout_sink_capability.is_structurally_valid_strict()
        || stdout_sink_capability.owner_pid != spawn_policy::DISPLAYOS_PID
    {
        retire_tracked_handle(handle);
        return Err(SpawnTrackedEnqueueError::InvalidSink);
    }
    if !activate_tracked_handle(handle) {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }

    let deadline_ms = orchestrator::monotonic_ms()
        .saturating_add(deadline_ms.unwrap_or(SPAWN_TIMEOUT_MS_DEFAULT));
    #[cfg(feature = "gtk-cold-search119")]
    let control_source =
        crate::runtime::tasks::mac_graphics_gtk::tracked_stdout_control_source(source);
    #[cfg(not(feature = "gtk-cold-search119"))]
    let control_source = source;
    let control = SpawnQueued {
        payload: build_control_stdout_sink_bind_payload(handle, stdout_sink_capability),
        service: SpawnServiceKind::Control,
        source: control_source,
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: false,
    };
    let spawn = SpawnQueued {
        payload,
        service: SpawnServiceKind::User,
        source,
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: true,
    };

    let mut state = match SPAWN_STATE.try_lock() {
        Some(state) => state,
        None => {
            return finalize_tracked_enqueue(
                handle,
                enqueue_tracked_pair_deferred(control, spawn, queued),
            );
        }
    };
    if tracked_handle_pending_in_state(&state, handle)
        || tracked_handle_pending_in_deferred(handle)
        || state
            .tracked_responses
            .iter()
            .any(|item| item.handle == handle)
        || state
            .tracked_response_lost
            .iter()
            .any(|item| *item == handle)
    {
        retire_tracked_handle(handle);
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }

    let deferred_is_empty = SPAWN_DEFERRED_QUEUE.lock().is_empty();
    if deferred_is_empty && state.client_queue.len().saturating_add(2) <= SPAWN_CLIENT_QUEUE_CAP {
        state.client_queue.push_back(control);
        state.client_queue.push_back(spawn);
        queued();
        observe_tracked_spawn_stage(handle.trace_id, TRACKED_SPAWN_STAGE_QUEUED_V1, 0);
        // Publish from the FIFO head now instead of waiting for the next
        // transport tick. An uninitialized transport keeps the pair queued;
        // a full lane keeps it queued with the existing refusal record.
        if state.initialized {
            flush_client_queue(&mut state, orchestrator::monotonic_ms());
        }
        request_orchestrator_run("spawn_enqueue_tracked");
        return Ok(());
    }
    drop(state);
    finalize_tracked_enqueue(
        handle,
        enqueue_tracked_pair_deferred(control, spawn, queued),
    )
}

/// One owned control request on the existing tracked transport. The caller
/// must bind the response to its original spawn; this creates no child/sink.
pub(crate) fn spawn_enqueue_mmio_unproject_tracked(
    handle: SpawnRequestHandle,
    report: &abi::endpoint_mmio::UnprojectReportV1,
    deadline_ms: u64,
) -> Result<(), SpawnTrackedEnqueueError> {
    if !report.canonical()
        || handle.trace_id == report.spawn_trace_id
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(handle.trace_id)
        || !activate_tracked_handle(handle)
    {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    let queued = SpawnQueued {
        payload: report.encode().to_vec(),
        service: SpawnServiceKind::Control,
        source: "endpoint_mmio_unproject",
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: true,
    };
    // Queue once. Existing transport backpressure owns unpublished delivery;
    // published or unknown requests are never re-enqueued by the caller.
    finalize_tracked_enqueue(
        handle,
        enqueue_deferred(queued)
            .then_some(())
            .ok_or(SpawnTrackedEnqueueError::QueueFull),
    )
}

/// GPU diagnostic control uses the same actual consumer-bound tracked transport.
/// It cannot encode ARM and never interprets a host assertion as authority.
pub(crate) fn spawn_enqueue_gpu_probe_control_tracked(
    handle: SpawnRequestHandle,
    control: &libos_common::virtio::gpu_probe::control::ControlV1,
    deadline_ms: u64,
) -> Result<(), SpawnTrackedEnqueueError> {
    if !control.canonical()
        || handle.trace_id == control.spawn_trace
        || !abi::spawn::spawn_trace_requires_stdout_sink_binding(handle.trace_id)
        || !activate_tracked_handle(handle)
    {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    let queued = SpawnQueued {
        payload: control.encode().to_vec(),
        service: SpawnServiceKind::Control,
        source: "virtio_gpu_probe_control",
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: true,
    };
    finalize_tracked_enqueue(
        handle,
        enqueue_deferred(queued)
            .then_some(())
            .ok_or(SpawnTrackedEnqueueError::QueueFull),
    )
}

const SUPERVISOR_READ_SOURCE: &str = "reader_supervisor";

/// The only constructor queues a read, which has no stdout sink. This
/// type cannot be used to enqueue a child or take a late child PID.
#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
#[derive(Clone, Copy)]
pub(crate) struct SupervisorRead(SpawnRequestHandle);

#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
impl SupervisorRead {
    pub(crate) fn trace_id(self) -> u64 {
        self.0.trace_id
    }
    pub(crate) fn poll_supervisor(self) -> SpawnTrackedResponsePoll {
        if !(1..=SPAWN_TRACE_ID_VALUE_MASK).contains(&self.trace_id())
            || !SPAWN_TRACKED_HANDLES.lock().active.contains(&self.0)
        {
            return SpawnTrackedResponsePoll::Lost;
        }
        take_active_response(self.0)
    }
}

#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
pub(crate) fn spawn_enqueue_supervisor_read(
    query: abi::supervisor_turn::Request,
    deadline_ms: u64,
) -> Result<SupervisorRead, SpawnTrackedEnqueueError> {
    // A status control has no child or stdout sink. Reserve and consume
    // its handle here, so it cannot be passed to the spawn enqueue API.
    let handle = reserve_tracked_handle(false);
    if handle.trace_id == 0 || !activate_tracked_handle(handle) {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    let request = SpawnQueued {
        payload: query.encode().to_vec(),
        service: SpawnServiceKind::Control,
        source: SUPERVISOR_READ_SOURCE,
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: true,
    };
    finalize_tracked_enqueue(
        handle,
        enqueue_deferred(request)
            .then_some(())
            .ok_or(SpawnTrackedEnqueueError::QueueFull),
    )?;
    Ok(SupervisorRead(handle))
}

const LINUX_COMPAT_READY_SOURCE: &str = "codex_linux_compat_ready";

pub(crate) fn spawn_enqueue_linux_compat_ready(
    handle: SpawnRequestHandle,
    deadline_ms: u64,
) -> Result<(), SpawnTrackedEnqueueError> {
    if !activate_tracked_handle(handle) {
        return Err(SpawnTrackedEnqueueError::InvalidHandle);
    }
    let mut payload = alloc::vec![0; size_of::<SpawnControlRequestV1>()];
    payload[..4].copy_from_slice(&SPAWN_CONTROL_REQUEST_ABI_V1.to_le_bytes());
    payload[4..8].copy_from_slice(&abi::spawn::SPAWN_CTRL_OP_LINUX_COMPAT_READY_V1.to_le_bytes());
    let request = SpawnQueued {
        payload,
        service: SpawnServiceKind::Control,
        source: LINUX_COMPAT_READY_SOURCE,
        deadline_ms,
        trace_id: handle.trace_id,
        tracked: true,
    };
    finalize_tracked_enqueue(
        handle,
        enqueue_deferred(request)
            .then_some(())
            .ok_or(SpawnTrackedEnqueueError::QueueFull),
    )
}

pub(crate) fn spawn_gpu_observation_poisoned() -> Option<bool> {
    Some(SPAWN_STATE.try_lock()?.gpu_observation.poisoned)
}

pub(crate) fn spawn_take_gpu_armed(
    handle: SpawnRequestHandle,
) -> Option<abi::gpu_arm::Observation> {
    SPAWN_STATE
        .try_lock()?
        .gpu_observation
        .take_armed(handle.trace_id)
}
pub(crate) fn spawn_take_gpu_failure(
    handle: SpawnRequestHandle,
) -> Option<libos_common::virtio::gpu_probe::observation::FaultFailure> {
    let mut state = SPAWN_STATE.try_lock()?;
    if state.gpu_observation.failure.as_ref()?.armed.spawn_trace != handle.trace_id {
        return None;
    }
    state.gpu_observation.failure.take()
}
pub(crate) fn spawn_take_gpu_fault(
    handle: SpawnRequestHandle,
) -> Option<libos_common::virtio::gpu_probe::observation::FaultObserved> {
    SPAWN_STATE
        .try_lock()?
        .gpu_observation
        .take_fault(handle.trace_id)
}
pub(crate) fn spawn_take_gpu_isolation(
    handle: SpawnRequestHandle,
) -> Option<libos_common::virtio::gpu_probe::observation::IsolationClosed> {
    SPAWN_STATE
        .try_lock()?
        .gpu_observation
        .take_isolation(handle.trace_id)
}
pub(crate) fn spawn_take_gpu_progress(
    handle: SpawnRequestHandle,
) -> Option<abi::gpu_progress::ProgressV1> {
    SPAWN_STATE
        .try_lock()?
        .gpu_observation
        .take_progress(handle.trace_id)
}

pub(crate) fn spawn_take_tracked_response(handle: SpawnRequestHandle) -> SpawnTrackedResponsePoll {
    if !abi::spawn::spawn_trace_requires_stdout_sink_binding(handle.trace_id) {
        return SpawnTrackedResponsePoll::Lost;
    }
    take_active_response(handle)
}

fn take_active_response(handle: SpawnRequestHandle) -> SpawnTrackedResponsePoll {
    let mut state = match SPAWN_STATE.try_lock() {
        Some(state) => state,
        None => return SpawnTrackedResponsePoll::Pending,
    };
    if state.tracked_response_poisoned {
        retire_tracked_handle(handle);
        return SpawnTrackedResponsePoll::Lost;
    }
    if let Some(pos) = state
        .tracked_responses
        .iter()
        .position(|item| item.handle == handle)
    {
        let response = state
            .tracked_responses
            .remove(pos)
            .map(SpawnTrackedResponsePoll::Ready)
            .unwrap_or(SpawnTrackedResponsePoll::Lost);
        retire_tracked_handle(handle);
        return response;
    }
    if let Some(pos) = state
        .tracked_response_lost
        .iter()
        .position(|item| *item == handle)
    {
        let _ = state.tracked_response_lost.remove(pos);
        retire_tracked_handle(handle);
        return SpawnTrackedResponsePoll::Lost;
    }
    if tracked_handle_pending_in_state(&state, handle) || tracked_handle_pending_in_deferred(handle)
    {
        SpawnTrackedResponsePoll::Pending
    } else {
        retire_tracked_handle(handle);
        SpawnTrackedResponsePoll::Lost
    }
}

/// Returns cleanup-only late PID information. Transport never kills or waits;
/// the receiving executor remains the sole child lifecycle owner.
/// The receiver confirms capacity before dequeue and may reserve its custody
/// atomically. The callback is bounded bookkeeping only; it must not perform
/// syscalls or reenter spawn transport while this transport lock is held.
pub(crate) fn spawn_take_tracked_late_response(
    handle: SpawnRequestHandle,
    can_accept: impl FnOnce(&SpawnTrackedLateResponse) -> bool,
) -> Option<SpawnTrackedLateResponse> {
    let mut state = SPAWN_STATE.try_lock()?;
    let pos = state
        .tracked_late_responses
        .iter()
        .position(|item| item.handle == handle)?;
    if !can_accept(&state.tracked_late_responses[pos]) {
        return None;
    }
    state.tracked_late_responses.remove(pos)
}

fn spawn_transport_init(state: &mut SpawnTransportState) -> Result<(), SpawnRingError> {
    let boot_info_ptr = unsafe { crate::runtime::tasks::display_state_ref().boot_info_ptr };
    if boot_info_ptr.is_null() {
        return Err(SpawnRingError::BadLayout);
    }
    let boot_info =
        unsafe { libos_common::bootinfo::BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) }
            .ok_or(SpawnRingError::BadLayout)?;
    let caps =
        select_spawn_ring_caps_from_bootinfo(boot_info).map_err(|_| SpawnRingError::BadLayout)?;
    if SPAWN_CAPS_LOGGED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        if let (Some(req0), Some(resp0)) = (caps.req.first(), caps.resp.first()) {
            let req_res_id = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(req0.res_id)) };
            let resp_res_id =
                unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(resp0.res_id)) };
            crate::serial_println!(
                "[ORCH][SPAWN] caps side=display req0=0x{:08x} resp0=0x{:08x}",
                req_res_id,
                resp_res_id
            );
        }
    }
    state.mapping.map_once_with(caps, |batch, address, bits| {
        let perm = Perm::from_bits(bits).ok_or(SpawnRingError::BadLayout)?;
        lc_orch_spawn::map_caps_slice(batch, address, perm).map_err(|_| SpawnRingError::BadLayout)
    })?;
    let req_ring = SpawnRing::new(
        spawn_request_base(),
        SPAWN_RING_ENTRY_COUNT,
        SPAWN_RING_ENTRY_STRIDE as u32,
    );
    let resp_ring = SpawnRing::new(
        spawn_response_base(),
        SPAWN_RING_ENTRY_COUNT,
        SPAWN_RING_ENTRY_STRIDE as u32,
    );
    let req_header = unsafe { &*req_ring.header_ptr() };
    let resp_header = unsafe { &*resp_ring.header_ptr() };
    let req_ready = spawn_ring_header_ready(req_header);
    let resp_ready = spawn_ring_header_ready(resp_header);
    if !req_ready || !resp_ready {
        crate::serial_println!(
            "[ORCH][SPAWN] transport header not ready req={} resp={}",
            req_ready as u8,
            resp_ready as u8
        );
        return Err(SpawnRingError::BadLayout);
    }
    crate::serial_println!("[ORCH][SPAWN] transport header ok");
    state.req_ring = Some(req_ring);
    state.resp_ring = Some(resp_ring);
    if state.req_doorbell.is_none() {
        state.req_doorbell =
            unsafe { try_load_doorbell_cap(req_header as *const SpawnRingHeaderV2) };
    }
    if state.resp_doorbell.is_none() {
        ensure_resp_doorbell(resp_header as *const SpawnRingHeaderV2, state);
    }
    state.initialized = true;
    Ok(())
}

fn ensure_resp_doorbell(header_ptr: *const SpawnRingHeaderV2, state: &mut SpawnTransportState) {
    let hdr = unsafe { &*header_ptr };
    if hdr.doorbell_ready.load(Ordering::Acquire) != 0 {
        return;
    }
    let Ok(pid) = lc_orch_spawn::sys_getpid() else {
        state.resp_doorbell = None;
        return;
    };
    let mut doorbell = Capability::default();
    if eventtx::event_create(&mut doorbell, 1, 8, pid).is_ok() {
        if let Err(err) = lc_orch_spawn::exo_grant(spawn_policy::ORCHESTRATOROS_PID, &doorbell) {
            crate::serial_println!(
                "[ORCH][SPAWN] resp doorbell grant failed pid={} err={:?}",
                spawn_policy::ORCHESTRATOROS_PID,
                err
            );
            return;
        }
        unsafe {
            publish_doorbell_cap(header_ptr as *mut SpawnRingHeaderV2, &doorbell);
        }
        state.resp_doorbell = Some(doorbell);
    }
}

fn ensure_req_doorbell(header_ptr: *const SpawnRingHeaderV2, state: &mut SpawnTransportState) {
    let hdr = unsafe { &*header_ptr };
    if hdr.doorbell_ready.load(Ordering::Acquire) != 0 {
        return;
    }
    let pid = spawn_policy::ORCHESTRATOROS_PID;
    let mut doorbell = Capability::default();
    if eventtx::event_create(&mut doorbell, 1, 8, pid).is_ok() {
        if let Err(err) = lc_orch_spawn::exo_grant(spawn_policy::ORCHESTRATOROS_PID, &doorbell) {
            crate::serial_println!(
                "[ORCH][SPAWN] req doorbell grant failed pid={} err={:?}",
                spawn_policy::ORCHESTRATOROS_PID,
                err
            );
            return;
        }
        unsafe {
            publish_doorbell_cap(header_ptr as *mut SpawnRingHeaderV2, &doorbell);
        }
        state.req_doorbell = Some(doorbell);
    }
}

fn force_rebind_req_doorbell(
    header_ptr: *const SpawnRingHeaderV2,
    state: &mut SpawnTransportState,
) {
    let hdr = unsafe { &mut *(header_ptr as *mut SpawnRingHeaderV2) };
    hdr.doorbell_ready.store(0, Ordering::Release);
    state.req_doorbell = None;
    ensure_req_doorbell(header_ptr, state);
}

fn refresh_req_doorbell(state: &mut SpawnTransportState) {
    let Some(req_ring) = state.req_ring.as_ref() else {
        return;
    };
    let header = unsafe { &*req_ring.header_ptr() };
    if header.doorbell_ready.load(Ordering::Acquire) == 0 {
        state.req_doorbell = None;
        ensure_req_doorbell(req_ring.header_ptr(), state);
        return;
    }
    let next = unsafe { try_load_doorbell_cap(req_ring.header_ptr()) };
    if next.is_none() {
        state.req_doorbell = None;
        ensure_req_doorbell(req_ring.header_ptr(), state);
        return;
    }
    if next.is_some() && !cap_eq(next.as_ref(), state.req_doorbell.as_ref()) {
        state.req_doorbell = next;
    }
}

fn refresh_resp_doorbell(state: &mut SpawnTransportState) {
    let Some(resp_ring) = state.resp_ring.as_ref() else {
        return;
    };
    let header = unsafe { &*resp_ring.header_ptr() };
    if header.doorbell_ready.load(Ordering::Acquire) == 0 {
        state.resp_doorbell = None;
        ensure_resp_doorbell(resp_ring.header_ptr(), state);
        return;
    }
    let next = unsafe { try_load_doorbell_cap(resp_ring.header_ptr()) };
    if next.is_none() {
        header.doorbell_ready.store(0, Ordering::Release);
        state.resp_doorbell = None;
        ensure_resp_doorbell(resp_ring.header_ptr(), state);
        return;
    }
    if next.is_some() && !cap_eq(next.as_ref(), state.resp_doorbell.as_ref()) {
        state.resp_doorbell = next;
    }
}

// Observation only: the same queued head must not flood the artifact stream.
// This value never admits publication, clears a ring entry or changes authority.
/// Status of an unpublished request: 1 = the lane holds a READY entry the
/// consumer has not taken (`Full`); 2 = the consumer took the entry at the
/// lane head and has not released it (`ConsumerStalled`).
fn unpublished_spawn_backpressure_status(error: SpawnRingError) -> u32 {
    match error {
        SpawnRingError::ConsumerStalled => 2,
        _ => 1,
    }
}

/// Whether one more consumer sample is due: at most
/// `SPAWN_CONSUMER_PROC_SAMPLE_MAX_V1`, spaced `SPAWN_CONSUMER_PROC_SAMPLE_INTERVAL_MS_V1`
/// apart. An unchanged `last_run_tick` across samples means only that no
/// scheduler switch of the consumer was recorded in between: on aarch64 it is
/// written at switch-in/out, so a consumer that stays current on another core
/// or resumes from a wait without a switch leaves it unchanged. It is not
/// evidence that the consumer did not run, and `state` is derived by
/// `proc_stats` (Runnable is not run-queue membership).
fn spawn_consumer_proc_sample_due(samples: u32, now_ms: u64, next_ms: u64) -> bool {
    samples < SPAWN_CONSUMER_PROC_SAMPLE_MAX_V1 && now_ms >= next_ms
}

/// `flags` of the consumer sample: the scheduler state in the low byte and
/// the ring error that triggered the sample in the next byte.
fn spawn_consumer_proc_sample_flags(state: u32, backpressure_status: u32) -> u32 {
    (state & 0xff) | ((backpressure_status & 0xff) << 8)
}

fn observe_unpublished_spawn_backpressure(req: &SpawnQueued, error: SpawnRingError) {
    let status = unpublished_spawn_backpressure_status(error);
    if SPAWN_UNPUBLISHED_BACKPRESSURE_TRACE.swap(req.trace_id, Ordering::Relaxed) != req.trace_id {
        crate::trace::klog2::emit_app_effect_observed(
            req.trace_id,
            SPAWN_UNPUBLISHED_BACKPRESSURE_EFFECT_CODE_V1,
            status,
            spawn_policy::ORCHESTRATOROS_PID,
            0,
        );
        crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    }
    observe_spawn_consumer_proc_sample(status, orchestrator::monotonic_ms());
}

fn tracked_spawn_stage_record_allowed() -> bool {
    TRACKED_SPAWN_STAGE_EVENTS
        .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            (count < TRACKED_SPAWN_STAGE_EVENT_CAP_V1).then_some(count + 1)
        })
        .is_ok()
}

fn observe_tracked_spawn_stage(trace_id: u64, stage: u32, ring_seq: u64) {
    if !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace_id)
        || !tracked_spawn_stage_record_allowed()
    {
        return;
    }
    crate::trace::klog2::emit_app_effect_observed(
        trace_id,
        TRACKED_SPAWN_STAGE_EFFECT_CODE_V1,
        ring_seq as u32,
        stage,
        SHELL_STEP_ENTER.load(Ordering::Relaxed) as u32,
    );
}

fn observe_spawn_lane_publication(trace_id: u64, ring_seq: u64) {
    SPAWN_LANE_LAST_PUBLISHED_TRACE.store(trace_id, Ordering::Relaxed);
    SPAWN_LANE_LAST_PUBLISHED_SEQ.store(ring_seq, Ordering::Relaxed);
}

/// Once per refused tracked trace: the latest local publication on the lane.
fn observe_tracked_spawn_lane_refusal(trace_id: u64) {
    if !abi::spawn::spawn_trace_requires_stdout_sink_binding(trace_id)
        || TRACKED_SPAWN_REFUSAL_OBSERVED_TRACE.swap(trace_id, Ordering::Relaxed) == trace_id
        || !tracked_spawn_stage_record_allowed()
    {
        return;
    }
    crate::trace::klog2::emit_app_effect_observed(
        SPAWN_LANE_LAST_PUBLISHED_TRACE.load(Ordering::Relaxed),
        TRACKED_SPAWN_LANE_LAST_PUBLISHED_EFFECT_CODE_V1,
        SPAWN_LANE_LAST_PUBLISHED_SEQ.load(Ordering::Relaxed) as u32,
        trace_id as u32,
        SHELL_STEP_ENTER.load(Ordering::Relaxed) as u32,
    );
}

fn observe_spawn_consumer_proc_sample(backpressure_status: u32, now_ms: u64) {
    let samples = SPAWN_CONSUMER_PROC_SAMPLES.load(Ordering::Acquire);
    if !spawn_consumer_proc_sample_due(
        samples,
        now_ms,
        SPAWN_CONSUMER_NEXT_SAMPLE_MS.load(Ordering::Acquire),
    ) {
        return;
    }
    SPAWN_CONSUMER_PROC_SAMPLES.store(samples + 1, Ordering::Release);
    SPAWN_CONSUMER_NEXT_SAMPLE_MS.store(
        now_ms.saturating_add(SPAWN_CONSUMER_PROC_SAMPLE_INTERVAL_MS_V1),
        Ordering::Release,
    );
    emit_spawn_consumer_proc_sample(backpressure_status, now_ms);
}

/// Reads the consumer's scheduler entry: 8 = exactly one entry for the
/// consumer PID, 9 = absent or ambiguous (the probe proc-sample codes).
fn read_spawn_consumer_proc() -> (u32, u64, u32) {
    let pid = spawn_policy::ORCHESTRATOROS_PID;
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 32];
    let observed = ioos::sched::proc_stats(&mut entries).and_then(|(_meta, count)| {
        let mut matching = entries.iter().take(count).filter(|entry| entry.pid == pid);
        let first = matching.next().copied()?;
        matching.next().is_none().then_some(first)
    });
    observed
        .map(|entry| (8, entry.last_run_tick, entry.state as u32))
        .unwrap_or((9, 0, 0))
}

fn emit_spawn_consumer_proc_sample(trigger: u32, now_ms: u64) {
    let (status_code, last_run_tick, state) = read_spawn_consumer_proc();
    crate::trace::klog2::emit_app_effect_observed(
        last_run_tick,
        SPAWN_CONSUMER_PROC_SAMPLE_EFFECT_CODE_V1,
        status_code,
        spawn_policy::ORCHESTRATOROS_PID,
        spawn_consumer_proc_sample_flags(state, trigger),
    );
    emit_spawn_consumer_dispatch_observation(now_ms);
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
}

static SPAWN_CONSUMER_OBSERVATION: super::consumer_observation::ConsumerSamplerV1 =
    super::consumer_observation::ConsumerSamplerV1::new();

/// Bounded companion of each consumer sample: the latest handoff attempt's own
/// errno and one read-only dispatch-wait query of the consumer. It never
/// reissues a handoff, retries the query or changes scheduling.
/// The caller's sample time also timestamps the query: another clock read
/// would advance the fallback clock and change the observed deadlines.
fn emit_spawn_consumer_dispatch_observation(now_ms: u64) {
    use super::consumer_observation as observation;
    let Some(index) = SPAWN_CONSUMER_OBSERVATION.next_index() else {
        return;
    };
    let pid = spawn_policy::ORCHESTRATOROS_PID;
    let attempts = crate::runtime::progress::handoff_attempts(pid);
    let outcome = kagiroi_rt::dispatch_wait::query_once(pid);
    let result = SPAWN_CONSUMER_OBSERVATION.classify(pid, &outcome);
    let (items, used) = observation::encode_sample_v1(index, attempts, now_ms, &result);
    for item in &items[..used] {
        crate::trace::klog2::emit_app_effect_observed(
            item.line_seq,
            item.effect_code,
            item.status,
            item.target,
            item.flags,
        );
    }
}

/// Trigger code of a consumer sample taken while the probe waits for its
/// spawn result (1 and 2 are the unpublished-request ring errors).
const SPAWN_CONSUMER_SAMPLE_TRIGGER_PROBE_RESPONSE_WAIT_V1: u32 = 3;

/// `flags` of the probe response-wait sample: the Display response-lane fill
/// in the low byte and whether the probe request is still in flight next.
fn wayland_probe_response_wait_flags(response_lane_fill: u32, inflight_present: bool) -> u32 {
    (response_lane_fill & 0xff) | (u32::from(inflight_present) << 8)
}

fn observe_wayland_probe_response_wait(now_ms: u64) {
    let seq = WAYLAND_PROBE_DISPATCHED_SEQ.load(Ordering::Acquire);
    if seq == 0 || WAYLAND_PROBE_ACTIVE_PID.load(Ordering::Acquire) != 0 {
        return;
    }
    let samples = WAYLAND_PROBE_RESPONSE_WAIT_SAMPLES.load(Ordering::Acquire);
    if samples >= WAYLAND_PROBE_RESPONSE_WAIT_SAMPLE_MAX_V1
        || now_ms < WAYLAND_PROBE_RESPONSE_WAIT_NEXT_MS.load(Ordering::Acquire)
    {
        return;
    }
    WAYLAND_PROBE_RESPONSE_WAIT_SAMPLES.store(samples + 1, Ordering::Release);
    WAYLAND_PROBE_RESPONSE_WAIT_NEXT_MS.store(
        now_ms.saturating_add(WAYLAND_PROBE_RESPONSE_WAIT_INTERVAL_MS_V1),
        Ordering::Release,
    );
    // Taken at the tick entry, before the transport owner's lock, so a tick
    // that finds the state busy is recorded too. Guard-free: never waits.
    // 20 = response lane readable, 21 = unreadable, 22 = transport state busy.
    let (status, flags) = match SPAWN_STATE.try_lock() {
        Some(state) => {
            let fill = state
                .resp_ring
                .as_ref()
                .and_then(|ring| ring.lane_fill_len(SpawnRingLaneV2::DisplayOs).ok());
            let inflight_present = state.inflight.iter().any(|item| item.seq == seq);
            drop(state);
            match fill {
                Some(fill) => (
                    20,
                    wayland_probe_response_wait_flags(fill, inflight_present),
                ),
                None => (21, wayland_probe_response_wait_flags(0, inflight_present)),
            }
        }
        None => (22, 0),
    };
    crate::trace::klog2::emit_app_effect_observed(
        seq,
        WAYLAND_PROBE_RESPONSE_WAIT_EFFECT_CODE_V1,
        status,
        spawn_policy::ORCHESTRATOROS_PID,
        flags,
    );
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    emit_spawn_consumer_proc_sample(SPAWN_CONSUMER_SAMPLE_TRIGGER_PROBE_RESPONSE_WAIT_V1, now_ms);
}

fn flush_client_queue(state: &mut SpawnTransportState, now_ms: u64) {
    let mut drained = 0usize;
    while let Some(req) = state.client_queue.pop_front() {
        let payload_len = req.payload.len();
        let tracked_pair_member =
            abi::spawn::spawn_trace_requires_stdout_sink_binding(req.trace_id)
                && (req.tracked || req.service == SpawnServiceKind::Control);
        if (tracked_pair_member || req.tracked) && now_ms >= req.deadline_ms {
            if req.tracked {
                mark_tracked_response_lost(
                    state,
                    SpawnRequestHandle {
                        trace_id: req.trace_id,
                    },
                );
                if req.source == "virtio_gpu_cpu_probe" {
                    let _ =
                        crate::trace::klog2::emit_gpu_probe_invalidated(req.trace_id, 0, 0, 3, 2);
                }
            }
            crate::serial_println!(
                "[ORCH][SPAWN] tracked queue expired trace_id={} tracked={} action=drop_fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                req.trace_id,
                req.tracked as u8
            );
            continue;
        }
        match try_send_request(state, &req) {
            Ok(seq) => {
                drained += 1;
                if tracked_pair_member {
                    observe_tracked_spawn_stage(
                        req.trace_id,
                        if req.tracked {
                            TRACKED_SPAWN_STAGE_SPAWN_PUBLISHED_V1
                        } else {
                            TRACKED_SPAWN_STAGE_CONTROL_PUBLISHED_V1
                        },
                        seq,
                    );
                }
            }
            Err(error @ (SpawnRingError::Full | SpawnRingError::ConsumerStalled)) => {
                observe_unpublished_spawn_backpressure(&req, error);
                if tracked_pair_member {
                    observe_tracked_spawn_lane_refusal(req.trace_id);
                }
                state.client_queue.push_front(req);
                break;
            }
            Err(err) => {
                crate::serial_println!(
                    "[ORCH][SPAWN] push failed err={:?} payload={}B trace_id={}",
                    err,
                    payload_len,
                    req.trace_id
                );
                spawn_pending_dec(req.service);
            }
        }
    }
    if drained > 0 {
        let _ = now_ms;
    }
}

fn tracked_response_backpressure_required(
    late_mailbox_full: bool,
    cleanup_slot_already_exists: bool,
    active_tracked_response: bool,
    main_mailbox_unavailable: bool,
    response: SpawnResponseV2,
) -> bool {
    late_mailbox_full
        && !cleanup_slot_already_exists
        && (!active_tracked_response
            || (main_mailbox_unavailable
                && response.status == SPAWN_RESP_STATUS_OK
                && response.pid != 0))
}

fn try_send_request(
    state: &mut SpawnTransportState,
    req: &SpawnQueued,
) -> Result<u64, SpawnRingError> {
    let result = try_send_request_inner(state, req);
    if let Ok(seq) = &result {
        observe_spawn_lane_publication(req.trace_id, *seq);
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    if let Err(error) = result {
        use libos_common::control_retirement_probe::Stage;
        let stage = match error {
            SpawnRingError::Full => Stage::Full,
            SpawnRingError::ConsumerStalled => Stage::ConsumerStalled,
            _ => Stage::PublicationError,
        };
        super::retirement::producer(stage, &req.payload, req.trace_id, 0);
    }
    result
}

fn try_send_request_inner(
    state: &mut SpawnTransportState,
    req: &SpawnQueued,
) -> Result<u64, SpawnRingError> {
    let (seq, fill_before, fill_after, head, tail, header_ptr) = {
        let Some(req_ring) = state.req_ring.as_ref() else {
            return Err(SpawnRingError::BadLayout);
        };
        let fill_before = req_ring.lane_fill_len(SpawnRingLaneV2::DisplayOs)?;
        let push = || {
            req_ring.try_push_on_lane_with_trace(
                SpawnRingLaneV2::DisplayOs,
                SPAWN_MSG_KIND_REQUEST,
                SPAWN_RING_OWNER_DISPLAYOS,
                req.trace_id,
                &req.payload,
            )
        };
        #[cfg(feature = "mac-graphics-workload")]
        let receipt = if let Some(receipt) =
            crate::runtime::tasks::mac_graphics_gtk::dispatch_main_transport(
                req.source,
                req.service == SpawnServiceKind::User,
                || {
                    crate::runtime::tasks::mac_graphics_gtk::publish_on_ring(
                        req.source,
                        req.service == SpawnServiceKind::User,
                        req.tracked,
                        req.trace_id,
                        || push(),
                    )
                },
            ) {
            receipt
        } else if req.source == crate::runtime::tasks::mac_graphics_keymap_owner::SOURCE {
            crate::runtime::tasks::mac_graphics_keymap_owner::publish_on_ring(
                req.source,
                req.service == SpawnServiceKind::User,
                req.tracked,
                req.trace_id,
                push,
            )
        } else {
            push()
        }?;
        #[cfg(not(feature = "mac-graphics-workload"))]
        let receipt = push()?;
        let fill_after = req_ring.lane_fill_len(SpawnRingLaneV2::DisplayOs)?;
        let hdr = unsafe { &*req_ring.header_ptr() };
        let head = hdr.head.load(Ordering::Acquire);
        let tail = hdr.tail.load(Ordering::Acquire);
        (
            receipt.sequence,
            fill_before,
            fill_after,
            head,
            tail,
            req_ring.header_ptr(),
        )
    };
    let mut doorbell = WAYLAND_PROBE_DOORBELL_COALESCED_V1;
    {
        let decision =
            state
                .req_governor
                .on_write(fill_before, fill_after, SPAWN_RING_ENTRY_COUNT / 2);
        if let DoorbellDecision::Signal { .. } = decision {
            doorbell = WAYLAND_PROBE_DOORBELL_UNAVAILABLE_V1;
            if let Some(cap) = state.req_doorbell {
                let mut ok = eventtx::event_signal(&cap).is_ok();
                state.req_governor.on_signal_result(ok);
                if !ok {
                    let sample = SPAWN_REQ_SIGNAL_FAIL_LOG.fetch_add(1, Ordering::Relaxed);
                    if sample < 4 || sample.is_power_of_two() {
                        crate::serial_println!(
                            "[ORCH][SPAWN] req doorbell signal failed; rebinding"
                        );
                    }
                    force_rebind_req_doorbell(header_ptr, state);
                    if let Some(next) = state.req_doorbell {
                        ok = eventtx::event_signal(&next).is_ok();
                        state.req_governor.on_signal_result(ok);
                    }
                }
                doorbell = if ok {
                    WAYLAND_PROBE_DOORBELL_SIGNALLED_V1
                } else {
                    WAYLAND_PROBE_DOORBELL_SIGNAL_FAILED_V1
                };
            }
        }
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        super::retirement::producer(
            libos_common::control_retirement_probe::Stage::Published,
            &req.payload,
            req.trace_id,
            seq,
        );
        if req.source == "control_retirement_report" {
            super::retirement::request_published(seq, req.trace_id);
        }
    }
    let expected_app_id = maybe_notify_wayland_expected_app_id_from_spawn_payload(
        req.payload.as_slice(),
        req.service,
        req.source,
        req.trace_id,
        seq,
    );
    state.inflight.push(SpawnInFlight {
        seq,
        service: req.service,
        source: req.source,
        deadline_ms: req.deadline_ms,
        trace_id: req.trace_id,
        expected_app_id: expected_app_id.as_ref().map(|(app_id, _)| app_id.clone()),
        expected_app_id_source: expected_app_id
            .as_ref()
            .map(|(_, hint_source)| *hint_source),
        timed_out: false,
        tracked: req.tracked,
        ordinary_heartbeat_text: libos_common::heartbeat_success_log::ordinary_request(
            req.service == SpawnServiceKind::Control,
            req.source,
            req.tracked,
            req.trace_id,
            &req.payload,
        ),
    });
    if req.source == WAYLAND_PROBE_DIAGNOSTIC_SOURCE
        && !crate::storage_bootstrap::storage_bootstrap_blocking_allowed()
    {
        WAYLAND_PROBE_PUBLISHED_HEAD.store(head, Ordering::Relaxed);
        WAYLAND_PROBE_PUBLISHED_TAIL.store(tail, Ordering::Relaxed);
        WAYLAND_PROBE_PUBLISHED_DOORBELL.store(doorbell, Ordering::Relaxed);
        WAYLAND_PROBE_PENDING_REQUEST_SEQ.store(seq, Ordering::Release);
    }
    if req.service == SpawnServiceKind::User {
        request_orchestrator_run("spawn_req_user");
    } else {
        request_orchestrator_run("spawn_req_service");
    }
    let sample = SPAWN_REQ_DEBUG_LOG.fetch_add(1, Ordering::Relaxed);
    if sample < 4 || sample.is_power_of_two() {
        crate::serial_println!(
            "[ORCH][SPAWN] req push seq={} trace_id={} head={} tail={} fill={} service={} source={}",
            seq,
            req.trace_id,
            head,
            tail,
            fill_after,
            req.service.label(),
            req.source
        );
    }
    Ok(seq)
}

fn poll_client_responses(state: &mut SpawnTransportState, now_ms: u64) {
    let Some(resp_ring) = state.resp_ring.take() else {
        return;
    };
    loop {
        let tracked_inflight_response_seqs: Vec<u64> = state
            .inflight
            .iter()
            .filter(|item| item.tracked)
            .map(|item| item.seq)
            .collect();
        let tracked_late_response_full =
            state.tracked_late_responses.len() >= SPAWN_TRACKED_LATE_RESPONSE_CAP;
        let tracked_response_mailbox_full = state.tracked_response_poisoned
            || state.tracked_responses.len() >= SPAWN_TRACKED_RESPONSE_MAILBOX_CAP;
        let tracked_late_response_traces: Vec<u64> = state
            .tracked_late_responses
            .iter()
            .map(|item| item.handle.trace_id)
            .collect();
        let mut consume_sink = SpawnRingConsumeSinkV2::<(), 1>::new();
        let callback = |entry: SpawnRingEntryView<'_>| {
            if abi::spawn::spawn_trace_requires_stdout_sink_binding(entry.trace_id)
                && tracked_late_response_full
                && entry.kind == SPAWN_MSG_KIND_RESPONSE
                && entry.payload.len() == size_of::<SpawnResponseV2>()
            {
                let tracked_resp = unsafe { read_unaligned::<SpawnResponseV2>(entry.payload, 0) };
                let cleanup_slot_already_exists = tracked_late_response_traces
                    .iter()
                    .any(|trace_id| *trace_id == entry.trace_id);
                let active_tracked_response = tracked_inflight_response_seqs
                    .iter()
                    .any(|seq| *seq == tracked_resp.req_seq);
                if tracked_response_backpressure_required(
                    tracked_late_response_full,
                    cleanup_slot_already_exists,
                    active_tracked_response,
                    tracked_response_mailbox_full,
                    tracked_resp,
                ) {
                    return SpawnRingConsumeDecisionV2::Retry;
                }
            }
            handle_spawn_response(state, entry, now_ms);
            SpawnRingConsumeDecisionV2::Commit(())
        };
        #[cfg(feature = "mac-graphics-interaction12")]
        let res = super::retirement::PROBE.consume(
            &resp_ring,
            SpawnRingLaneV2::DisplayOs,
            &mut consume_sink,
            callback,
            libos_common::control_retirement_probe::sample_counter,
        );
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let res = resp_ring.try_consume_on_lane_with_sink(
            SpawnRingLaneV2::DisplayOs,
            &mut consume_sink,
            callback,
        );
        match res {
            Ok(SpawnRingConsumeResultV2::Committed { .. })
            | Ok(SpawnRingConsumeResultV2::Invalidated { .. }) => {}
            Ok(SpawnRingConsumeResultV2::Empty { .. })
            | Ok(SpawnRingConsumeResultV2::Retried { .. }) => break,
            Err(err) => {
                crate::serial_println!("[ORCH][SPAWN] resp ring error err={:?}", err);
                break;
            }
        }
    }
    state.resp_ring = Some(resp_ring);
}

/// What was asked of OrchestratorOS and is not answered. A state another
/// part is working on right now is read at the next look: until then nothing
/// is late.
pub(crate) fn unanswered(now_ms: u64) -> runtime_report::Unanswered {
    let mut out = runtime_report::Unanswered::default();
    if let Some(state) = SPAWN_STATE.try_lock() {
        for request in state.inflight.iter() {
            // Every ordinary request is given the same time from when it was
            // sent; a longer one only looks younger than it is.
            let sent_ms = request.deadline_ms.saturating_sub(SPAWN_TIMEOUT_MS_DEFAULT);
            out.add(
                request.service == SpawnServiceKind::Control,
                sent_ms,
                now_ms,
            );
        }
    }
    out
}

fn expire_inflight(state: &mut SpawnTransportState, now_ms: u64) {
    let mut idx = 0;
    while idx < state.inflight.len() {
        if now_ms >= state.inflight[idx].deadline_ms {
            if state.inflight[idx].tracked {
                let inflight = state.inflight.remove(idx);
                let handle = SpawnRequestHandle {
                    trace_id: inflight.trace_id,
                };
                remember_tracked_response(
                    state,
                    SpawnTrackedResponseHistory {
                        handle,
                        req_seq: inflight.seq,
                        trace_id: inflight.trace_id,
                        response: None,
                    },
                );
                mark_tracked_response_lost(state, handle);
                if inflight.source == "virtio_gpu_cpu_probe" {
                    let _ = crate::trace::klog2::emit_gpu_probe_invalidated(
                        inflight.trace_id,
                        inflight.seq,
                        0,
                        3,
                        1,
                    );
                }
                crate::serial_println!(
                    "[ORCH][SPAWN] tracked response timeout seq={} trace_id={} source={} action=fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                    inflight.seq,
                    inflight.trace_id,
                    inflight.source
                );
                continue;
            }
            if state.inflight[idx].timed_out {
                idx += 1;
                continue;
            }
            let seq = state.inflight[idx].seq;
            let trace_id = state.inflight[idx].trace_id;
            let service = state.inflight[idx].service;
            let source = state.inflight[idx].source;
            let deadline_ms = state.inflight[idx].deadline_ms;
            state.inflight[idx].timed_out = true;
            crate::serial_println!(
                "[ORCH][SPAWN] resp overdue seq={} trace_id={} service={} source={} now_ms={} deadline_ms={} action=await_explicit_response",
                seq,
                trace_id,
                service.label(),
                source,
                now_ms,
                deadline_ms
            );
            let msg = alloc::format!(
                "[ORCH][SPAWN] resp overdue seq={} trace_id={} service={} source={} now_ms={} deadline_ms={} action=await_explicit_response\n",
                seq,
                trace_id,
                service.label(),
                source,
                now_ms,
                deadline_ms
            );
            log_mesh::push_record(msg.as_bytes());
            if service != SpawnServiceKind::Control {
                crate::runtime::launch_report::note_overdue(trace_id);
            }
            request_orchestrator_run("spawn_resp_overdue");
        }
        idx += 1;
    }
}

fn resolve_inflight_fallbacks(state: &mut SpawnTransportState, now_ms: u64) {
    let _ = (state, now_ms);
    // Avoid synthesizing SPAWN_RESP_STATUS_OK from side hints.
    // Completion is decided only by the explicit response ring packet.
}

fn mark_tracked_response_lost(state: &mut SpawnTransportState, handle: SpawnRequestHandle) {
    if state
        .gpu_retirement_binding
        .is_some_and(|(trace, _, _)| trace == handle.trace_id)
    {
        state.gpu_retirement_binding = None;
    }

    state.tracked_responses.retain(|item| item.handle != handle);
    if state
        .tracked_response_lost
        .iter()
        .any(|item| *item == handle)
    {
        return;
    }
    if state.tracked_response_lost.len() >= SPAWN_TRACKED_RESPONSE_LOST_CAP {
        state.tracked_response_poisoned = true;
        return;
    }
    state.tracked_response_lost.push_back(handle);
}

fn remember_tracked_response(
    state: &mut SpawnTransportState,
    history: SpawnTrackedResponseHistory,
) {
    state.tracked_response_max_req_seq = state.tracked_response_max_req_seq.max(history.req_seq);
    if state.tracked_response_history.len() >= SPAWN_TRACKED_RESPONSE_HISTORY_CAP {
        let _ = state.tracked_response_history.pop_front();
    }
    state.tracked_response_history.push_back(history);
}

fn push_tracked_late_response(
    state: &mut SpawnTransportState,
    late: SpawnTrackedLateResponse,
) -> bool {
    if late.response.status != SPAWN_RESP_STATUS_OK || late.response.pid == 0 {
        return true;
    }
    if let Some(existing) = state
        .tracked_late_responses
        .iter_mut()
        .find(|item| item.handle == late.handle)
    {
        if existing.response != late.response {
            existing.conflicting_response = Some(late.response);
            existing.reason = SpawnTrackedLateReason::Conflict;
        }
        if let Some(conflicting) = late.conflicting_response {
            if existing.response != conflicting {
                existing.conflicting_response = Some(conflicting);
                existing.reason = SpawnTrackedLateReason::Conflict;
            }
        }
        return true;
    }
    if state.tracked_late_responses.len() >= SPAWN_TRACKED_LATE_RESPONSE_CAP {
        state.tracked_response_poisoned = true;
        return false;
    }
    state.tracked_late_responses.push_back(late);
    true
}

fn push_tracked_response(state: &mut SpawnTransportState, response: SpawnTrackedResponse) -> bool {
    if state.tracked_response_poisoned
        || state
            .tracked_response_lost
            .iter()
            .any(|item| *item == response.handle)
    {
        return false;
    }
    if state
        .tracked_responses
        .iter()
        .any(|item| item.handle == response.handle)
    {
        mark_tracked_response_lost(state, response.handle);
        return false;
    }
    if state.tracked_responses.len() >= SPAWN_TRACKED_RESPONSE_MAILBOX_CAP {
        mark_tracked_response_lost(state, response.handle);
        return false;
    }
    observe_tracked_spawn_stage(
        response.handle.trace_id,
        TRACKED_SPAWN_STAGE_RESPONSE_V1,
        response.response.req_seq,
    );
    state.tracked_responses.push_back(response);
    true
}

/// What the launching parent observed of a process IPC launch this service
/// requested. It is written to the record stream as it arrived, for the
/// launch it names; a message that names no successful tracked launch is
/// recorded as invalid and carries nothing further.
fn record_proc_ipc_parent_observation(state: &SpawnTransportState, entry: SpawnRingEntryView<'_>) {
    use orchestratoros::client::proc_ipc_observation as observation;
    let value = observation::ParentObservationV1::decode(entry.payload).filter(|value| {
        entry.trace_id == value.spawn_trace
            && abi::spawn::spawn_ring_entry_owner(entry.flags) == SPAWN_RING_OWNER_DISPLAYOS
            && state.tracked_response_history.iter().any(|item| {
                item.handle.trace_id == value.spawn_trace
                    && item.req_seq == value.spawn_seq
                    && item.response.is_some_and(|response| {
                        response.status == SPAWN_RESP_STATUS_OK && response.pid == value.pid
                    })
            })
    });
    let Some(value) = value else {
        crate::trace::klog2::emit_app_effect_observed(
            entry.trace_id,
            observation::EFFECT_INVALID,
            entry.payload.len() as u32,
            0,
            0,
        );
        return;
    };
    for edge in value.edges() {
        crate::trace::klog2::emit_app_effect_observed(
            edge.line_seq,
            edge.effect_code,
            edge.status_code,
            edge.target_entity_id,
            edge.flags,
        );
    }
}

fn handle_spawn_response(
    state: &mut SpawnTransportState,
    entry: SpawnRingEntryView<'_>,
    _now_ms: u64,
) {
    #[cfg(feature = "mac-graphics-interaction12")]
    if entry.kind == libos_common::control_retirement_transport::REPORT_RESPONSE_KIND {
        super::retirement::receive(entry);
        return;
    }
    if entry.kind == orchestratoros::client::proc_ipc_observation::RESPONSE_KIND {
        record_proc_ipc_parent_observation(state, entry);
        return; // Never a final response: inflight state is untouched.
    }
    if entry.kind == abi::spawn::SPAWN_MSG_KIND_GPU_ARMED {
        use libos_common::virtio::gpu_probe::observation::GpuObservationV3;
        let message = GpuObservationV3::decode(entry.payload);
        let valid = message.as_ref().is_some_and(|message| {
            let v = message.armed();
            let (trace, seq) = match message {
                GpuObservationV3::Armed(v) => (v.arm_trace, v.arm_seq),
                GpuObservationV3::FaultObserved(v) => (v.control_trace, v.control_seq),
                GpuObservationV3::IsolationClosed(v) => (v.control_trace, v.control_seq),
                GpuObservationV3::Failure(v) => (v.control_trace, v.control_seq),
            };
            let ordered = match message {
                GpuObservationV3::Failure(_) => state.gpu_observation.original == Some(v),
                GpuObservationV3::Armed(_) => {
                    !state.gpu_observation.arm_consumed && state.gpu_observation.armed.is_none()
                }
                GpuObservationV3::FaultObserved(_) => {
                    state.gpu_observation.original == Some(v)
                        && !state.gpu_observation.fault_consumed
                }
                GpuObservationV3::IsolationClosed(i) => {
                    state.gpu_observation.original == Some(v)
                        && state.gpu_observation.fault_consumed
                        && !state.gpu_observation.isolation_consumed
                        && state
                            .gpu_observation
                            .fault
                            .as_ref()
                            .is_some_and(|f| i.matches_fault(f))
                }
            };
            ordered
                && !state.tracked_response_poisoned
                && !state.gpu_observation.poisoned
                && state.gpu_retirement_binding == Some((v.spawn_trace, v.spawn_seq, v.pid))
                && entry.trace_id == v.spawn_trace
                && abi::spawn::spawn_ring_entry_owner(entry.flags) == SPAWN_RING_OWNER_DISPLAYOS
                && !state
                    .tracked_response_lost
                    .iter()
                    .any(|lost| lost.trace_id == v.spawn_trace || lost.trace_id == trace)
                && (state.inflight.iter().any(|item| {
                    item.tracked
                        && item.trace_id == trace
                        && item.seq == seq
                        && item.source == "virtio_gpu_probe_control"
                }) || state.tracked_response_history.iter().any(|item| {
                    item.handle.trace_id == trace
                        && item.req_seq == seq
                        && item.response.is_some_and(|r| {
                            r.status == SPAWN_RESP_STATUS_OK
                                && r.reason == abi::spawn::SPAWN_REASON_NONE
                                && r.cap_count == 0
                                && r.pid == v.pid
                        })
                }))
        });
        if valid {
            match message.unwrap() {
                GpuObservationV3::Failure(v) => {
                    state.gpu_observation.failure = Some(v);
                    state.gpu_observation.poison();
                }
                GpuObservationV3::Armed(v) => {
                    state.gpu_observation.original = Some(v);
                    state.gpu_observation.armed = Some(v);
                    state.gpu_observation.arm_consumed = true;
                }
                GpuObservationV3::FaultObserved(v) => {
                    state.gpu_observation.fault = Some(v);
                    state.gpu_observation.fault_consumed = true;
                }
                GpuObservationV3::IsolationClosed(v) => {
                    state.gpu_observation.isolation = Some(v);
                    state.gpu_observation.isolation_consumed = true;
                }
            }
        } else {
            state.gpu_observation.poison();
            mark_tracked_response_lost(
                state,
                SpawnRequestHandle {
                    trace_id: entry.trace_id,
                },
            );
            let _ = crate::trace::klog2::emit_gpu_probe_invalidated(entry.trace_id, 0, 0, 1, 4);
        }
        return;
    }
    if entry.kind == abi::spawn::SPAWN_MSG_KIND_GPU_PROGRESS {
        let progress = abi::gpu_progress::ProgressV1::decode(entry.payload);
        let valid = progress.as_ref().is_some_and(|value| {
            if value.stage == abi::gpu_progress::PARENT_RETIRED {
                !state.tracked_response_poisoned
                    && !state
                        .tracked_response_lost
                        .iter()
                        .any(|lost| lost.trace_id == value.trace)
                    && state.gpu_retirement_binding
                        == Some((value.trace, value.request_seq, value.pid))
                    && value.matches_inflight(entry.trace_id, value.request_seq, entry.flags)
            } else {
                state.inflight.iter().any(|item| {
                    item.tracked
                        && item.trace_id == value.trace
                        && item.source == "virtio_gpu_cpu_probe"
                        && value.matches_inflight(entry.trace_id, item.seq, entry.flags)
                })
            }
        });
        if valid && state.gpu_observation.progress.len() < 64 {
            if progress
                .as_ref()
                .is_some_and(|v| v.stage == abi::gpu_progress::PARENT_RETIRED)
            {
                state.gpu_retirement_binding = None;
            }
            state.gpu_observation.progress.push_back(progress.unwrap());
        } else {
            state.gpu_observation.poison();
            mark_tracked_response_lost(
                state,
                SpawnRequestHandle {
                    trace_id: entry.trace_id,
                },
            );
            let detail = if progress.is_none() {
                1
            } else if !valid {
                2
            } else {
                3
            };
            let _ =
                crate::trace::klog2::emit_gpu_probe_invalidated(entry.trace_id, 0, 0, 1, detail);
        }
        return; // Never remove inflight or interpret progress as a final response.
    }
    let activation = if entry.kind == abi::spawn::SPAWN_MSG_KIND_INITIAL_ACTIVATION_FAILURE_V1 {
        let parsed =
            abi::initial_image_activation::decode_failure_response(entry.payload, entry.trace_id);
        if parsed.is_none() {
            #[cfg(feature = "mac-graphics-workload")]
            crate::runtime::tasks::mac_graphics_gtk::note_malformed(entry.trace_id);
            return;
        }
        parsed.map(|(_, observed)| observed)
    } else {
        None
    };
    let gio_identity = if entry.kind == libos_common::gio_probe::IDENTITY_RESPONSE_KIND {
        libos_common::gio_probe::decode_identity_response(entry.payload, entry.trace_id)
            .map(|(_, identity)| identity)
    } else {
        None
    };
    let linux_compat_ready = if entry.kind == abi::spawn::SPAWN_MSG_KIND_LINUX_COMPAT_READY_V1 {
        entry
            .payload
            .get(size_of::<SpawnResponseV2>()..)
            .and_then(abi::spawn::LinuxCompatReadyV1::decode)
    } else {
        None
    };
    #[cfg(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    ))]
    let supervisor = if entry.kind == abi::supervisor_turn::RESPONSE_KIND {
        entry
            .payload
            .get(size_of::<SpawnResponseV2>()..)
            .and_then(abi::supervisor_turn::Receipt::decode)
    } else {
        None
    };
    #[cfg(not(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    )))]
    let supervisor: Option<abi::supervisor_turn::Receipt> = None;
    let tracked_malformed = !((entry.kind == SPAWN_MSG_KIND_RESPONSE
        && entry.payload.len() == size_of::<SpawnResponseV2>())
        || activation.is_some()
        || gio_identity.is_some()
        || linux_compat_ready.is_some()
        || supervisor.is_some());
    if tracked_malformed {
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::note_malformed(entry.trace_id);
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_keymap_owner::note_malformed(entry.trace_id);
        if let Some(pos) = state
            .inflight
            .iter()
            .position(|item| item.tracked && item.trace_id == entry.trace_id)
        {
            let inflight = state.inflight.remove(pos);
            spawn_pending_dec(inflight.service);
            let handle = SpawnRequestHandle {
                trace_id: inflight.trace_id,
            };
            // A malformed GIO identity is never accepted, but an exact-owner
            // successful prefix still carries cleanup-only child custody.
            if inflight.source == libos_common::gio_probe::SOURCE
                && entry.trace_id == inflight.trace_id
                && abi::spawn::spawn_ring_entry_owner(entry.flags) == SPAWN_RING_OWNER_DISPLAYOS
                && entry.payload.len() >= size_of::<SpawnResponseV2>()
            {
                let raw = unsafe { read_unaligned::<SpawnResponseV2>(entry.payload, 0) };
                if raw.req_seq == inflight.seq
                    && raw.status == SPAWN_RESP_STATUS_OK
                    && abi::proc::is_dynamic_pid_v1(raw.pid)
                {
                    push_tracked_late_response(
                        state,
                        SpawnTrackedLateResponse {
                            handle,
                            response: raw,
                            conflicting_response: None,
                            reason: SpawnTrackedLateReason::Conflict,
                        },
                    );
                }
            }
            remember_tracked_response(
                state,
                SpawnTrackedResponseHistory {
                    handle,
                    req_seq: inflight.seq,
                    trace_id: inflight.trace_id,
                    response: None,
                },
            );
            mark_tracked_response_lost(state, handle);
            crate::serial_println!(
                "[ORCH][SPAWN] tracked response malformed seq={} trace_id={} kind={} payload_len={} action=fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                inflight.seq,
                inflight.trace_id,
                entry.kind,
                entry.payload.len()
            );
            return;
        }
        if abi::spawn::spawn_trace_requires_stdout_sink_binding(entry.trace_id) {
            let handle = SpawnRequestHandle {
                trace_id: entry.trace_id,
            };
            mark_tracked_response_lost(state, handle);
            state.tracked_response_poisoned = true;
            crate::serial_println!(
                "[ORCH][SPAWN] tracked malformed orphan trace_id={} kind={} payload_len={} action=poison_fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                entry.trace_id,
                entry.kind,
                entry.payload.len()
            );
            return;
        }
    }
    if entry.kind != SPAWN_MSG_KIND_RESPONSE
        && activation.is_none()
        && gio_identity.is_none()
        && linux_compat_ready.is_none()
        && supervisor.is_none()
    {
        crate::serial_println!("[ORCH][SPAWN] unexpected resp kind={}", entry.kind);
        return;
    }
    if entry.payload.len() < size_of::<SpawnResponseV2>() {
        crate::serial_println!(
            "[ORCH][SPAWN] resp payload too small len={}",
            entry.payload.len()
        );
        return;
    }
    let resp = unsafe { read_unaligned::<SpawnResponseV2>(entry.payload, 0) };
    if let Some(history) = state
        .tracked_response_history
        .iter()
        .find(|history| history.req_seq == resp.req_seq)
        .copied()
    {
        let exact_duplicate = history.trace_id == entry.trace_id
            && history.response == Some(resp)
            && abi::spawn::spawn_ring_entry_owner(entry.flags) == SPAWN_RING_OWNER_DISPLAYOS;
        if let Some(original) = history.response {
            push_tracked_late_response(
                state,
                SpawnTrackedLateResponse {
                    handle: history.handle,
                    response: original,
                    conflicting_response: (history.trace_id == entry.trace_id
                        && abi::spawn::spawn_ring_entry_owner(entry.flags)
                            == SPAWN_RING_OWNER_DISPLAYOS
                        && original != resp
                        && resp.status == SPAWN_RESP_STATUS_OK
                        && resp.pid != 0)
                        .then_some(resp),
                    reason: if exact_duplicate {
                        SpawnTrackedLateReason::Duplicate
                    } else {
                        SpawnTrackedLateReason::Conflict
                    },
                },
            );
        } else if history.trace_id == entry.trace_id
            && abi::spawn::spawn_ring_entry_owner(entry.flags) == SPAWN_RING_OWNER_DISPLAYOS
        {
            push_tracked_late_response(
                state,
                SpawnTrackedLateResponse {
                    handle: history.handle,
                    response: resp,
                    conflicting_response: None,
                    reason: SpawnTrackedLateReason::ResponseAfterLost,
                },
            );
        }
        mark_tracked_response_lost(state, history.handle);
        crate::serial_println!(
            "[ORCH][SPAWN] tracked response replay seq={} trace_id={} exact_duplicate={} action=fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
            resp.req_seq,
            entry.trace_id,
            exact_duplicate as u8
        );
        return;
    }
    if let Some(pos) = state
        .inflight
        .iter()
        .position(|item| item.seq == resp.req_seq)
    {
        let inflight = state.inflight.remove(pos);
        spawn_pending_dec(inflight.service);
        let answered = runtime_report::AnsweredRequest {
            control: inflight.service == SpawnServiceKind::Control,
            tracked: inflight.tracked,
            source: inflight.source,
            trace_id: inflight.trace_id,
        };
        let entry_owner = abi::spawn::spawn_ring_entry_owner(entry.flags);
        if runtime_report::orchestrator_answered(answered, entry.trace_id, entry_owner, resp.status)
        {
            orchestrator::note_orchestrator_answered();
        }
        if let Some(answer) = runtime_report::runtime_unlock_answer(
            answered,
            entry.trace_id,
            entry_owner,
            resp.status,
        ) {
            orchestrator::note_runtime_unlock_answer(answer);
        }
        if inflight.source == crate::runtime::machine_power::CONTROL_SOURCE
            && runtime_report::answers_own_control_request(answered, entry.trace_id, entry_owner)
        {
            crate::runtime::machine_power::note_answer(resp.status, resp.reason);
        }
        if gio_identity.is_some() && !inflight.tracked {
            return;
        }
        #[cfg(feature = "mac-graphics-workload")]
        if crate::runtime::tasks::mac_graphics_gtk::dispatch_main_transport(
            inflight.source,
            inflight.service == SpawnServiceKind::User,
            || {
                crate::runtime::tasks::mac_graphics_gtk::note_response(
                    inflight.source,
                    inflight.service == SpawnServiceKind::User,
                    inflight.tracked,
                    inflight.seq,
                    inflight.trace_id,
                    entry.kind,
                    entry.payload.len(),
                    entry.trace_id,
                    abi::spawn::spawn_ring_entry_owner(entry.flags),
                    resp,
                    _now_ms,
                    activation,
                )
            },
        ) == Some(false)
        {
            return; // The dedicated GTK owner remains invalidated; no fallback.
        }
        #[cfg(feature = "mac-graphics-workload")]
        if inflight.source == crate::runtime::tasks::mac_graphics_keymap_owner::SOURCE
            && !crate::runtime::tasks::mac_graphics_keymap_owner::note_response(
                inflight.source,
                inflight.service == SpawnServiceKind::User,
                inflight.tracked,
                inflight.seq,
                inflight.trace_id,
                entry.kind,
                entry.payload.len(),
                entry.trace_id,
                abi::spawn::spawn_ring_entry_owner(entry.flags),
                resp,
            )
        {
            return;
        }
        if inflight.tracked {
            let handle = SpawnRequestHandle {
                trace_id: inflight.trace_id,
            };
            let owner = abi::spawn::spawn_ring_entry_owner(entry.flags);
            if entry.trace_id != inflight.trace_id
                || owner != SPAWN_RING_OWNER_DISPLAYOS
                || (gio_identity.is_some() && inflight.source != libos_common::gio_probe::SOURCE)
                || (linux_compat_ready.is_some()
                    != (inflight.source == LINUX_COMPAT_READY_SOURCE
                        && resp.status == SPAWN_RESP_STATUS_OK))
                || (supervisor.is_some()
                    != (inflight.source == SUPERVISOR_READ_SOURCE
                        && resp.status == SPAWN_RESP_STATUS_OK))
                || supervisor.is_some_and(|r| {
                    r.trace != inflight.trace_id
                        || r.sequence != inflight.seq
                        || resp.pid != r.endpoint
                        || resp.cap_count != 0
                        || resp.reason != abi::spawn::SPAWN_REASON_NONE
                })
            {
                remember_tracked_response(
                    state,
                    SpawnTrackedResponseHistory {
                        handle,
                        req_seq: inflight.seq,
                        trace_id: inflight.trace_id,
                        response: None,
                    },
                );
                mark_tracked_response_lost(state, handle);
                crate::serial_println!(
                    "[ORCH][SPAWN] tracked response reject seq={} expected_trace_id={} actual_trace_id={} owner={} action=fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                    resp.req_seq,
                    inflight.trace_id,
                    entry.trace_id,
                    owner
                );
                return;
            }
            remember_tracked_response(
                state,
                SpawnTrackedResponseHistory {
                    handle,
                    req_seq: inflight.seq,
                    trace_id: inflight.trace_id,
                    response: Some(resp),
                },
            );
            let gpu_retirement_candidate = inflight.source == "virtio_gpu_cpu_probe"
                && resp.status == SPAWN_RESP_STATUS_OK
                && resp.reason == abi::spawn::SPAWN_REASON_NONE
                && resp.cap_count == 0
                && abi::proc::is_dynamic_pid_v1(resp.pid);
            let binding_collision =
                gpu_retirement_candidate && state.gpu_retirement_binding.is_some();
            let accepted = !binding_collision
                && push_tracked_response(
                    state,
                    SpawnTrackedResponse {
                        handle,
                        response: resp,
                        gio_probe_identity: gio_identity,
                        linux_compat_ready,
                        #[cfg(all(
                            feature = "resident-images",
                            target_os = "none",
                            target_arch = "aarch64"
                        ))]
                        supervisor,
                    },
                );
            if accepted && gpu_retirement_candidate {
                state.gpu_retirement_binding = Some((inflight.trace_id, inflight.seq, resp.pid));
                state.gpu_observation.arm_consumed = false;
            }
            if !accepted {
                mark_tracked_response_lost(state, handle);
                let _ = push_tracked_late_response(
                    state,
                    SpawnTrackedLateResponse {
                        handle,
                        response: resp,
                        conflicting_response: None,
                        reason: SpawnTrackedLateReason::MailboxOverflow,
                    },
                );
                crate::serial_println!(
                    "[ORCH][SPAWN] tracked response mailbox reject seq={} trace_id={} action=fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                    resp.req_seq,
                    inflight.trace_id
                );
            }
        }
        if inflight.source == WAYLAND_PROBE_DIAGNOSTIC_SOURCE {
            WAYLAND_PROBE_PENDING_REQUEST_SEQ.store(0, Ordering::Release);
            WAYLAND_PROBE_DISPATCHED_SEQ.store(0, Ordering::Release);
            let spawn_ok = entry.kind == SPAWN_MSG_KIND_RESPONSE
                && entry.payload.len() == size_of::<SpawnResponseV2>()
                && entry.trace_id == inflight.trace_id
                && entry_owner == SPAWN_RING_OWNER_DISPLAYOS
                && inflight.service == SpawnServiceKind::User
                && resp.status == SPAWN_RESP_STATUS_OK
                && resp.reason == abi::spawn::SPAWN_REASON_NONE
                && resp.cap_count == 0
                && abi::proc::is_dynamic_pid_v1(resp.pid);
            let introduced_peer = core::num::NonZeroU32::new(if spawn_ok { resp.pid } else { 0 });
            crate::runtime::tasks::wayland_channel_clients::note_spawn_response(
                inflight.trace_id,
                _now_ms,
                introduced_peer,
            );
            if spawn_ok {
                WAYLAND_PROBE_ACTIVE_PID.store(resp.pid, Ordering::Release);
                WAYLAND_PROBE_PROC_SAMPLES.store(0, Ordering::Release);
                WAYLAND_PROBE_INITIAL_DISPATCH_ATTEMPTED.store(false, Ordering::Release);
                WAYLAND_PROBE_NEXT_SAMPLE_MS.store(0, Ordering::Release);
            } else {
                WAYLAND_PROBE_DIAGNOSTIC_PENDING.store(false, Ordering::Release);
            }
            crate::trace::klog2::emit_app_effect_observed(
                resp.req_seq,
                WAYLAND_PROBE_SPAWN_RESULT_EFFECT_CODE_V1,
                if spawn_ok { 4 } else { 5 },
                resp.pid,
                resp.reason,
            );
            crate::trace::klog2::request_artifact_stream_snapshot_freeze();
        }
        if inflight.service != SpawnServiceKind::Control && !inflight.tracked {
            // Only left for the shell loop: nothing is drawn under this lock.
            crate::runtime::launch_report::note_response(
                inflight.trace_id,
                resp.status,
                resp.reason,
                resp.pid,
            );
        }
        if resp.status == SPAWN_RESP_STATUS_OK {
            if inflight.service == SpawnServiceKind::User {
                if let Some(app_id) = inflight.expected_app_id.as_deref() {
                    crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
                    crate::serial_println!(
                        "[ORCH][SPAWN] wayland expected_app_id source=resp_ok hint_source={} trace_id={} seq={} pid={} app_id={}",
                        inflight.expected_app_id_source.unwrap_or("unknown"),
                        inflight.trace_id,
                        resp.req_seq,
                        resp.pid,
                        app_id
                    );
                }
            }
            libos_common::diagnostic_text::emit(
                &SPAWN_CONTROL_HEARTBEAT_SUCCESS_LOG,
                libos_common::heartbeat_success_log::ordinary_response(
                    inflight.ordinary_heartbeat_text,
                    inflight.seq,
                    inflight.trace_id,
                    &entry,
                    &resp,
                ),
                |sample| {
                    if let Some(count) = sample {
                        crate::serial_println!(
                            "[ORCH][SPAWN] resp ok seq={} trace_id={} status={} pid={} service={} source={} sampled=true success_count={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                            resp.req_seq,
                            inflight.trace_id,
                            resp.status,
                            resp.pid,
                            inflight.service.label(),
                            inflight.source,
                            count
                        );
                        let msg = alloc::format!(
                            "[ORCH][SPAWN] resp ok seq={} trace_id={} status={} pid={} service={} source={} sampled=true success_count={} role=diagnostic_fallback acceptance_eligible=false release_proof=false\n",
                            resp.req_seq,
                            inflight.trace_id,
                            resp.status,
                            resp.pid,
                            inflight.service.label(),
                            inflight.source,
                            count
                        );
                        log_mesh::push_record(msg.as_bytes());
                    } else {
                        crate::serial_println!(
                            "[ORCH][SPAWN] resp ok seq={} trace_id={} status={} pid={} service={} source={}",
                            resp.req_seq,
                            inflight.trace_id,
                            resp.status,
                            resp.pid,
                            inflight.service.label(),
                            inflight.source
                        );
                        let msg = alloc::format!(
                            "[ORCH][SPAWN] resp ok seq={} trace_id={} status={} pid={} service={} source={}\n",
                            resp.req_seq,
                            inflight.trace_id,
                            resp.status,
                            resp.pid,
                            inflight.service.label(),
                            inflight.source
                        );
                        log_mesh::push_record(msg.as_bytes());
                    }
                },
            );
        } else if resp.status == SPAWN_RESP_STATUS_TIMEOUT {
            crate::serial_println!(
                "[ORCH][SPAWN] resp timeout seq={} trace_id={} status={} service={} source={}",
                resp.req_seq,
                inflight.trace_id,
                resp.status,
                inflight.service.label(),
                inflight.source
            );
            let msg = alloc::format!(
                "[ORCH][SPAWN] resp timeout seq={} trace_id={} status={} service={} source={}\n",
                resp.req_seq,
                inflight.trace_id,
                resp.status,
                inflight.service.label(),
                inflight.source
            );
            log_mesh::push_record(msg.as_bytes());
        } else {
            crate::serial_println!(
                "[ORCH][SPAWN] resp fail seq={} trace_id={} status={} reason={} service={} source={}",
                resp.req_seq,
                inflight.trace_id,
                resp.status,
                resp.reason,
                inflight.service.label(),
                inflight.source
            );
            let msg = alloc::format!(
                "[ORCH][SPAWN] resp fail seq={} trace_id={} status={} reason={} service={} source={}\n",
                resp.req_seq,
                inflight.trace_id,
                resp.status,
                resp.reason,
                inflight.service.label(),
                inflight.source
            );
            log_mesh::push_record(msg.as_bytes());
        }
    } else {
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_gtk::note_orphan(entry.trace_id, resp.req_seq);
        #[cfg(feature = "mac-graphics-workload")]
        crate::runtime::tasks::mac_graphics_keymap_owner::note_orphan(entry.trace_id, resp.req_seq);
        if abi::spawn::spawn_trace_requires_stdout_sink_binding(entry.trace_id) {
            let handle = SpawnRequestHandle {
                trace_id: entry.trace_id,
            };
            mark_tracked_response_lost(state, handle);
            state.tracked_response_poisoned = true;
            crate::serial_println!(
                "[ORCH][SPAWN] tracked response orphan/replay seq={} trace_id={} max_req_seq={} action=poison_fail_closed role=spawn_tracked_response acceptance_eligible=0 direct_merge=0 release_proof=0",
                resp.req_seq,
                entry.trace_id,
                state.tracked_response_max_req_seq
            );
            return;
        }
        crate::serial_println!(
            "[ORCH][SPAWN] resp orphan quarantine seq={} trace_id={} owner={} action=pop_diagnostic role=spawn_response_owner acceptance_eligible=0 direct_merge=0 release_proof=0",
            resp.req_seq,
            entry.trace_id,
            abi::spawn::spawn_ring_entry_owner(entry.flags)
        );
    }
}

fn bootstrap_orchestrator_if_needed(state: &mut SpawnTransportState) {
    state.bootstrap_attempted = true;
}

unsafe fn read_unaligned<T: Copy>(buf: &[u8], off: usize) -> T {
    unsafe {
        let ptr = buf.as_ptr().add(off) as *const T;
        core::ptr::read_unaligned(ptr)
    }
}

fn cap_eq(a: Option<&Capability>, b: Option<&Capability>) -> bool {
    match (a, b) {
        (Some(lhs), Some(rhs)) => {
            lhs.res_id == rhs.res_id && lhs.rights == rhs.rights && lhs.mac == rhs.mac
        }
        (None, None) => true,
        _ => false,
    }
}

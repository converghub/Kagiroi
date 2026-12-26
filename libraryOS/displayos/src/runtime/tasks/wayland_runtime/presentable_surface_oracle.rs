#[path = "presentable_surface_stop_judgement.rs"]
mod presentable_surface_stop_judgement;
use self::presentable_surface_stop_judgement::{
    PresentableSurfaceLaneSource, PresentableSurfaceRuntimeLaneState, PresentableSurfaceStopInput,
    presentable_surface_stop_judgement, strict_presentable_surface_acceptance_blocker,
    strict_presentable_surface_acceptance_blocker_for_lane_source,
};
const PRESENTABLE_SURFACE_SECONDARY_PPOLL_OMITTED_READY_WAYLAND_FD: u32 = 1 << 0;
const PRESENTABLE_SURFACE_SECONDARY_KERNEL_REVENTS_MISSING: u32 = 1 << 1;
const PRESENTABLE_SURFACE_SECONDARY_FD_IDENTITY_MISMATCH: u32 = 1 << 2;
const PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_STARVED: u32 = 1 << 3;
const PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_BLOCKED_ON_FUTEX: u32 = 1 << 4;
const PRESENTABLE_SURFACE_SECONDARY_REASON_PPOLL_OMITTED_READY_WAYLAND_FD: &str =
    "PRESENTABLE_SURFACE_USER_PPOLL_OMITTED_READY_WAYLAND_FD";
const PRESENTABLE_SURFACE_SECONDARY_REASON_KERNEL_REVENTS_MISSING: &str =
    "PRESENTABLE_SURFACE_KERNEL_REVENTS_MISSING_FOR_REQUESTED_POLLOUT";
const PRESENTABLE_SURFACE_SECONDARY_REASON_FD_IDENTITY_MISMATCH: &str = "PRESENTABLE_SURFACE_WAYLAND_FD_IDENTITY_MISMATCH";
const PRESENTABLE_SURFACE_SECONDARY_REASON_WRITER_CANDIDATE_STARVED: &str =
    "PRESENTABLE_SURFACE_WRITER_THREAD_NOT_SCHEDULED";
const PRESENTABLE_SURFACE_SECONDARY_REASON_WRITER_CANDIDATE_BLOCKED_ON_FUTEX: &str =
    "PRESENTABLE_SURFACE_WRITER_CANDIDATE_BLOCKED_ON_FUTEX";

fn presentable_surface_secondary_reason_labels(mask: u32) -> ([&'static str; 5], usize) {
    let mut labels = ["", "", "", "", ""];
    let mut count = 0usize;
    if mask & PRESENTABLE_SURFACE_SECONDARY_PPOLL_OMITTED_READY_WAYLAND_FD != 0 {
        labels[count] = PRESENTABLE_SURFACE_SECONDARY_REASON_PPOLL_OMITTED_READY_WAYLAND_FD;
        count += 1;
    }
    if mask & PRESENTABLE_SURFACE_SECONDARY_KERNEL_REVENTS_MISSING != 0 {
        labels[count] = PRESENTABLE_SURFACE_SECONDARY_REASON_KERNEL_REVENTS_MISSING;
        count += 1;
    }
    if mask & PRESENTABLE_SURFACE_SECONDARY_FD_IDENTITY_MISMATCH != 0 {
        labels[count] = PRESENTABLE_SURFACE_SECONDARY_REASON_FD_IDENTITY_MISMATCH;
        count += 1;
    }
    if mask & PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_STARVED != 0 {
        labels[count] = PRESENTABLE_SURFACE_SECONDARY_REASON_WRITER_CANDIDATE_STARVED;
        count += 1;
    }
    if mask & PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_BLOCKED_ON_FUTEX != 0 {
        labels[count] = PRESENTABLE_SURFACE_SECONDARY_REASON_WRITER_CANDIDATE_BLOCKED_ON_FUTEX;
        count += 1;
    }
    (labels, count)
}

impl PresentableSurfaceRuntimeLaneState {
    const fn frontier_reason(self) -> Option<PresentableSurfaceRuntimeSchedReason> {
        match self {
            Self::XdgGlobalFlushed => Some(PresentableSurfaceRuntimeSchedReason::ReaderOrPpollThread),
            Self::ClientReadAfterXdgGlobal | Self::XdgRegistryBindIntentObserved => {
                Some(PresentableSurfaceRuntimeSchedReason::XdgBindWriter)
            }
            Self::XdgWmBaseBound => Some(PresentableSurfaceRuntimeSchedReason::GetXdgSurfaceWriter),
            Self::XdgSurfaceCreated => Some(PresentableSurfaceRuntimeSchedReason::GetToplevelWriter),
            Self::ConfigureSent
            | Self::ConfigureReadObserved
            | Self::ConfigureDispatchObserved
            | Self::AckConfigureIntentObserved
            | Self::AckConfigureOutboundQueued
            | Self::AckConfigureFlushIntent
            | Self::KernelWriteAckConfigure
            | Self::ServerDecodedAckConfigure => Some(PresentableSurfaceRuntimeSchedReason::AckWriter),
            Self::AckConfigureSeen => Some(PresentableSurfaceRuntimeSchedReason::CommitWriter),
            _ => None,
        }
    }

    const fn is_scheduler_frontier(self) -> bool {
        self.frontier_reason().is_some()
    }

    const fn target_progress_allowed(self) -> bool {
        matches!(
            self,
            Self::ConfigureSent
                | Self::ConfigureReadObserved
                | Self::ConfigureDispatchObserved
                | Self::AckConfigureIntentObserved
                | Self::AckConfigureOutboundQueued
                | Self::AckConfigureFlushIntent
                | Self::KernelWriteAckConfigure
                | Self::ServerDecodedAckConfigure
                | Self::AckConfigureSeen
        )
    }

    const fn requires_runnable_writer(self) -> bool {
        matches!(
            self,
            Self::ConfigureSent
                | Self::ConfigureReadObserved
                | Self::ConfigureDispatchObserved
                | Self::AckConfigureIntentObserved
                | Self::AckConfigureOutboundQueued
                | Self::AckConfigureFlushIntent
                | Self::KernelWriteAckConfigure
                | Self::ServerDecodedAckConfigure
                | Self::AckConfigureSeen
        )
    }

    const fn target_target_forbidden(self) -> bool {
        matches!(
            self,
            Self::XdgGlobalFlushed
                | Self::ClientReadAfterXdgGlobal
                | Self::XdgRegistryBindIntentObserved
                | Self::XdgWmBaseBound
                | Self::XdgSurfaceCreated
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PresentableSurfaceRuntimeSchedReason {
    ReaderOrPpollThread,
    XdgBindWriter,
    GetXdgSurfaceWriter,
    GetToplevelWriter,
    AckWriter,
    CommitWriter,
    EndpointOwner,
    LatestRunnableThread,
    LatestThread,
    RunnableSibling,
    SiblingThread,
}

impl PresentableSurfaceRuntimeSchedReason {
    const fn label(self) -> &'static str {
        match self {
            Self::ReaderOrPpollThread => "presentable_surface_reader_or_ppoll_thread",
            Self::XdgBindWriter => "presentable_surface_xdg_bind_writer",
            Self::GetXdgSurfaceWriter => "presentable_surface_get_xdg_surface_writer",
            Self::GetToplevelWriter => "presentable_surface_get_toplevel_writer",
            Self::AckWriter => "presentable_surface_ack_writer",
            Self::CommitWriter => "presentable_surface_commit_writer",
            Self::EndpointOwner => "presentable_surface_endpoint_owner",
            Self::LatestRunnableThread => "presentable_surface_latest_runnable_thread",
            Self::LatestThread => "presentable_surface_latest_thread",
            Self::RunnableSibling => "presentable_surface_runnable_sibling",
            Self::SiblingThread => "presentable_surface_sibling_thread",
        }
    }

    const fn code(self) -> u16 {
        match self {
            Self::ReaderOrPpollThread => 1,
            Self::XdgBindWriter => 2,
            Self::GetXdgSurfaceWriter => 3,
            Self::GetToplevelWriter => 4,
            Self::AckWriter => 5,
            Self::CommitWriter => 6,
            Self::EndpointOwner => 7,
            Self::LatestRunnableThread => 8,
            Self::LatestThread => 9,
            Self::RunnableSibling => 10,
            Self::SiblingThread => 11,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct PresentableSurfaceRuntimeLane {
    state: PresentableSurfaceRuntimeLaneState,
    event_sourced_state: PresentableSurfaceRuntimeLaneState,
    event_sourced_last_kind: RuntimePresentableSurfaceEventKind,
    event_sourced_seq: u64,
    event_sourced_event_count: u32,
    lane_source: PresentableSurfaceLaneSource,
    client_tag: u32,
    target_pid: u32,
    tgid: u32,
    pid_hint: u32,
    session_id: u64,
    display_lane_id: u64,
    wayland_endpoint_id: u64,
    wl_surface_id: u32,
    xdg_wm_base_id: u32,
    xdg_surface_id: u32,
    xdg_toplevel_id: u32,
    configured_serial: u32,
    acked_serial: u32,
    last_progress_seq: u64,
    no_progress_ticks: u32,
    ppoll_contains_wayland_fd: bool,
    wayland_fd_pollout_ready: bool,
    wayland_fd_omitted_from_ppoll: bool,
    eventfd_only_ppoll_tid: u32,
    kernel_revents_missing: bool,
    fd_identity_mismatch: bool,
    writer_candidate_selected: bool,
    writer_candidate_starved: bool,
    writer_candidate_blocked_on_futex: bool,
    secondary_reason_mask: u32,
    trace_loss_count: u32,
    sequence_gap_count: u32,
    runtime_ring_loss_count: u32,
    klog2_chunk_loss_count: u32,
    klog_chunk_rotation_loss_count: u32,
    event_sourced_gap_count: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct RuntimePresentableSurfaceStopReport {
    lane_source: PresentableSurfaceLaneSource,
    strict_acceptance_blocker: &'static str,
    missing_transition: &'static str,
    primary_reason: &'static str,
    endpoint_owner_tid: u32,
    latest_runnable_tid: u32,
    latest_thread_tid: u32,
    eventfd_only_ppoll_tid: u32,
    futex_wait_tid: u32,
    selected_writer_tid: u32,
    progress_target_pid: u32,
    ppoll_contains_wayland_fd: bool,
    wayland_fd_pollout_ready: bool,
    wayland_fd_omitted_from_ppoll: bool,
    kernel_revents_missing: bool,
    fd_identity_mismatch: bool,
    writer_candidate_selected: bool,
    writer_candidate_starved: bool,
    writer_candidate_blocked_on_futex: bool,
    secondary_reason_mask: u32,
    trace_complete: bool,
    strict_acceptance_eligible: bool,
    state_mismatch: bool,
    trace_loss_count: u32,
    sequence_gap_count: u32,
    runtime_ring_loss_count: u32,
    klog2_chunk_loss_count: u32,
    klog_chunk_rotation_loss_count: u32,
    event_sourced_gap_count: u32,
    state: PresentableSurfaceRuntimeLaneState,
    event_sourced_state: PresentableSurfaceRuntimeLaneState,
    latest_event_kind: RuntimePresentableSurfaceEventKind,
    latest_seq: u64,
    event_count: u32,
    client_tag: u32,
    target_pid: u32,
    tgid: u32,
    session_id: u64,
    display_lane_id: u64,
    wayland_endpoint_id: u64,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    xdg_toplevel_id: u32,
    configured_serial: u32,
    acked_serial: u32,
}

impl RuntimePresentableSurfaceStopReport {
    fn from_lane(lane: PresentableSurfaceRuntimeLane, sched_pair: Option<PresentableSurfaceRuntimeSchedPair>) -> Self {
        Self::from_lane_with_threads(lane, sched_pair, PresentableSurfaceRuntimeThreadReport::default())
    }

    fn from_lane_with_threads(
        lane: PresentableSurfaceRuntimeLane,
        sched_pair: Option<PresentableSurfaceRuntimeSchedPair>,
        thread_report: PresentableSurfaceRuntimeThreadReport,
    ) -> Self {
        let judgement = presentable_surface_stop_judgement(PresentableSurfaceStopInput {
            lane_source: lane.lane_source,
            state: lane.state,
            event_sourced_state: lane.event_sourced_state,
            event_count: lane.event_sourced_event_count,
            trace_loss_count: lane.trace_loss_count,
            sequence_gap_count: lane.sequence_gap_count,
            runtime_ring_loss_count: lane.runtime_ring_loss_count,
            klog2_chunk_loss_count: lane.klog2_chunk_loss_count,
            klog_chunk_rotation_loss_count: lane.klog_chunk_rotation_loss_count,
            event_sourced_gap_count: lane.event_sourced_gap_count,
        });
        let writer_candidate_blocked_on_futex =
            lane.writer_candidate_blocked_on_futex || thread_report.futex_wait_tid != 0;
        let secondary_reason_mask = if writer_candidate_blocked_on_futex {
            lane.secondary_reason_mask | PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_BLOCKED_ON_FUTEX
        } else {
            lane.secondary_reason_mask
        };
        Self {
            lane_source: lane.lane_source,
            strict_acceptance_blocker: judgement.strict_acceptance_blocker,
            missing_transition: lane.event_sourced_state.missing_transition(),
            primary_reason: judgement.primary_reason,
            endpoint_owner_tid: thread_report.endpoint_owner_tid,
            latest_runnable_tid: thread_report.latest_runnable_tid,
            latest_thread_tid: thread_report.latest_thread_tid,
            eventfd_only_ppoll_tid: lane.eventfd_only_ppoll_tid,
            futex_wait_tid: thread_report.futex_wait_tid,
            selected_writer_tid: sched_pair.map(|pair| pair.core1_pid).unwrap_or(0),
            progress_target_pid: sched_pair
                .map(|pair| pair.progress_target_pid)
                .unwrap_or(0),
            ppoll_contains_wayland_fd: lane.ppoll_contains_wayland_fd,
            wayland_fd_pollout_ready: lane.wayland_fd_pollout_ready,
            wayland_fd_omitted_from_ppoll: lane.wayland_fd_omitted_from_ppoll,
            kernel_revents_missing: lane.kernel_revents_missing,
            fd_identity_mismatch: lane.fd_identity_mismatch,
            writer_candidate_selected: lane.writer_candidate_selected,
            writer_candidate_starved: lane.writer_candidate_starved,
            writer_candidate_blocked_on_futex,
            secondary_reason_mask,
            trace_complete: judgement.trace_complete,
            strict_acceptance_eligible: judgement.strict_acceptance_eligible,
            state_mismatch: judgement.state_mismatch,
            trace_loss_count: lane.trace_loss_count,
            sequence_gap_count: lane.sequence_gap_count,
            runtime_ring_loss_count: lane.runtime_ring_loss_count,
            klog2_chunk_loss_count: lane.klog2_chunk_loss_count,
            klog_chunk_rotation_loss_count: lane.klog_chunk_rotation_loss_count,
            event_sourced_gap_count: lane.event_sourced_gap_count,
            state: lane.state,
            event_sourced_state: lane.event_sourced_state,
            latest_event_kind: lane.event_sourced_last_kind,
            latest_seq: lane.event_sourced_seq,
            event_count: lane.event_sourced_event_count,
            client_tag: lane.client_tag,
            target_pid: lane.target_pid,
            tgid: lane.tgid,
            session_id: lane.session_id,
            display_lane_id: lane.display_lane_id,
            wayland_endpoint_id: lane.wayland_endpoint_id,
            wl_surface_id: lane.wl_surface_id,
            xdg_surface_id: lane.xdg_surface_id,
            xdg_toplevel_id: lane.xdg_toplevel_id,
            configured_serial: lane.configured_serial,
            acked_serial: lane.acked_serial,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PresentableSurfaceRuntimeSchedPair {
    core0_pid: u32,
    core1_pid: u32,
    progress_target_pid: u32,
    reason: PresentableSurfaceRuntimeSchedReason,
    lane_source: PresentableSurfaceLaneSource,
    lane_state: PresentableSurfaceRuntimeLaneState,
    session_id: u64,
    wayland_endpoint_id: u64,
    client_tag: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct PresentableSurfaceRuntimeThreadReport {
    endpoint_owner_tid: u32,
    latest_runnable_tid: u32,
    latest_thread_tid: u32,
    futex_wait_tid: u32,
}

fn strict_presentable_surface_acceptance_blocker_for_lane(lane: PresentableSurfaceRuntimeLane) -> &'static str {
    strict_presentable_surface_acceptance_blocker(lane.lane_source, lane.state, lane.event_sourced_state)
}

#[derive(Clone, Copy, Debug, Default)]
struct PresentableSurfaceOracle {
    lane: PresentableSurfaceRuntimeLane,
    endpoint_owner_tid: u32,
    latest_runnable_tid: u32,
    latest_thread_tid: u32,
}

impl PresentableSurfaceOracle {
    fn observe(runtime: &WaylandRuntime, plan: &WaylandRuntimeBootstrapPlan) -> Self {
        if let Some(lane) = runtime.most_urgent_presentable_surface_lane(plan.target_pid) {
            return Self::from_lane(runtime, lane);
        }
        if !should_prime_xdg_bind_pending_client_flush(plan) {
            return Self::default();
        }
        let no_progress_ticks = runtime
            .bootstrap_progress_handoff_no_progress_streak
            .max(1);
        Self::from_lane(
            runtime,
            PresentableSurfaceRuntimeLane {
                state: PresentableSurfaceRuntimeLaneState::XdgRegistryBindIntentObserved,
                lane_source: PresentableSurfaceLaneSource::LegacyBootstrapPlanFallback,
                target_pid: plan.target_pid,
                tgid: normalize_peer_pid_to_runtime_tgid(plan.target_pid),
                pid_hint: plan.target_pid,
                no_progress_ticks,
                ..PresentableSurfaceRuntimeLane::default()
            },
        )
    }

    fn from_lane(runtime: &WaylandRuntime, lane: PresentableSurfaceRuntimeLane) -> Self {
        Self {
            endpoint_owner_tid: runtime.presentable_surface_endpoint_owner_tid(lane.target_pid),
            latest_runnable_tid: runtime.presentable_surface_latest_thread_tid(lane.target_pid, true),
            latest_thread_tid: runtime.presentable_surface_latest_thread_tid(lane.target_pid, false),
            lane,
        }
    }

    fn select_sched_pair(self, runtime: &WaylandRuntime) -> Option<PresentableSurfaceRuntimeSchedPair> {
        if self.lane.no_progress_ticks == 0 {
            return None;
        }
        let frontier_reason = self.lane.state.frontier_reason()?;
        let runnable_writer_required = self.lane.state.requires_runnable_writer();
        if self.lane.state.target_progress_allowed() {
            if let Some(pair) = self.candidate_pair(
                runtime,
                self.lane.target_pid,
                frontier_reason,
                runnable_writer_required,
            ) {
                return Some(pair);
            }
        }
        for (tid, reason, runnable_required) in [
            (self.endpoint_owner_tid, frontier_reason, true),
            (
                self.latest_runnable_tid,
                PresentableSurfaceRuntimeSchedReason::LatestRunnableThread,
                true,
            ),
            (
                self.latest_thread_tid,
                PresentableSurfaceRuntimeSchedReason::LatestThread,
                runnable_writer_required,
            ),
        ] {
            if let Some(pair) = self.candidate_pair(runtime, tid, reason, runnable_required) {
                return Some(pair);
            }
        }
        for tid in target_runtime_sibling_thread_pids(
            runtime.runtime_all_thread_candidates.as_slice(),
            self.lane.target_pid,
            true,
        ) {
            if let Some(pair) =
                self.candidate_pair(runtime, tid, PresentableSurfaceRuntimeSchedReason::RunnableSibling, true)
            {
                return Some(pair);
            }
        }
        for tid in target_runtime_sibling_thread_pids(
            runtime.runtime_all_thread_candidates.as_slice(),
            self.lane.target_pid,
            false,
        ) {
            if runnable_writer_required {
                break;
            }
            if let Some(pair) =
                self.candidate_pair(runtime, tid, PresentableSurfaceRuntimeSchedReason::SiblingThread, false)
            {
                return Some(pair);
            }
        }
        self.single_core_socket_owner_pair(runtime, frontier_reason)
    }

    fn single_core_socket_owner_pair(
        self,
        runtime: &WaylandRuntime,
        reason: PresentableSurfaceRuntimeSchedReason,
    ) -> Option<PresentableSurfaceRuntimeSchedPair> {
        let client = runtime.clients.iter().find(|client| {
            client.tag == self.lane.client_tag
                && client.display_session.id.raw() == self.lane.session_id
                && client.runtime_presentable_surface_wayland_endpoint_id() == self.lane.wayland_endpoint_id
        })?;
        let observed_process = runtime.runtime_pids.iter()
            .find(|pid| **pid == self.lane.target_pid)
            .map(|pid| (*pid, if runtime.runtime_runnable_pids.contains(pid) {
                ProcStateV1::Runnable
            } else { ProcStateV1::Dormant }));
        let exact_event_frontier = self.lane.lane_source == PresentableSurfaceLaneSource::RuntimeState
            && self.lane.event_sourced_event_count != 0
            && self.lane.event_sourced_state == self.lane.state;
        let (core0_pid, core1_pid) = presentable_surface_scheduler_candidate::single_core_socket_owner(
            self.lane.target_pid, client.peer_pid, observed_process, exact_event_frontier,
        )?;
        Some(PresentableSurfaceRuntimeSchedPair {
            core0_pid, core1_pid, progress_target_pid: self.lane.target_pid, reason,
            lane_source: self.lane.lane_source, lane_state: self.lane.state,
            session_id: self.lane.session_id, wayland_endpoint_id: self.lane.wayland_endpoint_id,
            client_tag: self.lane.client_tag,
        })
    }

    fn active_no_progress(self) -> bool {
        self.lane.no_progress_ticks > 0 && self.lane.state.frontier_reason().is_some()
    }

    fn forbids_target_target(self) -> bool {
        self.active_no_progress() && self.lane.state.target_target_forbidden()
    }

    fn candidate_pair(
        self,
        runtime: &WaylandRuntime,
        tid: u32,
        reason: PresentableSurfaceRuntimeSchedReason,
        runnable_required: bool,
    ) -> Option<PresentableSurfaceRuntimeSchedPair> {
        if tid == 0 {
            return None;
        }
        let target_tid = tid == self.lane.target_pid;
        if target_tid && !self.lane.state.target_progress_allowed() {
            return None;
        }
        if !runtime.presentable_surface_tid_matches_target_tgid(self.lane.target_pid, tid) {
            return None;
        }
        if runnable_required && !runtime.presentable_surface_thread_is_runnable(tid) {
            return None;
        }
        Some(PresentableSurfaceRuntimeSchedPair {
            core0_pid: self.lane.target_pid,
            core1_pid: tid,
            progress_target_pid: tid,
            reason,
            lane_source: self.lane.lane_source,
            lane_state: self.lane.state,
            session_id: self.lane.session_id,
            wayland_endpoint_id: self.lane.wayland_endpoint_id,
            client_tag: self.lane.client_tag,
        })
    }

    fn thread_report(self, runtime: &WaylandRuntime) -> PresentableSurfaceRuntimeThreadReport {
        let futex_wait_tid = if self.lane.state.requires_runnable_writer()
            && self.latest_thread_tid != 0
            && !runtime.presentable_surface_thread_is_runnable(self.latest_thread_tid)
        {
            self.latest_thread_tid
        } else {
            0
        };
        PresentableSurfaceRuntimeThreadReport {
            endpoint_owner_tid: self.endpoint_owner_tid,
            latest_runnable_tid: self.latest_runnable_tid,
            latest_thread_tid: self.latest_thread_tid,
            futex_wait_tid,
        }
    }
}

impl WaylandRuntime {
    fn most_urgent_presentable_surface_lane(&self, target_pid: u32) -> Option<PresentableSurfaceRuntimeLane> {
        let no_progress_ticks = self.bootstrap_progress_handoff_no_progress_streak;
        let mut target_lane = None;
        let mut fallback_lane = None;
        for client in self.clients.iter() {
            let Some(lane) = runtime_presentable_surface_lane_from_client(client, no_progress_ticks) else {
                continue;
            };
            if !lane.state.is_scheduler_frontier() {
                continue;
            }
            if target_pid != 0 && bootstrap_target_related_to_wayland_client_tgid(client, target_pid)
            {
                if target_lane
                    .map(|current: PresentableSurfaceRuntimeLane| lane.state < current.state)
                    .unwrap_or(true)
                {
                    target_lane = Some(lane);
                }
            } else if fallback_lane
                .map(|current: PresentableSurfaceRuntimeLane| lane.state < current.state)
                .unwrap_or(true)
            {
                fallback_lane = Some(lane);
            }
        }
        target_lane.or(fallback_lane)
    }

    fn presentable_surface_endpoint_owner_tid(&self, target_pid: u32) -> u32 {
        let Some(client) = self.xdg_bind_pending_bootstrap_client(target_pid) else {
            return 0;
        };
        for tid in [client.pid_hint, client.peer_pid] {
            if tid != 0
                && tid != target_pid
                && self.presentable_surface_tid_matches_target_tgid(target_pid, tid)
                && self.presentable_surface_thread_is_runnable(tid)
            {
                return tid;
            }
        }
        0
    }

    fn presentable_surface_latest_thread_tid(&self, target_pid: u32, runnable_only: bool) -> u32 {
        let target_tgid = normalize_peer_pid_to_runtime_tgid(target_pid);
        if target_tgid == 0 {
            return 0;
        }
        self.runtime_all_thread_candidates
            .iter()
            .filter(|candidate| {
                candidate.pid != 0
                    && candidate.pid != target_pid
                    && candidate.tgid == target_tgid
                    && (!runnable_only || presentable_surface_thread_state_is_runnable(candidate.state))
            })
            .max_by_key(|candidate| candidate.last_run_tick)
            .map(|candidate| candidate.pid)
            .unwrap_or(0)
    }

    fn presentable_surface_tid_matches_target_tgid(&self, target_pid: u32, tid: u32) -> bool {
        let target_tgid = normalize_peer_pid_to_runtime_tgid(target_pid);
        if target_tgid == 0 {
            return false;
        }
        self.runtime_all_thread_candidates
            .iter()
            .any(|candidate| candidate.pid == tid && candidate.tgid == target_tgid)
            || normalize_peer_pid_to_runtime_tgid(tid) == target_tgid
    }

    fn presentable_surface_thread_is_runnable(&self, tid: u32) -> bool {
        self.runtime_all_thread_candidates
            .iter()
            .any(|candidate| candidate.pid == tid && presentable_surface_thread_state_is_runnable(candidate.state))
            || self.runtime_runnable_thread_pids.contains(&tid)
    }

    fn presentable_surface_runtime_stop_report(&self, target_pid: u32) -> Option<RuntimePresentableSurfaceStopReport> {
        let no_progress_ticks = self.bootstrap_progress_handoff_no_progress_streak.max(1);
        let mut fallback = None;
        for client in self.clients.iter() {
            let Some(lane) = runtime_presentable_surface_lane_from_client(client, no_progress_ticks) else {
                continue;
            };
            let oracle = PresentableSurfaceOracle::from_lane(self, lane);
            let sched_pair = oracle.select_sched_pair(self);
            let thread_report = oracle.thread_report(self);
            let report =
                RuntimePresentableSurfaceStopReport::from_lane_with_threads(lane, sched_pair, thread_report);
            if target_pid != 0 && bootstrap_target_related_to_wayland_client_tgid(client, target_pid)
            {
                return Some(report);
            }
            if fallback.is_none() {
                fallback = Some(report);
            }
        }
        fallback
    }
}

fn runtime_presentable_surface_lane_from_client(
    client: &WaylandClient,
    no_progress_ticks: u32,
) -> Option<PresentableSurfaceRuntimeLane> {
    if client.tag == 0 {
        return None;
    }
    let state = runtime_presentable_surface_state_from_client(client);
    if state == PresentableSurfaceRuntimeLaneState::Empty {
        return None;
    }
    let target_pid = wayland_client_runtime_focus_pid(client);
    let session_id = client.display_session.id.raw();
    let event_sourced_state = runtime_presentable_surface_state_from_event_log(client);
    let latest_event = client.runtime_presentable_surface_events.back().copied().unwrap_or_default();
    let wayland_endpoint_id = runtime_presentable_surface_latest_nonzero_endpoint(client)
        .unwrap_or_else(|| client.runtime_presentable_surface_wayland_endpoint_id());
    let event_summary = runtime_presentable_surface_event_summary(client, target_pid, wayland_endpoint_id);
    let object_ids = runtime_presentable_surface_object_ids(client, event_sourced_state, latest_event);
    Some(PresentableSurfaceRuntimeLane {
        state,
        event_sourced_state,
        event_sourced_last_kind: latest_event.kind,
        event_sourced_seq: latest_event.seq,
        event_sourced_event_count: client.runtime_presentable_surface_events.len().min(u32::MAX as usize) as u32,
        lane_source: PresentableSurfaceLaneSource::RuntimeState,
        client_tag: client.tag,
        target_pid,
        tgid: normalize_peer_pid_to_runtime_tgid(target_pid),
        pid_hint: client.pid_hint,
        session_id,
        display_lane_id: session_id.max(1),
        wayland_endpoint_id,
        wl_surface_id: object_ids.wl_surface_id,
        xdg_wm_base_id: object_ids.xdg_wm_base_id,
        xdg_surface_id: object_ids.xdg_surface_id,
        xdg_toplevel_id: object_ids.xdg_toplevel_id,
        configured_serial: object_ids.configured_serial,
        acked_serial: object_ids.acked_serial,
        last_progress_seq: client.commit_total,
        no_progress_ticks,
        ppoll_contains_wayland_fd: event_summary.ppoll_contains_wayland_fd,
        wayland_fd_pollout_ready: event_summary.wayland_fd_pollout_ready,
        wayland_fd_omitted_from_ppoll: event_summary.wayland_fd_omitted_from_ppoll,
        eventfd_only_ppoll_tid: event_summary.eventfd_only_ppoll_tid,
        kernel_revents_missing: event_summary.kernel_revents_missing,
        fd_identity_mismatch: event_summary.fd_identity_mismatch,
        writer_candidate_selected: event_summary.writer_candidate_selected,
        writer_candidate_starved: event_summary.writer_candidate_starved,
        writer_candidate_blocked_on_futex: event_summary.writer_candidate_blocked_on_futex,
        secondary_reason_mask: event_summary.secondary_reason_mask,
        trace_loss_count: 0,
        sequence_gap_count: event_summary.sequence_gap_count,
        runtime_ring_loss_count: event_summary.runtime_ring_loss_count,
        klog2_chunk_loss_count: 0,
        klog_chunk_rotation_loss_count: 0,
        event_sourced_gap_count: event_summary.event_sourced_gap_count,
    })
}

#[derive(Clone, Copy, Debug, Default)]
struct RuntimePresentableSurfaceObjectIds {
    wl_surface_id: u32,
    xdg_wm_base_id: u32,
    xdg_surface_id: u32,
    xdg_toplevel_id: u32,
    configured_serial: u32,
    acked_serial: u32,
}

#[derive(Clone, Copy, Debug, Default)]
struct RuntimePresentableSurfaceEventSummary {
    ppoll_contains_wayland_fd: bool,
    wayland_fd_pollout_ready: bool,
    wayland_fd_omitted_from_ppoll: bool,
    eventfd_only_ppoll_tid: u32,
    kernel_revents_missing: bool,
    fd_identity_mismatch: bool,
    writer_candidate_selected: bool,
    writer_candidate_starved: bool,
    writer_candidate_blocked_on_futex: bool,
    secondary_reason_mask: u32,
    sequence_gap_count: u32,
    runtime_ring_loss_count: u32,
    event_sourced_gap_count: u32,
}

fn runtime_presentable_surface_latest_nonzero_endpoint(client: &WaylandClient) -> Option<u64> {
    client
        .runtime_presentable_surface_events
        .iter()
        .rev()
        .map(|event| event.wayland_endpoint_id)
        .find(|endpoint| *endpoint != 0)
}

fn runtime_presentable_surface_event_summary(
    client: &WaylandClient,
    target_pid: u32,
    wayland_endpoint_id: u64,
) -> RuntimePresentableSurfaceEventSummary {
    let mut summary = RuntimePresentableSurfaceEventSummary::default();
    let mut previous_seq = None;
    for event in client.runtime_presentable_surface_events.iter() {
        if let Some(previous) = previous_seq {
            if event.seq != previous + 1 {
                summary.sequence_gap_count = summary.sequence_gap_count.saturating_add(1);
            }
        }
        previous_seq = Some(event.seq);

        let endpoint_matches =
            wayland_endpoint_id != 0 && event.wayland_endpoint_id == wayland_endpoint_id;
        let target_matches = event.tgid == target_pid || target_pid == 0;
        match event.kind {
            RuntimePresentableSurfaceEventKind::PpollFdset if endpoint_matches => {
                if event.flags & PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_PPOLL_CONTAINS_WAYLAND_FD != 0 {
                    summary.ppoll_contains_wayland_fd = true;
                }
            }
            RuntimePresentableSurfaceEventKind::WaitsetSnapshot if endpoint_matches => {
                if event.flags & PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_PPOLL_CONTAINS_WAYLAND_FD != 0 {
                    summary.ppoll_contains_wayland_fd = true;
                }
            }
            RuntimePresentableSurfaceEventKind::FdReadinessChanged if endpoint_matches => {
                if event.flags & PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_WAYLAND_FD_POLLOUT_READY != 0 {
                    summary.wayland_fd_pollout_ready = true;
                }
            }
            RuntimePresentableSurfaceEventKind::PpollWaitResumed if endpoint_matches => {
                if event.flags & PRESENTABLE_SURFACE_RUNTIME_EVENT_FLAG_KERNEL_REVENTS_MISSING != 0 {
                    summary.kernel_revents_missing = true;
                }
            }
            RuntimePresentableSurfaceEventKind::WaylandFdPolloutReady if endpoint_matches => {
                summary.wayland_fd_pollout_ready = true;
            }
            RuntimePresentableSurfaceEventKind::WaylandFdOmittedFromPpoll if endpoint_matches => {
                summary.wayland_fd_omitted_from_ppoll = true;
                if event.tid != 0 {
                    summary.eventfd_only_ppoll_tid = event.tid;
                }
            }
            RuntimePresentableSurfaceEventKind::KernelReventsMissingForRequestedPollout if endpoint_matches => {
                summary.kernel_revents_missing = true;
            }
            RuntimePresentableSurfaceEventKind::FdIdentityMismatch if endpoint_matches => {
                summary.fd_identity_mismatch = true;
            }
            RuntimePresentableSurfaceEventKind::WriterCandidateSelected if target_matches => {
                summary.writer_candidate_selected = true;
            }
            RuntimePresentableSurfaceEventKind::WriterCandidateStarved if target_matches => {
                summary.writer_candidate_starved = true;
            }
            RuntimePresentableSurfaceEventKind::WriterCandidateBlockedOnFutex if target_matches => {
                summary.writer_candidate_blocked_on_futex = true;
            }
            _ => {}
        }
    }

    let retained_events = client.runtime_presentable_surface_events.len() as u64;
    let produced_events = client.runtime_presentable_surface_next_seq.saturating_sub(1);
    let ring_loss = produced_events.saturating_sub(retained_events);
    summary.runtime_ring_loss_count = ring_loss.min(u32::MAX as u64) as u32;
    summary.event_sourced_gap_count = summary
        .sequence_gap_count
        .saturating_add(summary.runtime_ring_loss_count);

    if summary.wayland_fd_pollout_ready
        && (summary.wayland_fd_omitted_from_ppoll || !summary.ppoll_contains_wayland_fd)
    {
        summary.secondary_reason_mask |= PRESENTABLE_SURFACE_SECONDARY_PPOLL_OMITTED_READY_WAYLAND_FD;
    }
    if summary.kernel_revents_missing {
        summary.secondary_reason_mask |= PRESENTABLE_SURFACE_SECONDARY_KERNEL_REVENTS_MISSING;
    }
    if summary.fd_identity_mismatch {
        summary.secondary_reason_mask |= PRESENTABLE_SURFACE_SECONDARY_FD_IDENTITY_MISMATCH;
    }
    if summary.writer_candidate_starved {
        summary.secondary_reason_mask |= PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_STARVED;
    }
    if summary.writer_candidate_blocked_on_futex {
        summary.secondary_reason_mask |= PRESENTABLE_SURFACE_SECONDARY_WRITER_CANDIDATE_BLOCKED_ON_FUTEX;
    }
    summary
}

fn runtime_presentable_surface_state_from_event_log(client: &WaylandClient) -> PresentableSurfaceRuntimeLaneState {
    let mut state = PresentableSurfaceRuntimeLaneState::Empty;
    for event in client.runtime_presentable_surface_events.iter() {
        let event_state = runtime_presentable_surface_state_from_event_kind(event.kind);
        if event_state > state {
            state = event_state;
        }
    }
    state
}

fn runtime_presentable_surface_state_from_event_kind(kind: RuntimePresentableSurfaceEventKind) -> PresentableSurfaceRuntimeLaneState {
    match kind {
        RuntimePresentableSurfaceEventKind::RuntimeObserved => PresentableSurfaceRuntimeLaneState::RuntimeObserved,
        RuntimePresentableSurfaceEventKind::WaylandClientAttached => PresentableSurfaceRuntimeLaneState::WaylandClientAttached,
        RuntimePresentableSurfaceEventKind::RegistrySeen => PresentableSurfaceRuntimeLaneState::RegistrySeen,
        RuntimePresentableSurfaceEventKind::WlCompositorAdvertised => {
            PresentableSurfaceRuntimeLaneState::WlCompositorAdvertised
        }
        RuntimePresentableSurfaceEventKind::WlCompositorBound => PresentableSurfaceRuntimeLaneState::WlCompositorBound,
        RuntimePresentableSurfaceEventKind::WlSurfaceCreated => PresentableSurfaceRuntimeLaneState::WlSurfaceCreated,
        RuntimePresentableSurfaceEventKind::XdgWmBaseAdvertised => PresentableSurfaceRuntimeLaneState::XdgWmBaseAdvertised,
        RuntimePresentableSurfaceEventKind::XdgGlobalQueued => PresentableSurfaceRuntimeLaneState::XdgGlobalQueued,
        RuntimePresentableSurfaceEventKind::XdgGlobalFlushed => PresentableSurfaceRuntimeLaneState::XdgGlobalFlushed,
        RuntimePresentableSurfaceEventKind::ClientReadAfterXdgGlobal => {
            PresentableSurfaceRuntimeLaneState::ClientReadAfterXdgGlobal
        }
        RuntimePresentableSurfaceEventKind::XdgRegistryBindIntentObserved => {
            PresentableSurfaceRuntimeLaneState::XdgRegistryBindIntentObserved
        }
        RuntimePresentableSurfaceEventKind::KernelWriteAfterXdgBindIntent => {
            PresentableSurfaceRuntimeLaneState::KernelWriteAfterXdgBindIntent
        }
        RuntimePresentableSurfaceEventKind::ServerDecodedXdgWmBaseBind => {
            PresentableSurfaceRuntimeLaneState::ServerDecodedXdgWmBaseBind
        }
        RuntimePresentableSurfaceEventKind::XdgWmBaseBound => PresentableSurfaceRuntimeLaneState::XdgWmBaseBound,
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved => {
            PresentableSurfaceRuntimeLaneState::GetXdgSurfaceIntentObserved
        }
        RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface => {
            PresentableSurfaceRuntimeLaneState::KernelWriteGetXdgSurface
        }
        RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface => {
            PresentableSurfaceRuntimeLaneState::ServerDecodedGetXdgSurface
        }
        RuntimePresentableSurfaceEventKind::XdgSurfaceCreated => PresentableSurfaceRuntimeLaneState::XdgSurfaceCreated,
        RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved => {
            PresentableSurfaceRuntimeLaneState::GetToplevelIntentObserved
        }
        RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel => {
            PresentableSurfaceRuntimeLaneState::KernelWriteGetToplevel
        }
        RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel => {
            PresentableSurfaceRuntimeLaneState::ServerDecodedGetToplevel
        }
        RuntimePresentableSurfaceEventKind::XdgToplevelCreated => PresentableSurfaceRuntimeLaneState::XdgToplevelCreated,
        RuntimePresentableSurfaceEventKind::ConfigureSent => PresentableSurfaceRuntimeLaneState::ConfigureSent,
        RuntimePresentableSurfaceEventKind::ConfigureReadObserved => PresentableSurfaceRuntimeLaneState::ConfigureReadObserved,
        RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved => {
            PresentableSurfaceRuntimeLaneState::ConfigureDispatchObserved
        }
        RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved => {
            PresentableSurfaceRuntimeLaneState::AckConfigureIntentObserved
        }
        RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued => {
            PresentableSurfaceRuntimeLaneState::AckConfigureOutboundQueued
        }
        RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent => {
            PresentableSurfaceRuntimeLaneState::AckConfigureFlushIntent
        }
        RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure => {
            PresentableSurfaceRuntimeLaneState::KernelWriteAckConfigure
        }
        RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure => {
            PresentableSurfaceRuntimeLaneState::ServerDecodedAckConfigure
        }
        RuntimePresentableSurfaceEventKind::AckConfigureSeen => PresentableSurfaceRuntimeLaneState::AckConfigureSeen,
        RuntimePresentableSurfaceEventKind::CommitAfterAckSeen => PresentableSurfaceRuntimeLaneState::CommitAfterAckSeen,
        RuntimePresentableSurfaceEventKind::PresentableSurfaceReady => {
            PresentableSurfaceRuntimeLaneState::PresentableSurfaceReady
        }
        RuntimePresentableSurfaceEventKind::PpollFdset
        | RuntimePresentableSurfaceEventKind::FdReadinessChanged
        | RuntimePresentableSurfaceEventKind::WaitsetSnapshot
        | RuntimePresentableSurfaceEventKind::PpollWaitResumed
        | RuntimePresentableSurfaceEventKind::WaylandFdPolloutReady
        | RuntimePresentableSurfaceEventKind::WaylandFdOmittedFromPpoll
        | RuntimePresentableSurfaceEventKind::KernelReventsMissingForRequestedPollout
        | RuntimePresentableSurfaceEventKind::FdIdentity
        | RuntimePresentableSurfaceEventKind::FdIdentityMismatch
        | RuntimePresentableSurfaceEventKind::WriterCandidateSelected
        | RuntimePresentableSurfaceEventKind::WriterCandidateStarved
        | RuntimePresentableSurfaceEventKind::WriterCandidateBlockedOnFutex => PresentableSurfaceRuntimeLaneState::Empty,
    }
}

fn runtime_presentable_surface_state_from_client(client: &WaylandClient) -> PresentableSurfaceRuntimeLaneState {
    if client.window_ready_proof_count != 0 || client_has_window_ready_fsm(client) {
        return PresentableSurfaceRuntimeLaneState::PresentableSurfaceReady;
    }
    if client_has_mapped_surface(client) {
        return PresentableSurfaceRuntimeLaneState::CommitAfterAckSeen;
    }
    if client_ack_seen_no_presentable_commit_candidate(client) {
        return PresentableSurfaceRuntimeLaneState::AckConfigureSeen;
    }
    if client_configure_sent_no_ack_candidate(client) {
        return PresentableSurfaceRuntimeLaneState::ConfigureSent;
    }
    if !client.toplevels.is_empty() {
        return PresentableSurfaceRuntimeLaneState::XdgToplevelCreated;
    }
    if client.xdg_get_toplevel_attempt_count > client.xdg_get_toplevel_accepted_count {
        return PresentableSurfaceRuntimeLaneState::GetToplevelIntentObserved;
    }
    if !client.xdg_surfaces.is_empty() {
        return PresentableSurfaceRuntimeLaneState::XdgSurfaceCreated;
    }
    if client.xdg_get_xdg_surface_attempt_count > client.xdg_get_xdg_surface_accepted_count {
        return PresentableSurfaceRuntimeLaneState::GetXdgSurfaceIntentObserved;
    }
    if client_has_xdg_shell_bind(client) || client.xdg_registry_bind_accepted_count != 0 {
        return PresentableSurfaceRuntimeLaneState::XdgWmBaseBound;
    }
    if client.xdg_registry_bind_attempt_count != 0 {
        return PresentableSurfaceRuntimeLaneState::XdgRegistryBindIntentObserved;
    }
    if client.xdg_client_request_after_global_flushed_count != 0 {
        return PresentableSurfaceRuntimeLaneState::ClientReadAfterXdgGlobal;
    }
    if client.xdg_global_flushed_count != 0 {
        return PresentableSurfaceRuntimeLaneState::XdgGlobalFlushed;
    }
    if client.xdg_global_queued_count != 0 {
        return PresentableSurfaceRuntimeLaneState::XdgGlobalQueued;
    }
    if runtime_presentable_surface_xdg_global_advertised(client) {
        return PresentableSurfaceRuntimeLaneState::XdgWmBaseAdvertised;
    }
    if !client.surfaces.is_empty() {
        return PresentableSurfaceRuntimeLaneState::WlSurfaceCreated;
    }
    if runtime_presentable_surface_role_bound(client, ObjectRole::Compositor) {
        return PresentableSurfaceRuntimeLaneState::WlCompositorBound;
    }
    if runtime_presentable_surface_compositor_global_advertised(client) {
        return PresentableSurfaceRuntimeLaneState::WlCompositorAdvertised;
    }
    if runtime_presentable_surface_role_bound(client, ObjectRole::Registry) || !client.registry_globals.is_empty()
    {
        return PresentableSurfaceRuntimeLaneState::RegistrySeen;
    }
    if client.connected_ms != 0 || client.first_attach_ms != 0 {
        return PresentableSurfaceRuntimeLaneState::WaylandClientAttached;
    }
    PresentableSurfaceRuntimeLaneState::Empty
}

fn runtime_presentable_surface_object_ids(
    client: &WaylandClient,
    event_sourced_state: PresentableSurfaceRuntimeLaneState,
    latest_event: RuntimePresentableSurfaceEvent,
) -> RuntimePresentableSurfaceObjectIds {
    let mut ids = RuntimePresentableSurfaceObjectIds {
        xdg_wm_base_id: runtime_presentable_surface_first_role_id(client, ObjectRole::XdgWmBase),
        ..RuntimePresentableSurfaceObjectIds::default()
    };
    if let Some((xdg_surface_id, xdg)) =
        runtime_presentable_surface_frontier_xdg_surface(client, event_sourced_state, latest_event)
    {
        runtime_presentable_surface_apply_xdg_surface(&mut ids, client, xdg_surface_id, xdg);
    } else {
        runtime_presentable_surface_apply_latest_event_objects(&mut ids, client, latest_event);
    }
    if ids.xdg_surface_id == 0 {
        if let Some((xdg_surface_id, xdg)) = client.xdg_surfaces.iter().next() {
            runtime_presentable_surface_apply_xdg_surface(&mut ids, client, *xdg_surface_id, *xdg);
        }
    }
    if ids.wl_surface_id == 0 {
        ids.wl_surface_id = runtime_presentable_surface_first_surface_id(client);
    }
    if ids.xdg_toplevel_id == 0 {
        ids.xdg_toplevel_id = runtime_presentable_surface_toplevel_for_surface(client, ids.wl_surface_id)
            .unwrap_or_else(|| runtime_presentable_surface_first_toplevel_id(client));
    }
    if ids.configured_serial == 0 {
        ids.configured_serial = runtime_presentable_surface_configured_serial(client);
    }
    if ids.acked_serial == 0 {
        ids.acked_serial = runtime_presentable_surface_acked_serial(client);
    }
    ids
}

fn runtime_presentable_surface_frontier_xdg_surface(
    client: &WaylandClient,
    event_sourced_state: PresentableSurfaceRuntimeLaneState,
    latest_event: RuntimePresentableSurfaceEvent,
) -> Option<(u32, XdgSurfaceState)> {
    if let Some(found) = runtime_presentable_surface_xdg_surface_for_event(client, latest_event) {
        return Some(found);
    }
    if event_sourced_state >= PresentableSurfaceRuntimeLaneState::AckConfigureSeen {
        if let Some(found) = client
            .xdg_surfaces
            .iter()
            .find(|(_, xdg)| xdg.acked_serial != 0 && xdg.configured_serial != 0)
            .map(|(id, xdg)| (*id, *xdg))
        {
            return Some(found);
        }
    }
    if event_sourced_state >= PresentableSurfaceRuntimeLaneState::ConfigureSent {
        if let Some(found) = client
            .xdg_surfaces
            .iter()
            .find(|(_, xdg)| xdg.configured_serial != 0 || xdg.initial_configure_sent)
            .map(|(id, xdg)| (*id, *xdg))
        {
            return Some(found);
        }
    }
    if event_sourced_state >= PresentableSurfaceRuntimeLaneState::XdgSurfaceCreated {
        return client.xdg_surfaces.iter().next().map(|(id, xdg)| (*id, *xdg));
    }
    None
}

fn runtime_presentable_surface_xdg_surface_for_event(
    client: &WaylandClient,
    event: RuntimePresentableSurfaceEvent,
) -> Option<(u32, XdgSurfaceState)> {
    match event.kind {
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved
        | RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface
        | RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface
        | RuntimePresentableSurfaceEventKind::XdgSurfaceCreated
        | RuntimePresentableSurfaceEventKind::ConfigureSent
        | RuntimePresentableSurfaceEventKind::ConfigureReadObserved
        | RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued
        | RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent
        | RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure
        | RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure
        | RuntimePresentableSurfaceEventKind::AckConfigureSeen => client
            .xdg_surfaces
            .get(&event.object_id)
            .copied()
            .map(|xdg| (event.object_id, xdg)),
        RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved
        | RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel
        | RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel
        | RuntimePresentableSurfaceEventKind::XdgToplevelCreated
        | RuntimePresentableSurfaceEventKind::PresentableSurfaceReady => client
            .xdg_surfaces
            .iter()
            .find(|(xdg_surface_id, xdg)| {
                xdg.toplevel_id == event.object_id
                    || (event.surface_id != 0
                        && (**xdg_surface_id == event.surface_id
                            || xdg.wl_surface_id == event.surface_id))
            })
            .map(|(id, xdg)| (*id, *xdg)),
        _ if event.surface_id != 0 => client
            .xdg_surfaces
            .iter()
            .find(|(_, xdg)| xdg.wl_surface_id == event.surface_id)
            .map(|(id, xdg)| (*id, *xdg)),
        _ => None,
    }
}

fn runtime_presentable_surface_apply_xdg_surface(
    ids: &mut RuntimePresentableSurfaceObjectIds,
    client: &WaylandClient,
    xdg_surface_id: u32,
    xdg: XdgSurfaceState,
) {
    ids.xdg_surface_id = xdg_surface_id;
    if xdg.wl_surface_id != 0 {
        ids.wl_surface_id = xdg.wl_surface_id;
    }
    if xdg.wm_base_id != 0 {
        ids.xdg_wm_base_id = xdg.wm_base_id;
    }
    if xdg.toplevel_id != 0 {
        ids.xdg_toplevel_id = xdg.toplevel_id;
    }
    if ids.xdg_toplevel_id == 0 {
        ids.xdg_toplevel_id = runtime_presentable_surface_toplevel_for_surface(client, ids.wl_surface_id)
            .unwrap_or(ids.xdg_toplevel_id);
    }
    ids.configured_serial = xdg.configured_serial;
    ids.acked_serial = xdg.acked_serial;
}

fn runtime_presentable_surface_apply_latest_event_objects(
    ids: &mut RuntimePresentableSurfaceObjectIds,
    client: &WaylandClient,
    event: RuntimePresentableSurfaceEvent,
) {
    if event.surface_id != 0 {
        ids.wl_surface_id = event.surface_id;
    }
    match event.kind {
        RuntimePresentableSurfaceEventKind::GetXdgSurfaceIntentObserved
        | RuntimePresentableSurfaceEventKind::KernelWriteGetXdgSurface
        | RuntimePresentableSurfaceEventKind::ServerDecodedGetXdgSurface
        | RuntimePresentableSurfaceEventKind::XdgSurfaceCreated
        | RuntimePresentableSurfaceEventKind::ConfigureSent
        | RuntimePresentableSurfaceEventKind::ConfigureReadObserved
        | RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved
        | RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued
        | RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent
        | RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure
        | RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure
        | RuntimePresentableSurfaceEventKind::AckConfigureSeen => {
            ids.xdg_surface_id = event.object_id;
        }
        RuntimePresentableSurfaceEventKind::GetToplevelIntentObserved
        | RuntimePresentableSurfaceEventKind::KernelWriteGetToplevel
        | RuntimePresentableSurfaceEventKind::ServerDecodedGetToplevel
        | RuntimePresentableSurfaceEventKind::XdgToplevelCreated
        | RuntimePresentableSurfaceEventKind::PresentableSurfaceReady => {
            ids.xdg_toplevel_id = event.object_id;
        }
        _ => {}
    }
    if ids.xdg_surface_id == 0 && ids.wl_surface_id != 0 {
        if let Some((xdg_surface_id, xdg)) = client
            .xdg_surfaces
            .iter()
            .find(|(_, xdg)| xdg.wl_surface_id == ids.wl_surface_id)
        {
            runtime_presentable_surface_apply_xdg_surface(ids, client, *xdg_surface_id, *xdg);
        }
    }
}

fn runtime_presentable_surface_toplevel_for_surface(client: &WaylandClient, wl_surface_id: u32) -> Option<u32> {
    if wl_surface_id == 0 {
        return None;
    }
    client
        .toplevels
        .iter()
        .find(|(_, top)| top.wl_surface_id == wl_surface_id)
        .map(|(id, _)| *id)
}

fn wayland_client_runtime_focus_pid(client: &WaylandClient) -> u32 {
    let peer_pid = normalize_peer_pid_to_runtime_tgid(client.peer_pid);
    if peer_pid != 0 {
        return peer_pid;
    }
    normalize_peer_pid_to_runtime_tgid(client.pid_hint)
}

fn runtime_presentable_surface_role_bound(client: &WaylandClient, role: ObjectRole) -> bool {
    client.objects.values().any(|existing| *existing == role)
}

fn runtime_presentable_surface_xdg_global_advertised(client: &WaylandClient) -> bool {
    client
        .registry_globals
        .values()
        .any(|global| global.interface.as_str() == WAYLAND_IFACE_XDG_WM_BASE)
}

fn runtime_presentable_surface_compositor_global_advertised(client: &WaylandClient) -> bool {
    client
        .registry_globals
        .values()
        .any(|global| global.interface.as_str() == WAYLAND_IFACE_COMPOSITOR)
}

fn runtime_presentable_surface_first_role_id(client: &WaylandClient, role: ObjectRole) -> u32 {
    client
        .objects
        .iter()
        .find(|(_, existing)| **existing == role)
        .map(|(id, _)| *id)
        .unwrap_or(0)
}

fn runtime_presentable_surface_first_surface_id(client: &WaylandClient) -> u32 {
    client.surfaces.keys().next().copied().unwrap_or(0)
}

fn runtime_presentable_surface_first_toplevel_id(client: &WaylandClient) -> u32 {
    client.toplevels.keys().next().copied().unwrap_or(0)
}

fn runtime_presentable_surface_configured_serial(client: &WaylandClient) -> u32 {
    client
        .xdg_surfaces
        .values()
        .map(|surface| surface.configured_serial)
        .find(|serial| *serial != 0)
        .unwrap_or(client.last_window_ready_configured_serial)
}

fn runtime_presentable_surface_acked_serial(client: &WaylandClient) -> u32 {
    client
        .xdg_surfaces
        .values()
        .map(|surface| surface.acked_serial)
        .find(|serial| *serial != 0)
        .unwrap_or(client.last_window_ready_acked_serial)
}

fn presentable_surface_thread_state_is_runnable(state: ProcStateV1) -> bool {
    matches!(state, ProcStateV1::Running | ProcStateV1::Runnable)
}

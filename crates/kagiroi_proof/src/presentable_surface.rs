use crate::contract_vm::{ContractExplanation, ContractStep, ContractVerdict, EvidenceContract};

pub const PRESENTABLE_SURFACE_CONTRACT_ID: &str = "wayland.presentable_surface.v1";
pub const PRESENTABLE_SURFACE_CONTRACT_NAME: &str = "Wayland Presentable Surface Contract";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PresentableSurfaceState {
    Empty,
    RuntimeObserved,
    WaylandClientAttached,
    RegistrySeen,
    WlCompositorAdvertised,
    WlCompositorBound,
    WlSurfaceCreated,
    XdgWmBaseAdvertised,
    XdgGlobalQueued,
    XdgGlobalFlushed,
    ClientReadAfterXdgGlobal,
    XdgRegistryBindIntentObserved,
    KernelWriteAfterXdgBindIntent,
    ServerDecodedXdgWmBaseBind,
    XdgWmBaseBound,
    GetXdgSurfaceIntentObserved,
    KernelWriteGetXdgSurface,
    ServerDecodedGetXdgSurface,
    XdgSurfaceCreated,
    GetToplevelIntentObserved,
    KernelWriteGetToplevel,
    ServerDecodedGetToplevel,
    XdgToplevelCreated,
    ConfigureSent,
    ConfigureReadObserved,
    ConfigureDispatchObserved,
    AckConfigureIntentObserved,
    AckConfigureOutboundQueued,
    AckConfigureFlushIntent,
    KernelWriteAckConfigure,
    ServerDecodedAckConfigure,
    AckConfigureSeen,
    CommitAfterAckSeen,
    PresentableSurfaceReady,
    Pass,
    Fail,
    Invalid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentableSurfaceInterface {
    XdgWmBase,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentableSurfaceEvent {
    RuntimeObserved {
        tgid: u32,
        seq: u64,
    },
    WaylandClientAttached {
        client_tag: u64,
        tgid: u32,
        pid_hint: u32,
        endpoint: u64,
        seq: u64,
    },
    RegistrySeen {
        client_tag: u64,
        registry_id: u32,
        seq: u64,
    },
    WlCompositorAdvertised {
        client_tag: u64,
        global_name: u32,
        seq: u64,
    },
    WlCompositorBound {
        client_tag: u64,
        compositor_id: u32,
        seq: u64,
    },
    WlSurfaceCreated {
        client_tag: u64,
        wl_surface_id: u32,
        seq: u64,
    },
    XdgWmBaseAdvertised {
        client_tag: u64,
        global_name: u32,
        seq: u64,
    },
    XdgGlobalQueued {
        client_tag: u64,
        seq: u64,
    },
    XdgGlobalFlushed {
        client_tag: u64,
        endpoint: u64,
        wrote: usize,
        seq: u64,
    },
    ClientReadAfterXdgGlobal {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        read_bytes: usize,
        seq: u64,
    },
    XdgRegistryBindIntentObserved {
        tgid: u32,
        tid: u32,
        new_id: u32,
        interface: PresentableSurfaceInterface,
        seq: u64,
    },
    KernelWriteAfterXdgBindIntent {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        wrote: usize,
        seq: u64,
    },
    ServerDecodedXdgWmBaseBind {
        client_tag: u64,
        xdg_wm_base_id: u32,
        seq: u64,
    },
    GetXdgSurfaceIntentObserved {
        tgid: u32,
        tid: u32,
        wl_surface_id: u32,
        xdg_surface_id: u32,
        seq: u64,
    },
    KernelWriteGetXdgSurface {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        wrote: usize,
        seq: u64,
    },
    ServerDecodedGetXdgSurface {
        client_tag: u64,
        wl_surface_id: u32,
        xdg_surface_id: u32,
        seq: u64,
    },
    XdgSurfaceCreated {
        client_tag: u64,
        xdg_surface_id: u32,
        seq: u64,
    },
    GetToplevelIntentObserved {
        tgid: u32,
        tid: u32,
        xdg_surface_id: u32,
        xdg_toplevel_id: u32,
        seq: u64,
    },
    KernelWriteGetToplevel {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        wrote: usize,
        seq: u64,
    },
    ServerDecodedGetToplevel {
        client_tag: u64,
        xdg_surface_id: u32,
        xdg_toplevel_id: u32,
        seq: u64,
    },
    XdgToplevelCreated {
        client_tag: u64,
        xdg_toplevel_id: u32,
        seq: u64,
    },
    ConfigureSent {
        client_tag: u64,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    ConfigureReadObserved {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    ConfigureDispatchObserved {
        tgid: u32,
        tid: u32,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    AckConfigureIntentObserved {
        tgid: u32,
        tid: u32,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    AckConfigureOutboundQueued {
        tgid: u32,
        tid: u32,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    AckConfigureFlushIntent {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    KernelWriteAckConfigure {
        tgid: u32,
        tid: u32,
        endpoint: u64,
        wrote: usize,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    ServerDecodedAckConfigure {
        client_tag: u64,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    AckConfigureSeen {
        client_tag: u64,
        xdg_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    CommitAfterAckSeen {
        client_tag: u64,
        wl_surface_id: u32,
        serial: u32,
        seq: u64,
    },
    PresentableSurfaceReady {
        client_tag: u64,
        wl_surface_id: u32,
        xdg_surface_id: u32,
        xdg_toplevel_id: u32,
        serial: u32,
        seq: u64,
    },
    FdIdentity {
        tgid: u32,
        tid: u32,
        fd: i32,
        endpoint: u64,
        resource: u64,
        seq: u64,
    },
    WriterCandidateSelected {
        tgid: u32,
        tid: u32,
        seq: u64,
    },
    WriterCandidateStarved {
        tgid: u32,
        tid: u32,
        seq: u64,
    },
    WriterCandidateBlockedOnFutex {
        tgid: u32,
        tid: u32,
        seq: u64,
    },
    WaylandFdPolloutReady {
        tgid: u32,
        tid: u32,
        fd: i32,
        endpoint: u64,
        seq: u64,
    },
    WaylandFdOmittedFromPpoll {
        tgid: u32,
        tid: u32,
        fd: i32,
        endpoint: u64,
        seq: u64,
    },
    KernelReventsMissingForRequestedPollout {
        tgid: u32,
        tid: u32,
        fd: i32,
        endpoint: u64,
        seq: u64,
    },
    TraceLoss {
        lost_events: u32,
        seq: u64,
    },
}

impl PresentableSurfaceEvent {
    pub fn seq(self) -> u64 {
        match self {
            Self::RuntimeObserved { seq, .. }
            | Self::WaylandClientAttached { seq, .. }
            | Self::RegistrySeen { seq, .. }
            | Self::WlCompositorAdvertised { seq, .. }
            | Self::WlCompositorBound { seq, .. }
            | Self::WlSurfaceCreated { seq, .. }
            | Self::XdgWmBaseAdvertised { seq, .. }
            | Self::XdgGlobalQueued { seq, .. }
            | Self::XdgGlobalFlushed { seq, .. }
            | Self::ClientReadAfterXdgGlobal { seq, .. }
            | Self::XdgRegistryBindIntentObserved { seq, .. }
            | Self::KernelWriteAfterXdgBindIntent { seq, .. }
            | Self::ServerDecodedXdgWmBaseBind { seq, .. }
            | Self::GetXdgSurfaceIntentObserved { seq, .. }
            | Self::KernelWriteGetXdgSurface { seq, .. }
            | Self::ServerDecodedGetXdgSurface { seq, .. }
            | Self::XdgSurfaceCreated { seq, .. }
            | Self::GetToplevelIntentObserved { seq, .. }
            | Self::KernelWriteGetToplevel { seq, .. }
            | Self::ServerDecodedGetToplevel { seq, .. }
            | Self::XdgToplevelCreated { seq, .. }
            | Self::ConfigureSent { seq, .. }
            | Self::ConfigureReadObserved { seq, .. }
            | Self::ConfigureDispatchObserved { seq, .. }
            | Self::AckConfigureIntentObserved { seq, .. }
            | Self::AckConfigureOutboundQueued { seq, .. }
            | Self::AckConfigureFlushIntent { seq, .. }
            | Self::KernelWriteAckConfigure { seq, .. }
            | Self::ServerDecodedAckConfigure { seq, .. }
            | Self::AckConfigureSeen { seq, .. }
            | Self::CommitAfterAckSeen { seq, .. }
            | Self::PresentableSurfaceReady { seq, .. }
            | Self::FdIdentity { seq, .. }
            | Self::WriterCandidateSelected { seq, .. }
            | Self::WriterCandidateStarved { seq, .. }
            | Self::WriterCandidateBlockedOnFutex { seq, .. }
            | Self::WaylandFdPolloutReady { seq, .. }
            | Self::WaylandFdOmittedFromPpoll { seq, .. }
            | Self::KernelReventsMissingForRequestedPollout { seq, .. }
            | Self::TraceLoss { seq, .. } => seq,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentableSurfaceStoppedReason {
    None,
    TraceIncomplete,
    RuntimeMissing,
    WaylandClientNotAttached,
    RegistryNotSeen,
    SurfaceCreatedWithoutXdgGlobal,
    XdgGlobalFlushedButClientDidNotRead,
    XdgGlobalReadButNoBindIntent,
    XdgBindIntentButNoKernelWrite,
    XdgBindKernelWriteButNoServerDecode,
    WriterThreadNotScheduled,
    WriterCandidateBlockedOnFutex,
    KernelReventsMissingForRequestedPollout,
    WaylandFdIdentityMismatch,
    XdgBoundButNoGetXdgSurface,
    GetXdgSurfaceIntentButNoKernelWrite,
    GetXdgSurfaceKernelWriteButNoServerDecode,
    XdgSurfaceButNoGetToplevel,
    GetToplevelIntentButNoKernelWrite,
    GetToplevelKernelWriteButNoServerDecode,
    ConfigureSentNoAck,
    AckSeenNoCommit,
    CommitAfterAckNoPresentableSurfaceReady,
    InvariantViolation,
}

impl PresentableSurfaceStoppedReason {
    pub fn code(self) -> &'static str {
        match self {
            Self::None => "not_applicable",
            Self::TraceIncomplete => "PRESENTABLE_SURFACE_INVALID_TRACE_INCOMPLETE",
            Self::RuntimeMissing => "PRESENTABLE_SURFACE_RUNTIME_MISSING",
            Self::WaylandClientNotAttached => "PRESENTABLE_SURFACE_WAYLAND_CLIENT_NOT_ATTACHED",
            Self::RegistryNotSeen => "PRESENTABLE_SURFACE_REGISTRY_NOT_SEEN",
            Self::SurfaceCreatedWithoutXdgGlobal => {
                "PRESENTABLE_SURFACE_CREATED_WITHOUT_XDG_GLOBAL"
            }
            Self::XdgGlobalFlushedButClientDidNotRead => {
                "PRESENTABLE_SURFACE_XDG_GLOBAL_FLUSHED_CLIENT_DID_NOT_READ"
            }
            Self::XdgGlobalReadButNoBindIntent => {
                "PRESENTABLE_SURFACE_XDG_GLOBAL_READ_NO_BIND_INTENT"
            }
            Self::XdgBindIntentButNoKernelWrite => {
                "PRESENTABLE_SURFACE_XDG_BIND_INTENT_NO_KERNEL_WRITE"
            }
            Self::XdgBindKernelWriteButNoServerDecode => {
                "PRESENTABLE_SURFACE_XDG_BIND_KERNEL_WRITE_NO_SERVER_DECODE"
            }
            Self::WriterThreadNotScheduled => "PRESENTABLE_SURFACE_WRITER_THREAD_NOT_SCHEDULED",
            Self::WriterCandidateBlockedOnFutex => {
                "PRESENTABLE_SURFACE_WRITER_CANDIDATE_BLOCKED_ON_FUTEX"
            }
            Self::KernelReventsMissingForRequestedPollout => {
                "PRESENTABLE_SURFACE_KERNEL_REVENTS_MISSING_FOR_REQUESTED_POLLOUT"
            }
            Self::WaylandFdIdentityMismatch => "PRESENTABLE_SURFACE_WAYLAND_FD_IDENTITY_MISMATCH",
            Self::XdgBoundButNoGetXdgSurface => "PRESENTABLE_SURFACE_XDG_BOUND_NO_GET_XDG_SURFACE",
            Self::GetXdgSurfaceIntentButNoKernelWrite => {
                "PRESENTABLE_SURFACE_GET_XDG_SURFACE_INTENT_NO_KERNEL_WRITE"
            }
            Self::GetXdgSurfaceKernelWriteButNoServerDecode => {
                "PRESENTABLE_SURFACE_GET_XDG_SURFACE_KERNEL_WRITE_NO_SERVER_DECODE"
            }
            Self::XdgSurfaceButNoGetToplevel => "PRESENTABLE_SURFACE_XDG_SURFACE_NO_GET_TOPLEVEL",
            Self::GetToplevelIntentButNoKernelWrite => {
                "PRESENTABLE_SURFACE_GET_TOPLEVEL_INTENT_NO_KERNEL_WRITE"
            }
            Self::GetToplevelKernelWriteButNoServerDecode => {
                "PRESENTABLE_SURFACE_GET_TOPLEVEL_KERNEL_WRITE_NO_SERVER_DECODE"
            }
            Self::ConfigureSentNoAck => "PRESENTABLE_SURFACE_CONFIGURE_SENT_NO_ACK",
            Self::AckSeenNoCommit => "PRESENTABLE_SURFACE_ACK_SEEN_NO_COMMIT",
            Self::CommitAfterAckNoPresentableSurfaceReady => {
                "PRESENTABLE_SURFACE_COMMIT_AFTER_ACK_NO_PRESENTABLE_SURFACE_READY"
            }
            Self::InvariantViolation => "PRESENTABLE_SURFACE_INVARIANT_VIOLATION",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentableSurfaceVerdict {
    Pass,
    Fail(PresentableSurfaceStoppedReason),
    Invalid(PresentableSurfaceStoppedReason),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentableSurfaceLane {
    pub contract_id: &'static str,
    pub client_tag: u64,
    pub tgid: u32,
    pub pid_hint: u32,
    pub wayland_endpoint: Option<u64>,
    pub wl_surface_id: Option<u32>,
    pub xdg_wm_base_id: Option<u32>,
    pub xdg_surface_id: Option<u32>,
    pub xdg_toplevel_id: Option<u32>,
    pub configured_serial: Option<u32>,
    pub acked_serial: Option<u32>,
    pub state: PresentableSurfaceState,
    pub last_progress_seq: u64,
    pub no_progress_ticks: u32,
    pub trace_complete: bool,
    pub trace_loss_count: u32,
    pub stopped_reason: Option<PresentableSurfaceStoppedReason>,
    pub wayland_fd_pollout_ready: bool,
    pub wayland_fd_omitted_from_ppoll: bool,
    pub kernel_revents_missing: bool,
    pub wayland_fd_identity_mismatch: bool,
    pub writer_candidate_tid: u32,
    pub writer_candidate_starved: bool,
    pub writer_candidate_blocked_on_futex: bool,
    pub configure_read_observed: bool,
    pub ack_configure_intent_observed: bool,
    pub ack_configure_outbound_queued: bool,
    pub ack_configure_flush_intent: bool,
    pub kernel_write_ack_configure: bool,
    pub server_decoded_ack_configure: bool,
    pub xdg_wm_base_advertised_seen: bool,
    pub xdg_global_queued_seen: bool,
    pub xdg_global_flushed_seen: bool,
    pub xdg_global_flushed_endpoint: u64,
    pub xdg_global_flushed_wrote: usize,
    pub client_read_after_xdg_global_seen: bool,
    pub client_read_after_xdg_global_tgid: u32,
    pub client_read_after_xdg_global_endpoint: u64,
    pub client_read_after_xdg_global_bytes: usize,
}

impl Default for PresentableSurfaceLane {
    fn default() -> Self {
        Self {
            contract_id: PRESENTABLE_SURFACE_CONTRACT_ID,
            client_tag: 0,
            tgid: 0,
            pid_hint: 0,
            wayland_endpoint: None,
            wl_surface_id: None,
            xdg_wm_base_id: None,
            xdg_surface_id: None,
            xdg_toplevel_id: None,
            configured_serial: None,
            acked_serial: None,
            state: PresentableSurfaceState::Empty,
            last_progress_seq: 0,
            no_progress_ticks: 0,
            trace_complete: true,
            trace_loss_count: 0,
            stopped_reason: None,
            wayland_fd_pollout_ready: false,
            wayland_fd_omitted_from_ppoll: false,
            kernel_revents_missing: false,
            wayland_fd_identity_mismatch: false,
            writer_candidate_tid: 0,
            writer_candidate_starved: false,
            writer_candidate_blocked_on_futex: false,
            configure_read_observed: false,
            ack_configure_intent_observed: false,
            ack_configure_outbound_queued: false,
            ack_configure_flush_intent: false,
            kernel_write_ack_configure: false,
            server_decoded_ack_configure: false,
            xdg_wm_base_advertised_seen: false,
            xdg_global_queued_seen: false,
            xdg_global_flushed_seen: false,
            xdg_global_flushed_endpoint: 0,
            xdg_global_flushed_wrote: 0,
            client_read_after_xdg_global_seen: false,
            client_read_after_xdg_global_tgid: 0,
            client_read_after_xdg_global_endpoint: 0,
            client_read_after_xdg_global_bytes: 0,
        }
    }
}

impl PresentableSurfaceLane {
    pub fn observe(&mut self, event: PresentableSurfaceEvent) -> PresentableSurfaceState {
        let old = self.state;
        if let PresentableSurfaceEvent::TraceLoss { lost_events, .. } = event {
            self.trace_complete = false;
            self.trace_loss_count = self.trace_loss_count.saturating_add(lost_events.max(1));
            self.state = PresentableSurfaceState::Invalid;
            self.stopped_reason = Some(PresentableSurfaceStoppedReason::TraceIncomplete);
            self.last_progress_seq = event.seq();
            return self.state;
        }

        self.record_pending_xdg_progress(event);
        let transitioned = self.transition(event);
        let next = self.advance_pending_xdg_progress(transitioned);
        if next > old {
            self.state = next;
            self.no_progress_ticks = 0;
            self.last_progress_seq = event.seq();
        } else {
            self.no_progress_ticks = self.no_progress_ticks.saturating_add(1);
        }
        self.state
    }

    fn record_pending_xdg_progress(&mut self, event: PresentableSurfaceEvent) {
        match event {
            PresentableSurfaceEvent::XdgWmBaseAdvertised { client_tag, .. }
                if client_matches(self, client_tag) =>
            {
                self.xdg_wm_base_advertised_seen = true;
            }
            PresentableSurfaceEvent::XdgGlobalQueued { client_tag, .. }
                if client_matches(self, client_tag) =>
            {
                self.xdg_global_queued_seen = true;
            }
            PresentableSurfaceEvent::XdgGlobalFlushed {
                client_tag,
                endpoint,
                wrote,
                ..
            } if client_matches(self, client_tag)
                && endpoint_matches(self, endpoint)
                && wrote > 0 =>
            {
                self.xdg_global_flushed_seen = true;
                self.xdg_global_flushed_endpoint = endpoint;
                self.xdg_global_flushed_wrote = wrote;
            }
            PresentableSurfaceEvent::ClientReadAfterXdgGlobal {
                tgid,
                endpoint,
                read_bytes,
                ..
            } if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) && read_bytes > 0 => {
                self.client_read_after_xdg_global_seen = true;
                self.client_read_after_xdg_global_tgid = tgid;
                self.client_read_after_xdg_global_endpoint = endpoint;
                self.client_read_after_xdg_global_bytes = read_bytes;
            }
            _ => {}
        }
    }

    fn advance_pending_xdg_progress(
        &self,
        state: PresentableSurfaceState,
    ) -> PresentableSurfaceState {
        let mut next = state;
        if next >= PresentableSurfaceState::WlSurfaceCreated && self.xdg_wm_base_advertised_seen {
            next = next.max(PresentableSurfaceState::XdgWmBaseAdvertised);
        }
        if next >= PresentableSurfaceState::XdgWmBaseAdvertised && self.xdg_global_queued_seen {
            next = next.max(PresentableSurfaceState::XdgGlobalQueued);
        }
        if next >= PresentableSurfaceState::XdgWmBaseAdvertised && self.xdg_global_flushed_seen {
            next = next.max(PresentableSurfaceState::XdgGlobalFlushed);
        }
        if next >= PresentableSurfaceState::XdgGlobalFlushed
            && self.client_read_after_xdg_global_seen
        {
            next = next.max(PresentableSurfaceState::ClientReadAfterXdgGlobal);
        }
        next
    }

    pub fn verdict(&self) -> PresentableSurfaceVerdict {
        if !self.trace_complete
            || self.trace_loss_count > 0
            || self.state == PresentableSurfaceState::Invalid
        {
            return PresentableSurfaceVerdict::Invalid(
                PresentableSurfaceStoppedReason::TraceIncomplete,
            );
        }
        if self.state >= PresentableSurfaceState::PresentableSurfaceReady {
            return PresentableSurfaceVerdict::Pass;
        }
        PresentableSurfaceVerdict::Fail(
            self.stopped_reason
                .unwrap_or_else(|| classify_stopped_lane(self)),
        )
    }

    fn transition(&mut self, event: PresentableSurfaceEvent) -> PresentableSurfaceState {
        use PresentableSurfaceEvent as Ev;
        use PresentableSurfaceState as St;
        match (self.state, event) {
            (St::Empty, Ev::RuntimeObserved { tgid, .. }) => {
                self.tgid = tgid;
                St::RuntimeObserved
            }
            (
                St::Empty | St::RuntimeObserved,
                Ev::WaylandClientAttached {
                    client_tag,
                    tgid,
                    pid_hint,
                    endpoint,
                    ..
                },
            ) => {
                self.client_tag = client_tag;
                self.tgid = tgid;
                self.pid_hint = pid_hint;
                self.wayland_endpoint = Some(endpoint);
                St::WaylandClientAttached
            }
            (St::WaylandClientAttached, Ev::RegistrySeen { client_tag, .. })
                if client_matches(self, client_tag) =>
            {
                St::RegistrySeen
            }
            (St::RegistrySeen, Ev::WlCompositorAdvertised { client_tag, .. })
                if client_matches(self, client_tag) =>
            {
                St::WlCompositorAdvertised
            }
            (St::WlCompositorAdvertised, Ev::WlCompositorBound { client_tag, .. })
                if client_matches(self, client_tag) =>
            {
                St::WlCompositorBound
            }
            (
                St::WlCompositorBound,
                Ev::WlSurfaceCreated {
                    client_tag,
                    wl_surface_id,
                    ..
                },
            ) if client_matches(self, client_tag) && object_id_present(self, wl_surface_id) => {
                self.wl_surface_id = Some(wl_surface_id);
                St::WlSurfaceCreated
            }
            (St::WlSurfaceCreated, Ev::XdgWmBaseAdvertised { client_tag, .. })
                if client_matches(self, client_tag) =>
            {
                St::XdgWmBaseAdvertised
            }
            (St::XdgWmBaseAdvertised, Ev::XdgGlobalQueued { client_tag, .. })
                if client_matches(self, client_tag) =>
            {
                St::XdgGlobalQueued
            }
            (
                St::XdgWmBaseAdvertised | St::XdgGlobalQueued,
                Ev::XdgGlobalFlushed {
                    client_tag,
                    endpoint,
                    wrote,
                    ..
                },
            ) if client_matches(self, client_tag)
                && endpoint_matches(self, endpoint)
                && wrote > 0 =>
            {
                St::XdgGlobalFlushed
            }
            (
                St::XdgGlobalFlushed,
                Ev::ClientReadAfterXdgGlobal {
                    tgid,
                    endpoint,
                    read_bytes,
                    ..
                },
            ) if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) && read_bytes > 0 => {
                St::ClientReadAfterXdgGlobal
            }
            (
                St::ClientReadAfterXdgGlobal,
                Ev::XdgRegistryBindIntentObserved {
                    tgid,
                    new_id,
                    interface: PresentableSurfaceInterface::XdgWmBase,
                    ..
                },
            ) if tgid_matches(self, tgid) && object_id_present(self, new_id) => {
                self.xdg_wm_base_id = Some(new_id);
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::XdgBindIntentButNoKernelWrite);
                St::XdgRegistryBindIntentObserved
            }
            (
                St::XdgRegistryBindIntentObserved,
                Ev::KernelWriteAfterXdgBindIntent {
                    tgid,
                    endpoint,
                    wrote,
                    ..
                },
            ) if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) && wrote > 0 => {
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::XdgBindKernelWriteButNoServerDecode);
                St::KernelWriteAfterXdgBindIntent
            }
            (
                St::KernelWriteAfterXdgBindIntent,
                Ev::ServerDecodedXdgWmBaseBind {
                    client_tag,
                    xdg_wm_base_id,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.xdg_wm_base_id, xdg_wm_base_id) =>
            {
                self.xdg_wm_base_id = Some(xdg_wm_base_id);
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::XdgBoundButNoGetXdgSurface);
                St::XdgWmBaseBound
            }
            (
                St::XdgWmBaseBound,
                Ev::GetXdgSurfaceIntentObserved {
                    tgid,
                    wl_surface_id,
                    xdg_surface_id,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && object_matches(self, self.wl_surface_id, wl_surface_id)
                && object_id_present(self, xdg_surface_id) =>
            {
                self.wl_surface_id = Some(wl_surface_id);
                self.xdg_surface_id = Some(xdg_surface_id);
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::GetXdgSurfaceIntentButNoKernelWrite);
                St::GetXdgSurfaceIntentObserved
            }
            (
                St::GetXdgSurfaceIntentObserved,
                Ev::KernelWriteGetXdgSurface {
                    tgid,
                    endpoint,
                    wrote,
                    ..
                },
            ) if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) && wrote > 0 => {
                self.stopped_reason = Some(
                    PresentableSurfaceStoppedReason::GetXdgSurfaceKernelWriteButNoServerDecode,
                );
                St::KernelWriteGetXdgSurface
            }
            (
                St::KernelWriteGetXdgSurface,
                Ev::ServerDecodedGetXdgSurface {
                    client_tag,
                    wl_surface_id,
                    xdg_surface_id,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.wl_surface_id, wl_surface_id)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.wl_surface_id = Some(wl_surface_id);
                self.xdg_surface_id = Some(xdg_surface_id);
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::XdgSurfaceButNoGetToplevel);
                St::ServerDecodedGetXdgSurface
            }
            (
                St::ServerDecodedGetXdgSurface,
                Ev::XdgSurfaceCreated {
                    client_tag,
                    xdg_surface_id,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::XdgSurfaceButNoGetToplevel);
                St::XdgSurfaceCreated
            }
            (
                St::XdgSurfaceCreated,
                Ev::GetToplevelIntentObserved {
                    tgid,
                    xdg_surface_id,
                    xdg_toplevel_id,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id)
                && object_id_present(self, xdg_toplevel_id) =>
            {
                self.xdg_surface_id = Some(xdg_surface_id);
                self.xdg_toplevel_id = Some(xdg_toplevel_id);
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::GetToplevelIntentButNoKernelWrite);
                St::GetToplevelIntentObserved
            }
            (
                St::GetToplevelIntentObserved,
                Ev::KernelWriteGetToplevel {
                    tgid,
                    endpoint,
                    wrote,
                    ..
                },
            ) if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) && wrote > 0 => {
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::GetToplevelKernelWriteButNoServerDecode);
                St::KernelWriteGetToplevel
            }
            (
                St::KernelWriteGetToplevel,
                Ev::ServerDecodedGetToplevel {
                    client_tag,
                    xdg_surface_id,
                    xdg_toplevel_id,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id)
                && object_matches(self, self.xdg_toplevel_id, xdg_toplevel_id) =>
            {
                self.xdg_surface_id = Some(xdg_surface_id);
                self.xdg_toplevel_id = Some(xdg_toplevel_id);
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::ServerDecodedGetToplevel
            }
            (
                St::ServerDecodedGetToplevel,
                Ev::XdgToplevelCreated {
                    client_tag,
                    xdg_toplevel_id,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.xdg_toplevel_id, xdg_toplevel_id) =>
            {
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::XdgToplevelCreated
            }
            (
                St::XdgToplevelCreated,
                Ev::ConfigureSent {
                    client_tag,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if client_matches(self, client_tag)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id)
                && serial_present(self, serial) =>
            {
                self.configured_serial = Some(serial);
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::ConfigureSent
            }
            (
                St::ConfigureSent,
                Ev::ConfigureReadObserved {
                    tgid,
                    endpoint,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && endpoint_matches(self, endpoint)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.configure_read_observed = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::ConfigureReadObserved
            }
            (
                St::ConfigureReadObserved,
                Ev::ConfigureDispatchObserved {
                    tgid,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::ConfigureDispatchObserved
            }
            (
                St::ConfigureDispatchObserved,
                Ev::AckConfigureIntentObserved {
                    tgid,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.ack_configure_intent_observed = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::AckConfigureIntentObserved
            }
            (
                St::AckConfigureIntentObserved,
                Ev::AckConfigureOutboundQueued {
                    tgid,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.ack_configure_outbound_queued = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::AckConfigureOutboundQueued
            }
            (
                St::AckConfigureOutboundQueued,
                Ev::AckConfigureFlushIntent {
                    tgid,
                    endpoint,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && endpoint_matches(self, endpoint)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.ack_configure_flush_intent = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::AckConfigureFlushIntent
            }
            (
                St::AckConfigureFlushIntent,
                Ev::KernelWriteAckConfigure {
                    tgid,
                    endpoint,
                    wrote,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if tgid_matches(self, tgid)
                && endpoint_matches(self, endpoint)
                && wrote > 0
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.kernel_write_ack_configure = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::KernelWriteAckConfigure
            }
            (
                St::KernelWriteAckConfigure,
                Ev::ServerDecodedAckConfigure {
                    client_tag,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if client_matches(self, client_tag)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.server_decoded_ack_configure = true;
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::ConfigureSentNoAck);
                St::ServerDecodedAckConfigure
            }
            (
                St::ServerDecodedAckConfigure,
                Ev::AckConfigureSeen {
                    client_tag,
                    xdg_surface_id,
                    serial,
                    ..
                },
            ) if client_matches(self, client_tag)
                && serial_matches_lane(self, self.configured_serial, serial)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id) =>
            {
                self.acked_serial = Some(serial);
                self.stopped_reason = Some(PresentableSurfaceStoppedReason::AckSeenNoCommit);
                St::AckConfigureSeen
            }
            (
                St::AckConfigureSeen,
                Ev::CommitAfterAckSeen {
                    client_tag,
                    wl_surface_id,
                    serial,
                    ..
                },
            ) if client_matches(self, client_tag)
                && serial_matches_lane(self, self.acked_serial, serial)
                && object_matches(self, self.wl_surface_id, wl_surface_id) =>
            {
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::CommitAfterAckNoPresentableSurfaceReady);
                St::CommitAfterAckSeen
            }
            (
                St::CommitAfterAckSeen,
                Ev::PresentableSurfaceReady {
                    client_tag,
                    wl_surface_id,
                    xdg_surface_id,
                    xdg_toplevel_id,
                    serial,
                    ..
                },
            ) if client_matches(self, client_tag)
                && serial_matches_lane(self, self.acked_serial, serial)
                && object_matches(self, self.wl_surface_id, wl_surface_id)
                && object_matches(self, self.xdg_surface_id, xdg_surface_id)
                && object_matches(self, self.xdg_toplevel_id, xdg_toplevel_id) =>
            {
                self.stopped_reason = None;
                St::PresentableSurfaceReady
            }
            (_, Ev::WaylandFdPolloutReady { tgid, endpoint, .. })
                if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) =>
            {
                self.wayland_fd_pollout_ready = true;
                self.state
            }
            (_, Ev::WaylandFdOmittedFromPpoll { tgid, endpoint, .. })
                if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) =>
            {
                self.wayland_fd_pollout_ready = true;
                self.wayland_fd_omitted_from_ppoll = true;
                self.state
            }
            (_, Ev::KernelReventsMissingForRequestedPollout { tgid, endpoint, .. })
                if tgid_matches(self, tgid) && endpoint_matches(self, endpoint) =>
            {
                self.kernel_revents_missing = true;
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::KernelReventsMissingForRequestedPollout);
                self.state
            }
            (_, Ev::FdIdentity { tgid, endpoint, .. })
                if tgid_matches(self, tgid) && !endpoint_matches(self, endpoint) =>
            {
                self.wayland_fd_identity_mismatch = true;
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::WaylandFdIdentityMismatch);
                self.state
            }
            (_, Ev::WriterCandidateSelected { tgid, tid, .. }) if tgid_matches(self, tgid) => {
                self.writer_candidate_tid = tid;
                self.writer_candidate_starved = false;
                self.state
            }
            (_, Ev::WriterCandidateStarved { tgid, tid, .. }) if tgid_matches(self, tgid) => {
                self.writer_candidate_tid = tid;
                self.writer_candidate_starved = true;
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::WriterThreadNotScheduled);
                self.state
            }
            (_, Ev::WriterCandidateBlockedOnFutex { tgid, tid, .. })
                if tgid_matches(self, tgid) =>
            {
                self.writer_candidate_tid = tid;
                self.writer_candidate_blocked_on_futex = true;
                self.stopped_reason =
                    Some(PresentableSurfaceStoppedReason::WriterCandidateBlockedOnFutex);
                self.state
            }
            _ => self.state,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentableSurfaceContract {
    lane: PresentableSurfaceLane,
}

impl PresentableSurfaceContract {
    pub fn new() -> Self {
        Self::default()
    }
}

impl EvidenceContract for PresentableSurfaceContract {
    type Event = PresentableSurfaceEvent;
    type State = PresentableSurfaceState;
    type Reason = PresentableSurfaceStoppedReason;

    fn state(&self) -> Self::State {
        self.lane.state
    }

    fn observe(&mut self, event: Self::Event) -> ContractStep<Self::State, Self::Reason> {
        let old_state = self.lane.state;
        let new_state = self.lane.observe(event);
        ContractStep {
            old_state,
            new_state,
            verdict: contract_verdict(self.lane.verdict()),
        }
    }

    fn verdict(&self) -> ContractVerdict<Self::Reason> {
        contract_verdict(self.lane.verdict())
    }

    fn explain(&self) -> ContractExplanation<Self::Reason> {
        let verdict = self.verdict();
        ContractExplanation {
            contract_id: PRESENTABLE_SURFACE_CONTRACT_ID,
            contract_name: PRESENTABLE_SURFACE_CONTRACT_NAME,
            state: presentable_surface_state_name(self.lane.state),
            verdict,
            reason_code: presentable_surface_verdict_reason_code(verdict),
        }
    }
}

fn contract_verdict(
    verdict: PresentableSurfaceVerdict,
) -> ContractVerdict<PresentableSurfaceStoppedReason> {
    match verdict {
        PresentableSurfaceVerdict::Pass => ContractVerdict::Pass,
        PresentableSurfaceVerdict::Fail(reason) => ContractVerdict::Fail(reason),
        PresentableSurfaceVerdict::Invalid(reason) => ContractVerdict::Invalid(reason),
    }
}

fn classify_stopped_lane(lane: &PresentableSurfaceLane) -> PresentableSurfaceStoppedReason {
    match lane.state {
        PresentableSurfaceState::Empty => PresentableSurfaceStoppedReason::RuntimeMissing,
        PresentableSurfaceState::RuntimeObserved => {
            PresentableSurfaceStoppedReason::WaylandClientNotAttached
        }
        PresentableSurfaceState::WaylandClientAttached => {
            PresentableSurfaceStoppedReason::RegistryNotSeen
        }
        PresentableSurfaceState::WlSurfaceCreated => {
            PresentableSurfaceStoppedReason::SurfaceCreatedWithoutXdgGlobal
        }
        PresentableSurfaceState::XdgGlobalFlushed => {
            PresentableSurfaceStoppedReason::XdgGlobalFlushedButClientDidNotRead
        }
        PresentableSurfaceState::ClientReadAfterXdgGlobal => {
            PresentableSurfaceStoppedReason::XdgGlobalReadButNoBindIntent
        }
        PresentableSurfaceState::XdgRegistryBindIntentObserved => {
            if lane.wayland_fd_identity_mismatch {
                PresentableSurfaceStoppedReason::WaylandFdIdentityMismatch
            } else if lane.kernel_revents_missing {
                PresentableSurfaceStoppedReason::KernelReventsMissingForRequestedPollout
            } else if lane.writer_candidate_blocked_on_futex {
                PresentableSurfaceStoppedReason::WriterCandidateBlockedOnFutex
            } else if lane.writer_candidate_starved {
                PresentableSurfaceStoppedReason::WriterThreadNotScheduled
            } else {
                PresentableSurfaceStoppedReason::XdgBindIntentButNoKernelWrite
            }
        }
        PresentableSurfaceState::KernelWriteAfterXdgBindIntent => {
            PresentableSurfaceStoppedReason::XdgBindKernelWriteButNoServerDecode
        }
        PresentableSurfaceState::XdgWmBaseBound => {
            PresentableSurfaceStoppedReason::XdgBoundButNoGetXdgSurface
        }
        PresentableSurfaceState::GetXdgSurfaceIntentObserved => {
            PresentableSurfaceStoppedReason::GetXdgSurfaceIntentButNoKernelWrite
        }
        PresentableSurfaceState::KernelWriteGetXdgSurface => {
            PresentableSurfaceStoppedReason::GetXdgSurfaceKernelWriteButNoServerDecode
        }
        PresentableSurfaceState::ServerDecodedGetXdgSurface => {
            PresentableSurfaceStoppedReason::XdgSurfaceButNoGetToplevel
        }
        PresentableSurfaceState::XdgSurfaceCreated => {
            PresentableSurfaceStoppedReason::XdgSurfaceButNoGetToplevel
        }
        PresentableSurfaceState::GetToplevelIntentObserved => {
            PresentableSurfaceStoppedReason::GetToplevelIntentButNoKernelWrite
        }
        PresentableSurfaceState::KernelWriteGetToplevel => {
            PresentableSurfaceStoppedReason::GetToplevelKernelWriteButNoServerDecode
        }
        PresentableSurfaceState::ServerDecodedGetToplevel => {
            PresentableSurfaceStoppedReason::ConfigureSentNoAck
        }
        PresentableSurfaceState::XdgToplevelCreated
        | PresentableSurfaceState::ConfigureSent
        | PresentableSurfaceState::ConfigureReadObserved
        | PresentableSurfaceState::ConfigureDispatchObserved
        | PresentableSurfaceState::AckConfigureIntentObserved
        | PresentableSurfaceState::AckConfigureOutboundQueued
        | PresentableSurfaceState::AckConfigureFlushIntent
        | PresentableSurfaceState::KernelWriteAckConfigure
        | PresentableSurfaceState::ServerDecodedAckConfigure => {
            PresentableSurfaceStoppedReason::ConfigureSentNoAck
        }
        PresentableSurfaceState::AckConfigureSeen => {
            PresentableSurfaceStoppedReason::AckSeenNoCommit
        }
        PresentableSurfaceState::CommitAfterAckSeen => {
            PresentableSurfaceStoppedReason::CommitAfterAckNoPresentableSurfaceReady
        }
        PresentableSurfaceState::Invalid => PresentableSurfaceStoppedReason::TraceIncomplete,
        _ => PresentableSurfaceStoppedReason::InvariantViolation,
    }
}

fn presentable_surface_verdict_reason_code(
    verdict: ContractVerdict<PresentableSurfaceStoppedReason>,
) -> &'static str {
    match verdict {
        ContractVerdict::Pass => PresentableSurfaceStoppedReason::None.code(),
        ContractVerdict::Fail(reason) | ContractVerdict::Invalid(reason) => reason.code(),
    }
}

fn presentable_surface_state_name(state: PresentableSurfaceState) -> &'static str {
    match state {
        PresentableSurfaceState::Empty => "Empty",
        PresentableSurfaceState::RuntimeObserved => "RuntimeObserved",
        PresentableSurfaceState::WaylandClientAttached => "WaylandClientAttached",
        PresentableSurfaceState::RegistrySeen => "RegistrySeen",
        PresentableSurfaceState::WlCompositorAdvertised => "WlCompositorAdvertised",
        PresentableSurfaceState::WlCompositorBound => "WlCompositorBound",
        PresentableSurfaceState::WlSurfaceCreated => "WlSurfaceCreated",
        PresentableSurfaceState::XdgWmBaseAdvertised => "XdgWmBaseAdvertised",
        PresentableSurfaceState::XdgGlobalQueued => "XdgGlobalQueued",
        PresentableSurfaceState::XdgGlobalFlushed => "XdgGlobalFlushed",
        PresentableSurfaceState::ClientReadAfterXdgGlobal => "ClientReadAfterXdgGlobal",
        PresentableSurfaceState::XdgRegistryBindIntentObserved => "XdgRegistryBindIntentObserved",
        PresentableSurfaceState::KernelWriteAfterXdgBindIntent => "KernelWriteAfterXdgBindIntent",
        PresentableSurfaceState::ServerDecodedXdgWmBaseBind => "ServerDecodedXdgWmBaseBind",
        PresentableSurfaceState::XdgWmBaseBound => "XdgWmBaseBound",
        PresentableSurfaceState::GetXdgSurfaceIntentObserved => "GetXdgSurfaceIntentObserved",
        PresentableSurfaceState::KernelWriteGetXdgSurface => "KernelWriteGetXdgSurface",
        PresentableSurfaceState::ServerDecodedGetXdgSurface => "ServerDecodedGetXdgSurface",
        PresentableSurfaceState::XdgSurfaceCreated => "XdgSurfaceCreated",
        PresentableSurfaceState::GetToplevelIntentObserved => "GetToplevelIntentObserved",
        PresentableSurfaceState::KernelWriteGetToplevel => "KernelWriteGetToplevel",
        PresentableSurfaceState::ServerDecodedGetToplevel => "ServerDecodedGetToplevel",
        PresentableSurfaceState::XdgToplevelCreated => "XdgToplevelCreated",
        PresentableSurfaceState::ConfigureSent => "ConfigureSent",
        PresentableSurfaceState::ConfigureReadObserved => "ConfigureReadObserved",
        PresentableSurfaceState::ConfigureDispatchObserved => "ConfigureDispatchObserved",
        PresentableSurfaceState::AckConfigureIntentObserved => "AckConfigureIntentObserved",
        PresentableSurfaceState::AckConfigureOutboundQueued => "AckConfigureOutboundQueued",
        PresentableSurfaceState::AckConfigureFlushIntent => "AckConfigureFlushIntent",
        PresentableSurfaceState::KernelWriteAckConfigure => "KernelWriteAckConfigure",
        PresentableSurfaceState::ServerDecodedAckConfigure => "ServerDecodedAckConfigure",
        PresentableSurfaceState::AckConfigureSeen => "AckConfigureSeen",
        PresentableSurfaceState::CommitAfterAckSeen => "CommitAfterAckSeen",
        PresentableSurfaceState::PresentableSurfaceReady => "PresentableSurfaceReady",
        PresentableSurfaceState::Pass => "Pass",
        PresentableSurfaceState::Fail => "Fail",
        PresentableSurfaceState::Invalid => "Invalid",
    }
}

fn client_matches(lane: &PresentableSurfaceLane, client_tag: u64) -> bool {
    lane.client_tag != 0 && client_tag != 0 && lane.client_tag == client_tag
}

fn endpoint_matches(lane: &PresentableSurfaceLane, endpoint: u64) -> bool {
    endpoint != 0 && lane.wayland_endpoint == Some(endpoint)
}

fn tgid_matches(lane: &PresentableSurfaceLane, tgid: u32) -> bool {
    lane.tgid != 0 && tgid != 0 && lane.tgid == tgid
}

fn object_id_present(_lane: &PresentableSurfaceLane, id: u32) -> bool {
    id != 0
}

fn object_matches(_lane: &PresentableSurfaceLane, expected: Option<u32>, actual: u32) -> bool {
    actual != 0 && expected == Some(actual)
}

fn serial_present(_lane: &PresentableSurfaceLane, serial: u32) -> bool {
    serial != 0
}

fn serial_matches_lane(_lane: &PresentableSurfaceLane, expected: Option<u32>, actual: u32) -> bool {
    actual != 0 && expected == Some(actual)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lane_after_xdg_global_flush() -> PresentableSurfaceLane {
        let mut lane = PresentableSurfaceLane::default();
        for event in [
            PresentableSurfaceEvent::WaylandClientAttached {
                client_tag: 7,
                tgid: 4102,
                pid_hint: 4102,
                endpoint: 0xabc,
                seq: 1,
            },
            PresentableSurfaceEvent::RegistrySeen {
                client_tag: 7,
                registry_id: 1,
                seq: 2,
            },
            PresentableSurfaceEvent::WlCompositorAdvertised {
                client_tag: 7,
                global_name: 2,
                seq: 3,
            },
            PresentableSurfaceEvent::WlCompositorBound {
                client_tag: 7,
                compositor_id: 3,
                seq: 4,
            },
            PresentableSurfaceEvent::WlSurfaceCreated {
                client_tag: 7,
                wl_surface_id: 10,
                seq: 5,
            },
            PresentableSurfaceEvent::XdgWmBaseAdvertised {
                client_tag: 7,
                global_name: 4,
                seq: 6,
            },
            PresentableSurfaceEvent::XdgGlobalQueued {
                client_tag: 7,
                seq: 7,
            },
            PresentableSurfaceEvent::XdgGlobalFlushed {
                client_tag: 7,
                endpoint: 0xabc,
                wrote: 24,
                seq: 8,
            },
        ] {
            lane.observe(event);
        }
        lane
    }

    fn lane_after_configure_sent() -> PresentableSurfaceLane {
        let mut lane = lane_after_xdg_global_flush();
        for event in [
            PresentableSurfaceEvent::ClientReadAfterXdgGlobal {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                read_bytes: 16,
                seq: 9,
            },
            PresentableSurfaceEvent::XdgRegistryBindIntentObserved {
                tgid: 4102,
                tid: 4106,
                new_id: 31,
                interface: PresentableSurfaceInterface::XdgWmBase,
                seq: 10,
            },
            PresentableSurfaceEvent::KernelWriteAfterXdgBindIntent {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 11,
            },
            PresentableSurfaceEvent::ServerDecodedXdgWmBaseBind {
                client_tag: 7,
                xdg_wm_base_id: 31,
                seq: 12,
            },
            PresentableSurfaceEvent::GetXdgSurfaceIntentObserved {
                tgid: 4102,
                tid: 4106,
                wl_surface_id: 10,
                xdg_surface_id: 32,
                seq: 13,
            },
            PresentableSurfaceEvent::KernelWriteGetXdgSurface {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 14,
            },
            PresentableSurfaceEvent::ServerDecodedGetXdgSurface {
                client_tag: 7,
                wl_surface_id: 10,
                xdg_surface_id: 32,
                seq: 15,
            },
            PresentableSurfaceEvent::XdgSurfaceCreated {
                client_tag: 7,
                xdg_surface_id: 32,
                seq: 16,
            },
            PresentableSurfaceEvent::GetToplevelIntentObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                xdg_toplevel_id: 33,
                seq: 17,
            },
            PresentableSurfaceEvent::KernelWriteGetToplevel {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 18,
            },
            PresentableSurfaceEvent::ServerDecodedGetToplevel {
                client_tag: 7,
                xdg_surface_id: 32,
                xdg_toplevel_id: 33,
                seq: 19,
            },
            PresentableSurfaceEvent::XdgToplevelCreated {
                client_tag: 7,
                xdg_toplevel_id: 33,
                seq: 20,
            },
            PresentableSurfaceEvent::ConfigureSent {
                client_tag: 7,
                xdg_surface_id: 32,
                serial: 100,
                seq: 21,
            },
        ] {
            lane.observe(event);
        }
        lane
    }

    #[test]
    fn presentable_surface_full_protocol_chain_reaches_presentable_surface_ready() {
        let mut lane = lane_after_xdg_global_flush();
        for event in [
            PresentableSurfaceEvent::ClientReadAfterXdgGlobal {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                read_bytes: 16,
                seq: 9,
            },
            PresentableSurfaceEvent::XdgRegistryBindIntentObserved {
                tgid: 4102,
                tid: 4106,
                new_id: 31,
                interface: PresentableSurfaceInterface::XdgWmBase,
                seq: 10,
            },
            PresentableSurfaceEvent::KernelWriteAfterXdgBindIntent {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 11,
            },
            PresentableSurfaceEvent::ServerDecodedXdgWmBaseBind {
                client_tag: 7,
                xdg_wm_base_id: 31,
                seq: 12,
            },
            PresentableSurfaceEvent::GetXdgSurfaceIntentObserved {
                tgid: 4102,
                tid: 4106,
                wl_surface_id: 10,
                xdg_surface_id: 32,
                seq: 13,
            },
            PresentableSurfaceEvent::KernelWriteGetXdgSurface {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 14,
            },
            PresentableSurfaceEvent::ServerDecodedGetXdgSurface {
                client_tag: 7,
                wl_surface_id: 10,
                xdg_surface_id: 32,
                seq: 15,
            },
            PresentableSurfaceEvent::XdgSurfaceCreated {
                client_tag: 7,
                xdg_surface_id: 32,
                seq: 16,
            },
            PresentableSurfaceEvent::GetToplevelIntentObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                xdg_toplevel_id: 33,
                seq: 17,
            },
            PresentableSurfaceEvent::KernelWriteGetToplevel {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                seq: 18,
            },
            PresentableSurfaceEvent::ServerDecodedGetToplevel {
                client_tag: 7,
                xdg_surface_id: 32,
                xdg_toplevel_id: 33,
                seq: 19,
            },
            PresentableSurfaceEvent::XdgToplevelCreated {
                client_tag: 7,
                xdg_toplevel_id: 33,
                seq: 20,
            },
            PresentableSurfaceEvent::ConfigureSent {
                client_tag: 7,
                xdg_surface_id: 32,
                serial: 100,
                seq: 21,
            },
            PresentableSurfaceEvent::ConfigureReadObserved {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                xdg_surface_id: 32,
                serial: 100,
                seq: 22,
            },
            PresentableSurfaceEvent::ConfigureDispatchObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 23,
            },
            PresentableSurfaceEvent::AckConfigureIntentObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 24,
            },
            PresentableSurfaceEvent::AckConfigureOutboundQueued {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 25,
            },
            PresentableSurfaceEvent::AckConfigureFlushIntent {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                xdg_surface_id: 32,
                serial: 100,
                seq: 26,
            },
            PresentableSurfaceEvent::KernelWriteAckConfigure {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                wrote: 12,
                xdg_surface_id: 32,
                serial: 100,
                seq: 27,
            },
            PresentableSurfaceEvent::ServerDecodedAckConfigure {
                client_tag: 7,
                xdg_surface_id: 32,
                serial: 100,
                seq: 28,
            },
            PresentableSurfaceEvent::AckConfigureSeen {
                client_tag: 7,
                xdg_surface_id: 32,
                serial: 100,
                seq: 29,
            },
            PresentableSurfaceEvent::CommitAfterAckSeen {
                client_tag: 7,
                wl_surface_id: 10,
                serial: 100,
                seq: 30,
            },
            PresentableSurfaceEvent::PresentableSurfaceReady {
                client_tag: 7,
                wl_surface_id: 10,
                xdg_surface_id: 32,
                xdg_toplevel_id: 33,
                serial: 100,
                seq: 31,
            },
        ] {
            lane.observe(event);
        }

        assert_eq!(lane.state, PresentableSurfaceState::PresentableSurfaceReady);
        assert_eq!(lane.verdict(), PresentableSurfaceVerdict::Pass);
    }

    #[test]
    fn presentable_surface_wl_surface_created_is_not_presentable_surface_ready() {
        let mut lane = PresentableSurfaceLane::default();
        for event in [
            PresentableSurfaceEvent::WaylandClientAttached {
                client_tag: 1,
                tgid: 4102,
                pid_hint: 4102,
                endpoint: 0xabc,
                seq: 1,
            },
            PresentableSurfaceEvent::RegistrySeen {
                client_tag: 1,
                registry_id: 1,
                seq: 2,
            },
            PresentableSurfaceEvent::WlCompositorAdvertised {
                client_tag: 1,
                global_name: 2,
                seq: 3,
            },
            PresentableSurfaceEvent::WlCompositorBound {
                client_tag: 1,
                compositor_id: 3,
                seq: 4,
            },
            PresentableSurfaceEvent::WlSurfaceCreated {
                client_tag: 1,
                wl_surface_id: 10,
                seq: 5,
            },
        ] {
            lane.observe(event);
        }

        assert_eq!(lane.state, PresentableSurfaceState::WlSurfaceCreated);
        assert!(lane.state < PresentableSurfaceState::PresentableSurfaceReady);
        assert_eq!(
            lane.verdict(),
            PresentableSurfaceVerdict::Fail(
                PresentableSurfaceStoppedReason::SurfaceCreatedWithoutXdgGlobal
            )
        );
    }

    #[test]
    fn presentable_surface_trace_loss_between_xdg_global_and_ready_invalidates_contract() {
        let mut lane = lane_after_xdg_global_flush();
        lane.observe(PresentableSurfaceEvent::TraceLoss {
            lost_events: 1,
            seq: 200,
        });

        assert_eq!(
            lane.verdict(),
            PresentableSurfaceVerdict::Invalid(PresentableSurfaceStoppedReason::TraceIncomplete)
        );
        assert_eq!(lane.state, PresentableSurfaceState::Invalid);
    }

    #[test]
    fn pollout_ready_omitted_wayland_fd_is_secondary_reason_only() {
        let mut lane = lane_after_xdg_global_flush();
        lane.observe(PresentableSurfaceEvent::ClientReadAfterXdgGlobal {
            tgid: 4102,
            tid: 4106,
            endpoint: 0xabc,
            read_bytes: 16,
            seq: 9,
        });
        lane.observe(PresentableSurfaceEvent::XdgRegistryBindIntentObserved {
            tgid: 4102,
            tid: 4106,
            new_id: 31,
            interface: PresentableSurfaceInterface::XdgWmBase,
            seq: 10,
        });
        lane.observe(PresentableSurfaceEvent::WaylandFdPolloutReady {
            tgid: 4102,
            tid: 4106,
            fd: 77,
            endpoint: 0xabc,
            seq: 11,
        });
        lane.observe(PresentableSurfaceEvent::WaylandFdOmittedFromPpoll {
            tgid: 4102,
            tid: 4106,
            fd: 77,
            endpoint: 0xabc,
            seq: 12,
        });

        assert!(lane.wayland_fd_pollout_ready);
        assert!(lane.wayland_fd_omitted_from_ppoll);
        assert_eq!(
            lane.verdict(),
            PresentableSurfaceVerdict::Fail(
                PresentableSurfaceStoppedReason::XdgBindIntentButNoKernelWrite
            )
        );
    }

    #[test]
    fn configure_read_without_ack_intent_reports_ack_intent_missing() {
        let mut lane = lane_after_configure_sent();
        lane.observe(PresentableSurfaceEvent::ConfigureReadObserved {
            tgid: 4102,
            tid: 4106,
            endpoint: 0xabc,
            xdg_surface_id: 32,
            serial: 100,
            seq: 22,
        });
        lane.observe(PresentableSurfaceEvent::ConfigureDispatchObserved {
            tgid: 4102,
            tid: 4106,
            xdg_surface_id: 32,
            serial: 100,
            seq: 23,
        });

        assert_eq!(
            lane.state,
            PresentableSurfaceState::ConfigureDispatchObserved
        );
        assert!(lane.configure_read_observed);
        assert!(!lane.ack_configure_intent_observed);
        assert_eq!(
            lane.verdict(),
            PresentableSurfaceVerdict::Fail(PresentableSurfaceStoppedReason::ConfigureSentNoAck)
        );
    }

    #[test]
    fn ack_intent_without_kernel_write_reports_ack_kernel_write_missing() {
        let mut lane = lane_after_configure_sent();
        for event in [
            PresentableSurfaceEvent::ConfigureReadObserved {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                xdg_surface_id: 32,
                serial: 100,
                seq: 22,
            },
            PresentableSurfaceEvent::ConfigureDispatchObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 23,
            },
            PresentableSurfaceEvent::AckConfigureIntentObserved {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 24,
            },
            PresentableSurfaceEvent::AckConfigureOutboundQueued {
                tgid: 4102,
                tid: 4106,
                xdg_surface_id: 32,
                serial: 100,
                seq: 25,
            },
            PresentableSurfaceEvent::AckConfigureFlushIntent {
                tgid: 4102,
                tid: 4106,
                endpoint: 0xabc,
                xdg_surface_id: 32,
                serial: 100,
                seq: 26,
            },
        ] {
            lane.observe(event);
        }

        assert_eq!(lane.state, PresentableSurfaceState::AckConfigureFlushIntent);
        assert!(lane.ack_configure_outbound_queued);
        assert!(lane.ack_configure_flush_intent);
        assert!(!lane.kernel_write_ack_configure);
        assert_eq!(
            lane.verdict(),
            PresentableSurfaceVerdict::Fail(PresentableSurfaceStoppedReason::ConfigureSentNoAck)
        );
    }
}

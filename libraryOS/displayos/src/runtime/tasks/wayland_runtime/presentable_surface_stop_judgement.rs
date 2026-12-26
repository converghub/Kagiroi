//! Pure runtime-stop judgement of one presentable-surface lane.
//!
//! The guest oracle builds `RuntimePresentableSurfaceStopReport` through
//! `presentable_surface_stop_judgement`, and the host harness
//! `tests/presentable_surface_stop_judgement_tests.rs` includes this same file.
//! Nothing here reads a Wayland client, the runtime event ring, threads or the
//! scheduler: a host result covers this judgement over the given states and
//! counters only, never guest materialization, delivery or live acceptance.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PresentableSurfaceRuntimeLaneState {
    #[default]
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
    Invalid,
}

pub(super) const PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER: &str =
    "PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_USED";
pub(super) const PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG_BLOCKER: &str =
    "PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG";
pub(super) const PRESENTABLE_SURFACE_XDG_GLOBAL_READ_NO_BIND_INTENT: &str =
    "PRESENTABLE_SURFACE_XDG_GLOBAL_READ_NO_BIND_INTENT";

impl PresentableSurfaceRuntimeLaneState {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::RuntimeObserved => "runtime_observed",
            Self::WaylandClientAttached => "wayland_client_attached",
            Self::RegistrySeen => "registry_seen",
            Self::WlCompositorAdvertised => "wl_compositor_advertised",
            Self::WlCompositorBound => "wl_compositor_bound",
            Self::WlSurfaceCreated => "wl_surface_created",
            Self::XdgWmBaseAdvertised => "xdg_wm_base_advertised",
            Self::XdgGlobalQueued => "xdg_global_queued",
            Self::XdgGlobalFlushed => "xdg_global_flushed",
            Self::ClientReadAfterXdgGlobal => "client_read_after_xdg_global",
            Self::XdgRegistryBindIntentObserved => "xdg_registry_bind_intent_observed",
            Self::KernelWriteAfterXdgBindIntent => "kernel_write_after_xdg_bind_intent",
            Self::ServerDecodedXdgWmBaseBind => "server_decoded_xdg_wm_base_bind",
            Self::XdgWmBaseBound => "xdg_wm_base_bound",
            Self::GetXdgSurfaceIntentObserved => "get_xdg_surface_intent_observed",
            Self::KernelWriteGetXdgSurface => "kernel_write_get_xdg_surface",
            Self::ServerDecodedGetXdgSurface => "server_decoded_get_xdg_surface",
            Self::XdgSurfaceCreated => "xdg_surface_created",
            Self::GetToplevelIntentObserved => "get_toplevel_intent_observed",
            Self::KernelWriteGetToplevel => "kernel_write_get_toplevel",
            Self::ServerDecodedGetToplevel => "server_decoded_get_toplevel",
            Self::XdgToplevelCreated => "xdg_toplevel_created",
            Self::ConfigureSent => "configure_sent",
            Self::ConfigureReadObserved => "configure_read_observed",
            Self::ConfigureDispatchObserved => "configure_dispatch_observed",
            Self::AckConfigureIntentObserved => "ack_configure_intent_observed",
            Self::AckConfigureOutboundQueued => "ack_configure_outbound_queued",
            Self::AckConfigureFlushIntent => "ack_configure_flush_intent",
            Self::KernelWriteAckConfigure => "kernel_write_ack_configure",
            Self::ServerDecodedAckConfigure => "server_decoded_ack_configure",
            Self::AckConfigureSeen => "ack_configure_seen",
            Self::CommitAfterAckSeen => "commit_after_ack_seen",
            Self::PresentableSurfaceReady => "presentable_surface_ready",
            Self::Invalid => "invalid",
        }
    }

    pub(super) const fn code(self) -> u16 {
        match self {
            Self::Empty => 0,
            Self::RuntimeObserved => 1,
            Self::WaylandClientAttached => 2,
            Self::RegistrySeen => 3,
            Self::WlCompositorAdvertised => 4,
            Self::WlCompositorBound => 5,
            Self::WlSurfaceCreated => 6,
            Self::XdgWmBaseAdvertised => 7,
            Self::XdgGlobalQueued => 8,
            Self::XdgGlobalFlushed => 9,
            Self::ClientReadAfterXdgGlobal => 10,
            Self::XdgRegistryBindIntentObserved => 11,
            Self::KernelWriteAfterXdgBindIntent => 12,
            Self::ServerDecodedXdgWmBaseBind => 13,
            Self::XdgWmBaseBound => 14,
            Self::GetXdgSurfaceIntentObserved => 15,
            Self::KernelWriteGetXdgSurface => 16,
            Self::ServerDecodedGetXdgSurface => 17,
            Self::XdgSurfaceCreated => 18,
            Self::GetToplevelIntentObserved => 19,
            Self::KernelWriteGetToplevel => 20,
            Self::ServerDecodedGetToplevel => 21,
            Self::XdgToplevelCreated => 22,
            Self::ConfigureSent => 23,
            Self::ConfigureReadObserved => 24,
            Self::ConfigureDispatchObserved => 25,
            Self::AckConfigureIntentObserved => 26,
            Self::AckConfigureOutboundQueued => 27,
            Self::AckConfigureFlushIntent => 28,
            Self::KernelWriteAckConfigure => 29,
            Self::ServerDecodedAckConfigure => 30,
            Self::AckConfigureSeen => 31,
            Self::CommitAfterAckSeen => 32,
            Self::PresentableSurfaceReady => 33,
            Self::Invalid => u16::MAX,
        }
    }

    pub(super) const fn missing_transition(self) -> &'static str {
        match self {
            Self::XdgGlobalFlushed => "ClientReadAfterXdgGlobal",
            Self::ClientReadAfterXdgGlobal => "XdgRegistryBindIntentObserved",
            Self::XdgRegistryBindIntentObserved => "KernelWriteAfterXdgBindIntent",
            Self::XdgWmBaseBound => "GetXdgSurfaceIntentObserved",
            Self::GetXdgSurfaceIntentObserved => "KernelWriteGetXdgSurface",
            Self::XdgSurfaceCreated => "GetToplevelIntentObserved",
            Self::GetToplevelIntentObserved => "KernelWriteGetToplevel",
            Self::ConfigureSent => "ConfigureReadObserved",
            Self::ConfigureReadObserved => "ConfigureDispatchObserved",
            Self::ConfigureDispatchObserved => "AckConfigureIntentObserved",
            Self::AckConfigureIntentObserved => "AckConfigureOutboundQueued",
            Self::AckConfigureOutboundQueued => "AckConfigureFlushIntent",
            Self::AckConfigureFlushIntent => "KernelWriteAckConfigure",
            Self::KernelWriteAckConfigure => "ServerDecodedAckConfigure",
            Self::ServerDecodedAckConfigure => "AckConfigureSeen",
            Self::AckConfigureSeen => "CommitAfterAckSeen",
            Self::CommitAfterAckSeen | Self::PresentableSurfaceReady => "not_applicable",
            _ => "PresentableSurfaceRuntimeProgress",
        }
    }

    pub(super) const fn primary_stop_reason(self) -> &'static str {
        match self {
            Self::XdgGlobalFlushed => "PRESENTABLE_SURFACE_XDG_GLOBAL_FLUSHED_NO_CLIENT_READ",
            Self::ClientReadAfterXdgGlobal => PRESENTABLE_SURFACE_XDG_GLOBAL_READ_NO_BIND_INTENT,
            Self::XdgRegistryBindIntentObserved => {
                "PRESENTABLE_SURFACE_XDG_BIND_INTENT_NO_KERNEL_WRITE"
            }
            Self::XdgWmBaseBound => "PRESENTABLE_SURFACE_XDG_BOUND_NO_GET_XDG_SURFACE",
            Self::GetXdgSurfaceIntentObserved => {
                "PRESENTABLE_SURFACE_GET_XDG_SURFACE_INTENT_NO_KERNEL_WRITE"
            }
            Self::XdgSurfaceCreated => "PRESENTABLE_SURFACE_XDG_SURFACE_NO_TOPLEVEL",
            Self::GetToplevelIntentObserved => {
                "PRESENTABLE_SURFACE_GET_TOPLEVEL_INTENT_NO_KERNEL_WRITE"
            }
            Self::ConfigureSent
            | Self::ConfigureReadObserved
            | Self::ConfigureDispatchObserved
            | Self::AckConfigureIntentObserved
            | Self::AckConfigureOutboundQueued
            | Self::AckConfigureFlushIntent
            | Self::KernelWriteAckConfigure
            | Self::ServerDecodedAckConfigure => "PRESENTABLE_SURFACE_CONFIGURE_SENT_NO_ACK",
            Self::AckConfigureSeen => "PRESENTABLE_SURFACE_ACK_SEEN_NO_COMMIT",
            Self::CommitAfterAckSeen | Self::PresentableSurfaceReady => "not_applicable",
            _ => "PRESENTABLE_SURFACE_RUNTIME_PROGRESS_INCOMPLETE",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PresentableSurfaceLaneSource {
    #[default]
    RuntimeState,
    LegacyBootstrapPlanFallback,
}

impl PresentableSurfaceLaneSource {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::RuntimeState => "runtime_state",
            Self::LegacyBootstrapPlanFallback => "legacy_bootstrap_plan_fallback",
        }
    }
}

/// The lane facts the judgement reads. The derived `state` comes from client
/// objects and `event_sourced_state` from the runtime event ring frontier.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PresentableSurfaceStopInput {
    pub(super) lane_source: PresentableSurfaceLaneSource,
    pub(super) state: PresentableSurfaceRuntimeLaneState,
    pub(super) event_sourced_state: PresentableSurfaceRuntimeLaneState,
    pub(super) event_count: u32,
    pub(super) trace_loss_count: u32,
    pub(super) sequence_gap_count: u32,
    pub(super) runtime_ring_loss_count: u32,
    pub(super) klog2_chunk_loss_count: u32,
    pub(super) klog_chunk_rotation_loss_count: u32,
    pub(super) event_sourced_gap_count: u32,
}

/// `strict_acceptance_eligible` is evidence eligibility of the stop report, not
/// reaching `PresentableSurfaceReady` and not a protocol contract pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PresentableSurfaceStopJudgement {
    pub(super) strict_acceptance_blocker: &'static str,
    pub(super) primary_reason: &'static str,
    pub(super) trace_complete: bool,
    pub(super) strict_acceptance_eligible: bool,
    pub(super) state_mismatch: bool,
}

/// The legacy bootstrap fallback is rejected first; a runtime-state lane is
/// rejected only when the derived state is ahead of (not merely different
/// from) the event-sourced state.
pub(super) fn strict_presentable_surface_acceptance_blocker(
    lane_source: PresentableSurfaceLaneSource,
    state: PresentableSurfaceRuntimeLaneState,
    event_sourced_state: PresentableSurfaceRuntimeLaneState,
) -> &'static str {
    match lane_source {
        PresentableSurfaceLaneSource::LegacyBootstrapPlanFallback => {
            PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER
        }
        PresentableSurfaceLaneSource::RuntimeState if state > event_sourced_state => {
            PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG_BLOCKER
        }
        PresentableSurfaceLaneSource::RuntimeState => "not_applicable",
    }
}

pub(super) fn strict_presentable_surface_acceptance_blocker_for_lane_source(
    source: PresentableSurfaceLaneSource,
) -> &'static str {
    match source {
        PresentableSurfaceLaneSource::LegacyBootstrapPlanFallback => {
            PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER
        }
        PresentableSurfaceLaneSource::RuntimeState => "not_applicable",
    }
}

pub(super) fn presentable_surface_stop_judgement(
    input: PresentableSurfaceStopInput,
) -> PresentableSurfaceStopJudgement {
    let strict_acceptance_blocker = strict_presentable_surface_acceptance_blocker(
        input.lane_source,
        input.state,
        input.event_sourced_state,
    );
    let trace_complete = input.trace_loss_count == 0
        && input.sequence_gap_count == 0
        && input.runtime_ring_loss_count == 0
        && input.klog2_chunk_loss_count == 0
        && input.klog_chunk_rotation_loss_count == 0
        && input.event_sourced_gap_count == 0;
    let primary_reason = if strict_acceptance_blocker != "not_applicable" {
        strict_acceptance_blocker
    } else {
        input.event_sourced_state.primary_stop_reason()
    };
    PresentableSurfaceStopJudgement {
        strict_acceptance_blocker,
        primary_reason,
        trace_complete,
        strict_acceptance_eligible: trace_complete
            && input.event_count != 0
            && strict_acceptance_blocker == "not_applicable",
        state_mismatch: input.state > input.event_sourced_state,
    }
}

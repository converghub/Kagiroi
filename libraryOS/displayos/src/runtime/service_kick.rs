use crate::runtime::progress::{self, ProgressAction, ProgressReason, ProgressTarget, ServiceId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ServiceKickReason {
    SpawnRequestQueued,
    StorageIdentifySubmitted,
    StorageCompletionPending,
    NetworkBootstrap,
    DiagnosticsQueryPending,
    Legacy(&'static str),
}

impl ServiceKickReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::SpawnRequestQueued => "spawn_request_queued",
            Self::StorageIdentifySubmitted => "storage_identify_submitted",
            Self::StorageCompletionPending => "storage_completion_pending",
            Self::NetworkBootstrap => "network_bootstrap",
            Self::DiagnosticsQueryPending => "diagnostics_query_pending",
            Self::Legacy(reason) => reason,
        }
    }

    fn progress_reason(self) -> ProgressReason {
        match self {
            Self::NetworkBootstrap => ProgressReason::NetworkBootstrap,
            Self::DiagnosticsQueryPending => ProgressReason::DiagnosticsQuery,
            Self::StorageIdentifySubmitted => ProgressReason::StorageIdentify,
            Self::StorageCompletionPending => ProgressReason::StorageMount,
            Self::SpawnRequestQueued => ProgressReason::OrchestratorSpawn,
            Self::Legacy(reason) => ProgressReason::from_legacy(reason),
        }
    }
}

pub(crate) fn service_kick(
    service: ServiceId,
    reason: ServiceKickReason,
) -> progress::ProgressResult {
    progress::request_progress(
        ProgressTarget::Service(service),
        ProgressAction::ServiceKick,
        0,
        reason.progress_reason(),
        "service_kick",
    )
}

pub(crate) fn service_kick_legacy(
    service: ServiceId,
    reason: &'static str,
) -> progress::ProgressResult {
    let _ = ServiceKickReason::Legacy(reason).as_str();
    service_kick(service, ServiceKickReason::Legacy(reason))
}

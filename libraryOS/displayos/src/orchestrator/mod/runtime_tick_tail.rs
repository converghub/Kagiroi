fn wayland_session_reseed_ready(
    runtime_count: u32,
    total_clients: u32,
    window_ready_clients: u32,
) -> bool {
    runtime_count != 0 || total_clients != 0 || window_ready_clients != 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OrchestratorEnqueueResult {
    Accepted,
    DroppedDedup,
    DroppedQueueFull,
    RejectedUnknownNode,
    SystemUnavailable,
}

impl OrchestratorEnqueueResult {
    pub(crate) const fn delivered(self) -> bool {
        matches!(self, Self::Accepted | Self::DroppedDedup)
    }

    pub(crate) const fn as_log_label(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::DroppedDedup => "dedup",
            Self::DroppedQueueFull => "queue_full",
            Self::RejectedUnknownNode => "unknown_node",
            Self::SystemUnavailable => "system_unavailable",
        }
    }
}

pub(crate) fn orchestrator_enqueue_input(
    node: &str,
    payload: &[u8],
    seq: u64,
    dedup_token: Option<&str>,
) -> OrchestratorEnqueueResult {
    let Some(node) = ClientNode::from_name(node) else {
        crate::serial_println!(
            "[ORCH] input enqueue rejected node={} err=unknown_node",
            node
        );
        return OrchestratorEnqueueResult::RejectedUnknownNode;
    };
    let _ = (payload, seq, dedup_token);
    crate::serial_println!(
        "[ORCH] input enqueue rejected node={} err=system_unavailable owner=orchestrator_admin",
        node.as_str()
    );
    OrchestratorEnqueueResult::SystemUnavailable
}

pub(crate) fn orchestrator_enqueue_autoscript(
    node: &str,
    payload: &[u8],
    seq: u64,
    dedup_token: Option<&str>,
) -> OrchestratorEnqueueResult {
    let Some(node) = ClientNode::from_name(node) else {
        crate::serial_println!(
            "[ORCH] autoscript enqueue rejected node={} err=unknown_node",
            node
        );
        return OrchestratorEnqueueResult::RejectedUnknownNode;
    };
    let _ = (payload, seq, dedup_token);
    crate::serial_println!(
        "[ORCH] autoscript enqueue rejected node={} err=system_unavailable owner=orchestrator_admin",
        node.as_str()
    );
    OrchestratorEnqueueResult::SystemUnavailable
}

struct OrchestratorTransitionLog<'a> {
    reason: &'a str,
    event: &'a str,
    prev_state: OrchestratorState,
    prev_phase: StorageBootstrapPhase,
    next_state: OrchestratorState,
    next_phase: StorageBootstrapPhase,
    phase_changed: bool,
    failure_stage: Option<FailureStage>,
}

fn log_transition(entry: OrchestratorTransitionLog<'_>) {
    let epochs = orch_epoch_snapshot();
    if let Some(stage) = entry.failure_stage {
        crate::serial_println!(
            "[ORCH] state={} prev={} trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x} event={} storage_phase={} prev_phase={} failure_stage={} reason={}",
            entry.next_state.label(),
            entry.prev_state.label(),
            epochs.trace_epoch,
            epochs.gate_epoch,
            epochs.cap_epoch,
            entry.event,
            storage_bootstrap_phase_label(entry.next_phase),
            storage_bootstrap_phase_label(entry.prev_phase),
            stage.label(),
            entry.reason
        );
        crate::serial_println!("[ORCH] failure_stage={}", stage.label());
    } else {
        crate::serial_println!(
            "[ORCH] state={} prev={} trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x} event={} storage_phase={} prev_phase={} reason={}",
            entry.next_state.label(),
            entry.prev_state.label(),
            epochs.trace_epoch,
            epochs.gate_epoch,
            epochs.cap_epoch,
            entry.event,
            storage_bootstrap_phase_label(entry.next_phase),
            storage_bootstrap_phase_label(entry.prev_phase),
            entry.reason
        );
    }
    if entry.event == "recovery_start" || entry.event == "recovery_complete" {
        crate::serial_println!("[ORCH] event={}", entry.event);
    }
    shell_storage_log("orch_state", |log| {
        log.hex("trace", epochs.trace_epoch);
        log.hex("gate_epoch", epochs.gate_epoch);
        log.hex("cap_epoch", epochs.cap_epoch);
        log.note("reason", entry.reason);
        log.note("event", entry.event);
        log.note("state", entry.next_state.label());
        log.note("prev_state", entry.prev_state.label());
        log.phase(storage_bootstrap_phase_label(entry.next_phase));
        if entry.phase_changed {
            log.note(
                "prev_storage_phase",
                storage_bootstrap_phase_label(entry.prev_phase),
            );
        }
        if let Some(stage) = entry.failure_stage {
            log.note("failure_stage", stage.label());
        }
    });
}

// Storage identify/mount フェンスを gate で待つだけでなく、短時間シナリオでも確実に駆動するための軽量オートドライバ。
// 「構造として非ブロッキング」を保つため、pending フラグの再設定ではなく event-loop へ戻る形で Task ドライバを叩く。
static ORCH_STORAGE_AUTOBOOT_LAST_MS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

pub(crate) fn orchestrator_autobootstrap_storage(now_ms: u64) {
    if !crate::runtime::tasks::interactive_ready() {
        return;
    }
    // Storage の実処理は StorageOS/Orchestrator 側に委譲し、DisplayOS は spawn 要求のみ出す。
    // 過剰な連打を避けるため 1.5s デバウンス。
    // Runtime 到達後も（シェルの `storage bootstrap` など）要求を出す。状態は記録にだけ使う。
    if crate::namespace_registry::contains_flavor(crate::LibOsFlavor::Storage)
        || crate::orchestrator::spawn::spawn_pending_storage()
    {
        return;
    }
    let last = ORCH_STORAGE_AUTOBOOT_LAST_MS.load(core::sync::atomic::Ordering::Relaxed);
    if now_ms.saturating_sub(last) < 1_500 {
        return;
    }
    let queued = crate::orchestrator::spawn::spawn_enqueue_request(
        crate::LibOsFlavor::Storage,
        "orch_autobootstrap",
        None,
    );
    if queued {
        ORCH_STORAGE_AUTOBOOT_LAST_MS.store(now_ms, core::sync::atomic::Ordering::Relaxed);
    }
    let state = orchestrator_state();
    shell_storage_log("orch_auto_storage_bootstrap", |log| {
        log.bool_flag("kicked", queued);
        log.note("state", state.label());
    });
}

#[allow(dead_code)]
fn orch_phase_from_ping(phase: StorageBootstrapPhase) -> OrchStoragePhase {
    match phase {
        StorageBootstrapPhase::Idle => OrchStoragePhase::Idle,
        StorageBootstrapPhase::WaitNamespace => OrchStoragePhase::WaitNamespace,
        StorageBootstrapPhase::Grant => OrchStoragePhase::Grant,
        StorageBootstrapPhase::Identify { .. } => OrchStoragePhase::Identify,
        StorageBootstrapPhase::IdentifyWait { .. } => OrchStoragePhase::IdentifyWait,
        StorageBootstrapPhase::IdentifyBackoff { .. } => OrchStoragePhase::IdentifyBackoff,
        StorageBootstrapPhase::Mount => OrchStoragePhase::Mount,
    }
}

fn to_orch_storage_phase(phase: StorageBootstrapPhase) -> OrchStoragePhase {
    orch_phase_from_ping(phase)
}

fn from_orch_storage_phase(phase: OrchStoragePhase) -> StorageBootstrapPhase {
    match phase {
        OrchStoragePhase::Idle => StorageBootstrapPhase::Idle,
        OrchStoragePhase::WaitNamespace => StorageBootstrapPhase::WaitNamespace,
        OrchStoragePhase::Grant => StorageBootstrapPhase::Grant,
        OrchStoragePhase::Identify => StorageBootstrapPhase::Identify {
            pending: NonZeroU64::new(1).unwrap(),
        },
        OrchStoragePhase::IdentifyWait => StorageBootstrapPhase::IdentifyWait {
            pending: NonZeroU64::new(1).unwrap(),
        },
        OrchStoragePhase::IdentifyBackoff => StorageBootstrapPhase::IdentifyBackoff {
            pending: NonZeroU64::new(1).unwrap(),
        },
        OrchStoragePhase::Mount => StorageBootstrapPhase::Mount,
    }
}

fn orch_event_label(event: &OrchEvent) -> &'static str {
    match event {
        OrchEvent::StoragePhase(_) => "storage_phase",
        OrchEvent::StorageReady => "storage_ready",
        OrchEvent::IdentifyComplete { .. } => "identify_complete",
        OrchEvent::MountComplete => "mount_complete",
        OrchEvent::AutoscriptComplete => "autoscript_complete",
        OrchEvent::SwaptestComplete => "swaptest_complete",
        OrchEvent::RuntimeUnlocked => "runtime_unlocked",
        OrchEvent::Failure { .. } => "failure",
        OrchEvent::RecoveryStart => "recovery_start",
        OrchEvent::RecoveryComplete => "recovery_complete",
    }
}

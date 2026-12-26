pub(crate) fn grant_capability(provider: &str, consumer: &str, cap: &str) {
    let _ = (provider, consumer, cap);
    crate::serial_println!(
        "[ORCH] cap grant blocked provider={} consumer={} cap={} owner=orchestrator_admin",
        provider,
        consumer,
        cap
    );
}

fn control_event_code(event: &OrchEvent) -> Option<u32> {
    match event {
        OrchEvent::StoragePhase(_) => Some(abi::spawn::SPAWN_CTRL_EVENT_STORAGE_PHASE),
        OrchEvent::StorageReady => Some(abi::spawn::SPAWN_CTRL_EVENT_STORAGE_READY),
        OrchEvent::IdentifyComplete { .. } => Some(abi::spawn::SPAWN_CTRL_EVENT_IDENTIFY_COMPLETE),
        OrchEvent::MountComplete => Some(abi::spawn::SPAWN_CTRL_EVENT_MOUNT_COMPLETE),
        OrchEvent::RuntimeUnlocked => Some(abi::spawn::SPAWN_CTRL_EVENT_RUNTIME_UNLOCKED),
        OrchEvent::Failure { .. } => Some(abi::spawn::SPAWN_CTRL_EVENT_FAILURE),
        OrchEvent::RecoveryStart => Some(abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_START),
        OrchEvent::RecoveryComplete => Some(abi::spawn::SPAWN_CTRL_EVENT_RECOVERY_COMPLETE),
        OrchEvent::AutoscriptComplete | OrchEvent::SwaptestComplete => None,
    }
}

fn control_event_arg0(event: &OrchEvent) -> u32 {
    match event {
        OrchEvent::StoragePhase(phase) => *phase as u32,
        OrchEvent::IdentifyComplete { status, .. } => *status as u32,
        OrchEvent::Failure { stage } => *stage as u32,
        OrchEvent::StorageReady
        | OrchEvent::MountComplete
        | OrchEvent::AutoscriptComplete
        | OrchEvent::SwaptestComplete
        | OrchEvent::RuntimeUnlocked
        | OrchEvent::RecoveryStart
        | OrchEvent::RecoveryComplete => 0,
    }
}

fn publish_control_event(reason: &'static str, event: &OrchEvent, now_ms: u64) -> bool {
    let Some(event_code) = control_event_code(event) else {
        return true;
    };
    let arg0 = control_event_arg0(event);
    // OrchestratorOS's answer to the runtime-unlock report is what the shell
    // shows as the orchestrator being ready, so that request carries a fixed
    // source the response path recognises. The reason stays in the
    // transition log.
    let source = if matches!(event, OrchEvent::RuntimeUnlocked) {
        super::runtime_report::RUNTIME_UNLOCK_REPORT_SOURCE
    } else {
        reason
    };
    crate::orchestrator::spawn::spawn_enqueue_control_orch_event(event_code, arg0, now_ms, source)
}

fn apply_and_log_event(reason: &'static str, event: OrchEvent) -> OrchestratorState {
    let now_ms = monotonic_ms();
    let prev_state = ORCHESTRATOR_STATE.state();
    let prev_phase = ORCHESTRATOR_STATE.storage_phase();
    if !publish_control_event(reason, &event, now_ms) {
        crate::serial_println!(
            "[ORCH][EVENT] fail-closed reason={} event={} prev_state={:?} prev_phase={:?}",
            reason,
            orch_event_label(&event),
            prev_state,
            prev_phase
        );
        return prev_state;
    }
    let (next_state, next_phase, failure_stage) = match event {
        OrchEvent::StoragePhase(phase) => {
            let next_phase = from_orch_storage_phase(phase);
            let next_state = ORCHESTRATOR_STATE.update_from_storage_phase(next_phase);
            (next_state, next_phase, None)
        }
        OrchEvent::StorageReady | OrchEvent::IdentifyComplete { .. } => (
            ORCHESTRATOR_STATE.promote_state(OrchestratorState::Identify),
            prev_phase,
            None,
        ),
        OrchEvent::MountComplete => {
            let next_phase = StorageBootstrapPhase::Mount;
            ORCHESTRATOR_STATE.set_from_orch(OrchestratorState::Mount, next_phase);
            (OrchestratorState::Mount, next_phase, None)
        }
        OrchEvent::RuntimeUnlocked
        | OrchEvent::AutoscriptComplete
        | OrchEvent::SwaptestComplete => {
            ORCHESTRATOR_STATE.set_from_orch(OrchestratorState::Runtime, prev_phase);
            (OrchestratorState::Runtime, prev_phase, None)
        }
        OrchEvent::Failure { stage } => {
            ORCHESTRATOR_STATE.set_from_orch(OrchestratorState::Degraded, prev_phase);
            (OrchestratorState::Degraded, prev_phase, Some(stage))
        }
        OrchEvent::RecoveryStart => {
            ORCHESTRATOR_STATE.set_from_orch(OrchestratorState::Recovery, prev_phase);
            (OrchestratorState::Recovery, prev_phase, None)
        }
        OrchEvent::RecoveryComplete => {
            let next_state = if crate::shell_gate::gate_is_open() {
                OrchestratorState::Runtime
            } else {
                prev_state
            };
            ORCHESTRATOR_STATE.set_from_orch(next_state, prev_phase);
            (next_state, prev_phase, None)
        }
    };

    let state_changed = next_state != prev_state;
    let phase_changed = prev_phase != next_phase;
    let is_stateful_event = !matches!(event, OrchEvent::StoragePhase(_));
    if state_changed || phase_changed || is_stateful_event {
        log_transition(OrchestratorTransitionLog {
            reason,
            event: orch_event_label(&event),
            prev_state,
            prev_phase,
            next_state,
            next_phase,
            phase_changed,
            failure_stage,
        });
    }
    next_state
}

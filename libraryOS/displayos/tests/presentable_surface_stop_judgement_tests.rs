//! Host harness for the presentable-surface runtime-stop judgement.
//!
//! The module below is the production file that the DisplayOS oracle includes
//! and calls from `RuntimePresentableSurfaceStopReport::from_lane_with_threads`,
//! with the production state enum. These tests execute that judgement only:
//! WaylandClient materialization, the runtime event ring, guest delivery and
//! live acceptance are not exercised (host diagnostic, not release proof).
#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/presentable_surface_stop_judgement.rs"]
mod judgement;

use judgement::{
    PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG_BLOCKER,
    PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER, PresentableSurfaceLaneSource,
    PresentableSurfaceRuntimeLaneState as State, PresentableSurfaceStopInput,
    presentable_surface_stop_judgement,
};

/// A runtime-state lane whose derived and event-sourced states agree, with a
/// non-empty, gap-free trace. Each negative changes exactly one fact.
fn consistent_lane() -> PresentableSurfaceStopInput {
    PresentableSurfaceStopInput {
        lane_source: PresentableSurfaceLaneSource::RuntimeState,
        state: State::WlCompositorBound,
        event_sourced_state: State::WlCompositorBound,
        event_count: 3,
        ..PresentableSurfaceStopInput::default()
    }
}

#[test]
fn consistent_lane_is_eligible_without_blocker() {
    let judgement = presentable_surface_stop_judgement(consistent_lane());
    assert_eq!(judgement.strict_acceptance_blocker, "not_applicable");
    assert_eq!(
        judgement.primary_reason,
        State::WlCompositorBound.primary_stop_reason()
    );
    assert!(!judgement.state_mismatch);
    assert!(judgement.trace_complete);
    assert!(judgement.strict_acceptance_eligible);
}

#[test]
fn derived_state_ahead_blocks_runtime_stop() {
    let judgement = presentable_surface_stop_judgement(PresentableSurfaceStopInput {
        state: State::WlSurfaceCreated,
        ..consistent_lane()
    });
    assert_eq!(
        judgement.strict_acceptance_blocker,
        PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG_BLOCKER
    );
    assert_eq!(
        judgement.primary_reason,
        PRESENTABLE_SURFACE_DERIVED_STATE_AHEAD_OF_EVENT_LOG_BLOCKER
    );
    assert!(judgement.state_mismatch);
    assert!(judgement.trace_complete);
    assert!(!judgement.strict_acceptance_eligible);
}

#[test]
fn derived_state_behind_the_event_log_is_not_ahead() {
    let judgement = presentable_surface_stop_judgement(PresentableSurfaceStopInput {
        state: State::RegistrySeen,
        ..consistent_lane()
    });
    assert_eq!(judgement.strict_acceptance_blocker, "not_applicable");
    assert!(!judgement.state_mismatch);
    assert!(judgement.strict_acceptance_eligible);
}

#[test]
fn empty_event_log_is_ineligible_without_an_ahead_blocker() {
    let judgement = presentable_surface_stop_judgement(PresentableSurfaceStopInput {
        event_count: 0,
        ..consistent_lane()
    });
    assert_eq!(judgement.strict_acceptance_blocker, "not_applicable");
    assert!(judgement.trace_complete);
    assert!(!judgement.strict_acceptance_eligible);
}

#[test]
fn each_trace_loss_counter_breaks_completeness_without_an_ahead_blocker() {
    let counters: [fn(&mut PresentableSurfaceStopInput); 6] = [
        |input| input.trace_loss_count = 1,
        |input| input.sequence_gap_count = 1,
        |input| input.runtime_ring_loss_count = 1,
        |input| input.klog2_chunk_loss_count = 1,
        |input| input.klog_chunk_rotation_loss_count = 1,
        |input| input.event_sourced_gap_count = 1,
    ];
    for (index, set) in counters.iter().enumerate() {
        let mut input = consistent_lane();
        set(&mut input);
        let judgement = presentable_surface_stop_judgement(input);
        assert_eq!(
            judgement.strict_acceptance_blocker, "not_applicable",
            "{index}"
        );
        assert!(!judgement.trace_complete, "{index}");
        assert!(!judgement.strict_acceptance_eligible, "{index}");
    }
}

#[test]
fn legacy_fallback_is_rejected_before_derived_state_ahead() {
    let judgement = presentable_surface_stop_judgement(PresentableSurfaceStopInput {
        lane_source: PresentableSurfaceLaneSource::LegacyBootstrapPlanFallback,
        state: State::WlSurfaceCreated,
        ..consistent_lane()
    });
    assert_eq!(
        judgement.strict_acceptance_blocker,
        PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER
    );
    assert_eq!(
        judgement.primary_reason,
        PRESENTABLE_SURFACE_LEGACY_BOOTSTRAP_FALLBACK_BLOCKER
    );
    assert!(!judgement.strict_acceptance_eligible);
}

use super::*;
use crate::log::output_capture::OutputCapture;
use crate::orchestrator::spawn::{self, SpawnRequestHandle, SpawnTrackedResponsePoll};
use crate::runtime::tasks::owned_child_cleanup::OwnedChildCleanup;
use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
const TIMEOUT_MS: u64 = 30_000;
static IMAGE: &[u8] = include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/virtio_gpu_probe.kex"));
static OUTPUT: OutputCapture<{ 4096 - abi::log::STDOUT_RING_HEADER_BYTES_V2 }> =
    OutputCapture::new();
struct State {
    handle: Option<SpawnRequestHandle>,
    observation: Option<Observation>,
    deadline: u64,
    cleanup: OwnedChildCleanup,
    response_received: bool,
    controls: [Option<SpawnRequestHandle>; 4],
    responses_received: [bool; 4],
    emitted: bool,
    dma_emitted: bool,
    scanout_emitted: bool,
    invalidation_emitted: bool,
    parent_samples: u8,
    parent_next_ms: u64,
}
static STATE: crate::util::sync::Mutex<State> = crate::util::sync::Mutex::new(State {
    handle: None,
    observation: None,
    deadline: 0,
    cleanup: OwnedChildCleanup::new(),
    response_received: false,
    controls: [None; 4],
    responses_received: [false; 4],
    emitted: false,
    dma_emitted: false,
    scanout_emitted: false,
    invalidation_emitted: false,
    parent_samples: 0,
    parent_next_ms: 0,
});
pub(crate) fn start(mode: abi::gpu_arm::Mode) -> bool {
    let Ok(digest) = ioos::kex::parse_kex(IMAGE).and_then(|image| image.verified_image_digest())
    else {
        return false;
    };
    let mut builder = libos_common::spawn_request::SpawnRequestBuilderV2::new();
    builder
        .set_runtime(RuntimeId::LINUX)
        .set_entry_kind(EntryKind::LIBOS)
        .set_sandbox_service(SandboxServiceKind::USER)
        .set_integrity_policy(IntegrityPolicy::REQUIRE_HASH)
        .set_integrity_hash(&digest)
        .set_image(ImageKind::KEX, IMAGE);
    if let Some(argument) = mode.argument() {
        builder.add_arg(argument);
    }
    let Ok(payload) = builder.build() else {
        return false;
    };
    let mut state = STATE.lock();
    if state.handle.is_some() {
        return false;
    }
    let Some(sink) = OUTPUT.begin_capture() else {
        return false;
    };
    let handle = spawn::spawn_reserve_tracked_handle();
    state.handle = Some(handle);
    state.observation = Some(Observation::new(handle.trace_id(), digest, mode));
    state.deadline = crate::orchestrator::monotonic_ms().saturating_add(TIMEOUT_MS);
    if spawn::spawn_enqueue_payload_tracked(
        handle,
        payload,
        "virtio_gpu_cpu_probe",
        Some(TIMEOUT_MS),
        sink,
    )
    .is_err()
    {
        state
            .observation
            .as_mut()
            .unwrap()
            .invalidate(FailureReason::SpawnEnqueue, 0);
        return false;
    }
    true
}
pub(crate) fn tick(now_ms: u64) {
    let mut state = STATE.lock();
    let Some(handle) = state.handle else {
        return;
    };
    // Freeze the receive deadline before draining a late terminal.
    let deadline = state.deadline;
    let cpu_emitted = state.emitted;
    state
        .observation
        .as_mut()
        .unwrap()
        .expire_incomplete(now_ms, deadline, cpu_emitted);
    if let Some(value) = spawn::spawn_take_gpu_failure(handle) {
        crate::trace::klog2::emit_gpu_parent_observation(
            &libos_common::virtio::gpu_probe::observation::GpuObservationV3::Failure(value),
        );
        state
            .observation
            .as_mut()
            .unwrap()
            .invalidate(FailureReason::Control, value.point);
    }
    match spawn::spawn_gpu_observation_poisoned() {
        Some(true) => state
            .observation
            .as_mut()
            .unwrap()
            .invalidate(FailureReason::Progress, 4),
        Some(false) => {}
        None => return, // No observation/closure while the transport owner is unavailable.
    }
    if let Some(value) = spawn::spawn_take_gpu_armed(handle) {
        if state.observation.as_mut().unwrap().accept_armed(value)
            && !crate::trace::klog2::emit_gpu_armed(&value)
        {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 4);
        }
    }
    if let Some(value) = spawn::spawn_take_gpu_fault(handle) {
        if state.observation.as_mut().unwrap().accept_fault(value)
            && !crate::trace::klog2::emit_gpu_parent_observation(
                &libos_common::virtio::gpu_probe::observation::GpuObservationV3::FaultObserved(
                    value,
                ),
            )
        {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 7);
        }
    }
    if let Some(value) = spawn::spawn_take_gpu_isolation(handle) {
        if state.observation.as_mut().unwrap().accept_isolation(value)
            && !crate::trace::klog2::emit_gpu_parent_observation(
                &libos_common::virtio::gpu_probe::observation::GpuObservationV3::IsolationClosed(
                    value,
                ),
            )
        {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 8);
        }
    }
    for _ in 0..64 {
        let Some(value) = spawn::spawn_take_gpu_progress(handle) else {
            break;
        };
        if state.observation.as_mut().unwrap().accept_progress(value)
            && !crate::trace::klog2::emit_gpu_prepare_progress(&value)
        {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 1);
        }
    }
    // Observe retained responses even after failure, so late children remain owned.
    if !state.response_received {
        match spawn::spawn_take_tracked_response(handle) {
            SpawnTrackedResponsePoll::Pending => {}
            SpawnTrackedResponsePoll::Lost => state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::SpawnLost, 0),
            SpawnTrackedResponsePoll::Ready(reply) => {
                state.response_received = true;
                if reply.handle != handle || !state.cleanup.track_responses(&reply.response, None) {
                    state
                        .observation
                        .as_mut()
                        .unwrap()
                        .invalidate(FailureReason::SpawnResponse, reply.response.status as u32);
                } else {
                    state
                        .observation
                        .as_mut()
                        .unwrap()
                        .accept_spawn(reply.response);
                }
            }
        }
    }
    let _ = spawn::spawn_take_tracked_late_response(handle, |late| {
        state
            .observation
            .as_mut()
            .unwrap()
            .invalidate(FailureReason::LateResponse, 0);
        state
            .cleanup
            .track_responses(&late.response, late.conflicting_response.as_ref())
    });
    for index in 0..state.observation.as_ref().unwrap().control_count() {
        let Some(control) = state.controls[index] else {
            continue;
        };
        if !state.responses_received[index] {
            match spawn::spawn_take_tracked_response(control) {
                SpawnTrackedResponsePoll::Pending => {}
                SpawnTrackedResponsePoll::Lost => state
                    .observation
                    .as_mut()
                    .unwrap()
                    .invalidate(FailureReason::Control, index as u32),
                SpawnTrackedResponsePoll::Ready(reply) => {
                    state.responses_received[index] = true;
                    if reply.handle != control {
                        state
                            .observation
                            .as_mut()
                            .unwrap()
                            .invalidate(FailureReason::Control, index as u32);
                    } else {
                        state.observation.as_mut().unwrap().accept_control(
                            index,
                            control.trace_id(),
                            reply.response,
                        );
                    }
                }
            }
        }
        let _ = spawn::spawn_take_tracked_late_response(control, |_| {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::LateResponse, index as u32);
            true // GPC1 has no spawn/capability-return operation.
        });
    }
    let pid = state.observation.as_ref().unwrap().pid;
    if pid != 0 {
        // A corrupt or continuously writing child cannot monopolize a display tick.
        for _ in 0..8 {
            if !OUTPUT.drain_one(|bytes| state.observation.as_mut().unwrap().append(bytes)) {
                break;
            }
        }
        if state.observation.as_ref().unwrap().exit.is_none()
            && !state.observation.as_ref().unwrap().failed()
        {
            match ioos::proc::wait(pid, true) {
                Ok(Some(status)) => {
                    state.observation.as_mut().unwrap().observe_exit(status);
                    let _ = state.cleanup.record_reaped(pid);
                }
                Ok(None) => {}
                Err(_) => state
                    .observation
                    .as_mut()
                    .unwrap()
                    .invalidate(FailureReason::ChildExit, 0),
            }
        }
    }
    if OUTPUT.loss_count() != 0 {
        state
            .observation
            .as_mut()
            .unwrap()
            .invalidate(FailureReason::Output, OUTPUT.loss_count());
    }
    if let Some(progress) = state.observation.as_ref().and_then(|o| o.progress) {
        let terminal = now_ms >= state.deadline || state.observation.as_ref().unwrap().failed();
        let due = state.parent_samples == 0
            || (state.parent_samples == 1 && now_ms >= state.parent_next_ms)
            || (state.parent_samples < 3 && terminal);
        if due {
            state.parent_samples += 1;
            state.parent_next_ms = now_ms.saturating_add(5000);
            if !parent_state::observe(progress) {
                state
                    .observation
                    .as_mut()
                    .unwrap()
                    .invalidate(FailureReason::EvidenceEmission, 3);
            }
        }
    }
    if !state.dma_emitted
        && !state.observation.as_ref().unwrap().failed()
        && state.observation.as_ref().unwrap().armed.is_some()
        && let Some(value) = state.observation.as_ref().unwrap().dma
    {
        state.dma_emitted = true;
        if !crate::trace::klog2::emit_gpu_mapped_completion(&value) {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 5);
        }
    }
    if !state.scanout_emitted
        && !state.observation.as_ref().unwrap().failed()
        && state.dma_emitted
        && let Some(value) = state.observation.as_ref().unwrap().scanout
    {
        state.scanout_emitted = true;
        if !crate::trace::klog2::emit_gpu_scanout(&value) {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 6);
        }
    }
    if let Some(index) = state
        .observation
        .as_mut()
        .unwrap()
        .next_control(OUTPUT.is_empty(), OUTPUT.loss_count())
    {
        let handle = spawn::spawn_reserve_tracked_handle();
        state.controls[index] = Some(handle);
        if let Some(control) = state
            .observation
            .as_mut()
            .unwrap()
            .begin_control(index, handle.trace_id())
        {
            if spawn::spawn_enqueue_gpu_probe_control_tracked(handle, &control, state.deadline)
                .is_err()
            {
                state
                    .observation
                    .as_mut()
                    .unwrap()
                    .invalidate(FailureReason::Control, index as u32);
            }
        }
    }
    if !state.emitted
        && let Some(record) = state
            .observation
            .as_ref()
            .unwrap()
            .record(OUTPUT.is_empty(), OUTPUT.loss_count())
    {
        state.emitted = true;
        let o = state.observation.as_ref().unwrap();
        if !crate::trace::klog2::emit_gpu_probe_cpu_closed(o.trace, o.seq, o.pid, &record) {
            state
                .observation
                .as_mut()
                .unwrap()
                .invalidate(FailureReason::EvidenceEmission, 2);
        }
    }
    if state.observation.as_ref().unwrap().failed() {
        if !state.invalidation_emitted {
            // A failed emission keeps the stream invalid and is never reported as success.
            state.invalidation_emitted = true;
            let o = state.observation.as_ref().unwrap();
            let _ = crate::trace::klog2::emit_gpu_probe_invalidated(
                o.trace,
                o.seq,
                o.pid,
                o.failure.expect("invalid state has a first cause").reason as u32,
                o.failure.expect("invalid state has a first cause").detail,
            );
        }
        state.cleanup.poll(
            |pid| ioos::proc::wait(pid, true),
            |pid| ioos::proc::kill(pid),
        );
    }
    let dispatch = state.observation.as_mut().unwrap().dispatch_candidate();
    drop(state);
    if let Some(pid) = dispatch {
        // Existing one-shot checks actual dormant state + last_run_tick before dispatch.
        crate::runtime::tasks::hello_world_process::dispatch_initial_if_dormant(pid);
    }
}

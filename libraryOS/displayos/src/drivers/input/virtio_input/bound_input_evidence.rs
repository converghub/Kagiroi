//! Canonical input owner observations. Raw capture alone runs under RUNTIME;
//! publication, syscall observations and shutdown are serviced outside it.
//!
//! This actor serves an observer session only, and only Mac graphics builds
//! compile it: the Mac graphics DiagnosticsOS is the one challenger. A session
//! opens when the observer's challenge is answered with the first record.
//! Outside a session the bound devices are ordinary input: their events are
//! not captured, and a driver stop that finds no session closes the actor
//! (`Unobserved`) so it neither holds the process nor opens a session over
//! stopped devices.
use super::*;
use abi::proof::Digest256;
use libos_common::input_target_window as w;
#[cfg(feature = "mac-graphics-interaction12")]
use libos_common::{
    mac_graphics_interaction as interaction, mac_graphics_interaction_transport as transport,
};
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveInput = interaction::InputCycleV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveInput = w::Input;
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveFrame = libos_common::mac_graphics_interaction_gpu::InteractionGpuFrameV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveFrame = libos_common::mac_graphics_gpu::GpuFrameV1;
#[cfg(feature = "mac-graphics-interaction12")]
type ActiveSeat = interaction::SeatCycleV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type ActiveSeat = libos_common::mac_graphics_seat::GtkSeatV1;
const FRAME_LIMIT: u32 = if cfg!(feature = "mac-graphics-interaction12") {
    12
} else {
    3
};
const EVENT_LIMIT: usize = if cfg!(feature = "mac-graphics-interaction12") {
    6
} else {
    9
};
const STOP_SEQUENCE: u64 = if cfg!(feature = "mac-graphics-interaction12") {
    38
} else {
    w::STOPPED_SEQUENCE
};
const FINAL_SEQUENCE: u64 = if cfg!(feature = "mac-graphics-interaction12") {
    39
} else {
    w::FINAL_SEQUENCE
};
fn frame_ordinal(frame: &ActiveFrame) -> u32 {
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        frame.evidence.ordinal
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        frame.ordinal
    }
}
fn frame_sequence(ordinal: u32) -> Option<u64> {
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        transport::frame_sequence(ordinal)
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        w::FRAME_SEQUENCES
            .get(ordinal.checked_sub(1)? as usize)
            .copied()
    }
}
fn input_sequence(state: &State) -> u64 {
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        transport::input_sequence(state.cycle).unwrap()
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    {
        let _ = state;
        w::INPUT_SEQUENCE
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Empty,
    Mapping,
    Waiting,
    ReadyAck,
    OpenAck,
    GtkLaunchWaiting,
    Capturing,
    InputAck,
    GtkInputDelivering,
    GtkInputWaiting,
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    NextFrame,
    #[cfg(feature = "mac-graphics-interaction12")]
    InteractionArming,
    #[cfg(feature = "mac-graphics-interaction12")]
    InteractionArmWaiting,
    #[cfg(feature = "mac-graphics-interaction12")]
    TimingAck,
    Rendering,
    FrameAck,
    Releasing,
    GpuClosePending,
    GpuClosing,
    InputStopPending,
    Stopping,
    Parent,
    FinalAck,
    #[cfg(feature = "mac-graphics-interaction12")]
    DiagnosticTail,
    Final,
    /// The driver stopped before any session opened. Nothing was published
    /// and nothing will be.
    Unobserved,
    Unknown,
    Failed,
}
struct State {
    phase: Phase,
    mapped: u32,
    pending: Option<usize>,
    generation: u64,
    pages_digest: Digest256,
    binding_digest: Digest256,
    devices: Option<[w::Device; 2]>,
    ready: Option<w::Ready>,
    published: Option<(u64, Digest256)>,
    ready_digest: Option<Digest256>,
    input_digest: Option<Digest256>,
    stopped_digest: Option<Digest256>,
    input: Option<(ActiveInput, Digest256)>,
    frame: Option<(ActiveFrame, Digest256)>,
    #[cfg(feature = "mac-graphics-interaction12")]
    previous_input: Option<(ActiveInput, Digest256)>,
    #[cfg(feature = "mac-graphics-interaction12")]
    cycle: u32,
    #[cfg(feature = "mac-graphics-interaction12")]
    seat_binding: Option<interaction::SeatBindingV1>,
    #[cfg(feature = "mac-graphics-interaction12")]
    retained_gtk: Option<crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot>,
    gpu_closed: Option<w::GpuClosedV1>,
    composition_closed: Option<crate::drivers::virtio::gpu::CompositionPhysicalClosedReceiptV1>,
    armed_ack: bool,
    count: usize,
    events: [w::InputEvent; w::MAX_EVENTS],
    failure_attempted: bool,
    failed_ack: Option<libos_common::input_failure153::FailedAck>,
    #[cfg(feature = "mac-graphics-interaction12")]
    input_failure153: Option<libos_common::input_failure153::Snapshot>,
    #[cfg(feature = "mac-graphics-interaction12")]
    parent_close_failure: Option<libos_common::input_parent_close::ParentCloseFailureV1>,
    preparation_failure: Option<w::PreparationFailureV1>,
    render_stage: u32,
    capture_reason: u32,
    render_clear: Option<libos_common::mac_graphics_frame::ClearReadbackV1>,
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    gtk_before: Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>,
    gtk_seat: Option<ActiveSeat>,
}
static ACTOR: Mutex<State> = Mutex::new(State {
    phase: Phase::Empty,
    mapped: 0,
    pending: None,
    generation: 0,
    pages_digest: Digest256([0; 32]),
    binding_digest: Digest256([0; 32]),
    devices: None,
    ready: None,
    published: None,
    ready_digest: None,
    input_digest: None,
    stopped_digest: None,
    input: None,
    frame: None,
    #[cfg(feature = "mac-graphics-interaction12")]
    previous_input: None,
    #[cfg(feature = "mac-graphics-interaction12")]
    cycle: 1,
    #[cfg(feature = "mac-graphics-interaction12")]
    seat_binding: None,
    #[cfg(feature = "mac-graphics-interaction12")]
    retained_gtk: None,
    gpu_closed: None,
    composition_closed: None,
    armed_ack: false,
    count: 0,
    failure_attempted: false,
    failed_ack: None,
    #[cfg(feature = "mac-graphics-interaction12")]
    input_failure153: None,
    #[cfg(feature = "mac-graphics-interaction12")]
    parent_close_failure: None,
    preparation_failure: None,
    render_stage: 0,
    capture_reason: 0,
    render_clear: None,
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    gtk_before: None,
    gtk_seat: None,
    events: [w::InputEvent {
        sequence: 0,
        slot: 0,
        irq_delivery: 0,
        used_index: 0,
        descriptor: 0,
        kind: 0,
        code: 0,
        value: 0,
        endpoint: 0,
    }; w::MAX_EVENTS],
});
fn actor_entry() -> Result<(), &'static str> {
    if cfg!(feature = "gio-proxy-diagnostic") {
        Err("gio_diagnostic_input_actor_forbidden")
    } else {
        Ok(())
    }
}
pub(super) fn initialize(
    boot: &BootInfo,
    pid: u32,
    lifecycle: abi::input_lifecycle::InputLifecycleGrantV1,
) -> Result<(), &'static str> {
    actor_entry()?; // GIO uses its dedicated controller and generic export.
    let (grant, caps) = unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DISPLAY) }
        .map_err(|_| "input_target_grant_invalid")?
        .ok_or("input_target_grant_missing")?;
    let digest = w::pages_digest(grant.source_owner, pid, grant.generation, caps)
        .ok_or("input_target_page_set_invalid")?;
    {
        let mut s = ACTOR.lock();
        if s.phase != Phase::Empty {
            return Err("input_target_owner_already_attempted");
        }
        s.phase = Phase::Mapping;
        s.generation = grant.generation;
        s.pages_digest = digest;
        s.binding_digest = lifecycle.binding_set_digest;
    }
    for slot in 0..2 {
        ACTOR.lock().pending = Some(slot);
        let perm = if slot == 0 {
            Perm::R | Perm::W
        } else {
            Perm::R
        };
        if let Err(error) =
            kagiroi_compat_rt::exo_page_map_rootless(&caps[slot], w::BASE + slot * 4096, perm)
        {
            BOUND_INIT_STATE.note_libos_failure(error);
            ACTOR.lock().phase = Phase::Unknown;
            return Err("input_target_map_unknown");
        }
        let mut s = ACTOR.lock();
        s.mapped |= 1 << slot;
        s.pending = None;
    }
    if !unsafe { w::initialize_page(w::BASE) } {
        ACTOR.lock().phase = Phase::Unknown;
        return Err("input_target_producer_not_fresh");
    }
    ACTOR.lock().phase = Phase::Waiting;
    Ok(())
}
/// Preserve the first actual preparation result without issuing an effect.
/// Before/partial mapping remains unpublishable under advance's mapped gate;
/// an initialized Waiting actor now has a failure transition to service.
pub(super) fn preparation_failed(failure: w::PreparationFailureV1) {
    let mut s = ACTOR.lock();
    if s.preparation_failure.is_none() && s.published.is_none() && s.devices.is_none() {
        s.preparation_failure = Some(failure);
    }
    s.phase = Phase::Unknown;
}
pub(super) fn canonical_ready(devices: [w::Device; 2]) -> Result<(), &'static str> {
    let mut s = ACTOR.lock();
    if s.phase != Phase::Waiting
        || s.devices.is_some()
        || s.mapped != 3
        || s.pending.is_some()
        || s.preparation_failure.is_some()
        || devices
            .iter()
            .any(|d| d.used_baseline != 0 || d.irq.delivered != 0 || d.irq.lost != 0)
    {
        s.phase = Phase::Unknown;
        return Err("input_target_canonical_ready_invalid");
    }
    s.devices = Some(devices);
    Ok(())
}
/// An open qualification session exclusively owns its two native input
/// devices. Keep ownership through sticky failure/closing: a failed GTK route
/// must not replay the same events into the regular Dawn UI. Before a session
/// opens the devices are ordinary input. This performs no query or effect.
#[cfg(feature = "mac-graphics-interaction12")]
pub(super) fn owns_regular_delivery(slot: usize) -> bool {
    let state = ACTOR.lock();
    state.devices.is_some() && slot < 2 && state.published.is_some()
}
/// The driver is stopping its devices. With no session open and no challenge
/// waiting, the actor closes: it will not answer a later challenge with
/// devices that are already stopped. A challenge that already waits is a
/// session the stop cuts short, reported through the ordinary failure record.
/// An open session keeps its own stop sequence. No effect is issued here.
pub(super) fn close_unobserved() {
    let mut s = ACTOR.lock();
    if s.phase != Phase::Waiting || s.published.is_some() {
        return;
    }
    s.phase = match unsafe { w::read_challenge(w::BASE + 4096) } {
        Ok(None) => Phase::Unobserved,
        Ok(Some(_)) | Err(()) => Phase::Unknown,
    };
}
/// Sole caller is the validated native used-batch path, after metadata and
/// before requeue/last_used_idx advance. This method performs no effect.
pub(super) fn capture(
    slot: usize,
    descriptor: u16,
    used_index: u16,
    irq_delivery: u64,
    kind: u16,
    code: u16,
    value: i32,
) {
    let mut s = ACTOR.lock();
    if libos_common::input_failure153::capture_is_held(to_input_failure_phase(s.phase)) {
        return;
    }
    // No session is open: this is ordinary input, not a qualification event.
    if s.phase == Phase::Waiting && s.published.is_none() {
        return;
    }
    if s.phase != Phase::Capturing || slot >= 2 || s.count >= w::MAX_EVENTS {
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            use libos_common::input_failure153::Cause;
            let cause = if s.phase != Phase::Capturing {
                Cause::CapturePhase
            } else if slot >= 2 {
                Cause::CaptureSlot
            } else {
                Cause::CaptureCapacity
            };
            let event = w::InputEvent {
                sequence: s.count as u32 + 1,
                slot: slot as u32,
                irq_delivery,
                used_index,
                descriptor,
                kind,
                code,
                value,
                endpoint: s
                    .ready
                    .and_then(|r| r.devices.get(slot).map(|d| d.dma.endpoint))
                    .unwrap_or(0),
            };
            record_first_input_failure(&mut s, cause, Some(event), [None, None], None, 0);
        }
        s.phase = Phase::Unknown;
        return;
    }
    let Some(ready) = s.ready else {
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            let rejected = w::InputEvent {
                sequence: s.count as u32 + 1,
                slot: slot as u32,
                irq_delivery,
                used_index,
                descriptor,
                kind,
                code,
                value,
                endpoint: 0,
            };
            record_first_input_failure(
                &mut s,
                libos_common::input_failure153::Cause::CaptureReady,
                Some(rejected),
                [None, None],
                None,
                0,
            );
        }
        s.phase = Phase::Unknown;
        return;
    };
    let index = s.count;
    s.events[index] = w::InputEvent {
        sequence: index as u32 + 1,
        slot: slot as u32,
        irq_delivery,
        used_index,
        descriptor,
        kind,
        code,
        value,
        endpoint: ready.devices[slot].dma.endpoint,
    };
    s.count += 1;
    if s.count > EVENT_LIMIT {
        #[cfg(feature = "mac-graphics-interaction12")]
        record_first_input_failure(
            &mut s,
            libos_common::input_failure153::Cause::CaptureEventLimit,
            None,
            [None, None],
            None,
            0,
        );
        s.phase = Phase::Unknown;
    }
}

fn to_input_failure_phase(phase: Phase) -> libos_common::input_failure153::Phase {
    use libos_common::input_failure153::Phase as P;
    match phase {
        Phase::Empty => P::Empty,
        Phase::Mapping => P::Mapping,
        Phase::Waiting => P::Waiting,
        Phase::ReadyAck => P::ReadyAck,
        Phase::OpenAck => P::OpenAck,
        Phase::GtkLaunchWaiting => P::GtkLaunchWaiting,
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        Phase::NextFrame => P::NextFrame,
        Phase::Capturing => P::Capturing,
        Phase::InputAck => P::InputAck,
        Phase::GtkInputDelivering => P::GtkInputDelivering,
        Phase::GtkInputWaiting => P::GtkInputWaiting,
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::InteractionArming => P::InteractionArming,
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::InteractionArmWaiting => P::InteractionArmWaiting,
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::TimingAck => P::TimingAck,
        Phase::Rendering => P::Rendering,
        Phase::FrameAck => P::FrameAck,
        Phase::Releasing => P::Releasing,
        Phase::GpuClosePending => P::GpuClosePending,
        Phase::GpuClosing => P::GpuClosing,
        Phase::InputStopPending => P::InputStopPending,
        Phase::Stopping => P::Stopping,
        Phase::Parent => P::Parent,
        Phase::FinalAck => P::FinalAck,
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::DiagnosticTail => P::DiagnosticTail,
        Phase::Final => P::Final,
        // Nothing is captured or published after an unobserved stop.
        Phase::Unobserved => P::Empty,
        Phase::Unknown => P::Unknown,
        Phase::Failed => P::Failed,
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn record_first_input_failure(
    s: &mut State,
    cause: libos_common::input_failure153::Cause,
    rejected: Option<w::InputEvent>,
    irqs: [Option<abi::pci_irq::LineObservation>; 2],
    irq_failure_slot: Option<u32>,
    checks: u64,
) {
    if s.input_failure153.is_some() {
        return;
    }
    use libos_common::input_failure153::Snapshot;
    let phase = to_input_failure_phase(s.phase);
    let value = Snapshot::capture(
        cause,
        phase,
        s.cycle,
        s.published.map_or(0, |p| p.0),
        s.ready,
        s.ready_digest,
        &s.events,
        s.count,
        rejected,
        irqs,
        irq_failure_slot,
        checks,
    );
    Snapshot::record_first(&mut s.input_failure153, value);
}

#[cfg(feature = "mac-graphics-interaction12")]
fn observe_capture_irqs(s: &mut State) -> Result<[abi::pci_irq::LineObservation; 2], ()> {
    use libos_common::input_failure153::Cause;
    let attempts = *BOUND_QUEUE_ATTEMPTS.lock();
    let mut observations = [None, None];
    for slot in 0..2 {
        let Some(attempt) = attempts[slot] else {
            record_first_input_failure(s, Cause::IrqSlot, None, observations, Some(slot as u32), 0);
            return Err(());
        };
        match BOUND_IRQS[attempt.input.irq_slot].observe_current() {
            Ok(value) => observations[slot] = Some(value),
            Err(_) => {
                record_first_input_failure(
                    s,
                    Cause::IrqObservation,
                    None,
                    observations,
                    Some(slot as u32),
                    0,
                );
                return Err(());
            }
        }
    }
    Ok([observations[0].ok_or(())?, observations[1].ok_or(())?])
}
fn publish(s: &mut State, sequence: u64, kind: u32, payload: &[u8]) -> Result<Digest256, ()> {
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    let digest = unsafe { w::publish_record(w::BASE, sequence, kind, payload, s.published) }?;
    #[cfg(feature = "mac-graphics-interaction12")]
    let digest =
        unsafe { transport::publish_record(w::BASE, sequence, kind, payload, s.published) }?;
    s.published = Some((sequence, digest));
    Ok(digest)
}
fn acked(s: &State, sequence: u64) -> Result<bool, ()> {
    acked_observed(s, sequence).map_err(|_| ())
}
/// The same single ACK check, keeping which part of it refused.
fn acked_observed(
    s: &State,
    sequence: u64,
) -> Result<bool, libos_common::input_parent_close::AckFailureV1> {
    use libos_common::input_parent_close::AckFailureV1 as F;
    let expected = s
        .published
        .filter(|v| v.0 == sequence)
        .ok_or(F::PublishedMismatch)?
        .1;
    match unsafe { w::read_ack(w::BASE + 4096, sequence) }.map_err(|()| F::ReadAck)? {
        None => Ok(false),
        Some((_, digest)) if digest == expected => {
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            if !unsafe { w::read_ack_consumed(w::BASE, sequence) }.map_err(|()| F::ReadConsumed)? {
                unsafe { w::mark_ack_consumed(w::BASE, sequence, digest) }
                    .map_err(|()| F::MarkConsumed)?;
            }
            #[cfg(feature = "mac-graphics-interaction12")]
            if !unsafe { transport::read_ack_consumed(w::BASE, sequence) }
                .map_err(|()| F::ReadConsumed)?
            {
                unsafe { transport::mark_ack_consumed(w::BASE, sequence, digest) }
                    .map_err(|()| F::MarkConsumed)?;
            }
            Ok(true)
        }
        _ => Err(F::DigestMismatch),
    }
}
/// The actual effects of the Parent step, each used once per call.
struct ParentCloseIo<'a> {
    s: &'a mut State,
}
impl libos_common::input_parent_close::ParentCloseIoV1 for ParentCloseIo<'_> {
    fn acked(
        &mut self,
        sequence: u64,
    ) -> Result<bool, libos_common::input_parent_close::AckFailureV1> {
        acked_observed(self.s, sequence)
    }
    fn poll_completion(
        &mut self,
    ) -> (
        Result<bool, libos_common::input_lifecycle::ChildPollFailureV1>,
        Option<isize>,
    ) {
        let mut status = None;
        let result = INPUT_LIFECYCLE.poll_completion_observed_with(|cap| {
            libos_common::eventtx::event_observe_recorded(cap, &mut status)
        });
        (result, status)
    }
    fn completion_evidence(
        &mut self,
    ) -> Option<(
        abi::input_lifecycle::InputLifecycleGrantV1,
        abi::eventtx::EventTxObserveReplyV1,
        abi::eventtx::EventTxObserveReplyV1,
    )> {
        INPUT_LIFECYCLE.completion_evidence()
    }
    fn scope(&self) -> Option<w::Scope> {
        self.s.ready.map(|ready| ready.scope)
    }
    fn stopped_digest(&self) -> Option<Digest256> {
        self.s.stopped_digest
    }
    fn published_sequence(&self) -> u64 {
        self.s.published.map_or(0, |p| p.0)
    }
    fn publish_parent_closed(&mut self, parent: &w::ParentClosed) -> Result<(), ()> {
        publish(self.s, FINAL_SEQUENCE, w::PARENT_CLOSED, &parent.encode()).map(|_| ())
    }
}
/// Keep only the first Parent refusal; later Unknown/cleanup never rewrites it.
fn note_parent_close_failure(
    s: &mut State,
    failure: libos_common::input_parent_close::ParentCloseFailureV1,
) {
    #[cfg(feature = "mac-graphics-interaction12")]
    if s.parent_close_failure.is_none() {
        s.render_stage = libos_common::input_parent_close::STAGE;
        s.capture_reason = failure.site as u32;
        s.parent_close_failure = Some(failure);
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    let _ = (s, failure);
}
fn current_irqs() -> Result<[abi::pci_irq::LineObservation; 2], ()> {
    let attempts = *BOUND_QUEUE_ATTEMPTS.lock();
    let mut out = [abi::pci_irq::LineObservation::default(); 2];
    for slot in 0..2 {
        let line = attempts[slot].ok_or(())?.input.irq_slot;
        out[slot] = BOUND_IRQS[line].observe_current().map_err(|_| ())?;
    }
    Ok(out)
}
enum Action {
    #[cfg(feature = "mac-graphics-interaction12")]
    DiagnosticTail,
    None,
    #[cfg(feature = "mac-graphics-interaction12")]
    ArmInteraction,
    #[cfg(feature = "mac-graphics-interaction12")]
    CheckInteractionArm,
    LaunchGtk,
    DeliverGtk,
    CheckGtkInput,
    Render(u32),
    Release,
    GpuClose,
    StopInput,
}
fn advance(s: &mut State) -> Result<Action, ()> {
    match s.phase {
        Phase::Empty
        | Phase::Mapping
        | Phase::Final
        | Phase::Unobserved
        | Phase::Stopping
        | Phase::Rendering
        | Phase::Releasing
        | Phase::GpuClosing => {}
        Phase::Failed => {
            let (sequence, digest) = s.published.ok_or(())?;
            let mut terminal = s.failed_ack.take().ok_or(())?;
            let result = terminal.poll_with(sequence, digest, || acked(s, sequence));
            s.failed_ack = Some(terminal);
            // Failed is sticky even when an ACK is absent or invalid. This
            // consumes only the original record and never republishes it.
            result.map_err(|_| ())?;
        }
        Phase::Unknown => {
            if s.mapped != 3 || s.failure_attempted {
                return Ok(Action::None);
            }
            let prior = s.published.map_or(0, |v| v.0);
            if prior != 0 && !acked(s, prior)? {
                return Ok(Action::None);
            }
            let scope = if let Some(ready) = s.ready {
                ready.scope
            } else {
                let Some(scope) = (unsafe { w::read_challenge(w::BASE + 4096) })? else {
                    return Ok(Action::None);
                };
                if scope.grant_generation != s.generation || scope.pages_digest != s.pages_digest {
                    return Err(());
                }
                scope
            };
            let failure = w::Failure {
                scope,
                code: if s.preparation_failure.is_some() {
                    2
                } else {
                    1
                },
                prior_sequence: prior,
                preparation: s.preparation_failure,
            };
            if !(if cfg!(feature = "mac-graphics-interaction12") {
                failure.valid_interaction()
            } else {
                failure.valid()
            }) {
                return Err(());
            }
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            use libos_common::mac_graphics_frame::encode_failure as encode_selected_failure;
            #[cfg(feature = "mac-graphics-interaction12")]
            use libos_common::mac_graphics_frame::encode_interaction_failure as encode_selected_failure;
            let bytes = encode_selected_failure(
                failure,
                s.render_stage,
                s.capture_reason,
                s.render_clear,
                None,
                crate::runtime::tasks::mac_graphics_gtk::failure_observation(),
                crate::runtime::tasks::mac_graphics_gtk::dbus_snapshot(),
                crate::runtime::tasks::mac_graphics_gtk::wait_guard_observation()?,
                crate::runtime::tasks::mac_graphics_keymap_owner::lifecycle_observation()?,
                crate::runtime::tasks::mac_graphics_gtk::activation_failure_observation()?,
            )
            .ok_or(())?;
            let bytes = if s.render_stage == 4
                && s.capture_reason
                    == libos_common::mac_graphics_frame::CompositionFailureV1::BeginSession as u32
            {
                let begin =
                    crate::runtime::tasks::mac_graphics_composition::begin_failure_observation()
                        .ok_or(())?;
                libos_common::mac_graphics_frame::attach_begin_observation(bytes, begin).ok_or(())?
            } else {
                bytes
            };
            #[cfg(feature = "mac-graphics-interaction12")]
            let input_failure153 = s.input_failure153;
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            let input_failure153: Option<libos_common::input_failure153::Snapshot> = None;
            #[cfg(feature = "mac-graphics-interaction12")]
            let parent_close = s.parent_close_failure.and_then(|failure| {
                libos_common::mac_graphics_frame::attach_parent_close_failure(bytes, failure)
            });
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            let parent_close: Option<
                [u8; libos_common::mac_graphics_frame::FAILURE_BYTES],
            > = None;
            let bytes = if let Some(snapshot) = input_failure153 {
                libos_common::mac_graphics_frame::attach_input_failure_observation(bytes, snapshot)
                    .ok_or(())?
            } else if let Some(bytes) = parent_close {
                // The header already names the site; an unattachable
                // tail falls back to the record without it.
                bytes
            } else {
                let bytes = libos_common::mac_graphics_frame::with_applicable_startup(
                    bytes,
                    crate::runtime::tasks::mac_graphics_gtk::startup_observation(),
                )
                .ok_or(())?;
                let bytes = libos_common::mac_graphics_frame::with_applicable_gtk_progress(
                    bytes,
                    crate::runtime::tasks::mac_graphics_gtk::gtk_progress_observation(),
                )
                .ok_or(())?;
                let bytes = libos_common::mac_graphics_frame::with_applicable_gtk_lifecycle(
                    bytes,
                    crate::runtime::tasks::mac_graphics_gtk::gtk_lifecycle_observation(),
                )
                .ok_or(())?;
                let bytes = libos_common::mac_graphics_frame::with_applicable_bootstrap_span(
                    bytes,
                    crate::runtime::tasks::mac_graphics_gtk::bootstrap_span_observation(),
                )
                .ok_or(())?;
                let bytes = libos_common::mac_graphics_frame::with_applicable_keymap_control(
                    bytes,
                    crate::runtime::tasks::mac_graphics_keymap_owner::control_progress_observation(
                    ),
                )
                .ok_or(())?;
                let bytes = libos_common::mac_graphics_frame::with_applicable_keymap_spawn(
                    bytes,
                    crate::runtime::tasks::mac_graphics_keymap_owner::spawn_progress_observation(),
                )
                .ok_or(())?;
                bytes
            };
            // Pure DTO preparation must succeed before reserving the
            // one-shot publication. Unknown writer effects still never replay.
            s.failure_attempted = true;
            publish(s, prior + 1, w::FAILED, &bytes)?;
            s.phase = Phase::Failed;
            let (sequence, digest) = s.published.ok_or(())?;
            s.failed_ack = libos_common::input_failure153::FailedAck::new(sequence, digest);
        }
        Phase::Waiting => {
            let Some(devices) = s.devices else {
                return Ok(Action::None);
            };
            let Some(mut scope) = (unsafe { w::read_challenge(w::BASE + 4096) })? else {
                return Ok(Action::None);
            };
            if scope.grant_generation != s.generation || scope.pages_digest != s.pages_digest {
                return Err(());
            }
            scope.address_root = devices[0].dma.address_root;
            let ready = w::Ready {
                scope,
                devices,
                binding_digest: s.binding_digest,
            };
            if !ready.valid() {
                return Err(());
            }
            let digest = publish(s, 1, w::READY, &ready.encode())?;
            s.ready = Some(ready);
            s.ready_digest = Some(digest);
            s.phase = Phase::ReadyAck;
        }
        Phase::ReadyAck => {
            if acked(s, 1)? {
                publish(s, 2, w::OPEN, &s.ready.ok_or(())?.scope.encode())?;
                s.phase = Phase::OpenAck;
            }
        }
        Phase::OpenAck => {
            if acked(s, 2)? {
                s.phase = Phase::GtkLaunchWaiting; // before one-shot spawn effects
                return Ok(Action::LaunchGtk);
            }
        }
        Phase::GtkLaunchWaiting => {
            if crate::runtime::tasks::mac_graphics_gtk::ready()
                .map_err(|_| ())?
                .is_some()
            {
                s.phase = Phase::Rendering;
                return Ok(Action::Render(1));
            }
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::InteractionArming => return Ok(Action::ArmInteraction),
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::InteractionArmWaiting => return Ok(Action::CheckInteractionArm),
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::TimingAck => {
            if acked(s, transport::timing_sequence(s.cycle).ok_or(())?)? {
                if s.cycle == interaction::CYCLES {
                    s.phase = Phase::GpuClosePending;
                } else {
                    s.cycle = s.cycle.checked_add(1).ok_or(())?;
                    s.count = 0;
                    s.events = [w::InputEvent::default(); w::MAX_EVENTS];
                    s.phase = Phase::Capturing;
                }
            }
        }
        Phase::Capturing => {
            if !s.armed_ack {
                s.armed_ack = acked(s, w::ARMED_SEQUENCE).map_err(|()| {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    record_first_input_failure(
                        s,
                        libos_common::input_failure153::Cause::ArmedAck,
                        None,
                        [None, None],
                        None,
                        0,
                    );
                })?;
            }
            if s.armed_ack && s.count == EVENT_LIMIT {
                let ready = s.ready.ok_or_else(|| {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    record_first_input_failure(
                        s,
                        libos_common::input_failure153::Cause::ReadyMissing,
                        None,
                        [None, None],
                        None,
                        0,
                    );
                })?;
                let ready_digest = s.ready_digest.ok_or_else(|| {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    record_first_input_failure(
                        s,
                        libos_common::input_failure153::Cause::ReadyDigest,
                        None,
                        [None, None],
                        None,
                        0,
                    );
                })?;
                #[cfg(feature = "mac-graphics-interaction12")]
                let irqs = observe_capture_irqs(s)?;
                #[cfg(not(feature = "mac-graphics-interaction12"))]
                let irqs = current_irqs()?;
                let input = w::Input {
                    scope: ready.scope,
                    ready_digest,
                    count: s.count as u32,
                    events: s.events,
                    irqs,
                };
                #[cfg(not(feature = "mac-graphics-interaction12"))]
                if !input.matches(&ready, input.ready_digest) || !input.program_complete(&ready) {
                    return Err(());
                }
                #[cfg(feature = "mac-graphics-interaction12")]
                let input = {
                    let prior_frame = s
                        .frame
                        .ok_or_else(|| {
                            record_first_input_failure(
                                s,
                                libos_common::input_failure153::Cause::PriorFrame,
                                None,
                                irqs.map(Some),
                                None,
                                0,
                            );
                        })?
                        .1;
                    let prefix = s.input.map_or(Digest256::zero(), |v| v.0.prefix_digest());
                    let value = interaction::InputCycleV1 {
                        cycle: s.cycle,
                        action: interaction::ActionV1::for_cycle(s.cycle).ok_or_else(|| {
                            record_first_input_failure(
                                s,
                                libos_common::input_failure153::Cause::CycleAction,
                                None,
                                irqs.map(Some),
                                None,
                                0,
                            );
                        })?,
                        prior_frame_digest: prior_frame,
                        prior_input_prefix: prefix,
                        input,
                    };
                    if !value.matches(&ready, s.cycle, prior_frame, prefix) {
                        let checks = (3u64 << 32)
                            | u64::from(ready.valid())
                            | (u64::from(value.input.matches(&ready, ready_digest)) << 1);
                        record_first_input_failure(
                            s,
                            libos_common::input_failure153::Cause::InputMatch,
                            None,
                            irqs.map(Some),
                            None,
                            checks,
                        );
                        return Err(());
                    }
                    s.previous_input = s.input;
                    value
                };
                let digest =
                    publish(s, input_sequence(s), w::INPUT, &input.encode()).map_err(|()| {
                        #[cfg(feature = "mac-graphics-interaction12")]
                        record_first_input_failure(
                            s,
                            libos_common::input_failure153::Cause::Publication,
                            None,
                            irqs.map(Some),
                            None,
                            0,
                        );
                    })?;
                s.input = Some((input, digest));
                s.input_digest = Some(digest);
                s.phase = Phase::InputAck;
            }
        }
        Phase::InputAck => {
            if acked(s, input_sequence(s))? {
                s.phase = Phase::GtkInputDelivering;
                return Ok(Action::DeliverGtk);
            }
        }
        Phase::GtkInputDelivering => {}
        Phase::GtkInputWaiting => return Ok(Action::CheckGtkInput),
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        Phase::NextFrame => {
            s.phase = Phase::Rendering;
            return Ok(Action::Render(3));
        }
        Phase::FrameAck => {
            let ordinal = frame_ordinal(&s.frame.ok_or(())?.0);
            if acked(s, frame_sequence(ordinal).ok_or(())?)? {
                s.phase = Phase::Releasing;
                return Ok(Action::Release);
            }
        }
        Phase::GpuClosePending => {
            s.phase = Phase::GpuClosing;
            return Ok(Action::GpuClose);
        }
        Phase::InputStopPending => {
            s.phase = Phase::Stopping;
            return Ok(Action::StopInput);
        }
        Phase::Parent => {
            // Existing local retirement has already issued the request. Root
            // waits for Stopped host ACK before polling/retiring its authority.
            use libos_common::input_parent_close as parent;
            match parent::step(&mut ParentCloseIo { s: &mut *s }, STOP_SEQUENCE) {
                Ok(parent::StepV1::Pending) => {}
                Ok(parent::StepV1::Published) => s.phase = Phase::FinalAck,
                Err(failure) => {
                    note_parent_close_failure(s, failure);
                    return Err(());
                }
            }
        }
        Phase::FinalAck => {
            if acked(s, FINAL_SEQUENCE)? {
                #[cfg(not(feature = "mac-graphics-interaction12"))]
                {
                    s.phase = Phase::Final;
                }
                #[cfg(feature = "mac-graphics-interaction12")]
                {
                    s.phase = Phase::DiagnosticTail;
                }
            }
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        Phase::DiagnosticTail => return Ok(Action::DiagnosticTail),
    }
    Ok(Action::None)
}
/// Called outside RUNTIME. No shutdown/syscall retry is performed after an
/// interrupted effect; Stopping/Unknown retain the complete original prefix.
pub(super) fn service() {
    let action = {
        let mut s = ACTOR.lock();
        match advance(&mut s) {
            Ok(a) => a,
            Err(()) => {
                if s.phase != Phase::Failed {
                    s.phase = Phase::Unknown;
                }
                Action::None
            }
        }
    };
    let result = match action {
        #[cfg(feature = "mac-graphics-interaction12")]
        Action::DiagnosticTail => {
            let digest = ACTOR
                .lock()
                .published
                .filter(|p| p.0 == FINAL_SEQUENCE)
                .ok_or(())
                .map(|p| p.1);
            digest
                .and_then(|d| crate::orchestrator::retirement::service_tail(d))
                .map(|done| {
                    if done {
                        ACTOR.lock().phase = Phase::Final;
                    }
                })
        }
        Action::None => return,
        #[cfg(feature = "mac-graphics-interaction12")]
        Action::ArmInteraction => arm_interaction(),
        #[cfg(feature = "mac-graphics-interaction12")]
        Action::CheckInteractionArm => check_interaction_arm(),
        Action::LaunchGtk => {
            let scope = ACTOR.lock().ready.map(|r| r.scope);
            scope
                .ok_or(())
                .and_then(|scope| {
                    #[cfg(feature = "mac-graphics-interaction12")]
                    crate::orchestrator::retirement::configure(scope)?;
                    crate::runtime::tasks::mac_graphics_keymap_owner::initialize(scope)
                })
                .and_then(|_| crate::runtime::tasks::mac_graphics_gtk::start().map_err(|_| ()))
        }
        Action::DeliverGtk => deliver_gtk_input(),
        Action::CheckGtkInput => check_gtk_input(),
        Action::Render(ordinal) => render_gpu_frame(ordinal),
        Action::Release => release_frame(),
        Action::GpuClose => close_gpu(),
        Action::StopInput => stop_input(),
    };
    if result.is_err() {
        crate::runtime::tasks::mac_graphics_composition::invalidate();
        ACTOR.lock().phase = Phase::Unknown;
    }
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
fn deliver_gtk_input() -> Result<(), ()> {
    let (ready, input, before) = {
        let s = ACTOR.lock();
        if s.phase != Phase::GtkInputDelivering {
            return Err(());
        }
        (
            s.ready.ok_or(())?,
            s.input.ok_or(())?,
            s.gtk_before.ok_or(())?,
        )
    };
    if crate::runtime::tasks::queue_mac_gtk_native_input(&ready, &input.0, input.1, before).is_err()
    {
        crate::runtime::tasks::mac_graphics_gtk::invalidate_input();
        return Err(());
    }
    let mut s = ACTOR.lock();
    if s.phase != Phase::GtkInputDelivering {
        return Err(());
    }
    s.phase = Phase::GtkInputWaiting;
    Ok(())
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
fn check_gtk_input() -> Result<(), ()> {
    let before = {
        let s = ACTOR.lock();
        if s.phase != Phase::GtkInputWaiting {
            return Err(());
        }
        s.gtk_before.ok_or(())?
    };
    let Some(seat) = crate::runtime::tasks::mac_gtk_seat_receipt()? else {
        return Ok(());
    };
    if !crate::runtime::tasks::mac_graphics_gtk::input_surface_updated(&before, &seat)
        .map_err(|_| ())?
    {
        return Ok(());
    }
    {
        let mut s = ACTOR.lock();
        if s.phase != Phase::GtkInputWaiting {
            return Err(());
        }
        s.gtk_seat = Some(seat);
        s.phase = Phase::Rendering;
    }
    render_gpu_frame(2)
}
fn current_clear_observation() -> Option<libos_common::mac_graphics_frame::ClearReadbackV1> {
    crate::drivers::virtio::gpu::virgl_clear_receipt().map(|receipt| {
        libos_common::mac_graphics_frame::ClearReadbackV1 {
            lifecycle_generation: receipt.lifecycle_generation,
            context_id: receipt.context_id,
            resource_id: receipt.resource_id,
            clear_fence: receipt.clear_fence,
            clear_used_idx: receipt.clear_used_idx,
            readback_fence: receipt.readback_fence,
            readback_used_idx: receipt.readback_used_idx,
            pixel_bgra_digest: receipt.pixel_bgra_digest,
        }
    })
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
fn render_gpu_frame(ordinal: u32) -> Result<(), ()> {
    let (ready, rd, input, seat) = {
        let mut s = ACTOR.lock();
        if s.phase != Phase::Rendering {
            return Err(());
        }
        s.render_stage = 4;
        s.capture_reason = 0;
        (
            s.ready.ok_or(())?,
            s.ready_digest.ok_or(())?,
            s.input,
            s.gtk_seat,
        )
    };
    let frame = crate::runtime::tasks::mac_graphics_composition::capture(
        ordinal,
        &ready,
        rd,
        input.as_ref().map(|(v, d)| (v, *d)),
        if ordinal == 1 { None } else { seat },
    )
    .map_err(|failure| {
        let clear = current_clear_observation();
        let mut s = ACTOR.lock();
        s.capture_reason = failure as u32;
        s.render_clear = clear;
    })?;
    ACTOR.lock().render_clear = Some(frame.clear);
    let bytes = frame.encode();
    let digest = w::record_digest(w::FRAME_SEQUENCES[ordinal as usize - 1], w::FRAME, &bytes);
    crate::runtime::tasks::mac_graphics_composition::bind(&frame, digest).map_err(|()| {
        ACTOR.lock().capture_reason =
            libos_common::mac_graphics_frame::CompositionFailureV1::RecordBinding as u32;
    })?;
    let mut s = ACTOR.lock();
    if s.phase != Phase::Rendering {
        return Err(());
    }
    s.render_stage = 8;
    let published = publish(
        &mut s,
        w::FRAME_SEQUENCES[ordinal as usize - 1],
        w::FRAME,
        &bytes,
    )
    .map_err(|()| {
        s.render_stage = 4;
        s.capture_reason =
            libos_common::mac_graphics_frame::CompositionFailureV1::RecordPublication as u32;
    })?;
    if published != digest {
        return Err(());
    }
    if ordinal == 1 {
        s.gtk_before = Some(frame.gtk);
    }
    s.render_clear = Some(frame.clear);
    s.frame = Some((frame, digest));
    s.phase = Phase::FrameAck;
    Ok(())
}
fn release_frame() -> Result<(), ()> {
    note_close_stage(9);
    let (frame, digest) = {
        let s = ACTOR.lock();
        if s.phase != Phase::Releasing {
            return Err(());
        }
        s.frame.ok_or(())?
    };
    crate::runtime::tasks::mac_graphics_composition::acknowledge(&frame, digest)
        .map_err(note_close_failure)?;
    let mut s = ACTOR.lock();
    if s.phase != Phase::Releasing {
        return Err(());
    }
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    match frame.ordinal {
        1 => {
            s.phase = Phase::Capturing;
            publish(&mut s, w::ARMED_SEQUENCE, w::ARMED, &frame.scope.encode())?;
        }
        2 => s.phase = Phase::NextFrame,
        3 => s.phase = Phase::GpuClosePending,
        _ => return Err(()),
    };
    #[cfg(feature = "mac-graphics-interaction12")]
    {
        let ordinal = frame.evidence.ordinal;
        if ordinal == 1 {
            s.phase = Phase::InteractionArming;
            drop(s);
            return Ok(());
        }
        drop(s);
        let timing = crate::runtime::tasks::mac_gtk_interaction_acknowledge(ordinal, digest)?;
        let mut s = ACTOR.lock();
        if s.phase != Phase::Releasing || ordinal != s.cycle + 1 {
            return Err(());
        }
        publish(
            &mut s,
            transport::timing_sequence(timing.cycle).ok_or(())?,
            transport::TIMING,
            &timing.encode(),
        )?;
        s.phase = Phase::TimingAck;
    }
    Ok(())
}
fn note_close_stage(stage: u32) {
    let mut s = ACTOR.lock();
    s.render_stage = stage;
    s.capture_reason = 0;
}
fn note_close_failure(failure: libos_common::mac_graphics_frame::CloseFailureV1) {
    let mut s = ACTOR.lock();
    s.render_stage = failure.stage;
    s.capture_reason = failure.reason;
}
fn close_gpu() -> Result<(), ()> {
    let closed = crate::runtime::tasks::mac_graphics_composition::shutdown(note_close_stage)
        .map_err(note_close_failure)?;
    note_close_stage(13);
    let mut s = ACTOR.lock();
    let (_, digest) = s.frame.ok_or(())?;
    if s.phase != Phase::GpuClosing
        || closed.composition.completed_frames != FRAME_LIMIT
        || !closed
            .composition
            .last_ack
            .is_some_and(|ack| ack.record_digest == digest)
        || closed.physical.last_frame_digest != digest
    {
        s.capture_reason = 321;
        return Err(());
    }
    s.gpu_closed = Some(closed.physical);
    s.composition_closed = Some(closed);
    s.phase = Phase::InputStopPending;
    Ok(())
}
fn stop_input() -> Result<(), ()> {
    note_close_stage(14);
    let outcome = shutdown_bound_input_exact();
    let mut s = ACTOR.lock();
    if !matches!(outcome, BoundInputShutdownV1::ParentRetirementPending) {
        use super::bound_input_retirement::BoundInputRetirementErrorV1 as E;
        s.capture_reason = match outcome {
            BoundInputShutdownV1::NotApplicable => 400,
            BoundInputShutdownV1::PreparationUnresolved => 401,
            BoundInputShutdownV1::Blocked(E::NotReady) => 402,
            BoundInputShutdownV1::Blocked(E::InvalidOwners) => 403,
            BoundInputShutdownV1::Blocked(E::Replay) => 404,
            BoundInputShutdownV1::Blocked(E::StopIncomplete(0)) => 405,
            BoundInputShutdownV1::Blocked(E::StopIncomplete(1)) => 406,
            BoundInputShutdownV1::Blocked(E::IrqMaskFailed(_)) => 407,
            BoundInputShutdownV1::Blocked(E::UnmapFailed(0, _)) => 408,
            BoundInputShutdownV1::Blocked(E::UnmapFailed(1, _)) => 409,
            _ => 410,
        };
        s.phase = Phase::Unknown;
        return Err(());
    }
    (|| {
        s.render_stage = 15;
        s.capture_reason = 420;
        let ready = s.ready.ok_or(())?;
        let attempts = *BOUND_QUEUE_ATTEMPTS.lock();
        let mut stopped = w::Stopped {
            scope: ready.scope,
            ready_digest: s.ready_digest.ok_or(())?,
            input_digest: s.input_digest.ok_or(())?,
            binding_digest: ready.binding_digest,
            unmap_mask: 3,
            reset_mask: 0,
            quiesced_mask: 0,
            gpu: s.gpu_closed.ok_or(())?,
            ..w::Stopped::default()
        };
        for slot in 0..2 {
            let attempt = attempts[slot].ok_or(())?;
            if attempt.stop_receipt.status_reset_confirmed {
                stopped.reset_mask |= 1 << slot;
            }
            if attempt.stop_receipt.queue_quiesced {
                stopped.quiesced_mask |= 1 << slot;
            }
            stopped.dma[slot] = BOUND_DMA_GATES[slot].observation().ok_or(())?;
            stopped.irqs[slot] = BOUND_IRQS[attempt.input.irq_slot]
                .delivery_snapshot()
                .ok_or(())?;
        }
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        if !stopped.matches(&ready, stopped.ready_digest, stopped.input_digest) {
            return Err(());
        }
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let payload = {
            let closed = s.composition_closed.ok_or(())?;
            let (frame, digest) = s.frame.ok_or(())?;
            let c = closed.composition.cleanup_terminal;
            let gpu_stopped = libos_common::mac_graphics_gpu::GpuStoppedV1 {
                stopped,
                context_id: closed.composition.context_id,
                output_resource: closed.composition.output_resource,
                cleanup_commands: 21,
                acknowledged_frame_digest: digest,
                cleanup_terminal: libos_common::mac_graphics_gpu::CommandV1 {
                    queue: c.queue,
                    context_id: c.context_id,
                    request_bytes: c.request_bytes,
                },
            };
            if !gpu_stopped.matches(
                &ready,
                stopped.ready_digest,
                stopped.input_digest,
                &frame,
                digest,
            ) {
                return Err(());
            }
            gpu_stopped.encode()
        };
        #[cfg(feature = "mac-graphics-interaction12")]
        let payload = {
            let closed = s.composition_closed.ok_or(())?;
            let (frame, digest) = s.frame.ok_or(())?;
            let (input, input_digest) = s.input.ok_or(())?;
            let c = closed.composition.cleanup_terminal;
            let value = libos_common::mac_graphics_interaction_stopped::InteractionGpuStoppedV1 {
                physical: stopped,
                context_id: closed.composition.context_id,
                output_resource: closed.composition.output_resource,
                cleanup_commands: 21,
                acknowledged_frame_digest: digest,
                input_prefix_digest: input.prefix_digest(),
                cleanup_terminal: libos_common::mac_graphics_gpu::CommandV1 {
                    queue: c.queue,
                    context_id: c.context_id,
                    request_bytes: c.request_bytes,
                },
            };
            if !value.matches(
                &ready,
                stopped.ready_digest,
                (&input, input_digest),
                &frame,
                digest,
            ) {
                return Err(());
            }
            value.encode()
        };
        s.capture_reason = 421;
        s.stopped_digest = Some(publish(&mut s, STOP_SEQUENCE, w::STOPPED, &payload)?);
        s.capture_reason = 0;
        s.phase = Phase::Parent;
        Ok(())
    })()
}
pub(super) fn exit_permitted() -> bool {
    matches!(
        ACTOR.lock().phase,
        Phase::Empty | Phase::Final | Phase::Unobserved
    )
}
#[cfg(feature = "mac-graphics-interaction12")]
include!("bound_input_interaction.rs");

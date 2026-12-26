// Closed interaction12 policy inside the same physical input owner. Mapping,
// used cursors, IRQ observations and actual retirement remain shared mechanisms.
fn arm_interaction() -> Result<(), ()> {
    let (ready, frame, digest) = {
        let mut s = ACTOR.lock();
        if s.phase != Phase::InteractionArming {
            return Err(());
        }
        let (frame, digest) = s.frame.ok_or(())?;
        if frame.evidence.ordinal != 1 || s.seat_binding.is_some() {
            return Err(());
        }
        s.phase = Phase::InteractionArmWaiting;
        (s.ready.ok_or(())?, frame, digest)
    };
    crate::runtime::tasks::prepare_mac_gtk_interaction(
        ready,
        frame.evidence.gtk,
        digest,
        crate::runtime::tasks::mac_graphics_interaction_clock::sample_ms,
    )
}
fn check_interaction_arm() -> Result<(), ()> {
    let Some(binding) = crate::runtime::tasks::mac_gtk_interaction_binding()? else {
        return Ok(());
    };
    let mut s = ACTOR.lock();
    if s.phase != Phase::InteractionArmWaiting || s.seat_binding.is_some() {
        return Err(());
    }
    publish(
        &mut s,
        transport::ARMED_SEQUENCE,
        transport::ARMED,
        &binding.encode(),
    )?;
    s.seat_binding = Some(binding);
    s.phase = Phase::Capturing;
    Ok(())
}
fn deliver_gtk_input() -> Result<(), ()> {
    let input = {
        let mut s = ACTOR.lock();
        if s.phase != Phase::GtkInputDelivering {
            return Err(());
        }
        // Reserve the one queue effect before touching Wayland's actual outbox.
        s.phase = Phase::GtkInputWaiting;
        s.input.ok_or(())?.0
    };
    crate::runtime::tasks::queue_mac_gtk_interaction(input)
}
fn check_gtk_input() -> Result<(), ()> {
    let Some((ordinal, snapshot, seat)) = crate::runtime::tasks::mac_gtk_interaction_ready()?
    else {
        return Ok(());
    };
    {
        let mut s = ACTOR.lock();
        if s.phase != Phase::GtkInputWaiting || ordinal != s.cycle + 1 || s.retained_gtk.is_some() {
            return Err(());
        }
        s.retained_gtk = Some(snapshot);
        s.gtk_seat = Some(seat);
        s.phase = Phase::Rendering;
    }
    render_gpu_frame(ordinal)
}
fn render_gpu_frame(ordinal: u32) -> Result<(), ()> {
    let (ready, ready_digest, input, previous, binding, seat, retained) = {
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
            s.previous_input,
            s.seat_binding,
            s.gtk_seat,
            s.retained_gtk.take(),
        )
    };
    let frame = crate::runtime::tasks::mac_graphics_composition::capture(
        ordinal,
        &ready,
        ready_digest,
        input.as_ref().map(|(v, d)| (v, *d)),
        if ordinal == 1 { None } else { seat },
        if ordinal == 1 { None } else { binding.as_ref() },
        previous.as_ref().map(|(v, d)| (v, *d)),
        retained,
    )
    .map_err(|failure| {
        let clear = current_clear_observation();
        let mut s = ACTOR.lock();
        s.capture_reason = failure as u32;
        s.render_clear = clear;
    })?;
    let bytes = frame.encode();
    let sequence = transport::frame_sequence(ordinal).ok_or(())?;
    let digest = transport::record_digest(sequence, transport::FRAME, &bytes);
    crate::runtime::tasks::mac_graphics_composition::bind(&frame, digest).map_err(|()| {
        ACTOR.lock().capture_reason =
            libos_common::mac_graphics_frame::CompositionFailureV1::RecordBinding as u32;
    })?;
    let mut s = ACTOR.lock();
    if s.phase != Phase::Rendering {
        return Err(());
    }
    s.render_stage = 8;
    if publish(&mut s, sequence, transport::FRAME, &bytes).map_err(|()| {
        s.render_stage = 4;
        s.capture_reason =
            libos_common::mac_graphics_frame::CompositionFailureV1::RecordPublication as u32;
    })? != digest
    {
        return Err(());
    }
    s.render_clear = Some(frame.evidence.clear);
    s.frame = Some((frame, digest));
    s.phase = Phase::FrameAck;
    Ok(())
}

// Policy stays with DisplayOS; the input driver supplies only its validated
// immutable Input record. No QMP event, scheduler nudge or hidden key is added.
struct MacSeatState {
    outbox: seat_output::Outbox,
    keyboard: Option<seat_input::Resource>,
    pointer: Option<seat_input::Resource>,
    focus: Option<seat_input::Focus>,
    before: Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>,
    input_digest: Option<abi::proof::Digest256>,
    native_wire_digest: [u8; 32],
    sender_closed: bool,
    focus_written_end: u64,
    native_start: u64,
    native_end: u64,
    delivered_mask: u32,
    delivered_count: u32,
    positive_writes: u32,
    commit_at_delivery: u64,
    expected_mask: u32,
    pointer_route: u32,
    pointer_global_fixed: [i32; 2],
    target_rect: [i32; 4],
    relay: Option<crate::runtime::tasks::mac_graphics_keymap_contract::Receipt>,
    interaction_arm: Option<MacInteractionArm>,
    interaction: Option<crate::runtime::tasks::mac_graphics_interaction_contract::Run>,
    interaction_owned: Option<crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot>,
    interaction_latest: Option<libos_common::mac_graphics_gtk_surface::GtkSurfaceV1>,
    interaction_clock: Option<fn() -> Option<u64>>,
}
#[derive(Clone, Copy)]
struct MacInteractionArm {
    ready: libos_common::input_target_window::Ready,
    before: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    frame_digest: abi::proof::Digest256,
    focus_end: u64,
}
impl MacSeatState {
    fn new() -> Self {
        Self {
            outbox: seat_output::Outbox::new(),
            keyboard: None,
            pointer: None,
            focus: None,
            before: None,
            input_digest: None,
            native_wire_digest: [0; 32],
            sender_closed: false,
            focus_written_end: 0,
            native_start: 0,
            native_end: 0,
            delivered_mask: 0,
            delivered_count: 0,
            positive_writes: 0,
            commit_at_delivery: 0,
            expected_mask: 0,
            pointer_route: 0,
            pointer_global_fixed: [0; 2],
            target_rect: [0; 4],
            relay: None,
            interaction_arm: None,
            interaction: None,
            interaction_owned: None,
            interaction_latest: None,
            interaction_clock: None,
        }
    }
}
// WaylandClient is cloned only for presentable-surface replay shadows. Such a shadow must
// never clone a live outbound FD, pending write or native delivery authority.
impl Clone for MacSeatState {
    fn clone(&self) -> Self {
        let mut shadow = Self::new();
        shadow.outbox.invalidate(seat_input::Error::Retired);
        shadow
    }
}
fn mac_seat_pointer(client: &mut WaylandClient, id: u32) -> bool {
    if id == 0 || client.mac_seat.pointer.is_some() {
        return false;
    }
    client.mac_seat.pointer = Some(seat_input::Resource {
        object: id,
        version: 1,
        device: seat_input::Device::Pointer,
    });
    true
}
fn mac_seat_keyboard(client: &mut WaylandClient, id: u32) -> bool {
    use seat_input::{Device, Event, Resource, US_KEYMAP};
    if id == 0 || client.mac_seat.keyboard.is_some() {
        return false;
    }
    let resource = Resource {
        object: id,
        version: 1,
        device: Device::Keyboard,
    };
    let Ok(packet) = seat_input::encode(resource, Event::Keymap { source: US_KEYMAP }) else {
        crate::runtime::tasks::mac_graphics_gtk::note_seat_bootstrap_failure(
            client.peer_pid,
            client.tag,
            id,
            "keymap_wire",
            None,
            None,
        );
        return false;
    };
    let Some(start) = client
        .mac_seat
        .outbox
        .frontier()
        .checked_add(client.sendq.len() as u64)
    else {
        return false;
    };
    let request = match crate::runtime::tasks::mac_graphics_keymap_owner::queue(
        client.peer_pid,
        client.tag,
        id,
        client.fd,
        start,
    ) {
        Ok(r) => r,
        Err(()) => {
            crate::runtime::tasks::mac_graphics_gtk::note_seat_bootstrap_failure(
                client.peer_pid,
                client.tag,
                id,
                "helper_prepare",
                None,
                None,
            );
            return false;
        }
    };
    if client
        .mac_seat
        .outbox
        .queue_keymap(start, packet, request)
        .is_err()
    {
        crate::runtime::tasks::mac_graphics_gtk::note_seat_bootstrap_failure(
            client.peer_pid,
            client.tag,
            id,
            "keymap_frontier",
            None,
            None,
        );
        client.mac_seat.outbox.invalidate(seat_input::Error::Fd);
        return false;
    }
    client.sendq.extend_from_slice(packet.bytes());
    client.mac_seat.keyboard = Some(resource);
    true
}
fn mac_seat_send(client: &mut WaylandClient) -> Result<usize, Error> {
    use seat_input::{MacCause, WriteOutcome};
    let current_focus = client.mac_seat.focus.filter(|focus| {
        crate::ui::compositor::focused_id() == Some(focus.window_id as u16)
            && client
                .surfaces
                .get(&focus.surface_id)
                .is_some_and(|surface| surface.mapped)
            && focus.peer_pid == client.peer_pid
            && focus.client_id == u64::from(client.tag)
    });
    let plan = client
        .mac_seat
        .outbox
        .prepare(&client.sendq, current_focus)
        .map_err(|_| Error::IOError)?;
    let sent = if let Some(request) = plan.keymap {
        match crate::runtime::tasks::mac_graphics_keymap_owner::observe(request) {
            Ok(Some(receipt)) => {
                client.mac_seat.relay = Some(receipt);
                client.mac_seat.sender_closed = true;
                Ok(plan.count)
            }
            Ok(None) => Err(Error::WouldBlock),
            Err(()) => Err(Error::IOError),
        }
    } else {
        unix_socket::send(client.fd, &client.sendq[..plan.count])
    };
    let outcome = match sent {
        Ok(bytes) if bytes > 0 => WriteOutcome::Written {
            bytes,
            fd_sent: plan.keymap.is_some(),
        },
        Err(Error::WouldBlock) => WriteOutcome::WouldBlock,
        _ => WriteOutcome::Unknown,
    };
    let observed = client
        .mac_seat
        .outbox
        .observe(plan, outcome, current_focus)
        .map_err(|_| Error::IOError)?;
    // The relay receipt proves the write and helper cleanup; this clock is the
    // parent's observation/frontier release, not a timestamp inside sendmsg.
    #[cfg(feature = "mac-graphics-interaction12")]
    if observed.keymap_completed {
        crate::runtime::tasks::mac_graphics_gtk::observe_startup_milestone(
            client.peer_pid,
            client.tag,
            2,
        );
    }
    if matches!(sent, Ok(bytes) if bytes > 0) {
        client.mac_seat.positive_writes = client
            .mac_seat
            .positive_writes
            .checked_add(1)
            .ok_or(Error::IOError)?;
    }
    if let Some(delivery) = observed.delivered {
        match delivery.cause {
            MacCause::Baseline => client.mac_seat.focus_written_end = delivery.actual_write_end,
            MacCause::Native(event) => {
                if client.mac_seat.interaction.is_some() {
                    let focus = mac_interaction_focus(client).ok_or(Error::IOError)?;
                    let clock = client.mac_seat.interaction_clock.ok_or(Error::IOError)?;
                    let sample = if event.sequence == 1 { clock() } else { None };
                    client
                        .mac_seat
                        .interaction
                        .as_mut()
                        .unwrap()
                        .delivered(
                            event,
                            delivery.queue_start,
                            delivery.queue_end,
                            delivery.actual_write_end,
                            focus,
                            sample,
                        )
                        .map_err(|_| Error::IOError)?;
                    return sent;
                }
                let mask = 1u32
                    .checked_shl(event.sequence.checked_sub(1).ok_or(Error::IOError)?)
                    .ok_or(Error::IOError)?;
                if client.mac_seat.delivered_mask & mask != 0 {
                    return Err(Error::IOError);
                }
                client.mac_seat.delivered_mask |= mask;
                client.mac_seat.delivered_count += 1;
                if client.mac_seat.delivered_mask == client.mac_seat.expected_mask {
                    client.mac_seat.commit_at_delivery = client
                        .mac_seat
                        .focus
                        .and_then(|f| client.surfaces.get(&f.surface_id))
                        .map_or(0, |s| u64::from(s.commit_count));
                }
            }
        }
    }
    sent
}
fn mac_queue_packet(
    client: &mut WaylandClient,
    focus: seat_input::Focus,
    cause: seat_input::MacCause,
    floor: u32,
    packet: seat_input::Packet,
) -> Result<u64, ()> {
    let start = client
        .mac_seat
        .outbox
        .frontier()
        .checked_add(client.sendq.len() as u64)
        .ok_or(())?;
    client
        .mac_seat
        .outbox
        .queue_delivery(focus, cause, floor, packet, start)
        .map_err(|_| ())?;
    client.sendq.extend_from_slice(packet.bytes());
    Ok(start)
}

pub(crate) fn queue_mac_gtk_native_input(
    ready: &libos_common::input_target_window::Ready,
    input: &libos_common::input_target_window::Input,
    input_digest: abi::proof::Digest256,
    before: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) -> Result<(), ()> {
    use libos_common::input_target_window as target;
    use seat_input::{Event, Fixed, Focus, MacCause};
    use sha2::Digest;
    if !before.valid()
        || !input.matches(ready, input.ready_digest)
        || !input.program_complete(ready)
        || target::record_digest(target::INPUT_SEQUENCE, target::INPUT, &input.encode())
            != input_digest
    {
        return Err(());
    }
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let client = runtime
        .clients
        .iter_mut()
        .find(|c| c.tag == before.client_tag)
        .ok_or(())?;
    if client.peer_pid != before.peer_pid
        || client.app_id_label() != crate::runtime::tasks::mac_graphics_gtk::APP_ID
        || client.mac_seat.input_digest.is_some()
        || client.mac_seat.interaction_arm.is_some()
        || client.mac_seat.outbox.error().is_some()
        || client.mac_seat.outbox.keymap().is_none()
        || !client.mac_seat.sender_closed
        || !client
            .toplevels
            .get(&before.toplevel_id)
            .is_some_and(|top| top.visible && u32::from(top.window_id()) == before.window_id)
        || !client
            .xdg_surfaces
            .get(&before.xdg_surface_id)
            .is_some_and(|xdg| xdg.mapped_ready && xdg.wl_surface_id == before.surface_id)
    {
        return Err(());
    }
    let mut rect = None;
    crate::ui::compositor::with_window_mut(before.window_id as u16, |win| {
        if win.visible
            && win.ext.is_none()
            && win
                .owner
                .is_some_and(|owner| owner.belongs_to(before.client_tag, before.toplevel_id))
        {
            rect = Some(win.client_rect());
        }
        false
    });
    let rect = rect.ok_or(())?;
    let (width, height) = crate::drivers::framebuffer::fb_size().ok_or(())?;
    let width = i64::try_from(width).map_err(|_| ())?;
    let height = i64::try_from(height).map_err(|_| ())?;
    let abs_x = input.events[6].value;
    let abs_y = input.events[7].value;
    let global_x = Fixed::ratio(i64::from(abs_x) * width, 32767).map_err(|_| ())?;
    let global_y = Fixed::ratio(i64::from(abs_y) * height, 32767).map_err(|_| ())?;
    let x = Fixed::raw(
        i32::try_from(i64::from(global_x.bits()) - i64::from(rect.x) * 256).map_err(|_| ())?,
    );
    let y = Fixed::raw(
        i32::try_from(i64::from(global_y.bits()) - i64::from(rect.y) * 256).map_err(|_| ())?,
    );
    let inside = x.bits() >= 0
        && y.bits() >= 0
        && i64::from(x.bits()) < i64::from(rect.w) * 256
        && i64::from(y.bits()) < i64::from(rect.h) * 256;
    let keyboard = client.mac_seat.keyboard.ok_or(())?;
    let pointer = client.mac_seat.pointer.ok_or(())?;
    let focus = Focus {
        peer_pid: client.peer_pid,
        client_id: u64::from(client.tag),
        window_id: before.window_id,
        surface_id: before.surface_id,
        epoch: 1,
    };
    // The same ordinary compositor focus owns the wire route. No protected
    // ui/input source is edited and no unobserved key/button is synthesized.
    crate::ui::compositor::set_focus(Some(before.window_id as u16));
    client.mac_seat.focus = Some(focus);
    client.mac_seat.before = Some(before);
    client.mac_seat.input_digest = Some(input_digest); // consume before queue effects
    client.mac_seat.pointer_route = if inside { 2 } else { 1 };
    client.mac_seat.pointer_global_fixed = [global_x.bits(), global_y.bits()];
    client.mac_seat.target_rect = [rect.x, rect.y, rect.w, rect.h];
    client.mac_seat.expected_mask = if inside {
        libos_common::mac_graphics_seat::NATIVE_MASK
    } else {
        libos_common::mac_graphics_seat::KEYBOARD_MASK
    };
    let keyboard_serial = client.next_serial();
    let enter = seat_input::encode(
        keyboard,
        Event::KeyboardEnter {
            serial: keyboard_serial,
            surface: before.surface_id,
            pressed: &[],
        },
    )
    .map_err(|_| ())?;
    mac_queue_packet(client, focus, MacCause::Baseline, 0, enter)?;
    let modifiers_serial = client.next_serial();
    let modifiers = seat_input::encode(
        keyboard,
        Event::Modifiers {
            serial: modifiers_serial,
            depressed: 0,
            latched: 0,
            locked: 0,
            group: 0,
        },
    )
    .map_err(|_| ())?;
    mac_queue_packet(client, focus, MacCause::Baseline, 0, modifiers)?;
    if inside {
        let pointer_serial = client.next_serial();
        let enter = seat_input::encode(
            pointer,
            Event::PointerEnter {
                serial: pointer_serial,
                surface: before.surface_id,
                x,
                y,
            },
        )
        .map_err(|_| ())?;
        mac_queue_packet(client, focus, MacCause::Baseline, 0, enter)?;
    }
    let mut native_hash = sha2::Sha256::new();
    let mut floor = 0;
    let time_ms = crate::orchestrator::monotonic_ms() as u32; // wl_* time wraps at 32 bits
    for index in [0usize, 1, 3, 4, 8] {
        if index == 8 && !inside {
            continue;
        }
        let event = input.events[index];
        let packet = if index == 8 {
            seat_input::motion_report(pointer, time_ms, x, y).map_err(|_| ())?
        } else {
            let serial = client.next_serial();
            seat_input::encode(
                keyboard,
                Event::Key {
                    serial,
                    time_ms,
                    evdev: u32::from(event.code),
                    pressed: event.value == 1,
                },
            )
            .map_err(|_| ())?
        };
        let start = mac_queue_packet(client, focus, MacCause::Native(event), floor, packet)?;
        if index == 0 {
            client.mac_seat.native_start = start;
        }
        client.mac_seat.native_end = start.checked_add(packet.bytes().len() as u64).ok_or(())?;
        native_hash.update(packet.bytes());
        floor = event.sequence;
    }
    client.mac_seat.native_wire_digest = native_hash.finalize().into();
    Ok(())
}

pub(crate) fn mac_gtk_seat_receipt()
-> Result<Option<libos_common::mac_graphics_seat::GtkSeatV1>, ()> {
    use libos_common::mac_graphics_seat::GtkSeatV1;
    use sha2::Digest;
    let guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_ref().ok_or(())?;
    let mut clients = runtime
        .clients
        .iter()
        .filter(|c| c.mac_seat.input_digest.is_some());
    let Some(client) = clients.next() else {
        return Ok(None);
    };
    if clients.next().is_some() || client.mac_seat.outbox.error().is_some() {
        return Err(());
    }
    let s = &client.mac_seat;
    if s.delivered_mask != s.expected_mask || s.delivered_count != s.expected_mask.count_ones() {
        return Ok(None);
    }
    let before = s.before.ok_or(())?;
    let focus = s.focus.ok_or(())?;
    if crate::ui::compositor::focused_id() != Some(before.window_id as u16) {
        return Err(());
    }
    let keymap = s.outbox.keymap().ok_or(())?;
    let receipt = GtkSeatV1 {
        pid: before.pid,
        client_tag: client.tag,
        window_id: before.window_id,
        surface_id: before.surface_id,
        focus_epoch: focus.epoch,
        keyboard_object: s.keyboard.ok_or(())?.object,
        pointer_object: s.pointer.ok_or(())?.object,
        keymap_size: keymap.request.keymap_len,
        native_count: s.delivered_count,
        native_mask: s.delivered_mask,
        positive_writes: s.positive_writes,
        sender_fd_closed: s.sender_closed,
        keymap_digest: keymap.request.keymap_digest,
        input_digest: s.input_digest.ok_or(())?.0,
        before_surface_digest: sha2::Sha256::digest(before.encode()).into(),
        before_commit: before.commit_sequence,
        before_revision: before.owned_revision,
        commit_at_delivery: s.commit_at_delivery,
        keymap_start: keymap.start,
        keymap_end: keymap.end,
        keymap_written_end: keymap.actual_end,
        focus_written_end: s.focus_written_end,
        native_start: s.native_start,
        native_end: s.native_end,
        native_written_end: s.outbox.frontier(),
        native_wire_digest: s.native_wire_digest,
        pointer_route: s.pointer_route,
        pointer_global_fixed: s.pointer_global_fixed,
        target_rect: s.target_rect,
        helper_request_nonce: s.relay.ok_or(())?.request.request_nonce,
        helper_request_seq: s.relay.ok_or(())?.request_seq,
        helper_request_trace: s.relay.ok_or(())?.request_trace,
        helper_exit_status: s.relay.ok_or(())?.exit_status,
        helper_outcome: s.relay.ok_or(())?.outcome,
    };
    receipt
        .matches_before(&before)
        .then_some(Some(receipt))
        .ok_or(())
}

// New explicit profile only. These functions are not registered by this
// candidate: the integration owner binds them to the sealed interaction12
// collector, actual publication/flush hooks and its twelve-frame ACK window.
fn mac_interaction_focus(
    client: &WaylandClient,
) -> Option<libos_common::mac_graphics_interaction::FocusV1> {
    let f = client.mac_seat.focus?;
    if crate::ui::compositor::focused_id() != Some(f.window_id as u16)
        || f.peer_pid != client.peer_pid
        || f.client_id != u64::from(client.tag)
        || !client.surfaces.get(&f.surface_id).is_some_and(|s| s.mapped)
    {
        return None;
    }
    let focus = libos_common::mac_graphics_interaction::FocusV1 {
        gtk_pid: f.peer_pid,
        client_tag: client.tag,
        window_id: f.window_id,
        surface_id: f.surface_id,
        epoch: f.epoch,
        keyboard_object: client.mac_seat.keyboard?.object,
        pointer_object: client.mac_seat.pointer?.object,
    };
    focus.valid().then_some(focus)
}
fn mac_interaction_binding(
    client: &WaylandClient,
) -> Option<libos_common::mac_graphics_interaction::SeatBindingV1> {
    let arm = client.mac_seat.interaction_arm?;
    let written = client.mac_seat.outbox.keymap()?;
    let relay = client.mac_seat.relay?;
    if client.mac_seat.outbox.frontier() < arm.focus_end
        || client.mac_seat.focus_written_end != arm.focus_end
    {
        return None;
    }
    let binding = libos_common::mac_graphics_interaction::SeatBindingV1 {
        focus: mac_interaction_focus(client)?,
        request_seq: relay.request_seq,
        request_trace: relay.request_trace,
        helper_pid: relay.helper_pid,
        helper_exit_status: relay.exit_status,
        keymap_written_end: written.actual_end,
        focus_written_end: arm.focus_end,
        sender_closed: client.mac_seat.sender_closed,
        pointer_route: client.mac_seat.pointer_route,
        request: relay.request,
        outcome: relay.outcome,
    };
    (written.request == relay.request && binding.valid()).then_some(binding)
}
fn mac_interaction_invalidate(client: &mut WaylandClient) {
    use crate::runtime::tasks::mac_graphics_interaction_contract::Error;
    client.mac_seat.outbox.invalidate(seat_input::Error::Order);
    if let Some(run) = client.mac_seat.interaction.as_mut() {
        run.invalidate(Error::Order);
    }
}

/// One initial GTK focus effect, after the acknowledged initial frame. Keymap
/// helper/send/exit must already have completed. Reentry is never a refocus.
/// Clock callback is a verified, nonblocking observational sampler of the same
/// architectural physical-counter millisecond clock; it must not dispatch, reenter Wayland, acquire
/// its guard or use a soft-clock fallback. Provider registration is owner work.
pub(crate) fn prepare_mac_gtk_interaction(
    ready: libos_common::input_target_window::Ready,
    before: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
    baseline_frame_digest: abi::proof::Digest256,
    actual_clock_ms: fn() -> Option<u64>,
) -> Result<(), ()> {
    use seat_input::{Event, Fixed, Focus, MacCause};
    if !ready.valid() || !before.valid() || baseline_frame_digest.is_zero() {
        return Err(());
    }
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let client = runtime
        .clients
        .iter_mut()
        .find(|c| c.tag == before.client_tag)
        .ok_or(())?;
    if client.peer_pid != before.peer_pid
        || client.app_id_label() != crate::runtime::tasks::mac_graphics_gtk::APP_ID
        || client.mac_seat.input_digest.is_some()
        || client.mac_seat.interaction_arm.is_some()
        || client.mac_seat.focus.is_some()
        || client.mac_seat.outbox.error().is_some()
        || client.mac_seat.outbox.keymap().is_none()
        || !client.mac_seat.sender_closed
        || !client
            .toplevels
            .get(&before.toplevel_id)
            .is_some_and(|top| top.visible && u32::from(top.window_id()) == before.window_id)
        || !client
            .xdg_surfaces
            .get(&before.xdg_surface_id)
            .is_some_and(|xdg| xdg.mapped_ready && xdg.wl_surface_id == before.surface_id)
    {
        return Err(());
    }
    let mut rect = None;
    crate::ui::compositor::with_window_mut(before.window_id as u16, |win| {
        if win.visible
            && win.ext.is_none()
            && win
                .owner
                .is_some_and(|owner| owner.belongs_to(before.client_tag, before.toplevel_id))
        {
            rect = Some(win.client_rect());
        }
        false
    });
    let rect = rect.ok_or(())?;
    let (width, height) = crate::drivers::framebuffer::fb_size().ok_or(())?;
    let global_x =
        Fixed::ratio(8192 * i64::try_from(width).map_err(|_| ())?, 32767).map_err(|_| ())?;
    let global_y =
        Fixed::ratio(16384 * i64::try_from(height).map_err(|_| ())?, 32767).map_err(|_| ())?;
    let x = Fixed::raw(
        i32::try_from(i64::from(global_x.bits()) - i64::from(rect.x) * 256).map_err(|_| ())?,
    );
    let y = Fixed::raw(
        i32::try_from(i64::from(global_y.bits()) - i64::from(rect.y) * 256).map_err(|_| ())?,
    );
    let inside = x.bits() >= 0
        && y.bits() >= 0
        && i64::from(x.bits()) < i64::from(rect.w) * 256
        && i64::from(y.bits()) < i64::from(rect.h) * 256;
    let keyboard = client.mac_seat.keyboard.ok_or(())?;
    let pointer = client.mac_seat.pointer.ok_or(())?;
    let focus = Focus {
        peer_pid: client.peer_pid,
        client_id: u64::from(client.tag),
        window_id: before.window_id,
        surface_id: before.surface_id,
        epoch: 1,
    };
    // Latch before queue effects so an unknown/partial result cannot replay.
    client.mac_seat.interaction_arm = Some(MacInteractionArm {
        ready,
        before,
        frame_digest: baseline_frame_digest,
        focus_end: 0,
    });
    client.mac_seat.interaction_clock = Some(actual_clock_ms);
    client.mac_seat.interaction_latest = Some(before);
    client.mac_seat.focus = Some(focus);
    client.mac_seat.pointer_route = if inside { 2 } else { 1 };
    client.mac_seat.pointer_global_fixed = [global_x.bits(), global_y.bits()];
    client.mac_seat.target_rect = [rect.x, rect.y, rect.w, rect.h];
    crate::ui::compositor::set_focus(Some(before.window_id as u16));
    let result = (|| {
        let enter = seat_input::encode(
            keyboard,
            Event::KeyboardEnter {
                serial: client.next_serial(),
                surface: before.surface_id,
                pressed: &[],
            },
        )
        .map_err(|_| ())?;
        mac_queue_packet(client, focus, MacCause::Baseline, 0, enter)?;
        let modifiers = seat_input::encode(
            keyboard,
            Event::Modifiers {
                serial: client.next_serial(),
                depressed: 0,
                latched: 0,
                locked: 0,
                group: 0,
            },
        )
        .map_err(|_| ())?;
        mac_queue_packet(client, focus, MacCause::Baseline, 0, modifiers)?;
        if inside {
            let enter = seat_input::encode(
                pointer,
                Event::PointerEnter {
                    serial: client.next_serial(),
                    surface: before.surface_id,
                    x,
                    y,
                },
            )
            .map_err(|_| ())?;
            mac_queue_packet(client, focus, MacCause::Baseline, 0, enter)?;
        }
        client.mac_seat.interaction_arm.as_mut().unwrap().focus_end = client
            .mac_seat
            .outbox
            .frontier()
            .checked_add(client.sendq.len() as u64)
            .ok_or(())?;
        Ok(())
    })();
    if result.is_err() {
        mac_interaction_invalidate(client);
    }
    result
}

/// Queueing Enter/Modifiers is not focus delivery. This read-side entry waits
/// for Outbox's actual fixed baseline byte frontier before arming the actor.
pub(crate) fn mac_gtk_interaction_binding()
-> Result<Option<libos_common::mac_graphics_interaction::SeatBindingV1>, ()> {
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let mut candidates = runtime
        .clients
        .iter_mut()
        .filter(|c| c.mac_seat.interaction_arm.is_some());
    let client = candidates.next().ok_or(())?;
    if candidates.next().is_some() || client.mac_seat.outbox.error().is_some() {
        return Err(());
    }
    let Some(binding) = mac_interaction_binding(client) else {
        return Ok(None);
    };
    if client.mac_seat.interaction.is_none() {
        let arm = client.mac_seat.interaction_arm.unwrap();
        let mut run = crate::runtime::tasks::mac_graphics_interaction_contract::Run::arm(
            arm.ready,
            binding,
            arm.before,
            arm.frame_digest,
        )
        .map_err(|_| ())?;
        // A focus repaint may precede actor arm. Preserve its observed high
        // water only; neither the acknowledged frame nor a timestamp changes.
        let latest = client.mac_seat.interaction_latest.ok_or(())?;
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            run.set_startup_milestones(
                crate::runtime::tasks::mac_graphics_gtk::startup_milestones_for(&arm.before),
            )
            .map_err(|_| ())?;
        }
        run.owned_publication(latest, binding.focus, None)
            .map_err(|_| ())?;
        client.mac_seat.interaction = Some(run);
    }
    Ok(Some(binding))
}

pub(crate) fn queue_mac_gtk_interaction(
    input: libos_common::mac_graphics_interaction::InputCycleV1,
) -> Result<(), ()> {
    use crate::runtime::tasks::mac_graphics_interaction_contract::QueueV1;
    use seat_input::{Event, Fixed};
    use sha2::Digest;
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let mut candidates = runtime
        .clients
        .iter_mut()
        .filter(|c| c.mac_seat.interaction.is_some());
    let client = candidates.next().ok_or(())?;
    if candidates.next().is_some() || client.mac_seat.outbox.error().is_some() {
        return Err(());
    }
    let result = (|| {
        let binding = mac_interaction_binding(client).ok_or(())?;
        let current_focus = binding.focus;
        let focus = client.mac_seat.focus.ok_or(())?;
        let clock = client.mac_seat.interaction_clock.ok_or(())?;
        let before = client
            .mac_seat
            .interaction
            .as_ref()
            .unwrap()
            .current_surface();
        let mut unchanged_rect = false;
        crate::ui::compositor::with_window_mut(before.window_id as u16, |win| {
            let rect = win.client_rect();
            unchanged_rect = win.visible
                && win.ext.is_none()
                && [rect.x, rect.y, rect.w, rect.h] == client.mac_seat.target_rect
                && win
                    .owner
                    .is_some_and(|owner| owner.belongs_to(before.client_tag, before.toplevel_id));
            false
        });
        if !unchanged_rect || client.mac_seat.interaction_owned.is_some() {
            return Err(());
        }
        client
            .mac_seat
            .interaction
            .as_mut()
            .unwrap()
            .begin(input, current_focus, binding)
            .map_err(|_| ())?;
        client
            .mac_seat
            .outbox
            .begin_interaction_cycle(
                input.cycle,
                focus,
                binding.request,
                binding.pointer_route == 2,
            )
            .map_err(|_| ())?;
        // Missing physical-counter data prevents qualification. Zero on wl_key time
        // field is only a protocol placeholder, never a measured sample.
        let sample = clock();
        let time_ms = sample.unwrap_or(0) as u32;
        let keyboard = client.mac_seat.keyboard.ok_or(())?;
        let pointer = client.mac_seat.pointer.ok_or(())?;
        let mut hash = sha2::Sha256::new();
        let start = client
            .mac_seat
            .outbox
            .frontier()
            .checked_add(client.sendq.len() as u64)
            .ok_or(())?;
        let mut end = start;
        for index in [0usize, 1, 5] {
            if index == 5 && binding.pointer_route == 1 {
                continue;
            }
            let event = input.input.events[index];
            let packet = if index == 5 {
                let rect = client.mac_seat.target_rect;
                let x = Fixed::raw(
                    i32::try_from(
                        i64::from(client.mac_seat.pointer_global_fixed[0])
                            - i64::from(rect[0]) * 256,
                    )
                    .map_err(|_| ())?,
                );
                let y = Fixed::raw(
                    i32::try_from(
                        i64::from(client.mac_seat.pointer_global_fixed[1])
                            - i64::from(rect[1]) * 256,
                    )
                    .map_err(|_| ())?,
                );
                seat_input::motion_report(pointer, time_ms, x, y).map_err(|_| ())?
            } else {
                seat_input::encode(
                    keyboard,
                    Event::Key {
                        serial: client.next_serial(),
                        time_ms,
                        evdev: u32::from(event.code),
                        pressed: event.value == 1,
                    },
                )
                .map_err(|_| ())?
            };
            client
                .mac_seat
                .outbox
                .queue_interaction_delivery(focus, event, packet, end)
                .map_err(|_| ())?;
            end = end.checked_add(packet.bytes().len() as u64).ok_or(())?;
            hash.update(packet.bytes());
            client.sendq.extend_from_slice(packet.bytes());
        }
        let queue = QueueV1 {
            first_key_start: start,
            first_key_end: start.checked_add(24).ok_or(())?,
            release_end: start.checked_add(48).ok_or(())?,
            motion_end: (binding.pointer_route == 2).then_some(end),
            native_wire_digest: abi::proof::Digest256(hash.finalize().into()),
        };
        client
            .mac_seat
            .interaction
            .as_mut()
            .unwrap()
            .queued(queue, sample)
            .map_err(|_| ())
    })();
    if result.is_err() {
        mac_interaction_invalidate(client);
    }
    result
}

/// Passive commit-local samples under the already-held Wayland owner. These
/// helpers never resolve a peer, acquire another lock, or alter an effect.
fn mac_interaction_commit_started(client: &mut WaylandClient, surface_id: u32, now_ms: u64) {
    let clock = client.mac_seat.interaction_clock;
    if let Some(run) = client.mac_seat.interaction.as_mut() {
        run.commit_started(client.tag, surface_id, now_ms, || {
            clock.and_then(|sample| sample())
        });
    }
}

fn mac_interaction_commit_owned(
    client: &mut WaylandClient,
    receipt: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) {
    let clock = client.mac_seat.interaction_clock;
    if let Some(run) = client.mac_seat.interaction.as_mut() {
        run.commit_owned(receipt, || clock.and_then(|sample| sample()));
    }
}

/// Binds the staged owned raster to its canonical receipt, labelled with the
/// active cycle. Diagnostic only; no lock, clock or effect is added.
#[cfg(feature = "mac-graphics-interaction12")]
fn mac_interaction_bind_owned_raster(
    client: &WaylandClient,
    token: &libos_common::mac_graphics_owned_raster::StageToken,
    receipt: &libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) {
    let cycle = client
        .mac_seat
        .interaction
        .as_ref()
        .map_or(0, |run| run.active_cycle());
    let _ = crate::runtime::tasks::mac_graphics_interaction_contract::bind_owned_raster(
        token, receipt, cycle,
    );
}

fn mac_interaction_commit_returned(client: &mut WaylandClient) {
    let clock = client.mac_seat.interaction_clock;
    if let Some(run) = client.mac_seat.interaction.as_mut() {
        run.commit_returned(|| clock.and_then(|sample| sample()));
    }
}

/// Integration owner calls this only immediately after the actual canonical
/// owned GTK publication, with WAYLAND_RUNTIME already held and this client
/// borrowed. Never call it from a poll/service tick; do not reacquire that lock.
fn mac_interaction_note_owned(
    client: &mut WaylandClient,
    receipt: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) -> Result<(), ()> {
    if client.mac_seat.interaction_arm.is_none() {
        return Ok(());
    }
    let result = (|| {
        let focus = mac_interaction_focus(client).ok_or(())?;
        if client.mac_seat.interaction.is_none() {
            let prior = client.mac_seat.interaction_latest.ok_or(())?;
            match libos_common::mac_graphics_interaction::publication_advance(&prior, &receipt) {
                Some(true) => client.mac_seat.interaction_latest = Some(receipt),
                Some(false) => {}
                None => return Err(()),
            }
            return Ok(());
        }
        let clock = client.mac_seat.interaction_clock.ok_or(())?;
        if client
            .mac_seat
            .interaction
            .as_mut()
            .unwrap()
            .owned_publication_with_clock(receipt, focus, clock)
            .map_err(|_| ())?
        {
            let snapshot = mac_interaction_copy_owned(client, receipt)?;
            client.mac_seat.interaction_owned = Some(snapshot);
        }
        Ok(())
    })();
    if result.is_err() {
        mac_interaction_invalidate(client);
    }
    result
}
/// Same owner/extent/full-pixel hash checks as owned_snapshot, without its
/// launch/deadline/telemetry poll. The actual publication caller supplies the
/// canonical normalized receipt while holding the existing Wayland guard.
fn mac_interaction_copy_owned(
    client: &WaylandClient,
    receipt: libos_common::mac_graphics_gtk_surface::GtkSurfaceV1,
) -> Result<crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot, ()> {
    if !receipt.valid() || receipt.client_tag != client.tag || receipt.peer_pid != client.peer_pid {
        return Err(());
    }
    let mut snapshot = None;
    crate::ui::compositor::with_window_mut(receipt.window_id as u16, |win| {
        if win.ext.is_some()
            || !win.visible
            || win.surf_w != receipt.span.width as i32
            || win.surf_h != receipt.span.height as i32
            || !win
                .owner
                .is_some_and(|lease| lease.belongs_to(receipt.client_tag, receipt.toplevel_id))
        {
            return false;
        }
        let Some(source) = crate::ui::window::surf_slice(win.surf_off, win.surf_w, win.surf_h)
        else {
            return false;
        };
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(source.len()).is_err() {
            return false;
        }
        pixels.extend_from_slice(source);
        if crate::runtime::tasks::mac_graphics_pixels::bgra_digest(&pixels)
            == receipt.pixels_bgra_digest
        {
            snapshot = Some(crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot {
                receipt,
                rect: win.client_rect(),
                pixels,
            });
        }
        false
    });
    snapshot.ok_or(())
}
pub(crate) fn mac_gtk_interaction_ready() -> Result<
    Option<(
        u32,
        crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot,
        libos_common::mac_graphics_interaction::SeatCycleV1,
    )>,
    (),
> {
    let guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_ref().ok_or(())?;
    let mut candidates = runtime
        .clients
        .iter()
        .filter(|c| c.mac_seat.interaction.is_some());
    let client = candidates.next().ok_or(())?;
    if candidates.next().is_some()
        || client.mac_seat.outbox.error().is_some()
        || mac_interaction_focus(client).is_none()
    {
        return Err(());
    }
    let run = client.mac_seat.interaction.as_ref().unwrap();
    if run.failure().is_some() {
        return Err(());
    }
    let Some((ordinal, after, seat)) = run.ready() else {
        return Ok(None);
    };
    let snapshot = client.mac_seat.interaction_owned.as_ref().ok_or(())?;
    if snapshot.receipt != after {
        return Err(());
    }
    let mut pixels = Vec::new();
    pixels
        .try_reserve_exact(snapshot.pixels.len())
        .map_err(|_| ())?;
    pixels.extend_from_slice(&snapshot.pixels);
    Ok(Some((
        ordinal,
        crate::runtime::tasks::mac_graphics_gtk::OwnedGtkSnapshot {
            receipt: snapshot.receipt,
            rect: snapshot.rect,
            pixels,
        },
        seat,
    )))
}
pub(crate) fn mac_gtk_interaction_flushed(
    ordinal: u32,
    frame_digest: abi::proof::Digest256,
    flush_digest: abi::proof::Digest256,
    actual_flush_clock_ms: Option<u64>,
) -> Result<(), ()> {
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let mut candidates = runtime
        .clients
        .iter_mut()
        .filter(|c| c.mac_seat.interaction.is_some());
    let client = candidates.next().ok_or(())?;
    if candidates.next().is_some() {
        return Err(());
    }
    client
        .mac_seat
        .interaction
        .as_mut()
        .unwrap()
        .flushed(ordinal, frame_digest, flush_digest, actual_flush_clock_ms)
        .map_err(|_| ())
}
pub(crate) fn mac_gtk_interaction_acknowledge(
    ordinal: u32,
    frame_digest: abi::proof::Digest256,
) -> Result<libos_common::mac_graphics_interaction::TimingV3, ()> {
    let mut guard = WAYLAND_RUNTIME.lock();
    let runtime = guard.as_mut().ok_or(())?;
    let mut candidates = runtime
        .clients
        .iter_mut()
        .filter(|c| c.mac_seat.interaction.is_some());
    let client = candidates.next().ok_or(())?;
    if candidates.next().is_some() {
        return Err(());
    }
    let result = (|| {
        if mac_interaction_focus(client).is_none() || client.mac_seat.outbox.error().is_some() {
            return Err(());
        }
        let run = client.mac_seat.interaction.as_mut().unwrap();
        run.acknowledge(ordinal, frame_digest).map_err(|_| ())?;
        client
            .mac_seat
            .outbox
            .acknowledge_interaction_cycle(ordinal.checked_sub(1).ok_or(())?)
            .map_err(|_| ())?;
        let timing = run.timing(ordinal - 1).ok_or(())?;
        client.mac_seat.interaction_owned = None;
        Ok(timing)
    })();
    if result.is_err() {
        mac_interaction_invalidate(client);
    }
    result
}

//! Native candidate tests compile the exact new common/actor/Outbox bodies.
//! Synthetic IRQ, keymap, GTK and clock fixtures do not prove live delivery.
extern crate libos_common as existing_common;
extern crate self as libos_common;
pub use existing_common::*;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/mac_graphics_composition_contract.rs"]
mod composition;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/mac_graphics_interaction_contract.rs"]
mod contract;
#[path = "../../common/src/mac_graphics_interaction.rs"]
pub mod mac_graphics_interaction;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/seat_input.rs"]
mod seat_input;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/seat_output.rs"]
mod seat_output;

#[path = "support/mac_graphics_interaction.rs"]
mod interaction_fixture;

use abi::proof::Digest256;
use contract::{QueueV1, Run};
use interaction_fixture::{binding, hash, input, ready, surface};
use mac_graphics_gtk_surface::GtkSurfaceV1;
use mac_graphics_interaction::{self as w, ActionV1, InputCycleV1, SeatBindingV1, TimingV3};
use seat_input::{Event, MacCause, Resource, WriteOutcome};
use seat_output::Outbox;

fn focus() -> seat_input::Focus {
    seat_input::Focus {
        peer_pid: 4103,
        client_id: 1,
        window_id: 2,
        surface_id: 12,
        epoch: 1,
    }
}
fn keyboard() -> Resource {
    Resource {
        object: 33,
        version: 5,
        device: seat_input::Device::Keyboard,
    }
}
fn pointer() -> Resource {
    Resource {
        object: 34,
        version: 5,
        device: seat_input::Device::Pointer,
    }
}
fn arm(inside: bool) -> Run {
    Run::arm(ready(), binding(inside), surface(), Digest256([9; 32])).unwrap()
}
fn outbox_fixture(inside: bool) -> Outbox {
    let binding = binding(inside);
    let mut outbox = Outbox::new();
    let map = seat_input::encode(
        keyboard(),
        Event::Keymap {
            source: seat_input::US_KEYMAP,
        },
    )
    .unwrap();
    let enter = seat_input::encode(
        keyboard(),
        Event::KeyboardEnter {
            serial: 1,
            surface: 12,
            pressed: &[],
        },
    )
    .unwrap();
    let modifiers = seat_input::encode(
        keyboard(),
        Event::Modifiers {
            serial: 2,
            depressed: 0,
            latched: 0,
            locked: 0,
            group: 0,
        },
    )
    .unwrap();
    outbox.queue_keymap(0, map, binding.request).unwrap();
    outbox
        .queue_delivery(focus(), MacCause::Baseline, 0, enter, 16)
        .unwrap();
    outbox
        .queue_delivery(focus(), MacCause::Baseline, 0, modifiers, 36)
        .unwrap();
    for (packet, fd) in [(map, true), (enter, false), (modifiers, false)] {
        let plan = outbox.prepare(packet.bytes(), Some(focus())).unwrap();
        assert_eq!(plan.count, packet.bytes().len());
        outbox
            .observe(
                plan,
                WriteOutcome::Written {
                    bytes: plan.count,
                    fd_sent: fd,
                },
                Some(focus()),
            )
            .unwrap();
    }
    assert_eq!(outbox.frontier(), binding.focus_written_end);
    assert_eq!(outbox.keymap().unwrap().actual_end, 16);
    outbox
}
fn queue(outbox: &mut Outbox, input: InputCycleV1, inside: bool) -> (QueueV1, Vec<u8>) {
    outbox
        .begin_interaction_cycle(input.cycle, focus(), binding(inside).request, inside)
        .unwrap();
    let start = outbox.frontier();
    let mut bytes = Vec::new();
    for index in [0usize, 1, 5] {
        if index == 5 && !inside {
            continue;
        }
        let event = input.input.events[index];
        let packet = if index == 5 {
            seat_input::motion_report(
                pointer(),
                100,
                seat_input::Fixed::integer(20).unwrap(),
                seat_input::Fixed::integer(30).unwrap(),
            )
            .unwrap()
        } else {
            seat_input::encode(
                keyboard(),
                Event::Key {
                    serial: 3 + index as u32,
                    time_ms: 100,
                    evdev: event.code as u32,
                    pressed: event.value == 1,
                },
            )
            .unwrap()
        };
        outbox
            .queue_interaction_delivery(focus(), event, packet, start + bytes.len() as u64)
            .unwrap();
        bytes.extend_from_slice(packet.bytes());
    }
    (
        QueueV1 {
            first_key_start: start,
            first_key_end: start + 24,
            release_end: start + 48,
            motion_end: inside.then_some(start + bytes.len() as u64),
            native_wire_digest: hash(&bytes),
        },
        bytes,
    )
}
fn write(
    outbox: &mut Outbox,
    bytes: &mut Vec<u8>,
    count: usize,
) -> Option<seat_input::MacDelivered> {
    let plan = outbox.prepare(bytes, Some(focus())).unwrap();
    let count = count.min(plan.count);
    let result = outbox
        .observe(
            plan,
            WriteOutcome::Written {
                bytes: count,
                fd_sent: false,
            },
            Some(focus()),
        )
        .unwrap();
    bytes.drain(..count);
    result.delivered
}
fn notify(run: &mut Run, delivery: seat_input::MacDelivered, clock: Option<u64>, inside: bool) {
    let MacCause::Native(event) = delivery.cause else {
        panic!("native expected");
    };
    run.delivered(
        event,
        delivery.queue_start,
        delivery.queue_end,
        delivery.actual_write_end,
        binding(inside).focus,
        clock,
    )
    .unwrap();
}
fn newer(before: GtkSurfaceV1) -> GtkSurfaceV1 {
    GtkSurfaceV1 {
        commit_sequence: before.commit_sequence + 1,
        owned_revision: before.owned_revision + 1,
        // Synthetic receipts use source-bound reference digests; these tests
        // do not claim to produce or capture the actual GTK raster bytes.
        pixels_bgra_digest: if mac_graphics_gtk_search_state::SEARCH_A
            .contains(&before.pixels_bgra_digest)
        {
            mac_graphics_gtk_search_state::EMPTY[0]
        } else {
            mac_graphics_gtk_search_state::SEARCH_A[0]
        },
        ..before
    }
}

#[test]
fn fixed_eleven_actions_six_native_events_and_real_used_cursors_never_relabel_baseline() {
    let ready = ready();
    assert!(ready.valid());
    let mut prefix = Digest256::zero();
    for cycle in 1..=11 {
        let value = input(cycle, Digest256([cycle as u8; 32]), prefix);
        assert!(value.matches(&ready, cycle, value.prior_frame_digest, prefix));
        assert_eq!(InputCycleV1::decode(&value.encode()), Some(value));
        assert_eq!(value.input.events[0].used_index, ((cycle - 1) * 3) as u16);
        assert_eq!(value.input.events[3].used_index, ((cycle - 1) * 3) as u16);
        assert!(!value.input.program_complete(&ready));
        assert!(InputCycleV1::decode(&value.input.encode()).is_none());
        prefix = value.prefix_digest();
    }
    assert_eq!(w::TOTAL_EVENTS, 66);
    assert!(ActionV1::for_cycle(0).is_none());
    assert!(ActionV1::for_cycle(12).is_none());
}

#[test]
fn semantic_transition_samples_one_candidate_but_keeps_cycle_until_complete_raster() {
    use mac_graphics_gtk_search_state as search;
    use std::cell::Cell;
    let mut run = arm(false);
    let mut outbox = outbox_fixture(false);
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(101),
        false,
    );
    let samples = Cell::new(0);
    let sampler = || {
        samples.set(samples.get() + 1);
        Some(110)
    };
    let transition = GtkSurfaceV1 {
        pixels_bgra_digest: [3; 32],
        ..newer(surface())
    };
    assert!(
        !run.owned_publication_with_clock(transition, binding(false).focus, sampler)
            .unwrap()
    );
    let wrong_state = GtkSurfaceV1 {
        pixels_bgra_digest: search::EMPTY[0],
        ..newer(transition)
    };
    assert!(
        !run.owned_publication_with_clock(wrong_state, binding(false).focus, sampler)
            .unwrap()
    );
    assert!(run.failure().is_none());
    assert!(run.ready().is_none());
    assert_eq!(samples.get(), 1);
    // Rejected publications do not retain a buffer or semantic response; one
    // first changed publication timestamp is diagnostic only.
    let expected = GtkSurfaceV1 {
        pixels_bgra_digest: search::SEARCH_A[0],
        ..newer(wrong_state)
    };
    assert!(
        run.owned_publication_with_clock(expected, binding(false).focus, sampler)
            .unwrap()
    );
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(111),
        false,
    );
    assert_eq!(run.ready().unwrap().1, expected);
    assert_eq!(samples.get(), 2);
    run.flushed(2, Digest256([11; 32]), Digest256([12; 32]), Some(112))
        .unwrap();
    run.acknowledge(2, Digest256([11; 32])).unwrap();
    assert_eq!(run.timing(1).unwrap().samples_ms[2], Some(110));
    assert_eq!(run.timing(1).unwrap().response_ms(), Some(9));
    let timing = run.timing(1).unwrap();
    assert_eq!(
        timing.first_owned_candidate.unwrap().surface_digest,
        w::surface_digest(&transition)
    );
    assert_eq!(timing.key_to_candidate_ms(), Some(9));
    assert_eq!(timing.candidate_to_semantic_ms(), Some(0));
}

#[test]
fn complete_raster_reference_rejects_reveal_unfiltered_list_wrong_entry_and_extent() {
    use mac_graphics_gtk_search_state as search;
    for cycle in 1..=11 {
        let variants = if cycle % 2 == 1 {
            search::SEARCH_A
        } else {
            search::EMPTY
        };
        let opposite = if cycle % 2 == 1 {
            search::EMPTY
        } else {
            search::SEARCH_A
        };
        for digest in variants {
            let value = GtkSurfaceV1 {
                pixels_bgra_digest: digest,
                ..surface()
            };
            assert!(search::matches_cycle(cycle, &value));
            for defect in 0..4 {
                let mut bad = value;
                match defect {
                    0 => bad.entry_digest[0] ^= 1,
                    1 => bad.span.width += 1,
                    2 => bad.span.height -= 1,
                    _ => bad.span.stride += 4,
                }
                assert!(!search::matches_cycle(cycle, &bad));
            }
        }
        for digest in opposite {
            assert!(!search::matches_cycle(
                cycle,
                &GtkSurfaceV1 {
                    pixels_bgra_digest: digest,
                    ..surface()
                }
            ));
        }
    }
    assert!(search::expected(0).is_none());
    assert!(search::expected(12).is_none());
    assert!(search::classify(&surface()).is_none());
}
#[test]
fn unknown_action_mixed_mode_reserved_wrong_before_wrong_cursor_and_extra_event_are_rejected() {
    let value = input(1, Digest256([9; 32]), Digest256::zero());
    for (offset, bad) in [(8, 1u32), (16, 3), (28, 1)] {
        let mut bytes = value.encode();
        bytes[offset..offset + 4].copy_from_slice(&bad.to_le_bytes());
        assert!(InputCycleV1::decode(&bytes).is_none());
    }
    for defect in 0..5 {
        let mut bad = value;
        match defect {
            0 => bad.input.events[0].used_index = 3,
            1 => bad.input.events[0].code = 48,
            2 => bad.input.events[6] = bad.input.events[0],
            3 => bad.input.irqs[0].lost = 1,
            _ => bad.prior_frame_digest = Digest256([8; 32]),
        }
        assert!(!bad.matches(&ready(), 1, value.prior_frame_digest, Digest256::zero()));
    }
}
#[test]
fn partial_write_and_early_owned_commit_are_retained_before_release_and_final_motion() {
    for inside in [false, true] {
        let mut run = arm(inside);
        let mut outbox = outbox_fixture(inside);
        let input = input(1, run.prior_frame_digest(), run.prior_input_prefix());
        run.begin(input, binding(inside).focus, binding(inside))
            .unwrap();
        let (queue, mut bytes) = queue(&mut outbox, input, inside);
        run.queued(queue, Some(100)).unwrap();
        assert!(write(&mut outbox, &mut bytes, 23).is_none());
        assert!(
            !run.owned_publication(
                GtkSurfaceV1 {
                    pixels_bgra_digest: [3; 32],
                    ..newer(surface())
                },
                binding(inside).focus,
                Some(101)
            )
            .unwrap()
        );
        assert!(run.ready().is_none());
        let press = write(&mut outbox, &mut bytes, 1).unwrap();
        notify(&mut run, press, Some(102), inside);
        let first_after = GtkSurfaceV1 {
            pixels_bgra_digest: mac_graphics_gtk_search_state::SEARCH_A[0],
            ..newer(newer(surface()))
        };
        assert!(
            run.owned_publication(first_after, binding(inside).focus, Some(103))
                .unwrap()
        );
        assert!(
            !run.owned_publication(newer(first_after), binding(inside).focus, Some(104))
                .unwrap()
        );
        assert!(run.ready().is_none());
        while !bytes.is_empty() {
            notify(
                &mut run,
                write(&mut outbox, &mut bytes, 128).unwrap(),
                Some(105),
                inside,
            );
        }
        let (ordinal, after, seat) = run.ready().unwrap();
        assert_eq!(ordinal, 2);
        assert_eq!(after, first_after);
        assert_eq!(seat.first_key_written_end, queue.first_key_end);
        assert_eq!(seat.final_written_end, outbox.frontier());
        assert_eq!(w::SeatCycleV1::decode(&seat.encode()), Some(seat));
        assert!(seat.before_owned.valid());
        run.flushed(2, Digest256([11; 32]), Digest256([12; 32]), Some(106))
            .unwrap();
        run.acknowledge(2, Digest256([11; 32])).unwrap();
        let timing = run.timing(1).unwrap();
        assert_eq!(
            timing.samples_ms,
            [Some(100), Some(102), Some(103), Some(106)]
        );
        assert_eq!(timing.response_ms(), Some(1));
        assert_eq!(TimingV3::decode(&timing.encode()), Some(timing));
        assert!(timing.complete());
    }
}
#[test]
fn all_eleven_cycles_keep_one_keymap_focus_and_append_only_acks_and_allow_return_pixels() {
    for inside in [false, true] {
        let mut run = arm(inside);
        let startup = w::StartupMilestonesV2 {
            connection_id: 7,
            wayland_client_tag: 1,
            attempted_mask: 15,
            samples_ms: [Some(0), Some(1), Some(2), Some(3)],
            loss: false,
        };
        run.set_startup_milestones(Some(startup)).unwrap();
        let mut outbox = outbox_fixture(inside);
        let mut first = None;
        for cycle in 1..=11 {
            let input = input(cycle, run.prior_frame_digest(), run.prior_input_prefix());
            let before = run.current_surface();
            run.begin(input, binding(inside).focus, binding(inside))
                .unwrap();
            let (queue, mut bytes) = queue(&mut outbox, input, inside);
            run.queued(queue, Some(cycle as u64 * 10)).unwrap();
            notify(
                &mut run,
                write(&mut outbox, &mut bytes, 24).unwrap(),
                Some(cycle as u64 * 10 + 1),
                inside,
            );
            run.owned_publication(
                newer(before),
                binding(inside).focus,
                Some(cycle as u64 * 10 + 2),
            )
            .unwrap();
            while !bytes.is_empty() {
                notify(
                    &mut run,
                    write(&mut outbox, &mut bytes, 128).unwrap(),
                    Some(cycle as u64 * 10 + 3),
                    inside,
                );
            }
            let (ordinal, _, _) = run.ready().unwrap();
            let frame = Digest256([cycle as u8 + 10; 32]);
            run.flushed(
                ordinal,
                frame,
                Digest256([99; 32]),
                Some(cycle as u64 * 10 + 4),
            )
            .unwrap();
            assert!(run.checkpoint().encode(2).is_some());
            run.acknowledge(ordinal, frame).unwrap();
            assert!(run.checkpoint().encode(4).is_some());
            assert_eq!(run.checkpoint().cycle, cycle + 1);
            outbox.acknowledge_interaction_cycle(cycle).unwrap();
            if cycle == 1 {
                first = run.receipt(1);
            }
            assert_eq!(run.receipt(1), first);
            assert_eq!(outbox.keymap().unwrap().request, binding(inside).request);
            assert!(run.timing(cycle).unwrap().complete());
            assert_eq!(run.timing(cycle).unwrap().startup, Some(startup));
            assert_eq!(
                TimingV3::decode(&run.timing(cycle).unwrap().encode())
                    .unwrap()
                    .startup,
                Some(startup)
            );
        }
        assert!(run.complete());
        assert!(run.qualified_complete());
        assert_eq!(run.receipt(11).unwrap().cycle * 6, 66);
        let current = run.current_surface();
        let prior_frame = run.prior_frame_digest();
        let prior_input = run.prior_input_prefix();
        assert!(
            !run.owned_publication(newer(current), binding(inside).focus, None)
                .unwrap()
        );
        assert!(run.complete());
        assert_eq!(run.current_surface(), current);
        assert_eq!(run.prior_frame_digest(), prior_frame);
        assert_eq!(run.prior_input_prefix(), prior_input);
        assert!(
            outbox
                .begin_interaction_cycle(12, focus(), binding(inside).request, inside)
                .is_err()
        );
        assert!(
            run.begin(
                input(1, Digest256([9; 32]), Digest256::zero()),
                binding(inside).focus,
                binding(inside)
            )
            .is_err()
        );
    }
}
#[test]
fn changed_focus_keymap_duplicate_ack_or_early_next_cycle_are_sticky() {
    for defect in 0..4 {
        let mut run = arm(false);
        let input = input(1, run.prior_frame_digest(), run.prior_input_prefix());
        let mut focus = binding(false).focus;
        let mut keymap = binding(false);
        match defect {
            0 => focus.epoch += 1,
            1 => keymap.helper_pid = 8207,
            2 => keymap.pointer_route = 2,
            _ => keymap.request_trace += 1,
        }
        assert!(run.begin(input, focus, keymap).is_err());
        assert!(
            run.begin(input, binding(false).focus, binding(false))
                .is_err()
        );
    }
    let mut outbox = outbox_fixture(false);
    let value = input(1, Digest256([9; 32]), Digest256::zero());
    let (_, mut bytes) = queue(&mut outbox, value, false);
    while !bytes.is_empty() {
        write(&mut outbox, &mut bytes, 128).unwrap();
    }
    assert!(
        outbox
            .begin_interaction_cycle(2, focus(), binding(false).request, false)
            .is_err()
    );
    assert!(outbox.acknowledge_interaction_cycle(1).is_err());
}
#[test]
fn outbox_wrong_key_partial_focus_rebind_and_baseline_mixing_never_resume() {
    for defect in 0..3 {
        let mut outbox = outbox_fixture(false);
        let value = input(1, Digest256([9; 32]), Digest256::zero());
        outbox
            .begin_interaction_cycle(1, focus(), binding(false).request, false)
            .unwrap();
        let mut event = value.input.events[0];
        let mut f = focus();
        match defect {
            0 => event.code = 14,
            1 => event.sequence = 7,
            _ => f.epoch += 1,
        }
        let packet = seat_input::encode(
            keyboard(),
            Event::Key {
                serial: 3,
                time_ms: 100,
                evdev: event.code as u32,
                pressed: true,
            },
        )
        .unwrap();
        assert!(
            outbox
                .queue_interaction_delivery(f, event, packet, 64)
                .is_err()
        );
        assert!(outbox.prepare(packet.bytes(), Some(focus())).is_err());
    }
    let mut outbox = outbox_fixture(false);
    let (_, mut bytes) = queue(
        &mut outbox,
        input(1, Digest256([9; 32]), Digest256::zero()),
        false,
    );
    assert!(write(&mut outbox, &mut bytes, 1).is_none());
    let mut other = focus();
    other.window_id += 1;
    assert!(outbox.prepare(&bytes, Some(other)).is_err());
    assert!(outbox.prepare(&bytes, Some(focus())).is_err());
    let mut outbox = outbox_fixture(false);
    outbox
        .begin_interaction_cycle(1, focus(), binding(false).request, false)
        .unwrap();
    let packet = seat_input::encode(
        keyboard(),
        Event::Modifiers {
            serial: 3,
            depressed: 0,
            latched: 0,
            locked: 0,
            group: 0,
        },
    )
    .unwrap();
    assert!(
        outbox
            .queue_delivery(focus(), MacCause::Baseline, 0, packet, 64)
            .is_err()
    );
    assert!(outbox.prepare(packet.bytes(), Some(focus())).is_err());
}
#[test]
fn baseline_three_frame_cap_and_closed_interaction12_cap_are_independent() {
    for (mut binding, cap) in [
        (composition::Binding::new(), 3),
        (composition::Binding::new_interaction12(), 12),
    ] {
        for ordinal in 1..=cap {
            let id = composition::Identity {
                generation: 9,
                ordinal,
                frame_id: 50 + ordinal as u64,
            };
            let digest = Digest256([ordinal as u8; 32]);
            binding.held(id, digest).unwrap();
            binding.bind(id, digest).unwrap();
            binding.acknowledge(id, digest).unwrap();
        }
        let id = composition::Identity {
            generation: 9,
            ordinal: cap + 1,
            frame_id: 100,
        };
        assert!(binding.held(id, Digest256([8; 32])).is_err());
        assert!(
            binding
                .held(
                    composition::Identity { ordinal: 1, ..id },
                    Digest256([8; 32])
                )
                .is_err()
        );
    }
}
#[test]
fn seat_binding_freezes_actual_helper_exit_keymap_and_focus_before_all_cycles() {
    let good = binding(false);
    assert!(good.valid());
    assert_eq!(SeatBindingV1::decode(&good.encode()), Some(good));
    for defect in 0..5 {
        let mut bad = good;
        match defect {
            0 => bad.helper_exit_status = 65,
            1 => bad.sender_closed = false,
            2 => bad.keymap_written_end = 15,
            3 => bad.outcome.gtk_peer_pid = 4104,
            _ => bad.focus_written_end = 16,
        }
        assert!(!bad.valid());
        assert!(SeatBindingV1::decode(&bad.encode()).is_none());
    }
}

#[test]
fn decoded_seat_ranges_reject_noncanonical_packet_sizes_and_unobserved_final_bytes() {
    let mut run = arm(false);
    let mut outbox = outbox_fixture(false);
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(101),
        false,
    );
    run.owned_publication(newer(surface()), binding(false).focus, Some(102))
        .unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(103),
        false,
    );
    let (_, _, good) = run.ready().unwrap();
    for defect in 0..4 {
        let mut bad = good;
        match defect {
            0 => {
                bad.first_key_end = bad.first_key_start + 1;
                bad.first_key_written_end = bad.first_key_end;
            }
            1 => bad.first_key_written_end += 1,
            2 => bad.final_written_end = bad.first_key_end,
            _ => {
                bad.pointer_route = 2;
                bad.final_written_end += 1;
            }
        }
        assert!(w::SeatCycleV1::decode(&bad.encode()).is_none());
    }
}

#[test]
fn pre_key_publication_cannot_be_replayed_as_a_fresh_input_response() {
    let mut run = arm(false);
    let mut outbox = outbox_fixture(false);
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    let before_key = GtkSurfaceV1 {
        pixels_bgra_digest: [3; 32],
        ..newer(surface())
    };
    assert!(
        !run.owned_publication(before_key, binding(false).focus, Some(101))
            .unwrap()
    );
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(102),
        false,
    );
    assert!(
        !run.owned_publication(before_key, binding(false).focus, Some(103))
            .unwrap()
    );
    let fresh = GtkSurfaceV1 {
        pixels_bgra_digest: mac_graphics_gtk_search_state::SEARCH_A[0],
        ..newer(before_key)
    };
    assert!(
        run.owned_publication(fresh, binding(false).focus, Some(104))
            .unwrap()
    );
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(105),
        false,
    );
    assert_eq!(run.ready().unwrap().1, fresh);
}

#[test]
fn inactive_and_ack_gap_publications_only_advance_highwater_and_sample_one_qualified_event() {
    use std::cell::Cell;
    let samples = Cell::new(0);
    let sampler = || {
        samples.set(samples.get() + 1);
        Some(105)
    };
    let mut run = arm(false);
    let idle = GtkSurfaceV1 {
        pixels_bgra_digest: [3; 32],
        ..newer(surface())
    };
    assert!(
        !run.owned_publication_with_clock(idle, binding(false).focus, sampler)
            .unwrap()
    );
    assert_eq!(run.current_surface(), surface());
    assert_eq!(samples.get(), 0);
    let mut outbox = outbox_fixture(false);
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(102),
        false,
    );
    assert!(
        !run.owned_publication_with_clock(idle, binding(false).focus, sampler)
            .unwrap()
    );
    let fresh = GtkSurfaceV1 {
        pixels_bgra_digest: mac_graphics_gtk_search_state::SEARCH_A[0],
        ..newer(idle)
    };
    assert!(
        run.owned_publication_with_clock(fresh, binding(false).focus, sampler)
            .unwrap()
    );
    assert!(
        !run.owned_publication_with_clock(fresh, binding(false).focus, sampler)
            .unwrap()
    );
    let later = newer(fresh);
    assert!(
        !run.owned_publication_with_clock(later, binding(false).focus, sampler)
            .unwrap()
    );
    assert_eq!(samples.get(), 1);
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(106),
        false,
    );
    run.flushed(2, Digest256([11; 32]), Digest256([12; 32]), Some(107))
        .unwrap();
    run.acknowledge(2, Digest256([11; 32])).unwrap();
    let prior = run.prior_frame_digest();
    let idle = newer(later);
    assert!(
        !run.owned_publication_with_clock(idle, binding(false).focus, sampler)
            .unwrap()
    );
    assert_eq!(samples.get(), 1);
    assert_eq!(run.prior_frame_digest(), prior);
    assert_eq!(run.current_surface(), fresh);
    assert_eq!(
        run.receipt(1).unwrap().after_surface_digest,
        w::surface_digest(&fresh)
    );
    run.invalidate(contract::Error::Loss);
    assert!(
        run.owned_publication_with_clock(newer(idle), binding(false).focus, sampler)
            .is_err()
    );
    assert_eq!(run.failure(), Some(contract::Error::Loss));
    assert_eq!(samples.get(), 1);
}

#[test]
fn post_key_recommit_of_pre_key_pixels_is_not_an_input_pixel_response() {
    let mut run = arm(false);
    let idle = GtkSurfaceV1 {
        pixels_bgra_digest: [3; 32],
        ..newer(surface())
    };
    assert!(
        !run.owned_publication(idle, binding(false).focus, Some(99))
            .unwrap()
    );
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let mut outbox = outbox_fixture(false);
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(101),
        false,
    );
    let same_idle_pixels = GtkSurfaceV1 {
        pixels_bgra_digest: idle.pixels_bgra_digest,
        ..newer(idle)
    };
    assert!(
        !run.owned_publication(same_idle_pixels, binding(false).focus, Some(102))
            .unwrap()
    );
    let changed = GtkSurfaceV1 {
        pixels_bgra_digest: mac_graphics_gtk_search_state::SEARCH_A[0],
        ..newer(same_idle_pixels)
    };
    assert!(
        run.owned_publication(changed, binding(false).focus, Some(103))
            .unwrap()
    );
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(104),
        false,
    );
    let (_, _, seat) = run.ready().unwrap();
    assert_eq!(
        seat.before_owned.pixels_bgra_digest,
        idle.pixels_bgra_digest
    );
    assert_eq!(run.current_surface(), surface());
}

#[test]
fn full_before_owned_host_join_rejects_old_wire_wrong_source_and_pixel_response_alias() {
    let mut run = arm(false);
    let idle = GtkSurfaceV1 {
        pixels_bgra_digest: [3; 32],
        ..newer(surface())
    };
    run.owned_publication(idle, binding(false).focus, Some(99))
        .unwrap();
    let value = input(1, run.prior_frame_digest(), run.prior_input_prefix());
    run.begin(value, binding(false).focus, binding(false))
        .unwrap();
    let mut outbox = outbox_fixture(false);
    let (q, mut bytes) = queue(&mut outbox, value, false);
    run.queued(q, Some(100)).unwrap();
    let just_before_key = GtkSurfaceV1 {
        pixels_bgra_digest: [5; 32],
        ..newer(idle)
    };
    run.owned_publication(just_before_key, binding(false).focus, Some(101))
        .unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(102),
        false,
    );
    let after = GtkSurfaceV1 {
        pixels_bgra_digest: mac_graphics_gtk_search_state::SEARCH_A[0],
        ..newer(just_before_key)
    };
    run.owned_publication(after, binding(false).focus, Some(103))
        .unwrap();
    notify(
        &mut run,
        write(&mut outbox, &mut bytes, 24).unwrap(),
        Some(104),
        false,
    );
    let (_, _, seat) = run.ready().unwrap();
    assert_eq!(seat.before_owned, just_before_key);
    assert_eq!(w::SeatCycleV1::decode(&seat.encode()), Some(seat));
    assert!(seat.matches(&binding(false), &surface(), &after));
    assert!(w::SeatCycleV1::BYTES <= mac_graphics_seat::GtkSeatV1::BYTES);
    assert!(w::SeatCycleV1::decode(&seat.encode()[..320]).is_none());
    for defect in 0..4 {
        let mut bad = seat;
        match defect {
            0 => bad.before_owned.surface_id += 1,
            1 => bad.after_surface_digest = Digest256([8; 32]),
            2 => bad.before_owned.commit_sequence = surface().commit_sequence,
            _ => bad.before_owned.pixels_bgra_digest = after.pixels_bgra_digest,
        }
        assert!(!bad.matches(&binding(false), &surface(), &after));
    }
}

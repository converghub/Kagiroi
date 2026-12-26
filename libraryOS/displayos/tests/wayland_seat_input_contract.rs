//! Production pure codec/accounting host tests. Fixtures are not peer writes,
//! native IRQ evidence, XKB parse verdicts or GTK input/commit acceptance.
#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/seat_input.rs"]
mod seat_input;
#[allow(dead_code)]
#[path = "../src/runtime/tasks/wayland_runtime/seat_output.rs"]
mod seat_output;
use libos_common::input_target_window::InputEvent;
use seat_input::*;

fn keyboard(version: u32) -> Resource {
    Resource {
        object: 33,
        version,
        device: Device::Keyboard,
    }
}
fn pointer(version: u32) -> Resource {
    Resource {
        object: 34,
        version,
        device: Device::Pointer,
    }
}
fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}
fn focus() -> Focus {
    Focus {
        peer_pid: 4103,
        client_id: 1,
        window_id: 2,
        surface_id: 12,
        epoch: 1,
    }
}
fn native(sequence: u32, code: u16, value: i32) -> MacCause {
    MacCause::Native(InputEvent {
        sequence,
        slot: 0,
        irq_delivery: 1,
        used_index: 70,
        descriptor: 2,
        kind: 1,
        code,
        value,
        endpoint: 27,
    })
}
fn key() -> Packet {
    encode(
        keyboard(5),
        Event::Key {
            serial: 20,
            time_ms: 1234,
            evdev: 30,
            pressed: true,
        },
    )
    .unwrap()
}
fn prepare(
    d: &mut MacDelivery,
    f: Focus,
    frontier: u64,
    available: usize,
) -> Result<WritePlan, Error> {
    let mut queue = vec![0; available];
    let packet = d.packet();
    let (start, end) = d.queue_range();
    for (i, byte) in queue.iter_mut().enumerate() {
        let pos = frontier.saturating_add(i as u64);
        if pos >= start && pos < end {
            *byte = packet.bytes()[(pos - start) as usize];
        }
    }
    d.prepare_write(f, frontier, &queue)
}
#[test]
fn keyboard_golden_headers_evdev_array_and_fd_has_no_wire_placeholder() {
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    assert_eq!(map.bytes().len(), 16);
    assert_eq!(word(map.bytes(), 0), 33);
    assert_eq!(word(map.bytes(), 4), 16 << 16);
    assert_eq!(word(map.bytes(), 8), 1);
    assert_eq!(word(map.bytes(), 12), US_KEYMAP.len() as u32);
    assert_eq!(map.keymap_size(), Some(US_KEYMAP.len() as u32));
    let enter = encode(
        keyboard(5),
        Event::KeyboardEnter {
            serial: 19,
            surface: 12,
            pressed: &[30, 48],
        },
    )
    .unwrap();
    assert_eq!(enter.bytes().len(), 28);
    assert_eq!(word(enter.bytes(), 4), (28 << 16) | 1);
    assert_eq!(
        (
            word(enter.bytes(), 8),
            word(enter.bytes(), 12),
            word(enter.bytes(), 16)
        ),
        (19, 12, 8)
    );
    assert_eq!((word(enter.bytes(), 20), word(enter.bytes(), 24)), (30, 48));
    let k = key();
    assert_eq!(k.bytes().len(), 24);
    assert_eq!(word(k.bytes(), 4), (24 << 16) | 3);
    assert_eq!(
        (
            word(k.bytes(), 8),
            word(k.bytes(), 12),
            word(k.bytes(), 16),
            word(k.bytes(), 20)
        ),
        (20, 1234, 30, 1)
    );
    for (event, op, len) in [
        (
            Event::KeyboardLeave {
                serial: 21,
                surface: 12,
            },
            2,
            16,
        ),
        (
            Event::Modifiers {
                serial: 22,
                depressed: 1,
                latched: 2,
                locked: 4,
                group: 0,
            },
            4,
            28,
        ),
        (
            Event::Repeat {
                rate: 25,
                delay: 600,
            },
            5,
            16,
        ),
    ] {
        let p = encode(keyboard(5), event).unwrap();
        assert_eq!(word(p.bytes(), 4), (len << 16) | op);
    }
}

#[test]
fn pointer_golden_fixed_and_frame_order_are_native_endian_little_guest() {
    let x = Fixed::ratio(3, 2).unwrap();
    let y = Fixed::integer(-2).unwrap();
    let enter = encode(
        pointer(5),
        Event::PointerEnter {
            serial: 30,
            surface: 12,
            x,
            y,
        },
    )
    .unwrap();
    assert_eq!(word(enter.bytes(), 4), 24 << 16);
    assert_eq!((word(enter.bytes(), 8), word(enter.bytes(), 12)), (30, 12));
    assert_eq!(
        (
            word(enter.bytes(), 16) as i32,
            word(enter.bytes(), 20) as i32
        ),
        (384, -512)
    );
    let p = motion_frame(pointer(5), 1234, x, y).unwrap();
    assert_eq!(p.bytes().len(), 28);
    assert_eq!(word(p.bytes(), 4), (20 << 16) | 2);
    assert_eq!(
        (word(p.bytes(), 20), word(p.bytes(), 24)),
        (34, (8 << 16) | 5)
    );
    let button = encode(
        pointer(5),
        Event::Button {
            serial: 31,
            time_ms: 1234,
            evdev: 0x110,
            pressed: true,
        },
    )
    .unwrap();
    assert_eq!(word(button.bytes(), 4), (24 << 16) | 3);
    assert_eq!(word(button.bytes(), 16), 0x110);
    let leave = encode(
        pointer(5),
        Event::PointerLeave {
            serial: 32,
            surface: 12,
        },
    )
    .unwrap();
    assert_eq!(word(leave.bytes(), 4), (16 << 16) | 1);
}

#[test]
fn versions_serial_arrays_keymap_and_fixed_boundaries_reject() {
    assert_eq!(
        encode(keyboard(3), Event::Repeat { rate: 0, delay: 0 }).err(),
        Some(Error::Version)
    );
    assert_eq!(encode(pointer(4), Event::Frame).err(), Some(Error::Version));
    assert!(encode(pointer(0), Event::Frame).is_err());
    assert!(encode(keyboard(10), Event::Keymap { source: US_KEYMAP }).is_err());
    assert!(
        encode(
            pointer(5),
            Event::Key {
                serial: 1,
                time_ms: 0,
                evdev: 30,
                pressed: true
            }
        )
        .is_err()
    );
    assert!(
        encode(
            keyboard(5),
            Event::Key {
                serial: 0,
                time_ms: 0,
                evdev: 30,
                pressed: true
            }
        )
        .is_err()
    );
    assert!(
        encode(
            keyboard(5),
            Event::Key {
                serial: 1,
                time_ms: 0,
                evdev: 768,
                pressed: true
            }
        )
        .is_err()
    );
    for keys in [vec![30, 30], vec![768], (0..17).collect()] {
        assert!(
            encode(
                keyboard(5),
                Event::KeyboardEnter {
                    serial: 1,
                    surface: 12,
                    pressed: &keys
                }
            )
            .is_err()
        );
    }
    for source in [
        &b"bad"[..],
        &b"bad\0extra\0"[..],
        &b"\xff\0"[..],
        &b"\0"[..],
    ] {
        assert!(encode(keyboard(5), Event::Keymap { source }).is_err());
    }
    assert_eq!(Fixed::integer(8_388_608), Err(Error::Fixed));
    assert_eq!(Fixed::integer(-8_388_608).unwrap().bits(), i32::MIN);
    assert_eq!(Fixed::ratio(i64::MAX, 1), Err(Error::Fixed));
    assert_eq!(Fixed::ratio(1, 0), Err(Error::Fixed));
    assert_eq!(Fixed::ratio(-1, 3).unwrap().bits(), -85);
}

#[test]
fn queue_only_wouldblock_partial_and_crossing_end_have_distinct_results() {
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 100, 80).unwrap();
    assert_eq!(d.state(), DeliveryState::Queued);
    let plan = prepare(&mut d, focus(), 80, 60).unwrap();
    let r = d
        .observe_write(focus(), plan, WriteOutcome::WouldBlock)
        .unwrap();
    assert_eq!(r.delivered, None);
    assert_eq!(d.frontier(), 80);
    assert_eq!(d.state(), DeliveryState::Queued);
    let plan = prepare(&mut d, focus(), 80, 60).unwrap();
    assert_eq!(
        d.observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 32,
                fd_sent: false
            }
        )
        .unwrap()
        .delivered,
        None
    );
    assert_eq!(d.frontier(), 112);
    assert_eq!(d.state(), DeliveryState::Partial);
    let plan = prepare(&mut d, focus(), 112, 28).unwrap();
    let r = d
        .observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 28,
                fd_sent: false,
            },
        )
        .unwrap();
    let actual = r.delivered.unwrap();
    assert_eq!(
        (
            actual.queue_start,
            actual.queue_end,
            actual.actual_write_end
        ),
        (100, 124, 140)
    );
    assert_eq!(actual.cause, native(1, 30, 1));
    assert_eq!(actual.focus, focus());
    assert_eq!(d.state(), DeliveryState::Delivered);
    assert!(prepare(&mut d, focus(), 140, 1).is_err());
}

#[test]
fn immutable_focus_native_witness_and_sequence_floor_are_bound() {
    assert!(MacDelivery::queued(focus(), MacCause::Baseline, 0, key(), 0, 0).is_err());
    assert!(MacDelivery::queued(focus(), native(1, 30, 1), 1, key(), 0, 0).is_err());
    for e in [native(1, 48, 1), native(1, 30, 0), native(10, 30, 1)] {
        assert!(MacDelivery::queued(focus(), e, 0, key(), 0, 0).is_err());
    }
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    assert_eq!(
        MacDelivery::queued(focus(), MacCause::Baseline, 0, map, 0, 0).err(),
        Some(Error::Fd)
    );
    assert!(MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), u64::MAX, 0).is_err());
    let enter = encode(
        keyboard(5),
        Event::KeyboardEnter {
            serial: 1,
            surface: 13,
            pressed: &[],
        },
    )
    .unwrap();
    assert!(MacDelivery::queued(focus(), MacCause::Baseline, 0, enter, 0, 0).is_err());
}

#[test]
fn native_write_rejects_ancillary_and_unknown_without_retry() {
    for defect in 0..9 {
        let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 0, 0).unwrap();
        let plan = prepare(&mut d, focus(), 0, 24).unwrap();
        let outcome = match defect {
            0 => WriteOutcome::Written {
                bytes: 0,
                fd_sent: false,
            },
            1 => WriteOutcome::Written {
                bytes: 25,
                fd_sent: false,
            },
            2 => WriteOutcome::Written {
                bytes: 24,
                fd_sent: true,
            },
            3 => WriteOutcome::Unknown,
            _ => WriteOutcome::Written {
                bytes: 24,
                fd_sent: false,
            },
        };
        if defect == 4 {
            d.invalidate(Error::Loss);
        }
        if defect == 5 {
            d.invalidate(Error::Retired);
        }
        let mut observed = focus();
        if defect == 6 {
            observed.epoch += 1;
        }
        if defect == 7 {
            observed.client_id += 1;
        }
        if defect == 8 {
            observed.peer_pid += 1;
        }
        assert!(d.observe_write(observed, plan, outcome).is_err());
        assert_eq!(d.state(), DeliveryState::Unknown);
        assert_eq!(
            d.first_error(),
            Some(match defect {
                0..=2 => Error::Fd,
                3 => Error::WriteUnknown,
                4 => Error::Loss,
                5 => Error::Retired,
                _ => Error::Binding,
            })
        );
        assert!(prepare(&mut d, focus(), 0, 24).is_err());
        assert!(
            d.observe_write(
                focus(),
                plan,
                WriteOutcome::Written {
                    bytes: 24,
                    fd_sent: false,
                },
            )
            .is_err()
        );
    }
}

#[test]
fn one_attempt_replay_and_tampered_positive_write_frontier_are_rejected() {
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 0, 0).unwrap();
    assert!(prepare(&mut d, focus(), 1, 24).is_err());
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 0, 0).unwrap();
    let plan = prepare(&mut d, focus(), 0, 24).unwrap();
    assert!(prepare(&mut d, focus(), 0, 24).is_err());
    assert!(
        d.observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 24,
                fd_sent: false
            }
        )
        .is_err()
    );
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 0, 0).unwrap();
    let mut plan = prepare(&mut d, focus(), 0, 24).unwrap();
    plan.before = 1;
    assert!(
        d.observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 24,
                fd_sent: false
            }
        )
        .is_err()
    );
}

#[test]
fn final_native_syn_carries_motion_and_frame_as_one_delivery() {
    let event = InputEvent {
        sequence: 9,
        slot: 1,
        irq_delivery: 3,
        used_index: 99,
        descriptor: 1,
        kind: 0,
        code: 0,
        value: 0,
        endpoint: 28,
    };
    let p = motion_frame(
        pointer(5),
        2000,
        Fixed::integer(10).unwrap(),
        Fixed::integer(20).unwrap(),
    )
    .unwrap();
    let mut d = MacDelivery::queued(focus(), MacCause::Native(event), 8, p, 0, 0).unwrap();
    let plan = prepare(&mut d, focus(), 0, 28).unwrap();
    let r = d
        .observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 20,
                fd_sent: false,
            },
        )
        .unwrap();
    assert_eq!(r.delivered, None);
    let plan = prepare(&mut d, focus(), 20, 8).unwrap();
    assert_eq!(
        d.observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 8,
                fd_sent: false
            }
        )
        .unwrap()
        .delivered
        .unwrap()
        .cause,
        MacCause::Native(event)
    );
}

#[test]
fn actual_queue_bytes_and_overflow_are_checked_before_physical_write() {
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), 0, 0).unwrap();
    let mut wrong = key().bytes().to_vec();
    wrong[16] = 48;
    assert_eq!(
        d.prepare_write(focus(), 0, &wrong).err(),
        Some(Error::Frontier)
    );
    assert_eq!(d.state(), DeliveryState::Unknown);
    let start = u64::MAX - 24;
    let mut d = MacDelivery::queued(focus(), native(1, 30, 1), 0, key(), start, start).unwrap();
    assert!(prepare(&mut d, focus(), start, 25).is_err());
    assert_eq!(d.state(), DeliveryState::Unknown);
}

#[test]
fn old_pointer_version_carries_native_syn_without_unsupported_frame() {
    let p = motion_report(
        pointer(1),
        20,
        Fixed::integer(10).unwrap(),
        Fixed::integer(12).unwrap(),
    )
    .unwrap();
    assert_eq!(p.bytes().len(), 20);
    assert_eq!(word(p.bytes(), 4), (20 << 16) | 2);
    let mut d = MacDelivery::queued(
        focus(),
        MacCause::Native(InputEvent {
            sequence: 9,
            slot: 1,
            irq_delivery: 3,
            used_index: 99,
            descriptor: 1,
            kind: 0,
            code: 0,
            value: 0,
            endpoint: 28,
        }),
        5,
        p,
        0,
        0,
    )
    .unwrap();
    let plan = d.prepare_write(focus(), 0, p.bytes()).unwrap();
    assert!(
        d.observe_write(
            focus(),
            plan,
            WriteOutcome::Written {
                bytes: 20,
                fd_sent: false
            }
        )
        .unwrap()
        .delivered
        .is_some()
    );
}

fn relay_request(start: u64) -> libos_common::mac_graphics_keymap::RequestV1 {
    libos_common::mac_graphics_keymap::RequestV1::new([3; 32], 1, 4103, 1, 33, start).unwrap()
}

#[test]
fn production_outbox_splits_real_queue_prefix_fd_partial_and_native_packets() {
    let mut out = seat_output::Outbox::new();
    let mut bytes = vec![0x42; 20];
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    out.queue_keymap(20, map, relay_request(20)).unwrap();
    bytes.extend_from_slice(map.bytes());
    let enter = encode(
        keyboard(7),
        Event::KeyboardEnter {
            serial: 2,
            surface: 12,
            pressed: &[],
        },
    )
    .unwrap();
    out.queue_delivery(focus(), MacCause::Baseline, 0, enter, 36)
        .unwrap();
    bytes.extend_from_slice(enter.bytes());
    let start = bytes.len() as u64;
    out.queue_delivery(focus(), native(1, 30, 1), 0, key(), start)
        .unwrap();
    bytes.extend_from_slice(key().bytes());
    let mut closed = 0;
    let mut native_delivered = 0;
    for (expected_count, wrote, fd) in [
        (20, 20, false),
        (16, 16, true),
        (20, 20, false),
        (24, 7, false),
        (17, 17, false),
    ] {
        let p = out.prepare(&bytes, Some(focus())).unwrap();
        assert_eq!(p.count, expected_count);
        assert_eq!(p.keymap.is_some(), fd);
        let actual = out
            .observe(
                p,
                WriteOutcome::Written {
                    bytes: wrote,
                    fd_sent: fd,
                },
                Some(focus()),
            )
            .unwrap();
        closed += usize::from(actual.keymap_completed);
        native_delivered += usize::from(
            actual
                .delivered
                .is_some_and(|r| matches!(r.cause, MacCause::Native(_))),
        );
        bytes.drain(..wrote);
    }
    assert!(bytes.is_empty());
    assert_eq!((closed, native_delivered), (1, 1));
    let actual_map = out.keymap().unwrap();
    assert_eq!(
        (actual_map.start, actual_map.end, actual_map.actual_end),
        (20, 36, 36)
    );
}

#[test]
fn production_outbox_retains_wouldblock_but_quarantines_unknown_and_stale_focus() {
    let mut out = seat_output::Outbox::new();
    out.queue_delivery(focus(), native(1, 30, 1), 0, key(), 0)
        .unwrap();
    let p = out.prepare(key().bytes(), Some(focus())).unwrap();
    out.observe(p, WriteOutcome::WouldBlock, Some(focus()))
        .unwrap();
    assert_eq!(out.frontier(), 0);
    let p = out.prepare(key().bytes(), Some(focus())).unwrap();
    let mut wrong = focus();
    wrong.epoch += 1;
    assert!(
        out.observe(
            p,
            WriteOutcome::Written {
                bytes: 24,
                fd_sent: false
            },
            Some(wrong)
        )
        .is_err()
    );
    assert!(out.prepare(key().bytes(), Some(focus())).is_err());
    let mut out = seat_output::Outbox::new();
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    out.queue_keymap(0, map, relay_request(0)).unwrap();
    let p = out.prepare(map.bytes(), None).unwrap();
    assert!(out.observe(p, WriteOutcome::Unknown, None).is_err());
    assert!(out.keymap().is_none());
}

#[test]
fn production_outbox_checks_keymap_bytes_and_never_sends_fd_with_earlier_bytes() {
    let mut out = seat_output::Outbox::new();
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    out.queue_keymap(0, map, relay_request(0)).unwrap();
    let mut corrupt = map.bytes().to_vec();
    corrupt[12] ^= 1;
    assert!(out.prepare(&corrupt, None).is_err());
    assert_eq!(out.frontier(), 0);
    assert!(out.keymap().is_none());
}

#[test]
fn delegated_keymap_never_accepts_partial_write_or_replays_after_unknown() {
    let map = encode(keyboard(7), Event::Keymap { source: US_KEYMAP }).unwrap();
    for bytes in [0, 1, 15, 17] {
        let mut out = seat_output::Outbox::new();
        out.queue_keymap(0, map, relay_request(0)).unwrap();
        let plan = out.prepare(map.bytes(), None).unwrap();
        assert!(
            out.observe(
                plan,
                WriteOutcome::Written {
                    bytes,
                    fd_sent: true
                },
                None
            )
            .is_err()
        );
        assert_eq!(out.frontier(), 0);
        assert!(out.keymap().is_none());
        assert!(out.prepare(map.bytes(), None).is_err());
    }
}

extern crate alloc;
mod util {
    pub mod sync {
        pub use spin::Mutex;
    }
}
#[path = "../src/ui/clipboard.rs"]
mod clipboard;

#[path = "../src/runtime/tasks/wayland_runtime/clipboard_stream.rs"]
mod clipboard_stream;

#[test]
fn clipboard_keeps_partial_text_private_until_the_writer_closes() {
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::net::UnixStream;

    let (mut reader, mut writer) = UnixStream::pair().unwrap();
    reader.set_nonblocking(true).unwrap();
    let mut text = Vec::new();
    let mut poll = |text: &mut Vec<u8>| {
        clipboard_stream::read(text, |buf| {
            reader.read(buf).map_err(|e| match e.kind() {
                ErrorKind::WouldBlock => libos_common::Error::WouldBlock,
                _ => libos_common::Error::IOError,
            })
        })
        .unwrap()
    };
    writer.write_all(b"first ").unwrap();
    assert!(!poll(&mut text));
    assert!(!poll(&mut text));
    writer.write_all(b"second").unwrap();
    assert!(!poll(&mut text));
    drop(writer);
    assert!(poll(&mut text));
    assert_eq!(text, b"first second");
}

#[test]
fn clipboard_bounds_memory_and_work_even_before_eof() {
    let mut text = Vec::new();
    for _ in 0..12 {
        let mut calls = 0;
        assert!(
            !clipboard_stream::read(&mut text, |buf| {
                calls += 1;
                Ok(buf.len())
            })
            .unwrap()
        );
        assert_eq!(calls, 4);
    }
    assert_eq!(text.len(), 64 * 1024);
    assert!(clipboard_stream::read(&mut text, |_| Ok(0)).unwrap());
    assert!(clipboard_stream::read(&mut text, |_| Err(libos_common::Error::IOError)).is_err());
}

#[test]
fn a_full_paste_queue_closes_the_new_writer_without_copying_text() {
    use std::collections::VecDeque;
    let mut queue = VecDeque::new();
    for fd in 1..=4 {
        clipboard_stream::queue_paste(
            &mut queue,
            fd,
            || vec![fd as u8].into(),
            |_| panic!("capacity"),
        );
    }
    let mut closed = Vec::new();
    clipboard_stream::queue_paste(
        &mut queue,
        5,
        || panic!("copied on rejection"),
        |fd| closed.push(fd),
    );
    assert_eq!(closed, vec![5]);
    assert_eq!(queue.len(), 4);
    assert_eq!(queue.pop_front().unwrap().fd, 1);
    clipboard_stream::queue_paste(&mut queue, 6, || vec![6].into(), |_| panic!("capacity"));
    assert_eq!(&*queue.back().unwrap().text, &[6]);
    assert_eq!(queue.back().unwrap().at, 0);
}

#[path = "../src/runtime/tasks/wayland_runtime/desktop_keymap.rs"]
mod desktop_keymap;

#[test]
fn desktop_keymap_fd_follows_its_prefix_and_transfers_once_on_a_short_write() {
    let mut queue = desktop_keymap::Pending::default();
    queue.queue(11).unwrap();
    queue.queue(35).unwrap();
    let mut buffered = 51;
    for (limit, attach, written) in [
        (11, false, 3),
        (8, false, 8),
        (16, true, 0),
        (16, true, 5),
        (19, false, 19),
        (16, true, 16),
    ] {
        let plan = queue.next(buffered).unwrap();
        assert_eq!((plan.len, plan.attach), (limit, attach));
        queue.written(plan, written).unwrap();
        buffered -= written;
    }
    assert_eq!(buffered, 0);
    assert!(!queue.next(0).unwrap().attach);
}

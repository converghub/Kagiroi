//! Production input router and CPU renderer, with host-owned ring/framebuffer
//! fixtures. This does not prove device DMA, IRQ delivery, guest composition,
//! scanout, or any acceptance boundary.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::compositor::{self, SurfaceFlags, SurfaceInfo, SurfaceInput, SurfaceState};
use crate::{ClipRect, Renderer, SoftwareRenderer, reset, with_fb};
use abi::input::{self, InputEventV1, InputRingHdr};

#[path = "../../src/ui/input/mod.rs"]
mod router;

#[repr(C, align(4096))]
struct Ring([u8; 4096]);

impl Ring {
    fn new(capacity: u32, counter: u32) -> Box<Self> {
        let mut ring = Box::new(Self([0; 4096]));
        *ring.header() = InputRingHdr {
            magic: input::INPUT_RING_MAGIC,
            version: input::INPUT_RING_VER_V1,
            capacity,
            prod: counter,
            cons: counter,
            ..InputRingHdr::default()
        };
        ring
    }

    fn header(&mut self) -> &mut InputRingHdr {
        unsafe { &mut *self.0.as_mut_ptr().cast::<InputRingHdr>() }
    }

    fn surface(&mut self, id: u16) -> SurfaceInfo {
        let capacity = self.header().capacity;
        SurfaceInfo {
            id,
            win_id: id,
            owner_pid: 100 + u32::from(id),
            state: SurfaceState::Active,
            flags: SurfaceFlags::default(),
            input: Some(SurfaceInput {
                ring_uva: self.0.as_mut_ptr() as usize,
                capacity,
            }),
            primary: true,
        }
    }

    fn pop(&mut self) -> Option<InputEventV1> {
        let header = *self.header();
        if header.cons == header.prod {
            return None;
        }
        assert!(header.prod.wrapping_sub(header.cons) <= header.capacity);
        let slot = (header.cons % header.capacity) as usize;
        let event = unsafe {
            let events = self
                .0
                .as_ptr()
                .add(core::mem::size_of::<InputRingHdr>())
                .cast::<InputEventV1>();
            core::ptr::read_volatile(events.add(slot))
        };
        self.header().cons = header.cons.wrapping_add(1);
        Some(event)
    }
}

fn focus(ring: &mut Ring) {
    compositor::set_surfaces(Some(1), vec![ring.surface(1)]);
}

#[test]
fn producer_wrap_keeps_unconsumed_events_and_accepts_the_next_event() {
    let mut ring = Ring::new(4, u32::MAX - 1);
    focus(&mut ring);
    for ch in ['a', 'b', 'c'] {
        assert!(router::route_key_event(KeyEvent::Char(ch)));
    }
    assert_eq!(ring.header().prod, 1);
    assert_eq!(ring.header().cons, u32::MAX - 1);
    for ch in ['a', 'b', 'c'] {
        let event = ring.pop().unwrap();
        assert_eq!(event.kind, input::INPUT_KIND_KEY);
        assert_eq!(event.a, ch as i32);
    }
    assert!(ring.pop().is_none());
}

#[test]
fn full_ring_across_wrap_drops_without_overwriting_or_resetting() {
    let mut ring = Ring::new(4, u32::MAX - 1);
    focus(&mut ring);
    for ch in ['a', 'b', 'c', 'd'] {
        assert!(router::route_key_event(KeyEvent::Char(ch)));
    }
    let before = ring.0;
    assert!(!router::route_key_event(KeyEvent::Char('x')));
    assert_eq!(ring.0, before);
    for ch in ['a', 'b', 'c', 'd'] {
        assert_eq!(ring.pop().unwrap().a, ch as i32);
    }
}

#[test]
fn non_power_of_two_capacity_never_reuses_an_unconsumed_slot_across_wrap() {
    let mut ring = Ring::new(3, u32::MAX - 1);
    focus(&mut ring);
    assert!(router::route_key_event(KeyEvent::Char('a')));
    assert!(router::route_key_event(KeyEvent::Char('b')));
    let before = ring.0;
    assert!(!router::route_key_event(KeyEvent::Char('c')));
    assert_eq!(ring.0, before);
    assert_eq!(ring.pop().unwrap().a, 'a' as i32);
    assert!(!router::route_key_event(KeyEvent::Char('c')));
    assert_eq!(ring.pop().unwrap().a, 'b' as i32);
    assert!(router::route_key_event(KeyEvent::Char('c')));
    assert_eq!(ring.pop().unwrap().a, 'c' as i32);
    assert!(ring.pop().is_none());
}

#[test]
fn every_page_bounded_capacity_preserves_fifo_through_counter_wrap() {
    use std::collections::VecDeque;

    let max_capacity =
        (4096 - core::mem::size_of::<InputRingHdr>()) / core::mem::size_of::<InputEventV1>();
    for capacity in 1..=max_capacity as u32 {
        let mut ring = Ring::new(capacity, u32::MAX - 4);
        focus(&mut ring);
        let mut expected = VecDeque::new();
        for sequence in 0..32u8 {
            let ch = char::from(b'A' + sequence);
            let before = ring.0;
            if router::route_key_event(KeyEvent::Char(ch)) {
                expected.push_back(ch as i32);
            } else {
                assert_eq!(ring.0, before, "capacity={capacity}");
                assert!(!expected.is_empty(), "capacity={capacity}");
                assert_eq!(ring.pop().unwrap().a, expected.pop_front().unwrap());
            }
            if sequence % 3 == 0 && !expected.is_empty() {
                assert_eq!(ring.pop().unwrap().a, expected.pop_front().unwrap());
            }
        }
        while let Some(ch) = expected.pop_front() {
            assert_eq!(ring.pop().unwrap().a, ch, "capacity={capacity}");
        }
        assert!(ring.pop().is_none());
    }
}

#[test]
fn focused_surface_receives_key_and_pointer_without_cross_surface_delivery() {
    let mut left = Ring::new(4, 0);
    let mut right = Ring::new(4, 0);
    compositor::set_surfaces(Some(1), vec![left.surface(1), right.surface(2)]);
    assert!(router::route_key_event(KeyEvent::Char('L')));
    assert!(right.pop().is_none());
    compositor::set_surfaces(Some(2), vec![left.surface(1), right.surface(2)]);
    assert!(router::route_pointer_event(3, 2, 1, true));
    assert_eq!(left.pop().unwrap().a, 'L' as i32);
    assert!(left.pop().is_none());
    let event = right.pop().unwrap();
    assert_eq!(event.kind, input::INPUT_KIND_POINTER);
    assert_eq!(event.flags, input::INPUT_POINTER_FLAG_MOVED);
    assert_eq!((event.a, event.b, event.c), (3, 2, 1));
}

#[test]
fn secure_inactive_nonprimary_and_missing_surfaces_have_no_input_effect() {
    let mut ring = Ring::new(4, 0);
    let valid = ring.surface(1);
    let mut secure = valid;
    secure.flags = SurfaceFlags::SECURE;
    let mut inactive = valid;
    inactive.state = SurfaceState::Inactive;
    let mut secondary = valid;
    secondary.primary = false;
    let mut missing_input = valid;
    missing_input.input = None;
    for surface in [secure, inactive, secondary, missing_input] {
        compositor::set_surfaces(Some(1), vec![surface]);
        assert!(!router::route_key_event(KeyEvent::Char('x')));
        assert!(!router::route_pointer_event(1, 2, 1, true));
        assert_eq!(ring.header().prod, 0);
    }
    compositor::set_surfaces(None, vec![valid]);
    assert!(!router::route_key_event(KeyEvent::Char('x')));
    assert_eq!(ring.header().prod, 0);
}

#[test]
fn a_key_typed_into_a_clients_window_is_spent_and_the_desktops_own_is_not() {
    // `record_input` drops a key for the shell when it was routed and the
    // shell is not to have it: both must say so, with no SURFv2 ring at all.
    compositor::set_surfaces(None, Vec::new());
    crate::ui::client_seat::TAKES.set(true);
    for key in [KeyEvent::Char('a'), KeyEvent::Enter, KeyEvent::CtrlA] {
        assert!(router::route_key_event(key));
        assert!(!router::should_enqueue_key_for_shell(key));
    }
    for key in [
        KeyEvent::CtrlP,
        KeyEvent::AltTab,
        KeyEvent::AltShiftTab,
        KeyEvent::AltDigit(2),
    ] {
        assert!(!router::route_key_event(key));
        assert!(router::should_enqueue_key_for_shell(key));
    }
    for composing in [false, true] {
        crate::ui::client_seat::COMPOSING.set(composing);
        assert_eq!(router::route_key_event(KeyEvent::F7), composing);
        assert_eq!(
            router::should_enqueue_key_for_shell(KeyEvent::F7),
            !composing
        );
    }
    crate::ui::client_seat::COMPOSING.set(false);
    crate::ui::client_seat::TAKES.set(false);
    assert!(!router::route_key_event(KeyEvent::Char('a')));
    assert!(router::should_enqueue_key_for_shell(KeyEvent::Char('a')));
}

#[test]
fn global_shortcut_stays_with_shell_and_does_not_enter_the_surface_ring() {
    let mut ring = Ring::new(4, 0);
    focus(&mut ring);
    assert!(router::should_enqueue_key_for_shell(KeyEvent::AltTab));
    assert!(!router::route_key_event(KeyEvent::AltTab));
    assert!(!router::should_enqueue_key_for_shell(KeyEvent::Char('x')));
    assert_eq!(ring.header().prod, 0);
    router::notify_focus_change(Some(1));
}

#[test]
fn routed_input_changes_only_submitted_cpu_pixels_over_consecutive_frames() {
    reset(true);
    let mut ring = Ring::new(4, u32::MAX - 4);
    focus(&mut ring);
    let mut renderer = SoftwareRenderer;
    let damage = [ClipRect {
        x: 1,
        y: 1,
        w: 1,
        h: 1,
    }];
    for frame in 1..=12u8 {
        assert!(router::route_key_event(KeyEvent::Char(char::from(frame))));
        let input = ring.pop().unwrap();
        renderer.fill_rect_rgb(1, 1, 1, 1, [input.a as u8, 0, 0]);
        assert!(renderer.present_damage(&damage));
        with_fb(|fb| {
            assert_eq!(fb.scanout[5], u32::from(frame) << 16);
            assert_eq!(fb.scanout[0], 0);
        });
    }
}

#[test]
fn what_lies_over_the_windows_owns_keys_and_pointer_until_it_ends() {
    let mut ring = Ring::new(8, 0);
    focus(&mut ring);
    assert!(!router::route_key_event(KeyEvent::CtrlP));
    let owners: [fn(bool); 5] = [
        |on| crate::ui::shell_palette::OPEN.set(on),
        |on| crate::ui::shell_menu::OPEN.set(on),
        |on| crate::ui::shell_welcome::OPEN.set(on),
        |on| crate::ui::shell_overview::OPEN.set(on),
        |on| crate::ui::window_keys::ACTIVE.set(on),
    ];
    for owner in owners {
        owner(true);
        for key in [KeyEvent::Char('x'), KeyEvent::Enter, KeyEvent::Esc] {
            assert!(!router::route_key_event(key));
            assert!(router::should_enqueue_key_for_shell(key));
        }
        assert!(!router::route_pointer_event(9, 11, 1, true));
        assert!(ring.pop().is_none());
        owner(false);
    }
    assert!(router::route_key_event(KeyEvent::Char('y')));
    assert_eq!(ring.pop().unwrap().a, i32::from(b'y'));
}

#[test]
fn keys_go_to_the_memo_window_while_it_has_the_keyboard_and_nowhere_else() {
    use crate::ui::memo;
    let mut ring = Ring::new(4, 0);
    focus(&mut ring);
    memo::KEYBOARD.set(true);
    for key in [
        KeyEvent::Char('x'),
        KeyEvent::CtrlS,
        KeyEvent::CtrlN,
        KeyEvent::Home,
        KeyEvent::Delete,
    ] {
        // Taken by the window, and kept from the terminal behind it.
        assert!(router::route_key_event(key), "{key:?}");
        assert!(!router::should_enqueue_key_for_shell(key), "{key:?}");
    }
    assert_eq!(memo::TAKEN.with(|taken| taken.borrow().len()), 5);
    assert!(ring.pop().is_none(), "no client sees them");
    // The desktop's own keys stay the desktop's.
    for key in [
        KeyEvent::CtrlP,
        KeyEvent::AltTab,
        KeyEvent::AltShiftTab,
        KeyEvent::F1,
    ] {
        assert!(!router::route_key_event(key), "{key:?}");
        assert!(router::should_enqueue_key_for_shell(key), "{key:?}");
    }
    assert_eq!(memo::TAKEN.with(|taken| taken.borrow().len()), 5);
    // But the one that converts what is being composed there is the window's.
    assert!(!router::route_key_event(KeyEvent::F7));
    memo::COMPOSING.set(true);
    assert!(router::route_key_event(KeyEvent::F7));
    assert!(!router::should_enqueue_key_for_shell(KeyEvent::F7));
    assert!(!router::route_key_event(KeyEvent::F6));
    memo::COMPOSING.set(false);
    memo::KEYBOARD.set(false);
    assert!(router::route_key_event(KeyEvent::Char('x')));
    assert_eq!(ring.pop().unwrap().a, 'x' as i32);
}

#[test]
fn keys_go_to_the_window_of_the_files_in_the_same_way() {
    use crate::ui::files;
    let mut ring = Ring::new(4, 0);
    focus(&mut ring);
    files::KEYBOARD.set(true);
    // F2 is the desktop's anywhere else.
    for key in [
        KeyEvent::Char('x'),
        KeyEvent::Enter,
        KeyEvent::Delete,
        KeyEvent::F2,
    ] {
        assert!(router::route_key_event(key), "{key:?}");
        assert!(!router::should_enqueue_key_for_shell(key), "{key:?}");
    }
    for key in [KeyEvent::CtrlP, KeyEvent::AltTab, KeyEvent::F4] {
        assert!(!router::route_key_event(key), "{key:?}");
        assert!(router::should_enqueue_key_for_shell(key), "{key:?}");
    }
    assert_eq!(files::TAKEN.with(|taken| taken.borrow().len()), 4);
    assert!(ring.pop().is_none(), "no client sees them");
    files::KEYBOARD.set(false);
    assert!(!router::route_key_event(KeyEvent::F2));
    assert!(router::should_enqueue_key_for_shell(KeyEvent::F2));
    assert!(router::route_key_event(KeyEvent::Char('x')));
    assert_eq!(ring.pop().unwrap().a, 'x' as i32);
}

#[test]
fn a_client_gets_what_it_got_before_for_the_keys_the_memo_window_uses() {
    let mut ring = Ring::new(8, 0);
    focus(&mut ring);
    for (key, ch) in [(KeyEvent::Delete, '\u{7f}')] {
        assert!(router::route_key_event(key), "{key:?}");
        let event = ring.pop().unwrap();
        assert_eq!(event.a, ch as i32);
        assert_ne!(event.flags & input::INPUT_KEY_FLAG_CHAR, 0);
    }
    for key in [
        KeyEvent::Home,
        KeyEvent::End,
        KeyEvent::PageUp,
        KeyEvent::PageDown,
    ] {
        assert!(!router::route_key_event(key), "{key:?}");
        assert!(!router::should_enqueue_key_for_shell(key), "{key:?}");
    }
}

mod spatial_input {
    use super::router::pending::{Captured, Delivery, InputQueue, UiInput};
    use super::{Ring, focus};
    use crate::drivers::keyboard::{KeyEvent::*, SHIFT};
    use crate::ui::{client_seat, compositor, files, memo, shell_palette};

    fn city(active: bool) {
        memo::KEYBOARD.set(!active);
        shell_palette::CITY.set(active);
        compositor::FROM_OWN.set(active);
    }

    fn record<const N: usize>(queue: &mut InputQueue<N>, event: UiInput) -> (bool, bool) {
        let item = Captured::record(event, queue.switch_pending()).expect("queued for dispatch");
        queue.push(item)
    }

    #[test]
    fn memo_to_city_prefetch_keeps_r_and_j_out_of_the_document() {
        let mut queue = InputQueue::<8>::new();
        city(false);
        assert!(Captured::record(UiInput::Key(Char('p')), false).is_none());
        for key in [F4, Char('r'), Char('j')] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        city(true);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(Char('r'))
        ));
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(Char('j'))
        ));
        assert!(!queue.switch_pending());
        memo::TAKEN.with(|keys| assert!(matches!(&keys.borrow()[..], [Char('p')])));
    }

    #[test]
    fn the_files_get_their_keys_back_from_the_city() {
        let mut queue = InputQueue::<8>::new();
        let city = |active: bool| {
            files::KEYBOARD.set(!active);
            shell_palette::CITY.set(active);
            compositor::FROM_OWN.set(active);
        };
        city(false);
        for key in [F4, F4, Char('x')] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        for active in [true, false] {
            let got = queue.pop().unwrap().deliver();
            assert!(matches!(got, Delivery::Shell(F4)));
            city(active);
        }
        assert!(matches!(queue.pop().unwrap().deliver(), Delivery::Consumed));
        files::TAKEN.with(|keys| assert!(matches!(&keys.borrow()[..], [Char('x')])));
        assert!(memo::TAKEN.with(|keys| keys.borrow().is_empty()));
    }

    #[test]
    fn repeated_f4_restores_memo_shift_composition_and_fifo_across_polls() {
        let mut queue = InputQueue::<8>::new();
        city(false);
        memo::COMPOSING.set(true);
        for key in [F4, F4] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        city(true);
        SHIFT.set(true);
        assert_eq!(record(&mut queue, UiInput::Key(Left)), (true, false));
        SHIFT.set(false);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        city(false);
        // Re-entrance into the input pump must not overtake Shift+Left.
        for key in [F7, Char('x')] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        assert!(matches!(queue.pop().unwrap().deliver(), Delivery::Consumed));
        assert!(memo::LAST_SHIFT.get());
        for _ in 0..2 {
            assert!(matches!(queue.pop().unwrap().deliver(), Delivery::Consumed));
            assert!(!memo::LAST_SHIFT.get());
        }
        assert!(!queue.switch_pending());
        assert!(Captured::record(UiInput::Key(F7), queue.switch_pending()).is_none());
        memo::TAKEN.with(|keys| assert!(matches!(&keys.borrow()[..], [Left, F7, Char('x'), F7])));
    }

    #[test]
    fn return_key_is_neither_replayed_to_a_new_client_nor_dropped_into_the_tty() {
        let mut queue = InputQueue::<8>::new();
        city(true);
        for key in [F4, Char('x'), Enter] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        // Explicit close instead of restoring the covered Memo.
        shell_palette::CITY.set(false);
        compositor::FROM_OWN.set(false);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Cancelled
        ));
        let mut ring = Ring::new(4, 0);
        focus(&mut ring);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Cancelled
        ));
        assert!(ring.pop().is_none());
        assert!(memo::TAKEN.with(|keys| keys.borrow().is_empty()));
        assert!(Captured::record(UiInput::Key(Char('n')), true).is_none());
        assert_eq!(ring.pop().unwrap().a, i32::from(b'n'));
        assert!(ring.pop().is_none());
        client_seat::TAKES.set(true);
        assert!(Captured::record(UiInput::Key(Char('w')), true).is_none());
        assert!(ring.pop().is_none());
        assert!(!queue.switch_pending());
    }

    #[test]
    fn a_key_keeps_the_shift_it_was_pressed_with_until_it_is_handled() {
        let mut queue = InputQueue::<8>::new();
        shell_palette::OPEN.set(true);
        let pressed = [(Tab, true), (Left, false), (Right, true), (Enter, false)];
        for (key, shift) in pressed {
            SHIFT.set(shift);
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        SHIFT.set(true);
        assert_eq!(queue.push(Captured::of_line(Tab)), (true, false));
        // A quick hand has let go of Shift before any of them is handled.
        SHIFT.set(false);
        for shift in pressed.map(|(_, shift)| shift).into_iter().chain([true]) {
            let captured = queue.pop().unwrap();
            assert_eq!(captured.with_shift(), shift);
            assert!(matches!(captured.deliver(), Delivery::Shell(_)));
        }
        shell_palette::OPEN.set(false);
    }

    /// Who handles a key out of the queue asks how it was pressed, not how
    /// the keyboard is now.
    #[test]
    fn no_handler_of_a_queued_key_asks_the_keyboard_for_shift() {
        for (name, source) in [
            (
                "shell_palette",
                include_str!("../../src/ui/shell_palette.rs"),
            ),
            (
                "shell_welcome",
                include_str!("../../src/ui/shell_welcome.rs"),
            ),
            ("find", include_str!("../../src/shell/find.rs")),
            ("utils", include_str!("../../src/shell/utils.rs")),
            (
                "program_keys",
                include_str!("../../src/shell/program_keys.rs"),
            ),
            (
                "reverse_isearch_surface",
                include_str!("../../src/shell/commands/reverse_isearch_surface.rs"),
            ),
            (
                "step_input",
                include_str!("../../src/runtime/loop/shell_task_impl/step_input.rs"),
            ),
        ] {
            assert!(!source.contains("shift_is_held"), "{name}");
            assert!(source.contains("key_with_shift"), "{name}");
        }
    }

    #[test]
    fn what_comes_over_the_serial_line_of_a_desk_is_the_terminals_whatever_has_the_keyboard() {
        let mut queue = InputQueue::<8>::new();
        let mut ring = Ring::new(4, 0);
        focus(&mut ring);
        let owners: [fn(bool); 5] = [
            |_| {},
            |on| memo::KEYBOARD.set(on),
            |on| client_seat::TAKES.set(on),
            |on| shell_palette::OPEN.set(on),
            |on| shell_palette::CITY.set(on),
        ];
        for owner in owners {
            owner(true);
            for key in [Char('l'), Char('s'), Enter] {
                assert_eq!(queue.push(Captured::of_line(key)), (true, false));
            }
            // It waits for nobody: a switch to the city is not its concern.
            assert!(!queue.switch_pending());
            for key in ["Char('l')", "Char('s')", "Enter"] {
                let captured = queue.pop().unwrap();
                assert!(captured.is_of_line());
                let Delivery::Shell(event) = captured.deliver() else {
                    panic!("{key} was lost");
                };
                assert_eq!(format!("{event:?}"), key);
            }
            owner(false);
        }
        assert!(ring.pop().is_none());
        assert!(memo::TAKEN.with(|keys| keys.borrow().is_empty()));
        // One of the keyboard is not marked, and goes where it always did.
        assert!(Captured::record(UiInput::Key(Char('x')), false).is_none());
        assert_eq!(ring.pop().unwrap().a, i32::from(b'x'));
        shell_palette::OPEN.set(true);
        let own = Captured::record(UiInput::Key(Char('x')), false).unwrap();
        assert!(!own.is_of_line());
        shell_palette::OPEN.set(false);
    }

    #[test]
    fn a_rejected_f4_arms_nothing_and_eviction_cannot_discard_a_switch() {
        let mut queue = InputQueue::<4>::new();
        city(false);
        for key in [F1, F2, F3] {
            assert_eq!(record(&mut queue, UiInput::Key(key)), (true, false));
        }
        assert_eq!(record(&mut queue, UiInput::Key(F4)), (false, false));
        assert!(!queue.switch_pending());
        assert!(Captured::record(UiInput::Key(Char('a')), queue.switch_pending()).is_none());
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F1)
        ));
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F2)
        ));
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F3)
        ));
        assert_eq!(record(&mut queue, UiInput::Tick(7)), (true, false));
        assert_eq!(record(&mut queue, UiInput::Key(F4)), (true, false));
        assert_eq!(record(&mut queue, UiInput::Tick(9)), (true, false));
        assert_eq!(record(&mut queue, UiInput::Key(Char('r'))), (true, true));
        let mut ticks = Vec::new();
        queue.drain_non_keys(|event| match event {
            UiInput::Tick(tick) => ticks.push(tick),
            _ => panic!("lost a queued key"),
        });
        assert_eq!(ticks, [9]);
        assert_eq!(queue.len(), 2);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        assert!(queue.switch_pending());
        city(true);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(Char('r'))
        ));
        assert!(!queue.switch_pending());
        assert!(queue.pop().is_none());
        memo::TAKEN.with(|keys| assert!(matches!(&keys.borrow()[..], [Char('a')])));
    }

    #[test]
    fn ordinary_city_return_and_pointer_stats_do_not_start_a_memo_switch() {
        let mut queue = InputQueue::<4>::new();
        shell_palette::CITY.set(true);
        assert_eq!(record(&mut queue, UiInput::Key(F4)), (true, false));
        let pointer = UiInput::Pointer {
            x: 8,
            y: 6,
            buttons: 1,
            moved: true,
        };
        assert_eq!(record(&mut queue, pointer), (true, false));
        assert_eq!(record(&mut queue, UiInput::Key(Char('t'))), (true, false));
        assert!(!queue.switch_pending());
        queue.drain_non_keys(|event| match event {
            UiInput::Pointer {
                x,
                y,
                buttons,
                moved,
            } => assert_eq!((x, y, buttons, moved), (8, 6, 1, true)),
            _ => panic!("expected pointer"),
        });
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(F4)
        ));
        shell_palette::CITY.set(false);
        assert!(matches!(
            queue.pop().unwrap().deliver(),
            Delivery::Shell(Char('t'))
        ));
    }
}

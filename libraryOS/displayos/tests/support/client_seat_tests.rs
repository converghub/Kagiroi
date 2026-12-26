//! The seat's rules for the clients' pointer and keyboard
//! (`ui/client_seat/pointer.rs`, `ui/client_seat/keys.rs`), and what it knows
//! of their text fields (`ui/client_seat/text_input.rs`).

use crate::client_seat_keys::{Change, Keys, MOD_ALT, MOD_CONTROL, MOD_LOCK, MOD_SHIFT};
use crate::client_seat_pointer::{BTN_LEFT, BTN_RIGHT, Event, Pointer, Surface};
use crate::client_seat_text_input::{TextInput, caret_on_screen, preedit};

const A: Surface = Surface { client: 1, id: 7 };
const B: Surface = Surface { client: 2, id: 7 };

fn told(f: impl FnOnce(&mut dyn FnMut(Event))) -> Vec<Event> {
    let mut events = Vec::new();
    f(&mut |e| events.push(e));
    events
}

#[test]
fn a_press_is_told_after_the_pointer_entered_where_it_happened() {
    let mut pointer = Pointer::new();
    let events = told(|mut emit| {
        assert_eq!(
            pointer.button(BTN_LEFT, true, Some((A, 40, 12)), None, &mut emit),
            Some(A)
        );
    });
    assert_eq!(
        events,
        [Event::Enter(A, 40, 12), Event::Button(A, BTN_LEFT, true)]
    );
    // The same press is not told twice.
    let again = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, true, Some((A, 40, 12)), None, &mut emit);
    });
    assert!(again.is_empty());
}

#[test]
fn a_held_button_keeps_the_pointer_on_its_surface_until_the_last_release() {
    let mut pointer = Pointer::new();
    let _ = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, true, Some((A, 4, 4)), None, &mut emit);
        let _ = pointer.button(BTN_RIGHT, true, Some((A, 4, 4)), Some((4, 4)), &mut emit);
    });
    // Over another client's window, and outside its own: negative there.
    let carried = told(|mut emit| pointer.moved(Some((B, 9, 9)), Some((-30, 2)), &mut emit));
    assert_eq!(carried, [Event::Motion(A, -30, 2)]);
    let first = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, false, Some((B, 9, 9)), Some((-30, 2)), &mut emit);
    });
    assert_eq!(first, [Event::Button(A, BTN_LEFT, false)]);
    assert!(pointer.held());
    let last = told(|mut emit| {
        let _ = pointer.button(BTN_RIGHT, false, Some((B, 9, 9)), Some((-30, 2)), &mut emit);
    });
    assert_eq!(
        last,
        [
            Event::Button(A, BTN_RIGHT, false),
            Event::Leave(A),
            Event::Enter(B, 9, 9)
        ]
    );
}

#[test]
fn a_release_no_client_saw_the_press_of_is_told_to_none() {
    let mut pointer = Pointer::new();
    let events = told(|mut emit| {
        assert_eq!(
            pointer.button(BTN_LEFT, false, Some((A, 1, 1)), None, &mut emit),
            None
        );
    });
    assert_eq!(events, [Event::Enter(A, 1, 1)]);
}

#[test]
fn the_window_manager_takes_the_pointer_without_a_release() {
    let mut pointer = Pointer::new();
    let events = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, true, Some((A, 4, 4)), None, &mut emit);
        pointer.taken(&mut emit);
    });
    assert_eq!(
        events,
        [
            Event::Enter(A, 4, 4),
            Event::Button(A, BTN_LEFT, true),
            Event::Leave(A)
        ]
    );
    assert!(!pointer.held() && pointer.focus().is_none());
}

#[test]
fn lost_edges_release_what_is_held_and_a_surface_that_is_gone_is_told_nothing() {
    let mut pointer = Pointer::new();
    let _ = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, true, Some((A, 4, 4)), None, &mut emit);
    });
    let events = told(|mut emit| pointer.lost(&mut emit));
    assert_eq!(events, [Event::Button(A, BTN_LEFT, false)]);
    let _ = told(|mut emit| {
        let _ = pointer.button(BTN_LEFT, true, Some((A, 4, 4)), Some((4, 4)), &mut emit);
    });
    pointer.retain(|s| s != A);
    let after = told(|mut emit| pointer.moved(None, None, &mut emit));
    assert!(after.is_empty() && !pointer.held());
}

#[test]
fn the_wheel_goes_to_what_lies_under_the_pointer() {
    let mut pointer = Pointer::new();
    let events = told(|mut emit| {
        pointer.wheel(-2, Some((B, 5, 6)), None, &mut emit);
        pointer.wheel(1, None, None, &mut emit);
    });
    assert_eq!(
        events,
        [Event::Enter(B, 5, 6), Event::Wheel(B, -2), Event::Leave(B)]
    );
}

const CTRL: u16 = 29;
const SHIFT: u16 = 42;
const ALT: u16 = 56;
const CAPS: u16 = 58;
const TAB: u16 = 15;
const A_KEY: u16 = 30;
const P: u16 = 25;
const F4: u16 = 62;

#[test]
fn a_key_is_told_once_however_often_the_keyboard_repeats_it() {
    let mut keys = Keys::new();
    let press = Change {
        key: true,
        modifiers: false,
    };
    assert_eq!(keys.change(A_KEY, true, true), press);
    assert_eq!(keys.change(A_KEY, true, true), Change::default());
    assert_eq!(keys.change(A_KEY, false, true), press);
    assert_eq!(keys.change(A_KEY, false, true), Change::default());
}

#[test]
fn modifiers_follow_the_keys_held_and_caps_lock_stays_on() {
    let mut keys = Keys::new();
    assert!(keys.change(SHIFT, true, true).modifiers);
    assert!(keys.change(CTRL, true, true).modifiers);
    assert_eq!(keys.depressed(), MOD_SHIFT | MOD_CONTROL);
    assert!(keys.change(SHIFT, false, true).modifiers);
    assert_eq!(keys.depressed(), MOD_CONTROL);
    assert!(keys.change(CAPS, true, true).modifiers);
    assert!(!keys.change(CAPS, false, true).modifiers);
    assert_eq!(keys.locked(), MOD_LOCK);
}

#[test]
fn the_desktop_keeps_its_own_keys_with_their_releases() {
    let mut keys = Keys::new();
    assert!(keys.change(CTRL, true, true).key);
    assert!(!keys.change(P, true, true).key);
    assert!(!keys.change(P, false, true).key);
    assert!(keys.change(A_KEY, true, true).key, "Ctrl+A is the client's");
    let _ = keys.change(A_KEY, false, true);
    let _ = keys.change(CTRL, false, true);
    assert!(keys.change(ALT, true, true).key);
    assert_eq!(keys.depressed(), MOD_ALT);
    assert!(!keys.change(TAB, true, true).key);
    assert!(!keys.change(F4, true, true).key);
    for digit in 2..=10 {
        assert!(!keys.change(digit, true, true).key);
        let _ = keys.change(digit, false, true);
    }
    let _ = keys.change(ALT, false, true);
    // Let go after Alt, its release is still the desktop's.
    assert!(!keys.change(TAB, false, true).key);
    assert!(
        keys.change(TAB, true, true).key,
        "Tab alone is the client's"
    );
    // F10 opens a toolkit's menu: the desktop has F1 to F9.
    assert!(keys.change(68, true, true).key);
    assert!(!keys.change(59, true, true).key);
}

#[test]
fn a_window_that_gets_the_keyboard_finds_the_held_keys_but_not_the_desktops() {
    let mut keys = Keys::new();
    let _ = keys.change(ALT, true, false);
    let _ = keys.change(TAB, true, false);
    let _ = keys.change(A_KEY, true, false);
    let held: Vec<u16> = keys.enter().codes().collect();
    assert_eq!(held, [A_KEY, ALT]);
    assert!(keys.change(A_KEY, false, true).key);
    assert!(!keys.change(TAB, false, true).key);
    keys.leave();
    // Its release came after the keyboard went elsewhere.
    assert!(!keys.change(ALT, false, true).key);
}

#[test]
fn lost_changes_leave_nothing_held_down() {
    let mut keys = Keys::new();
    let _ = keys.change(CTRL, true, true);
    let _ = keys.change(CAPS, true, true);
    keys.lost();
    assert_eq!(keys.depressed(), 0);
    assert_eq!(keys.locked(), MOD_LOCK);
    assert!(keys.change(CTRL, true, true).key);
    // Numbers no keyboard has are no keys.
    assert_eq!(keys.change(0, true, true), Change::default());
    assert_eq!(keys.change(600, true, true), Change::default());
}

#[test]
fn what_is_typed_into_a_client_never_reaches_the_terminal() {
    // A key is dropped for the shell only when it was routed and the shell
    // is not to have it (`record_input`): both answers come from the same
    // question.
    let input = include_str!("../../src/ui/input/mod.rs");
    let route = input.split_once("pub fn route_key_event(").unwrap().1;
    let route = route.split_once("\n}\n").unwrap().0;
    let taken = route.find("client_seat::takes_keys()").unwrap();
    let surface = route.find("focused_surface()").unwrap();
    assert!(taken < surface);
    let shell = input
        .split_once("pub fn should_enqueue_key_for_shell(")
        .unwrap()
        .1;
    let shell = shell.split_once("\n}\n").unwrap().0;
    assert!(shell.contains("client_seat::takes_keys()"));
    assert!(shell.contains("is_global_key(key)"));
}

#[test]
fn a_key_the_composer_used_is_told_to_no_client_nor_is_its_release() {
    const KEY_A: u16 = 30;
    let mut keys = Keys::new();
    keys.keep(KEY_A);
    // Held, it repeats; let go, and pressed again without the composer.
    assert_eq!(keys.change(KEY_A, true, true), Change::default());
    assert_eq!(keys.change(KEY_A, false, true), Change::default());
    assert!(keys.change(KEY_A, true, true).key);
    assert!(keys.told(KEY_A));
    // A client that gets the keyboard meanwhile does not find it held.
    keys.keep(KEY_A);
    assert_eq!(keys.enter().codes().count(), 0);
}

#[test]
fn a_text_field_holds_from_its_commit_until_the_keyboard_leaves() {
    let mut input = TextInput::default();
    // Without the keyboard nothing is taken, but every commit counts.
    input.enable(true);
    input.commit(false);
    assert_eq!((input.field(), input.commits()), (None, 1));
    input.focus(Some(7));
    input.enable(true);
    input.caret([3, 4, 0, -20]);
    assert_eq!(input.field(), None);
    input.commit(false);
    assert_eq!(input.field().unwrap().caret, Some([3, 4, 0, 0]));
    assert_eq!(input.take_left(), Some(1));
    // What was said stays until the field is another one.
    input.content_type(0, 1);
    input.commit(false);
    assert_eq!(input.field().unwrap().caret, Some([3, 4, 0, 0]));
    assert_eq!(input.take_left(), None);
    input.enable(true);
    input.commit(false);
    assert_eq!(input.field().unwrap().caret, None);
    input.focus(None);
    assert_eq!((input.field(), input.commits()), (None, 4));
    // Only one text input of a client has a field at a time.
    input.focus(Some(7));
    input.enable(true);
    input.commit(true);
    assert_eq!(input.field(), None);
}

#[test]
fn a_field_that_hides_its_text_is_secret() {
    for (hint, purpose, secret) in [
        (0, 0, false),
        (0x200, 13, false),
        (0x40, 0, true),
        (0x80, 0, true),
        (0, 8, true),
        (0, 9, true),
    ] {
        let mut input = TextInput::default();
        input.focus(Some(1));
        input.enable(true);
        input.content_type(hint, purpose);
        input.commit(false);
        assert_eq!(
            input.field().unwrap().secret(),
            secret,
            "{hint:#x} {purpose}"
        );
    }
}

#[test]
fn a_caret_is_found_within_its_window_wherever_the_client_says_it_is() {
    let shown = [100, 50, 400, 300];
    let at = |caret| caret_on_screen(caret, (90, 40), shown);
    assert_eq!(at(Some([20, 30, 1, 18])), [110, 70, 1, 18]);
    assert_eq!(at(None), [100, 350, 0, 0]);
    assert_eq!(at(Some([-500, 900, 40, 20])), [100, 350, 0, 0]);
    assert_eq!(
        at(Some([i32::MAX, i32::MIN, i32::MAX, i32::MAX])),
        [500, 50, 0, 0]
    );
}

#[test]
fn a_composition_is_sent_with_its_part_in_bytes() {
    let text = ['京', 'a', 'は'];
    assert_eq!(preedit(&text, 1..3), ("京aは".into(), 3, 7));
    assert_eq!(preedit(&text, 3..3), ("京aは".into(), 7, 7));
    assert_eq!(preedit(&[], 0..0), (String::new(), 0, 0));
}

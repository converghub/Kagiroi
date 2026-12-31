//! Host tests of what a key means: the scancode decoder on its own, and what
//! a text with a Japanese composer makes of its events. Included by
//! `shell_input_batch_contract_tests`.

use crate::drivers::keyboard::{KeyDecoder, KeyEvent, KeyLayout};
use crate::ui::ime::Composer;
use crate::ui::text_target;

fn events(layout: KeyLayout, bytes: &[u8]) -> Vec<String> {
    let mut decoder = KeyDecoder::new();
    bytes
        .iter()
        .filter_map(|sc| decoder.decode(*sc, layout))
        .map(|event| format!("{event:?}"))
        .collect()
}

fn us(bytes: &[u8]) -> Vec<String> {
    events(KeyLayout::Us, bytes)
}

#[path = "../../src/shell/program_keys/route.rs"]
mod route;

/// Drive the guest's tty dispatch with real scancodes. A break means the
/// next key must wait for terminal_sessions::step to re-evaluate focus.
#[test]
fn a_city_over_a_tty_owns_input_until_the_return_is_visible() {
    let dispatch = |codes: &[u8], city: bool, crossing: bool| {
        let mut decoder = KeyDecoder::new();
        let mut desktop_key = None;
        let mut shell = Vec::new();
        let mut program = Vec::new();
        let mut pending = codes
            .iter()
            .filter_map(|sc| decoder.decode(*sc, KeyLayout::Us));
        for ev in pending.by_ref() {
            if let core::ops::ControlFlow::Break(key) = route::dispatch(
                ev,
                city || crossing,
                |k| shell.push(format!("{k:?}")),
                |k| program.push(format!("{k:?}")),
            ) {
                desktop_key = key;
                break;
            }
        }
        let rest = pending.map(|k| format!("{k:?}")).collect::<Vec<_>>();
        (shell, program, desktop_key, rest)
    };
    let keys = [0x3E, 0xBE, 0x11, 0x11, 0x91, 0x1C, 0x9C, 0x01, 0x81];
    let (shell, program, desktop, rest) = dispatch(&keys, false, false);
    assert_eq!(program, ["F4", "Char('w')", "Char('w')", "Enter", "Esc"]);
    assert!(shell.is_empty() && desktop.is_none() && rest.is_empty());

    // In flight, entering, and returning (the logical view is already
    // Terminal). The next key has to be dispatched afresh, even for F4.
    for (city, crossing) in [(true, false), (true, true), (false, true)] {
        for (scan, expected) in [
            (0x11, "Char('w')"),
            (0x1E, "Char('a')"),
            (0x1F, "Char('s')"),
            (0x20, "Char('d')"),
            (0x1C, "Enter"),
            (0x01, "Esc"),
            (0x3E, "F4"),
        ] {
            let (shell, program, desktop, rest) =
                dispatch(&[scan, scan | UP, 0x11, 0x11, 0x91], city, crossing);
            assert_eq!(shell, [expected]);
            assert!(program.is_empty() && desktop.is_none());
            assert_eq!(rest, ["Char('w')", "Char('w')"]);
        }
    }
    for city in [true, false] {
        let (shell, program, desktop, rest) =
            dispatch(&[ALT, 0x0F, 0x8F, ALT | UP, 0x1C], city, false);
        assert!(matches!(desktop, Some(KeyEvent::AltTab)));
        assert!(program.is_empty() && shell.is_empty());
        assert_eq!(rest, ["Enter"]);
    }
}

/// On a desk the terminal may stand behind the home with a line in it that
/// was never entered: no key but those that work from anywhere goes past.
#[test]
fn nothing_typed_beside_a_terminal_reaches_the_line_that_stands_in_it() {
    let chord = |held: u8, key: u8| {
        let mut decoder = KeyDecoder::new();
        let mut one = None;
        for sc in [held, key, key | UP, held | UP] {
            one = one.or(decoder.decode(sc, KeyLayout::Us));
        }
        one.unwrap()
    };
    let key = |sc: u8| KeyDecoder::new().decode(sc, KeyLayout::Us).unwrap();
    // Enter, Backspace, Tab, Esc, the arrows, F2, F7 to F9; and with Ctrl
    // the ones that paste, clear, search, end the terminal and edit.
    for sc in [
        0x1C, 0x0E, 0x0F, 0x01, 0x48, 0x50, 0x4B, 0x4D, 0x3C, 0x41, 0x42, 0x43, 0x1E, 0x39,
    ] {
        let event = key(sc);
        assert!(route::ends_on_desk(&event), "{event:?}");
    }
    for ch in [0x2F, 0x26, 0x13, 0x21, 0x20, 0x2E, 0x16, 0x25, 0x2C, 0x15] {
        let event = chord(CTRL, ch);
        assert!(!matches!(event, KeyEvent::Char(_)), "{event:?}");
        assert!(route::ends_on_desk(&event), "{event:?}");
    }
    // Another window, the nth sign, closing, the look.
    for event in [
        chord(ALT, 0x0F),
        chord(ALT, 0x04),
        chord(ALT, 0x3E),
        chord(CTRL, 0x3F),
    ] {
        assert!(!route::ends_on_desk(&event), "{event:?}");
    }
    assert!(!route::ends_on_desk(&KeyEvent::PrintScreen {
        window: false
    }));
}

/// The settings take every key they are given: the list of keys and what is
/// open come before them, unless a terminal reads.
#[test]
fn the_keys_and_the_windows_open_over_every_page() {
    use route::{OverAll, over_all};
    let key = |sc: u8| KeyDecoder::new().decode(sc, KeyLayout::Us).unwrap();
    assert_eq!(over_all(&key(0x3B), false), Some(OverAll::Keys));
    assert_eq!(over_all(&key(0x3D), false), Some(OverAll::Windows));
    for sc in [0x3B, 0x3D] {
        assert_eq!(over_all(&key(sc), true), None);
    }
    for sc in 1..=0x44u8 {
        if let Some(event) = KeyDecoder::new().decode(sc, KeyLayout::Us)
            && !matches!(sc, 0x3B | 0x3D)
        {
            assert_eq!(over_all(&event, false), None, "{event:?}");
        }
    }
}

const CTRL: u8 = 0x1D;
const ALT: u8 = 0x38;
const SHIFT: u8 = 0x2A;
const UP: u8 = 0x80;

#[test]
fn a_chord_is_decided_before_its_release_is_read() {
    // The whole chord arrives in one batch, as both input scripts send it.
    let chord = |held: u8, key: u8| us(&[held, key, key | UP, held | UP]);
    assert_eq!(chord(ALT, 0x17), ["ImeToggle"]);
    assert_eq!(chord(ALT, 0x0F), ["AltTab"]);
    assert_eq!(chord(ALT, 0x3E), ["AltF4"]);
    assert_eq!(chord(ALT, 0x04), ["AltDigit(3)"]);
    assert_eq!(chord(CTRL, 0x3F), ["CtrlF5"]);
    assert_eq!(chord(CTRL, 0x26), ["CtrlL"]);
    // Without the modifier each is what it was.
    assert_eq!(us(&[0x17, 0x97]), ["Char('i')"]);
    assert_eq!(us(&[0x3E, 0xBE]), ["F4"]);
    assert_eq!(us(&[0x3F, 0xBF]), ["F5"]);
}

#[test]
fn a_held_toggle_switches_once_and_again_after_its_release() {
    let repeats = [ALT, 0x17, 0x17, 0x17, 0x97, 0x17, 0x97, ALT | UP];
    assert_eq!(us(&repeats), ["ImeToggle", "ImeToggle"]);
    // The modifier may go up first.
    let modifier_first = [ALT, 0x17, ALT | UP, 0x97, ALT, 0x17];
    assert_eq!(us(&modifier_first), ["ImeToggle", "ImeToggle"]);
    let zenkaku = [0xE0, 0x76, 0xE0, 0x76, 0xE0, 0xF6, 0xE0, 0x76];
    assert_eq!(us(&zenkaku), ["ImeToggle", "ImeToggle"]);
}

#[test]
fn ctrl_makes_the_bound_chords_and_never_a_letter() {
    let mut bound = Vec::new();
    for ch in 'a'..='z' {
        let chord = KeyEvent::ctrl_chord(ch);
        let upper = KeyEvent::ctrl_chord(ch.to_ascii_uppercase());
        assert_eq!(format!("{chord:?}"), format!("{upper:?}"));
        assert!(!matches!(chord, KeyEvent::Char(_)));
        // A chord without a meaning of its own is for a program on a
        // terminal only, which every other target ignores.
        if chord.only_for_programs() {
            assert_eq!(
                format!("{chord:?}"),
                format!("Chord {{ ch: {ch:?}, ctrl: true, alt: false }}")
            );
        } else {
            bound.push(ch);
        }
    }
    let bound: String = bound.into_iter().collect();
    assert_eq!(bound, "acdefklnoprsuvwxyz");
    // A digit, a sign, and Alt with a letter.
    assert_eq!(
        us(&[CTRL, 0x02, CTRL | UP]),
        ["Chord { ch: '1', ctrl: true, alt: false }"]
    );
    assert_eq!(
        us(&[CTRL, 0x2B, CTRL | UP]),
        ["Chord { ch: '\\\\', ctrl: true, alt: false }"]
    );
    assert_eq!(
        us(&[ALT, 0x1E, ALT | UP]),
        ["Chord { ch: 'a', ctrl: false, alt: true }"]
    );
}

/// Alt with B, F or D moves by words and takes one, as in bash; Alt+I and
/// Alt with a digit keep their meaning, and Ctrl+Shift+Z is redo, decided
/// while Shift is held.
#[test]
fn alt_with_a_word_letter_and_ctrl_shift_z_are_keys_of_their_own() {
    let chord = |held: &[u8], key: u8| {
        let mut bytes: Vec<u8> = held.to_vec();
        bytes.extend([key, key | UP]);
        bytes.extend(held.iter().rev().map(|byte| byte | UP));
        bytes
    };
    for layout in [KeyLayout::Us, KeyLayout::Jis] {
        let seen = |bytes: &[u8]| events(layout, bytes);
        assert_eq!(seen(&chord(&[ALT], 0x30)), ["AltB"]);
        assert_eq!(seen(&chord(&[ALT], 0x21)), ["AltF"]);
        assert_eq!(seen(&chord(&[ALT], 0x20)), ["AltD"]);
        assert_eq!(seen(&chord(&[ALT, SHIFT], 0x30)), ["AltB"]);
        assert_eq!(seen(&chord(&[ALT], 0x17)), ["ImeToggle"]);
        assert_eq!(seen(&chord(&[ALT], 0x03)), ["AltDigit(2)"]);
        assert_eq!(seen(&chord(&[CTRL, SHIFT], 0x2C)), ["CtrlShiftZ"]);
        assert_eq!(seen(&chord(&[SHIFT, CTRL], 0x2C)), ["CtrlShiftZ"]);
        assert_eq!(seen(&chord(&[CTRL], 0x2C)), ["CtrlZ"]);
        assert_eq!(seen(&chord(&[CTRL], 0x15)), ["CtrlY"]);
        // Without Alt the letters are typed.
        assert_eq!(
            seen(&[0x30, 0xB0, 0x21, 0xA1, 0x20, 0xA0]),
            ["Char('b')", "Char('f')", "Char('d')"]
        );
    }
}

#[test]
fn the_editing_keys_are_keys_of_their_own() {
    let e0 = |code: u8| us(&[0xE0, code, 0xE0, code | UP]);
    assert_eq!(e0(0x53), ["Delete"]);
    assert_eq!(e0(0x47), ["Home"]);
    assert_eq!(e0(0x4F), ["End"]);
    assert_eq!(e0(0x49), ["PageUp"]);
    assert_eq!(e0(0x51), ["PageDown"]);
    // Insert, like F10 to F12, is a key only a program on a terminal reads.
    assert_eq!(e0(0x52), ["Insert"]);
    assert!(KeyEvent::Insert.only_for_programs());
    assert_eq!(us(&[0x44, 0xC4]), ["FnKey(10)"]);
    for key in [KeyEvent::PageUp, KeyEvent::PageDown, KeyEvent::F4] {
        assert!(key.leaves_history_view());
    }
    for key in [KeyEvent::Delete, KeyEvent::Home, KeyEvent::Char('a')] {
        assert!(!key.leaves_history_view());
    }
}

#[test]
fn print_screen_asks_for_the_screen_and_with_alt_for_the_window() {
    let print = [0xE0, 0x37, 0xE0, 0x37 | UP];
    assert_eq!(us(&print), ["PrintScreen { window: false }"]);
    for alt in [&[0x38][..], &[0xE0, 0x38]] {
        let mut chord = alt.to_vec();
        chord.extend(print);
        assert_eq!(us(&chord), ["PrintScreen { window: true }"]);
    }
    let key = KeyEvent::PrintScreen { window: false };
    assert!(key.is_desktop());
}

#[test]
fn ctrl_with_up_or_down_is_a_key_of_its_own() {
    let arrow = |code: u8| [0xE0, code, 0xE0, code | UP];
    let with = |held: &[u8], code: u8| {
        let mut bytes = held.to_vec();
        bytes.extend(arrow(code));
        bytes
    };
    for layout in [KeyLayout::Us, KeyLayout::Jis] {
        let seen = |bytes: &[u8]| events(layout, bytes);
        assert_eq!(seen(&with(&[CTRL], 0x48)), ["CtrlUp"]);
        assert_eq!(seen(&with(&[CTRL], 0x50)), ["CtrlDown"]);
        // The right Ctrl too, and a Ctrl let go leaves the arrow plain.
        assert_eq!(seen(&with(&[0xE0, CTRL], 0x48)), ["CtrlUp"]);
        assert_eq!(seen(&with(&[CTRL, CTRL | UP], 0x50)), ["Down"]);
        assert_eq!(seen(&arrow(0x48)), ["Up"]);
        assert_eq!(seen(&arrow(0x50)), ["Down"]);
        // Left and right with Ctrl are still words.
        assert_eq!(seen(&with(&[CTRL], 0x4B)), ["WordLeft"]);
    }
    // They look around without typing, and are no keys of the desktop.
    for key in [KeyEvent::CtrlUp, KeyEvent::CtrlDown] {
        assert!(key.leaves_history_view(), "{key:?}");
        assert!(!key.is_desktop(), "{key:?}");
    }
    for key in [KeyEvent::Up, KeyEvent::Down] {
        assert!(!key.leaves_history_view(), "{key:?}");
    }
}

#[test]
fn right_ctrl_and_right_alt_are_modifiers_and_leave_the_next_key_whole() {
    let right = |held: u8, key: u8| us(&[0xE0, held, key, key | UP, 0xE0, held | UP, 0x1E, 0x9E]);
    assert_eq!(right(CTRL, 0x16), ["CtrlU", "Char('a')"]);
    assert_eq!(right(ALT, 0x17), ["ImeToggle", "Char('a')"]);
    // Letting one of two go keeps the other.
    let both = [CTRL, 0xE0, CTRL, 0xE0, CTRL | UP, 0x26, CTRL | UP, 0x26];
    assert_eq!(us(&both), ["CtrlL", "Char('l')"]);
}

#[test]
fn an_unknown_extended_key_types_nothing_and_loses_nothing() {
    assert_eq!(us(&[0xE0, 0x1E, 0xE0, 0x9E, 0x30, 0xB0]), ["Char('b')"]);
    assert!(us(&[0xE0, 0x5B, 0xE0, 0xDB]).is_empty());
}

#[test]
fn the_tab_some_hosts_repeat_after_alt_tab_is_dropped_only_then() {
    assert_eq!(
        us(&[ALT, 0x0F, 0x8F, ALT | UP, 0x0F, 0x8F]),
        ["AltTab", "Tab"]
    );
    let mut decoder = KeyDecoder::new();
    let mut seen = |bytes: &[u8]| -> Vec<String> {
        bytes
            .iter()
            .filter_map(|sc| decoder.decode(*sc, KeyLayout::Us))
            .map(|event| format!("{event:?}"))
            .collect()
    };
    assert_eq!(seen(&[ALT, 0x0F, 0x8F]), ["AltTab"]);
    assert_eq!(seen(&[ALT | UP, 0x1E]), ["Char('a')"]);
    assert_eq!(seen(&[0x0F]), ["Tab"], "a later Tab is a Tab");
}

#[test]
fn a_lap_of_the_windows_lasts_as_long_as_its_press_of_alt() {
    let mut decoder = KeyDecoder::new();
    let mut press = |bytes: &[u8]| -> (Vec<String>, u32, bool) {
        let seen = bytes
            .iter()
            .filter_map(|sc| decoder.decode(*sc, KeyLayout::Jis))
            .map(|event| format!("{event:?}"))
            .collect();
        (seen, decoder.alt_presses(), decoder.alt_held())
    };
    // Every Tab while it is down is one more of the same press, also one
    // that the host repeats, and with Shift it goes the other way.
    assert_eq!(press(&[ALT, 0x0F]), (vec!["AltTab".into()], 1, true));
    assert_eq!(press(&[0x0F, 0x8F]), (vec!["AltTab".into()], 1, true));
    let back = [SHIFT, 0x0F, 0x8F, SHIFT | UP, 0x0F];
    let both = vec!["AltShiftTab".into(), "AltTab".into()];
    assert_eq!(press(&back), (both, 1, true));
    // The other Alt beside it is no new press; the last one up ends it.
    assert_eq!(press(&[0xE0, ALT, ALT | UP]), (vec![], 1, true));
    assert_eq!(press(&[0xE0, ALT | UP]), (vec![], 1, false));
    // A whole chord that comes at once is over when it is read, and is
    // another press.
    let chord = [ALT, 0x0F, 0x8F, ALT | UP];
    assert_eq!(press(&chord), (vec!["AltTab".into()], 2, false));
    // What a host repeats of a held Alt does not count.
    assert_eq!(press(&[ALT, ALT, ALT]), (vec![], 3, true));
}

#[test]
fn japanese_keys_mean_the_same_in_both_layouts() {
    for layout in [KeyLayout::Us, KeyLayout::Jis] {
        let e0 = |code: u8| events(layout, &[0xE0, code, 0xE0, code | UP]);
        for on in [0x70, 0x72, 0x77, 0x78] {
            assert_eq!(e0(on), ["ImeOn"]);
        }
        assert_eq!(e0(0x71), ["ImeOff"]);
        assert_eq!(e0(0x76), ["ImeToggle"]);
        assert_eq!(e0(0x79), ["ImeConvert"]);
        assert_eq!(e0(0x7B), ["ImeNonConvert"]);
    }
}

#[test]
fn the_two_layouts_type_what_is_printed() {
    let typed = |layout: KeyLayout, shift: bool, bytes: &[u8]| -> String {
        let mut all = Vec::new();
        if shift {
            all.push(SHIFT);
        }
        all.extend_from_slice(bytes);
        events(layout, &all)
            .iter()
            .map(|event| {
                event
                    .trim_start_matches("Char(")
                    .trim_end_matches(')')
                    .to_string()
            })
            .collect()
    };
    // Code, then US and JIS, each without and with Shift.
    for (bytes, us, us_shift, jis, jis_shift) in [
        (&[0x03u8][..], "'2'", "'@'", "'2'", "'\"'"),
        (&[0x1A], "'['", "'{'", "'@'", "'`'"),
        (&[0x1B], "']'", "'}'", "'['", "'{'"),
        (&[0x2B], "'\\\\'", "'|'", "']'", "'}'"),
        (&[0x27], "';'", "':'", "';'", "'+'"),
        (&[0x28], "'\\''", "'\"'", "':'", "'*'"),
        (&[0x0D], "'='", "'+'", "'^'", "'~'"),
        (&[0x0C], "'-'", "'_'", "'-'", "'='"),
        // The two keys only a Japanese keyboard has.
        (&[0xE0, 0x73], "'\\\\'", "'_'", "'\\\\'", "'_'"),
        (&[0xE0, 0x7D], "'\\\\'", "'|'", "'\\\\'", "'|'"),
    ] {
        assert_eq!(typed(KeyLayout::Us, false, bytes), us, "{bytes:x?}");
        assert_eq!(typed(KeyLayout::Us, true, bytes), us_shift, "{bytes:x?}");
        assert_eq!(typed(KeyLayout::Jis, false, bytes), jis, "{bytes:x?}");
        assert_eq!(typed(KeyLayout::Jis, true, bytes), jis_shift, "{bytes:x?}");
    }
    // The key left of 1 is Zenkaku/Hankaku on a Japanese keyboard.
    assert_eq!(events(KeyLayout::Us, &[0x29]), ["Char('`')"]);
    assert_eq!(events(KeyLayout::Jis, &[0x29, 0x29]), ["ImeToggle"]);
}

#[test]
fn shift_is_held_for_either_key_and_layout_changes_keep_it() {
    let mut decoder = KeyDecoder::new();
    assert!(decoder.decode(0x36, KeyLayout::Us).is_none());
    assert!(decoder.shift_held());
    // Both layouts saw the press, so the other one types shifted too.
    let typed = decoder.decode(0x03, KeyLayout::Jis);
    assert!(matches!(typed, Some(KeyEvent::Char('"'))));
    assert!(decoder.decode(0xB6, KeyLayout::Us).is_none());
    assert!(!decoder.shift_held());
}

/// A text and its composer, as a terminal's prompt uses them.
#[derive(Default)]
struct Text {
    line: String,
    passed: Vec<String>,
}

fn press(composer: &mut Composer, text: &mut Text, key: KeyEvent) {
    let taken = text_target::feed(composer, &key, false, |committed| {
        text.line.extend(committed.iter());
    });
    if !taken {
        match key {
            KeyEvent::Char(ch) => text.line.push(ch),
            key => text.passed.push(format!("{key:?}")),
        }
    }
}

fn type_text(composer: &mut Composer, text: &mut Text, letters: &str) {
    for ch in letters.chars() {
        press(composer, text, KeyEvent::Char(ch));
    }
}

fn preedit(composer: &Composer) -> String {
    composer.preedit().iter().collect()
}

#[test]
fn without_japanese_every_key_is_the_texts_own() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    let (mut composer, mut text) = (Composer::new(), Text::default());
    type_text(&mut composer, &mut text, "ka 1");
    press(&mut composer, &mut text, KeyEvent::Enter);
    press(&mut composer, &mut text, KeyEvent::F7);
    assert_eq!(text.line, "ka 1");
    assert_eq!(text.passed, ["Enter", "F7"]);
    assert!(preedit(&composer).is_empty());
}

#[test]
fn romaji_is_composed_and_enter_puts_it_into_the_text_without_submitting() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    let (mut composer, mut text) = (Composer::new(), Text::default());
    press(&mut composer, &mut text, KeyEvent::ImeToggle);
    type_text(&mut composer, &mut text, "nihongo");
    assert_eq!(preedit(&composer), "にほんご");
    assert_eq!(text.line, "");
    press(&mut composer, &mut text, KeyEvent::Enter);
    assert_eq!(text.line, "にほんご");
    assert!(text.passed.is_empty(), "this Enter was the composition's");
    press(&mut composer, &mut text, KeyEvent::Enter);
    assert_eq!(text.passed, ["Enter"], "and the next one is the line's");
    // A space with nothing composed is a space, the one words are split at.
    press(&mut composer, &mut text, KeyEvent::Char(' '));
    assert_eq!(text.line, "にほんご ");
}

#[test]
fn keys_that_edit_or_leave_the_line_commit_what_is_composed() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    for key in [
        KeyEvent::CtrlA,
        KeyEvent::Home,
        KeyEvent::End,
        KeyEvent::Delete,
        KeyEvent::CtrlU,
        KeyEvent::CtrlR,
        KeyEvent::CtrlV,
        KeyEvent::CtrlC,
        KeyEvent::CtrlS,
        KeyEvent::WordLeft,
        KeyEvent::Tab,
    ] {
        let (mut composer, mut text) = (Composer::new(), Text::default());
        press(&mut composer, &mut text, KeyEvent::ImeOn);
        type_text(&mut composer, &mut text, "ka");
        press(&mut composer, &mut text, key);
        assert_eq!(text.line, "か", "{key:?}");
        assert_eq!(text.passed.len(), 1, "{key:?} still does what it does");
        assert!(preedit(&composer).is_empty());
        assert!(composer.enabled());
    }
}

#[test]
fn keys_of_the_desktop_leave_the_composition_alone() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    for key in [
        KeyEvent::AltTab,
        KeyEvent::AltDigit(2),
        KeyEvent::AltF4,
        KeyEvent::CtrlP,
        KeyEvent::CtrlF5,
        KeyEvent::PageUp,
        KeyEvent::PageDown,
        KeyEvent::F1,
        KeyEvent::Unknown,
    ] {
        let (mut composer, mut text) = (Composer::new(), Text::default());
        press(&mut composer, &mut text, KeyEvent::ImeOn);
        type_text(&mut composer, &mut text, "ka");
        press(&mut composer, &mut text, key);
        assert_eq!(text.passed.len(), 1, "{key:?}");
        assert_eq!(preedit(&composer), "か");
        assert_eq!(text.line, "");
    }
}

#[test]
fn switching_off_keeps_the_text_and_the_conversion_keys_switch_when_idle() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    let (mut composer, mut text) = (Composer::new(), Text::default());
    press(&mut composer, &mut text, KeyEvent::ImeConvert);
    assert!(composer.enabled(), "Henkan without a composition is Kana");
    type_text(&mut composer, &mut text, "ka");
    press(&mut composer, &mut text, KeyEvent::ImeOff);
    assert_eq!(text.line, "か");
    assert!(!composer.enabled());
    press(&mut composer, &mut text, KeyEvent::ImeOn);
    press(&mut composer, &mut text, KeyEvent::ImeNonConvert);
    assert!(!composer.enabled(), "Muhenkan without one is Eisu");
    // With one it turns it into katakana, and F7 does too.
    for key in [KeyEvent::ImeNonConvert, KeyEvent::F7] {
        press(&mut composer, &mut text, KeyEvent::ImeOn);
        type_text(&mut composer, &mut text, "kana");
        press(&mut composer, &mut text, key);
        assert_eq!(preedit(&composer), "カナ");
        press(&mut composer, &mut text, KeyEvent::ImeToggle);
        assert!(!composer.enabled());
    }
    assert_eq!(text.line, "かカナカナ");
}

#[test]
fn digits_choose_only_while_candidates_are_shown() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    let (mut composer, mut text) = (Composer::new(), Text::default());
    press(&mut composer, &mut text, KeyEvent::ImeOn);
    type_text(&mut composer, &mut text, "kana");
    press(&mut composer, &mut text, KeyEvent::Char(' '));
    let shown = composer.candidates().expect("candidates of a reading");
    assert!(shown.total >= 1 && shown.selected < shown.total);
    let first: &[char] = shown.items[0].as_ref();
    let first: String = first.iter().collect();
    press(&mut composer, &mut text, KeyEvent::Char('1'));
    assert_eq!(preedit(&composer), first);
    assert_eq!(text.line, "");
    press(&mut composer, &mut text, KeyEvent::Enter);
    assert_eq!(text.line, first);
    assert!(composer.candidates().is_none());
    // Without candidates a digit is one more character of what is typed.
    press(&mut composer, &mut text, KeyEvent::Enter);
    assert_eq!(text.passed, ["Enter"]);
}

#[test]
fn each_text_keeps_its_own_mode_and_composition() {
    // What is chosen is learned, for every text.
    let _alone = crate::ime_tests::alone();
    let (mut first, mut second) = (Composer::new(), Composer::new());
    let mut text = Text::default();
    press(&mut first, &mut text, KeyEvent::ImeOn);
    type_text(&mut first, &mut text, "ky");
    assert!(!second.enabled());
    type_text(&mut second, &mut text, "x");
    assert_eq!(text.line, "x");
    type_text(&mut first, &mut text, "ou");
    assert_eq!(preedit(&first), "きょう");
}

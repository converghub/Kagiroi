//! Keys as a program on a terminal reads them, and what a paste sends.

use crate::keys::{Key, Mods, Pointer, control, encode, mouse, paste};

fn sent(key: Key, mods: Mods, app_cursor: bool) -> Vec<u8> {
    let mut out = Vec::new();
    encode(key, mods, app_cursor, &mut out);
    out
}

const SHIFT: Mods = Mods {
    shift: true,
    alt: false,
    ctrl: false,
};
const ALT: Mods = Mods {
    shift: false,
    alt: true,
    ctrl: false,
};
const CTRL: Mods = Mods {
    shift: false,
    alt: false,
    ctrl: true,
};
const NONE: Mods = Mods::NONE;

#[test]
fn characters_and_their_chords() {
    assert_eq!(sent(Key::Char('a'), NONE, false), b"a");
    assert_eq!(sent(Key::Char('あ'), NONE, false), "あ".as_bytes());
    assert_eq!(sent(Key::Char('c'), CTRL, false), [0x03]);
    assert_eq!(sent(Key::Char('Z'), CTRL, false), [0x1A]);
    assert_eq!(sent(Key::Char('['), CTRL, false), [0x1B]);
    assert_eq!(sent(Key::Char(' '), CTRL, false), [0x00]);
    assert_eq!(sent(Key::Char('?'), CTRL, false), [0x7F]);
    // A character Ctrl makes nothing of is sent as it is.
    assert_eq!(sent(Key::Char('é'), CTRL, false), "é".as_bytes());
    assert_eq!(sent(Key::Char('x'), ALT, false), b"\x1bx");
    let both = Mods {
        alt: true,
        ctrl: true,
        shift: false,
    };
    assert_eq!(sent(Key::Char('b'), both, false), [0x1B, 0x02]);
    assert_eq!(control('j'), Some(0x0A));
    assert_eq!(control('1'), None);
}

#[test]
fn editing_keys() {
    assert_eq!(sent(Key::Enter, NONE, false), b"\r");
    assert_eq!(sent(Key::Enter, ALT, false), b"\x1b\r");
    assert_eq!(sent(Key::Tab, NONE, false), b"\t");
    assert_eq!(sent(Key::Tab, SHIFT, false), b"\x1b[Z");
    assert_eq!(sent(Key::Backspace, NONE, false), [0x7F]);
    assert_eq!(sent(Key::Backspace, CTRL, false), [0x08]);
    assert_eq!(sent(Key::Backspace, ALT, false), [0x1B, 0x7F]);
    assert_eq!(sent(Key::Esc, NONE, false), [0x1B]);
}

#[test]
fn cursor_keys_follow_the_mode_the_program_set() {
    assert_eq!(sent(Key::Up, NONE, false), b"\x1b[A");
    assert_eq!(sent(Key::Down, NONE, false), b"\x1b[B");
    assert_eq!(sent(Key::Right, NONE, false), b"\x1b[C");
    assert_eq!(sent(Key::Left, NONE, false), b"\x1b[D");
    assert_eq!(sent(Key::Home, NONE, false), b"\x1b[H");
    assert_eq!(sent(Key::End, NONE, false), b"\x1b[F");
    assert_eq!(sent(Key::Up, NONE, true), b"\x1bOA");
    assert_eq!(sent(Key::Left, NONE, true), b"\x1bOD");
    assert_eq!(sent(Key::Home, NONE, true), b"\x1bOH");
    assert_eq!(sent(Key::End, NONE, true), b"\x1bOF");
    // With modifiers it is always CSI, and says which.
    assert_eq!(sent(Key::Right, CTRL, true), b"\x1b[1;5C");
    assert_eq!(sent(Key::Left, SHIFT, false), b"\x1b[1;2D");
    let all = Mods {
        shift: true,
        alt: true,
        ctrl: true,
    };
    assert_eq!(sent(Key::Up, all, false), b"\x1b[1;8A");
}

#[test]
fn keys_with_numbers() {
    assert_eq!(sent(Key::Insert, NONE, false), b"\x1b[2~");
    assert_eq!(sent(Key::Delete, NONE, false), b"\x1b[3~");
    assert_eq!(sent(Key::PageUp, NONE, false), b"\x1b[5~");
    assert_eq!(sent(Key::PageDown, NONE, false), b"\x1b[6~");
    assert_eq!(sent(Key::Delete, CTRL, false), b"\x1b[3;5~");
    let f: Vec<Vec<u8>> = (1..=12).map(|n| sent(Key::F(n), NONE, false)).collect();
    let expected: [&[u8]; 12] = [
        b"\x1bOP",
        b"\x1bOQ",
        b"\x1bOR",
        b"\x1bOS",
        b"\x1b[15~",
        b"\x1b[17~",
        b"\x1b[18~",
        b"\x1b[19~",
        b"\x1b[20~",
        b"\x1b[21~",
        b"\x1b[23~",
        b"\x1b[24~",
    ];
    assert_eq!(f, expected);
    assert_eq!(sent(Key::F(1), SHIFT, false), b"\x1b[1;2P");
    assert_eq!(sent(Key::F(5), ALT, false), b"\x1b[15;3~");
    assert_eq!(sent(Key::F(13), NONE, false), b"");
}

#[test]
fn a_paste_sends_its_text_without_controls_and_marked_when_asked() {
    let mut out = Vec::new();
    paste("one\r\ntwo\nthree\tfour", false, &mut out);
    assert_eq!(out, b"one\rtwo\rthree\tfour");
    out.clear();
    // A paste that holds the end mark cannot end the marked paste early,
    // nor type a key of its own.
    paste("a\x1b[201~\x03b", true, &mut out);
    assert_eq!(out, b"\x1b[200~a[201~b\x1b[201~");
    out.clear();
    paste("日本", true, &mut out);
    assert_eq!(out, "\x1b[200~日本\x1b[201~".as_bytes());
}

fn report(event: Pointer, at: (usize, usize), mode: u16, sgr: bool) -> Vec<u8> {
    let mut out = Vec::new();
    mouse(event, at, mode, sgr, &mut out);
    out
}

#[test]
fn the_pointer_is_reported_as_the_mode_asked_for() {
    // SGR's form, from 1, with the release marked by `m`.
    assert_eq!(
        report(Pointer::Press(0), (4, 2), 1000, true),
        b"\x1b[<0;5;3M"
    );
    assert_eq!(
        report(Pointer::Release(0), (4, 2), 1000, true),
        b"\x1b[<0;5;3m"
    );
    assert_eq!(
        report(Pointer::Wheel { up: true }, (0, 0), 1000, true),
        b"\x1b[<64;1;1M"
    );
    assert_eq!(
        report(Pointer::Wheel { up: false }, (0, 0), 1000, true),
        b"\x1b[<65;1;1M"
    );
    // Motion: with a button under 1002, any under 1003, none under 1000.
    assert_eq!(
        report(Pointer::Motion(Some(0)), (1, 1), 1002, true),
        b"\x1b[<32;2;2M"
    );
    assert_eq!(
        report(Pointer::Motion(None), (1, 1), 1003, true),
        b"\x1b[<35;2;2M"
    );
    assert!(report(Pointer::Motion(Some(0)), (1, 1), 1000, true).is_empty());
    assert!(report(Pointer::Motion(None), (1, 1), 1002, true).is_empty());
    // X10's mode reports presses only.
    assert!(report(Pointer::Release(0), (1, 1), 9, false).is_empty());
    // xterm's own form: bytes from 32, a release as button 3.
    assert_eq!(report(Pointer::Press(0), (4, 2), 1000, false), b"\x1b[M %#");
    assert_eq!(
        report(Pointer::Release(0), (4, 2), 1000, false),
        b"\x1b[M#%#"
    );
    // A place the old form cannot say, and no mode at all, report nothing.
    assert!(report(Pointer::Press(0), (300, 2), 1000, false).is_empty());
    assert_eq!(
        report(Pointer::Press(0), (300, 2), 1000, true),
        b"\x1b[<0;301;3M"
    );
    assert!(report(Pointer::Press(0), (1, 1), 0, true).is_empty());
}

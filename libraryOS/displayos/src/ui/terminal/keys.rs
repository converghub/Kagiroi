//! Keys as a program on a terminal reads them: the bytes xterm sends for
//! each key and its modifiers, and what is pasted.
//!
//! A character is its UTF-8; with Ctrl, the control character it makes
//! (Ctrl+A is 0x01); with Alt, ESC before it. Enter is CR, Backspace DEL,
//! Shift+Tab `CSI Z`. The cursor keys are `CSI A` to `CSI D`, or `SS3 A`
//! to `SS3 D` while the program asked for the cursor keys' own sequences
//! (DECCKM); with modifiers `CSI 1 ; m A`, where `m` is 1 plus 1 for
//! Shift, 2 for Alt and 4 for Ctrl. Home and End go the same way; Insert,
//! Delete, Page Up and Page Down are `CSI n ~`; F1 to F4 `SS3 P` to
//! `SS3 S`, and F5 to F12 `CSI n ~`.
//!
//! What is pasted goes as typed, with its line ends as Enter sends them;
//! controls other than tab and line ends are left out, so that a paste
//! cannot type a key the user did not. While the program asked for it
//! (mode 2004) the paste is put between `CSI 200 ~` and `CSI 201 ~`.
//!
//! Pure (alloc only), so host tests include it by path.

use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Esc,
    Up,
    Down,
    Right,
    Left,
    Home,
    End,
    Insert,
    Delete,
    PageUp,
    PageDown,
    /// F1 to F12.
    F(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    pub const NONE: Self = Self {
        shift: false,
        alt: false,
        ctrl: false,
    };

    pub const fn any(self) -> bool {
        self.shift || self.alt || self.ctrl
    }

    /// xterm's modifier parameter.
    const fn code(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
}

/// The control character Ctrl makes with `ch`, if it makes one.
pub const fn control(ch: char) -> Option<u8> {
    Some(match ch {
        'a'..='z' => ch as u8 - b'a' + 1,
        'A'..='Z' => ch as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0x00,
        '[' | '3' => 0x1B,
        '\\' | '4' => 0x1C,
        ']' | '5' => 0x1D,
        '^' | '6' => 0x1E,
        '_' | '-' | '7' => 0x1F,
        '?' | '8' => 0x7F,
        _ => return None,
    })
}

/// Appends the bytes `key` with `mods` sends; `app_cursor` is DECCKM.
pub fn encode(key: Key, mods: Mods, app_cursor: bool, out: &mut Vec<u8>) {
    let letter = |out: &mut Vec<u8>, final_byte: u8| {
        if mods.any() {
            out.extend_from_slice(b"\x1b[1;");
            push_number(out, mods.code());
            out.push(final_byte);
        } else if app_cursor {
            out.extend_from_slice(&[0x1B, b'O', final_byte]);
        } else {
            out.extend_from_slice(&[0x1B, b'[', final_byte]);
        }
    };
    let tilde = |out: &mut Vec<u8>, number: u8| {
        out.extend_from_slice(b"\x1b[");
        push_number(out, number);
        if mods.any() {
            out.push(b';');
            push_number(out, mods.code());
        }
        out.push(b'~');
    };
    match key {
        Key::Char(ch) => {
            if mods.alt {
                out.push(0x1B);
            }
            match (mods.ctrl, control(ch)) {
                (true, Some(byte)) => out.push(byte),
                _ => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
            }
        }
        Key::Enter => {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(b'\r');
        }
        Key::Tab if mods.shift => out.extend_from_slice(b"\x1b[Z"),
        Key::Tab => {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(b'\t');
        }
        Key::Backspace => {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(if mods.ctrl { 0x08 } else { 0x7F });
        }
        Key::Esc => {
            if mods.alt {
                out.push(0x1B);
            }
            out.push(0x1B);
        }
        Key::Up => letter(out, b'A'),
        Key::Down => letter(out, b'B'),
        Key::Right => letter(out, b'C'),
        Key::Left => letter(out, b'D'),
        Key::Home => letter(out, b'H'),
        Key::End => letter(out, b'F'),
        Key::Insert => tilde(out, 2),
        Key::Delete => tilde(out, 3),
        Key::PageUp => tilde(out, 5),
        Key::PageDown => tilde(out, 6),
        Key::F(n @ 1..=4) => {
            if mods.any() {
                out.extend_from_slice(b"\x1b[1;");
                push_number(out, mods.code());
            } else {
                out.extend_from_slice(b"\x1bO");
            }
            out.push(b'P' + (n - 1));
        }
        Key::F(n @ 5..=12) => {
            const NUMBERS: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde(out, NUMBERS[usize::from(n - 5)]);
        }
        Key::F(_) => {}
    }
}

/// Appends what pasting `text` sends: `bracketed` while the program asked
/// for pastes to be marked (mode 2004).
pub fn paste(text: &str, bracketed: bool, out: &mut Vec<u8>) {
    if bracketed {
        out.extend_from_slice(b"\x1b[200~");
    }
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            // A line end as Enter sends it; CR LF is one.
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push(b'\r');
            }
            '\n' => out.push(b'\r'),
            '\t' => out.push(b'\t'),
            // Other controls (ESC among them, which could end the marked
            // paste early) are not the user's to send by pasting.
            ch if ch.is_control() => {}
            ch => {
                let mut buf = [0u8; 4];
                out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
        }
    }
    if bracketed {
        out.extend_from_slice(b"\x1b[201~");
    }
}

fn push_number(out: &mut Vec<u8>, n: u8) {
    if n >= 100 {
        out.push(b'0' + n / 100);
    }
    if n >= 10 {
        out.push(b'0' + n / 10 % 10);
    }
    out.push(b'0' + n % 10);
}

/// What the pointer did over a program's screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// Button 0 (left), 1 (middle) or 2 (right) went down.
    Press(u8),
    /// It came up.
    Release(u8),
    /// The pointer moved with the button down, or with none (`None`).
    Motion(Option<u8>),
    /// The wheel turned up or down.
    Wheel { up: bool },
}

/// Appends the report of `event` at `col`, `row` (from 0) that the mouse
/// mode the program asked for (`mode`: 9, 1000, 1002 or 1003) gives, in
/// SGR's form when it asked for that (`sgr`, mode 1006) and xterm's own
/// otherwise. Mode 9 reports presses only, 1000 presses, releases and the
/// wheel, 1002 motion with a button down too, 1003 any motion. Nothing is
/// appended for an event the mode does not report, or a place the old form
/// cannot say (past column or row 223).
pub fn mouse(event: Pointer, (col, row): (usize, usize), mode: u16, sgr: bool, out: &mut Vec<u8>) {
    let (button, release) = match event {
        Pointer::Press(b) => (b.min(2), false),
        Pointer::Release(b) if mode != 9 => (b.min(2), true),
        Pointer::Wheel { up } if mode != 9 => (if up { 64 } else { 65 }, false),
        Pointer::Motion(Some(b)) if mode == 1002 || mode == 1003 => (32 + b.min(2), false),
        Pointer::Motion(None) if mode == 1003 => (32 + 3, false),
        _ => return,
    };
    if !matches!(mode, 9 | 1000 | 1002 | 1003) {
        return;
    }
    if sgr {
        out.extend_from_slice(b"\x1b[<");
        push_decimal(out, usize::from(button));
        out.push(b';');
        push_decimal(out, col + 1);
        out.push(b';');
        push_decimal(out, row + 1);
        out.push(if release { b'm' } else { b'M' });
        return;
    }
    if col >= 223 || row >= 223 {
        return;
    }
    let code = if release { 3 } else { button };
    out.extend_from_slice(b"\x1b[M");
    out.extend_from_slice(&[32 + code, 33 + col as u8, 33 + row as u8]);
}

fn push_decimal(out: &mut Vec<u8>, n: usize) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut n = n;
    loop {
        at -= 1;
        digits[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
}

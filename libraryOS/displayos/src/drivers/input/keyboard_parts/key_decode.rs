/// The layout a keyboard's characters are read with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyLayout {
    Us,
    Jis,
}

const HELD_CTRL_L: u8 = 1 << 0;
const HELD_CTRL_R: u8 = 1 << 1;
const HELD_ALT_L: u8 = 1 << 2;
const HELD_ALT_R: u8 = 1 << 3;
const HELD_SHIFT_L: u8 = 1 << 4;
const HELD_SHIFT_R: u8 = 1 << 5;
const HELD_CTRL: u8 = HELD_CTRL_L | HELD_CTRL_R;
const HELD_ALT: u8 = HELD_ALT_L | HELD_ALT_R;
const HELD_SHIFT: u8 = HELD_SHIFT_L | HELD_SHIFT_R;

/// Set 1 scancodes as key events.
///
/// What a chord means is decided here, while the modifiers are as they were
/// at the key: a target that looks at them when it handles the event reads
/// what was pressed and released since. The keyboard hands a whole batch of
/// scancodes over at once, so a chord is usually released before that.
pub struct KeyDecoder {
    bytes: ScancodeSet1,
    us: EventDecoder<layouts::Us104Key>,
    jis: EventDecoder<layouts::Jis109Key>,
    held: u8,
    /// The last byte was the E0 prefix.
    extended: bool,
    /// The Japanese toggle key is down: its repeats do not toggle again.
    toggled: bool,
    /// Some hosts send the Tab of an Alt+Tab once more after it.
    suppress_tab: bool,
    /// How often Alt went down until now.
    alt_presses: u32,
}

impl KeyDecoder {
    pub const fn new() -> Self {
        Self {
            bytes: ScancodeSet1::new(),
            us: EventDecoder::new(layouts::Us104Key, HandleControl::Ignore),
            jis: EventDecoder::new(layouts::Jis109Key, HandleControl::Ignore),
            held: 0,
            extended: false,
            toggled: false,
            suppress_tab: false,
            alt_presses: 0,
        }
    }

    pub const fn shift_held(&self) -> bool {
        self.held & HELD_SHIFT != 0
    }

    pub const fn ctrl_held(&self) -> bool {
        self.held & HELD_CTRL != 0
    }

    pub const fn alt_held(&self) -> bool {
        self.held & HELD_ALT != 0
    }

    /// Which press of Alt this is, or the last one was: what was begun with
    /// one press is over when another one came.
    pub const fn alt_presses(&self) -> u32 {
        self.alt_presses
    }

    fn hold(&mut self, key: u8, down: bool) {
        if key & HELD_ALT != 0 && down && !self.alt_held() {
            self.alt_presses = self.alt_presses.wrapping_add(1);
        }
        if down {
            self.held |= key;
        } else {
            self.held &= !key;
        }
        if key & HELD_ALT != 0 && !down {
            self.suppress_tab = false;
            self.toggled = false;
        }
    }

    /// Takes one scancode byte; the key event it completes, if any. Releases
    /// and modifiers complete none.
    pub fn decode(&mut self, sc: u8, layout: KeyLayout) -> Option<KeyEvent> {
        let extended = core::mem::replace(&mut self.extended, sc == 0xE0);
        let event = self.bytes.advance_state(sc);
        if extended && let Some(key) = japanese_key(sc & 0x7F) {
            // Keys only Japanese keyboards have. They mean the same in every
            // layout, and the scancode tables know only some of them.
            return self.ime_key(key, sc < 0x80);
        }
        let event = event.ok().flatten()?;
        let (code, down) = (event.code, event.state == KeyState::Down);
        match code {
            KeyCode::LControl => self.hold(HELD_CTRL_L, down),
            KeyCode::RControl => self.hold(HELD_CTRL_R, down),
            KeyCode::LAlt => self.hold(HELD_ALT_L, down),
            KeyCode::RAltGr => self.hold(HELD_ALT_R, down),
            KeyCode::LShift => self.hold(HELD_SHIFT_L, down),
            KeyCode::RShift => self.hold(HELD_SHIFT_R, down),
            _ => {}
        }
        if !down && matches!(code, KeyCode::I | KeyCode::Oem8) {
            self.toggled = false;
        }
        // Both layouts see every key, so that either has the modifiers right
        // when the other one is chosen.
        let us = self.us.process_keyevent(event.clone());
        let jis = self.jis.process_keyevent(event);
        let decoded = match layout {
            KeyLayout::Us => us?,
            KeyLayout::Jis => jis?,
        };
        match decoded {
            DecodedKey::Unicode(ch) => self.character(ch),
            DecodedKey::RawKey(code) => self.raw(code, layout),
        }
    }

    /// One press of a key that switches Japanese input, however long it is
    /// held.
    fn toggle(&mut self) -> Option<KeyEvent> {
        (!core::mem::replace(&mut self.toggled, true)).then_some(KeyEvent::ImeToggle)
    }

    fn ime_key(&mut self, key: KeyEvent, down: bool) -> Option<KeyEvent> {
        match (key, down) {
            (KeyEvent::ImeToggle, true) => self.toggle(),
            (KeyEvent::ImeToggle, false) => {
                self.toggled = false;
                None
            }
            (key, true) => Some(key),
            (_, false) => None,
        }
    }

    fn character(&mut self, ch: char) -> Option<KeyEvent> {
        match ch {
            '\n' => return Some(KeyEvent::Enter),
            '\t' if self.alt_held() => {
                self.suppress_tab = true;
                return Some(if self.shift_held() {
                    KeyEvent::AltShiftTab
                } else {
                    KeyEvent::AltTab
                });
            }
            '\t' if core::mem::take(&mut self.suppress_tab) => return None,
            '\t' => return Some(KeyEvent::Tab),
            '\u{8}' => return Some(KeyEvent::Backspace),
            '\u{1b}' => return Some(KeyEvent::Esc),
            '\u{7f}' => return Some(KeyEvent::Delete),
            _ => {}
        }
        if self.ctrl_held() {
            if self.shift_held() && ch.eq_ignore_ascii_case(&'z') {
                return Some(KeyEvent::CtrlShiftZ);
            }
            return Some(KeyEvent::ctrl_chord(ch));
        }
        if self.alt_held() {
            return match ch {
                '1'..='9' => Some(KeyEvent::AltDigit(ch as u8 - b'0')),
                'i' | 'I' => self.toggle(),
                // The words of the line, as in bash.
                'b' | 'B' => Some(KeyEvent::AltB),
                'f' | 'F' => Some(KeyEvent::AltF),
                'd' | 'D' => Some(KeyEvent::AltD),
                // A chord without a meaning must not leave its letter: only
                // a program on a terminal reads it.
                _ => Some(KeyEvent::Chord {
                    ch,
                    ctrl: false,
                    alt: true,
                }),
            };
        }
        Some(KeyEvent::Char(match ch {
            // The yen key is the backslash of a Japanese keyboard, and the
            // overline its tilde.
            '\u{a5}' => '\\',
            '\u{af}' => '~',
            ch => ch,
        }))
    }

    fn raw(&mut self, code: KeyCode, layout: KeyLayout) -> Option<KeyEvent> {
        // Keys without a character in the US layout that have one printed.
        let printed = match (code, self.shift_held()) {
            // The backslash key of a US (ANSI) keyboard sends 0x2B, which
            // the scancode set reads as Oem7. The US layout has backslash
            // and pipe only on Oem5, the extra key of an ISO keyboard, and
            // gives no character for Oem7, so without this neither `\` nor
            // `|` can be typed. The last two keys are only on Japanese
            // keyboards.
            (KeyCode::Oem7 | KeyCode::Oem13, false) => Some('\\'),
            (KeyCode::Oem7 | KeyCode::Oem13, true) => Some('|'),
            (KeyCode::Oem12, false) => Some('\\'),
            (KeyCode::Oem12, true) => Some('_'),
            _ => None,
        };
        if let Some(ch) = printed {
            return self.character(ch);
        }
        let word = self.alt_held() || self.ctrl_held();
        match code {
            KeyCode::Escape => Some(KeyEvent::Esc),
            KeyCode::ArrowLeft if word => Some(KeyEvent::WordLeft),
            KeyCode::ArrowLeft => Some(KeyEvent::Left),
            KeyCode::ArrowRight if word => Some(KeyEvent::WordRight),
            KeyCode::ArrowRight => Some(KeyEvent::Right),
            KeyCode::ArrowUp if self.ctrl_held() => Some(KeyEvent::CtrlUp),
            KeyCode::ArrowUp => Some(KeyEvent::Up),
            KeyCode::ArrowDown if self.ctrl_held() => Some(KeyEvent::CtrlDown),
            KeyCode::ArrowDown => Some(KeyEvent::Down),
            KeyCode::Home => Some(KeyEvent::Home),
            KeyCode::End => Some(KeyEvent::End),
            KeyCode::PageUp => Some(KeyEvent::PageUp),
            KeyCode::PageDown => Some(KeyEvent::PageDown),
            KeyCode::Delete => Some(KeyEvent::Delete),
            KeyCode::F1 => Some(KeyEvent::F1),
            KeyCode::F2 => Some(KeyEvent::F2),
            KeyCode::F3 => Some(KeyEvent::F3),
            KeyCode::F4 if self.alt_held() => Some(KeyEvent::AltF4),
            KeyCode::F4 => Some(KeyEvent::F4),
            KeyCode::F5 if self.ctrl_held() => Some(KeyEvent::CtrlF5),
            KeyCode::F5 => Some(KeyEvent::F5),
            KeyCode::F6 => Some(KeyEvent::F6),
            KeyCode::F7 => Some(KeyEvent::F7),
            KeyCode::F8 => Some(KeyEvent::F8),
            KeyCode::F9 => Some(KeyEvent::F9),
            KeyCode::F10 => Some(KeyEvent::FnKey(10)),
            KeyCode::F11 => Some(KeyEvent::FnKey(11)),
            KeyCode::F12 => Some(KeyEvent::FnKey(12)),
            KeyCode::Insert => Some(KeyEvent::Insert),
            KeyCode::PrintScreen | KeyCode::SysRq => Some(KeyEvent::PrintScreen {
                window: self.alt_held(),
            }),
            // The key left of 1 on a Japanese keyboard is Zenkaku/Hankaku.
            KeyCode::Oem8 if layout == KeyLayout::Jis => self.toggle(),
            _ => None,
        }
    }
}

/// What a key that only Japanese keyboards have means, by the byte behind
/// E0 (`keymap.rs` gives them): the Kana and Eisu keys of a Mac and the
/// Henkan, Muhenkan, Kana and Zenkaku/Hankaku keys of a PC.
const fn japanese_key(code: u8) -> Option<KeyEvent> {
    match code {
        0x70 | 0x72 | 0x77 | 0x78 => Some(KeyEvent::ImeOn),
        0x71 => Some(KeyEvent::ImeOff),
        0x76 => Some(KeyEvent::ImeToggle),
        0x79 => Some(KeyEvent::ImeConvert),
        0x7B => Some(KeyEvent::ImeNonConvert),
        _ => None,
    }
}

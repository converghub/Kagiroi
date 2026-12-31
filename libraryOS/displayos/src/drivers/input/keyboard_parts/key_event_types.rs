/// シェル用の拡張キーイベント
#[derive(Debug, Clone, Copy)]
pub enum KeyEvent {
    Char(char),
    Tab,
    AltTab,
    /// Alt+Shift+Tab: the other way round, decided while Shift is held.
    AltShiftTab,
    AltDigit(u8),
    Enter,
    Esc,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    /// Ctrl with Up or Down: from block to block of the terminal's output.
    CtrlUp,
    CtrlDown,
    CtrlU,
    CtrlA,
    CtrlE,
    CtrlK,
    CtrlW,
    CtrlZ,
    /// Ctrl+Shift+Z: redo, decided while Shift is held.
    CtrlShiftZ,
    CtrlR,
    CtrlC,
    CtrlV,
    CtrlP,
    WordLeft,
    WordRight,
    /// Alt+B and Alt+F: to the start of the word before, to the end of the
    /// word after. Alt+D: the word after goes.
    AltB,
    AltF,
    AltD,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    Unknown,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    CtrlS,
    CtrlD,
    CtrlL,
    CtrlF5,
    AltF4,
    /// PrtSc: a picture of the screen; with Alt, of the window that has the
    /// keyboard. It is taken where keys come in (`ui::runtime::record_input`).
    PrintScreen {
        window: bool,
    },
    /// Switches Japanese input on or off (Alt+I, Zenkaku/Hankaku).
    ImeToggle,
    /// Switches Japanese input on (the Kana key).
    ImeOn,
    /// Switches Japanese input off (the Eisu key).
    ImeOff,
    /// Henkan: converts what is being composed.
    ImeConvert,
    /// Muhenkan: leaves what is being composed unconverted.
    ImeNonConvert,
    // The Memo window's chords; nothing else takes them.
    CtrlF,
    CtrlN,
    CtrlO,
    CtrlX,
    /// Puts back what the kill keys took (the shell), redo (the Memo window).
    CtrlY,
    /// Ctrl or Alt with a character that has no chord of its own above.
    /// Only a program on a terminal reads it (`run --tty`); everything else
    /// ignores it, as it ignores `Unknown`.
    Chord {
        ch: char,
        ctrl: bool,
        alt: bool,
    },
    /// F10 to F12, for a program on a terminal.
    FnKey(u8),
    /// Insert, for a program on a terminal.
    Insert,
}

impl KeyEvent {
    /// The chord Ctrl makes with a character. A character without one is
    /// `Unknown`, which every target ignores: a chord that means nothing must
    /// not leave its letter in the text.
    pub const fn ctrl_chord(ch: char) -> Self {
        match Self::named_ctrl_chord(ch) {
            // With Ctrl a letter is the same in either case.
            Self::Unknown => Self::Chord {
                ch: ch.to_ascii_lowercase(),
                ctrl: true,
                alt: false,
            },
            named => named,
        }
    }

    /// The chord Ctrl makes with a character that has one of its own;
    /// `Unknown` for any other.
    const fn named_ctrl_chord(ch: char) -> Self {
        match ch.to_ascii_lowercase() {
            'u' => Self::CtrlU,
            'a' => Self::CtrlA,
            'e' => Self::CtrlE,
            'k' => Self::CtrlK,
            'w' => Self::CtrlW,
            'z' => Self::CtrlZ,
            'r' => Self::CtrlR,
            'c' => Self::CtrlC,
            'v' => Self::CtrlV,
            'p' => Self::CtrlP,
            's' => Self::CtrlS,
            'd' => Self::CtrlD,
            'l' => Self::CtrlL,
            'f' => Self::CtrlF,
            'n' => Self::CtrlN,
            'o' => Self::CtrlO,
            'x' => Self::CtrlX,
            'y' => Self::CtrlY,
            _ => Self::Unknown,
        }
    }

    /// A key of the desktop: whatever has the keyboard, a pager or a search
    /// included, it goes to the windows.
    pub const fn is_desktop(&self) -> bool {
        matches!(
            self,
            Self::AltTab
                | Self::AltShiftTab
                | Self::AltDigit(_)
                | Self::AltF4
                | Self::CtrlF5
                | Self::PrintScreen { .. }
        )
    }

    /// A key only a program on a terminal reads: everything else ignores
    /// it, as it ignores `Unknown`.
    pub const fn only_for_programs(&self) -> bool {
        matches!(self, Self::Chord { .. } | Self::FnKey(_) | Self::Insert)
    }

    /// A key that is not typing: it leaves the terminal's kept lines where
    /// the user scrolled them. Every other key brings the newest line back,
    /// where what it does shows.
    pub const fn leaves_history_view(&self) -> bool {
        matches!(
            self,
            Self::Chord { .. }
                | Self::FnKey(_)
                | Self::Insert
                | Self::PageUp
                | Self::PageDown
                | Self::CtrlUp
                | Self::CtrlDown
                | Self::AltTab
                | Self::AltShiftTab
                | Self::AltDigit(_)
                | Self::AltF4
                | Self::PrintScreen { .. }
                | Self::F4
                | Self::CtrlP
                | Self::CtrlS
                | Self::CtrlF5
                | Self::CtrlF
                | Self::CtrlN
                | Self::CtrlO
                | Self::CtrlX
                | Self::Unknown
        )
    }
}

static POLL_EVENT_ENTRY_LOG: AtomicUsize = AtomicUsize::new(0);
static POLL_EVENT_EMPTY_LOG: AtomicUsize = AtomicUsize::new(0);
static POLL_EVENT_DRAINED_ONLY_LOG: AtomicUsize = AtomicUsize::new(0);

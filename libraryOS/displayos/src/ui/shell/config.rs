//! The shell's composition as data: which panels the side column shows, in
//! which order, where the column sits, which light it stands in and whether
//! values move. Layout and rendering read only this value, so a different
//! composition needs no drawing code.
//!
//! The composition has a text form (`parse_shell_config`,
//! `write_shell_config`) that is what gets saved and edited:
//!
//! ```text
//! side = right
//! light = dawn
//! motion = on
//! custom.memory = Memory | Faults: page_faults | Caps: caps | chart: frame_time
//! panels = start-here, windows, key-list, memory
//! ```
//!
//! A `custom.<id>` line defines a panel of the user's own (`custom.rs`); the
//! `panels` line places it by its id like any other panel.
//!
//! The look is part of the composition too (`theme.rs`): a `theme` line
//! picks a preset, `theme.<token>` lines override single tokens, and
//! `light.<part>` lines give the colors of the light called `custom`. Lines
//! that would only repeat the defaults are not written.
//!
//! `panes` and `tabs` lines say how the terminals stood (`arrangement.rs`).
//! They are read and saved with the composition and are not part of the one
//! in effect: the panes and the tabs there are now are.
//!
//! An `app.<id>` line is a launch entry (`apps.rs`): a title and the
//! command line the command palette gives to the terminal for it.
//!
//! An `alias.<name>` line is an alias of the shell (`aliases.rs`): what the
//! name stands for at the start of a command line.

use core::fmt;

use super::aliases::{
    SHELL_ALIAS_SLOTS, ShellAliasV1, read_shell_alias, shell_alias_loops, write_shell_alias,
};
use super::apps::{SHELL_APP_SLOTS, ShellAppV1, parse_shell_app, write_shell_app};
use super::arrangement::{
    ShellArrangementV1, parse_shell_panes, parse_shell_tabs, write_shell_arrangement,
};
use super::custom::{
    SHELL_CUSTOM_PANELS, ShellCustomPanelV1, parse_shell_custom_panel, write_shell_custom_panel,
};
use super::dock_set::ShellDockSetV1;
use super::dots::ShellMarkV1;
use super::format::ShellText;
use super::pointer::ShellToolV1;
use super::programs::{
    ShellCodeV1, ShellModulesV1, ShellSavePlanV1, ShellSaveRefusedV1, ShellStoredV1,
};
use super::snapshot::ShellProgramV1;
use super::theme::{
    ShellLightColorsV1, ShellLightPartV1, ShellRgbV1, ShellThemePresetV1, ShellThemeTokenV1,
    ShellThemeV1, ShellThemeValueV1, parse_shell_color,
};
use super::trial::{ShellTrialV1, ShellWorkedV1};
use super::undo::{ShellChangeSourceV1, ShellChangesV1, ShellUndoRefusedV1};

/// Tools the top bar has room for.
pub const SHELL_TOOL_SLOTS: usize = 6;

const BUILT_IN_PANEL_KINDS: usize = 8;
pub const SHELL_PANEL_KIND_COUNT: usize = BUILT_IN_PANEL_KINDS + SHELL_CUSTOM_PANELS;
/// Name of the saved composition in the shell's file system, in the text
/// form it was saved in before the JSON one; still read when there is no
/// `SHELL_SETTINGS_FILE`.
pub const SHELL_CONFIG_FILE: &str = "shell.conf";
/// Name of the saved composition as JSON (`settings_file.rs`): what is
/// written now.
pub const SHELL_SETTINGS_FILE: &str = "shell.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellSideV1 {
    Left,
    Right,
    Hidden,
}

impl ShellSideV1 {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Hidden => "hidden",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Left, Self::Right, Self::Hidden]
            .into_iter()
            .find(|side| side.name() == name)
    }
}

/// Which of its two frames the shell stands in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellFrameV1 {
    /// The desk where the desktop keeps what a person does (it has a disk of
    /// its own), the bench elsewhere.
    Auto,
    /// A home and a dock.
    Desk,
    /// The terminal among its panels.
    Bench,
}

impl ShellFrameV1 {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Desk, Self::Bench];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Desk => "desk",
            Self::Bench => "bench",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Auto => "おまかせ",
            Self::Desk => "ホームとドック",
            Self::Bench => "端末とパネル",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|frame| frame.name() == name)
    }

    /// Whether the shell is a desk, `kept` saying whether the desktop has a
    /// disk of its own.
    pub const fn is_desk(self, kept: bool) -> bool {
        match self {
            Self::Auto => kept,
            Self::Desk => true,
            Self::Bench => false,
        }
    }
}

/// The light behind the side column and the accent that goes with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellLightV1 {
    Dawn,
    Aurora,
    Ember,
    Off,
    /// The light whose colors the composition gives (`light.<part>`).
    Custom,
}

impl ShellLightV1 {
    /// The lights that come with the shell, in the order the light tool
    /// steps through them.
    pub const ALL: [Self; 4] = [Self::Dawn, Self::Aurora, Self::Ember, Self::Off];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Dawn => "dawn",
            Self::Aurora => "aurora",
            Self::Ember => "ember",
            Self::Off => "off",
            Self::Custom => "custom",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Dawn => "夜明け",
            Self::Aurora => "オーロラ",
            Self::Ember => "残り火",
            Self::Off => "なし",
            Self::Custom => "自作の色",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([Self::Custom])
            .find(|light| light.name() == name)
    }

    /// The colors of a light that comes with the shell: its glows (`None`
    /// without a light) and its accent. `None` for the custom light, whose
    /// colors are the composition's.
    const fn built_in(self) -> Option<(Option<[ShellRgbV1; 3]>, ShellRgbV1)> {
        Some(match self {
            Self::Dawn => (Some(DAWN_LIGHT.glows), DAWN_LIGHT.accent),
            Self::Aurora => (
                Some([[0x3C, 0x7B, 0xE0], [0x2B, 0xB6, 0xA3], [0x5A, 0x2F, 0xA0]]),
                [0x6F, 0xE0, 0xC8],
            ),
            Self::Ember => (
                Some([[0xB8, 0x3A, 0x6B], [0xE0, 0x56, 0x3C], [0x4A, 0x1F, 0x5A]]),
                [0xFF, 0xA0, 0x7A],
            ),
            Self::Off => (None, [0xC4, 0xC4, 0xCE]),
            Self::Custom => return None,
        })
    }
}

/// The light of dawn; a light of the user's own starts from it.
const DAWN_LIGHT: ShellLightColorsV1 = ShellLightColorsV1 {
    glows: [[0xB8, 0x45, 0x6B], [0xE0, 0x8A, 0x3C], [0x3A, 0x30, 0x9C]],
    accent: [0x7A, 0xA8, 0xFF],
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPanelKindV1 {
    Frame,
    Services,
    Leases,
    Windows,
    Startup,
    Counters,
    /// What can be opened: recent notes, programs, the terminal and the
    /// views.
    Start,
    /// What can be pressed.
    Keys,
    /// The custom panel in slot `0..SHELL_CUSTOM_PANELS` of the composition.
    Custom(u8),
}

impl ShellPanelKindV1 {
    pub const ALL: [Self; SHELL_PANEL_KIND_COUNT] = [
        Self::Frame,
        Self::Services,
        Self::Leases,
        Self::Windows,
        Self::Startup,
        Self::Counters,
        Self::Start,
        Self::Keys,
        Self::Custom(0),
        Self::Custom(1),
        Self::Custom(2),
    ];

    /// The slot of a custom panel; `None` for a built-in one.
    pub const fn custom_slot(self) -> Option<usize> {
        match self {
            Self::Custom(slot) if (slot as usize) < SHELL_CUSTOM_PANELS => Some(slot as usize),
            _ => None,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            Self::Frame => 0,
            Self::Services => 1,
            Self::Leases => 2,
            Self::Windows => 3,
            Self::Startup => 4,
            Self::Counters => 5,
            Self::Start => 6,
            Self::Keys => 7,
            Self::Custom(slot) => {
                let slot = slot as usize;
                BUILT_IN_PANEL_KINDS
                    + if slot < SHELL_CUSTOM_PANELS {
                        slot
                    } else {
                        SHELL_CUSTOM_PANELS - 1
                    }
            }
        }
    }

    /// Name of a built-in panel. A custom panel goes by the id its
    /// definition gives it (`ShellConfigV1::panel_name`).
    pub const fn name(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Services => "services",
            Self::Leases => "leases",
            Self::Windows => "windows",
            Self::Startup => "startup",
            Self::Counters => "counters",
            // With a hyphen, which an id of a custom panel never has: a
            // saved composition may already define a panel of the user's
            // own called `start` or `keys`, and stays readable.
            Self::Start => "start-here",
            Self::Keys => "key-list",
            Self::Custom(_) => "",
        }
    }

    /// The built-in panel of that name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL[..BUILT_IN_PANEL_KINDS]
            .iter()
            .copied()
            .find(|kind| kind.name() == name)
    }
}

/// The shape of the terminal's caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellCursorV1 {
    /// A line one pixel wide at the left of the cell.
    Bar,
    /// Two pixels under the cell.
    Underline,
    /// The whole cell, the character on it in the ground's color.
    Block,
}

impl ShellCursorV1 {
    pub const ALL: [Self; 3] = [Self::Bar, Self::Underline, Self::Block];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Bar => "bar",
            Self::Underline => "underline",
            Self::Block => "block",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shape| shape.name() == name)
    }

    /// As the settings view says it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bar => "縦線",
            Self::Underline => "下線",
            Self::Block => "塊",
        }
    }
}

/// What the keys of the keyboard have printed on them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellKeyboardV1 {
    Us,
    Jis,
}

impl ShellKeyboardV1 {
    pub const ALL: [Self; 2] = [Self::Us, Self::Jis];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Us => "us",
            Self::Jis => "jis",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Us => "US",
            Self::Jis => "JIS（日本語）",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|keyboard| keyboard.name() == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPanelSlotV1 {
    pub kind: ShellPanelKindV1,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellConfigV1 {
    pub frame: ShellFrameV1,
    pub side: ShellSideV1,
    pub light: ShellLightV1,
    /// Changed values roll and slide into place instead of switching, dots
    /// breathe, and what arrives or leaves travels as grains.
    pub motion: bool,
    /// The sign at the left end of the top bar.
    pub mark: ShellMarkV1,
    /// The layout typed characters are read with.
    pub keyboard: ShellKeyboardV1,
    /// Side column order, top to bottom. Every kind appears exactly once; a
    /// disabled or non-fitting panel is skipped, never reordered.
    pub panels: [ShellPanelSlotV1; SHELL_PANEL_KIND_COUNT],
    /// The panels the user defined, by slot. A free slot is never shown.
    pub custom: [ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    /// One of `custom` is only being tried out (`trial.rs`). Never part of
    /// the text form.
    pub trial: Option<ShellTrialV1>,
    /// The rail at the left edge, whose buttons change what the work area
    /// shows.
    pub rail: bool,
    /// The buttons of the top bar, left to right. A tool appears at most
    /// once and the list has no gaps.
    pub tools: [Option<ShellToolV1>; SHELL_TOOL_SLOTS],
    /// Colors, translucency and shape of every part.
    pub theme: ShellThemeV1,
    /// The colors of the light called `custom`. Kept while another light is
    /// in use, so switching away and back loses nothing.
    pub light_custom: ShellLightColorsV1,
    /// What the command palette can start, in listing order. Ids are
    /// unique and the list has no gaps.
    pub apps: [ShellAppV1; SHELL_APP_SLOTS],
    /// The shell's aliases, in listing order. Names are unique and the
    /// list has no gaps.
    pub aliases: [ShellAliasV1; SHELL_ALIAS_SLOTS],
    /// How the terminals stood when this was saved. Taken out of it when it
    /// is put into effect (`take_shell_arrangement`).
    pub arrangement: ShellArrangementV1,
    /// How far the desktop's clock stands from UTC, in minutes, a multiple
    /// of a quarter of an hour. The clock and the date only: programs keep
    /// UTC, and there is no rule for daylight saving time.
    pub utc_offset_min: i16,
    /// What the terminal's prompt says.
    pub prompt: ShellPromptV1,
    /// How the copy of the external AIs on the Mac is shown.
    pub ai: ShellAiV1,
    /// The lines typed at the prompt are kept on the disk for the next
    /// boot (`history`). Off, nothing is written and the file is emptied.
    pub history: bool,
    /// A notice also stands for a while on a card above the bottom bar
    /// (`toasts`). Off, the bar alone shows it, as before.
    pub toasts: bool,
    /// The shape of the terminal's caret (`cursor`).
    pub cursor: ShellCursorV1,
    /// The caret blinks after a keystroke (`cursor_blink`); off, it stays
    /// shown.
    pub cursor_blink: bool,
    /// The dock of a desk (`dock.*`).
    pub dock: ShellDockSetV1,
}

/// How the copy of the external AIs on the Mac is shown: looks only. Who
/// may do what is decided on the Mac, never here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellAiV1 {
    /// The seats in the top bar (`ai.badges`).
    pub badges: bool,
    /// What begins to wait for the owner is also said as a line in the
    /// terminal that has the keyboard (`ai.terminal`).
    pub terminal: bool,
}

impl ShellAiV1 {
    pub const DEFAULT: Self = Self {
        badges: true,
        terminal: true,
    };
}

/// Bytes a prompt's name holds, and its arrow.
pub const SHELL_PROMPT_NAME_BYTES: usize = 32;
pub const SHELL_PROMPT_ARROW_BYTES: usize = 8;

/// A part of the prompt the user wrote: any script, no control characters,
/// no `#` (it starts a comment in the composition's text) and no blanks at
/// either end (the text form drops them). Empty when the part is left out.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellPromptTextV1<const N: usize> {
    len: u8,
    bytes: [u8; N],
}

impl<const N: usize> ShellPromptTextV1<N> {
    pub const EMPTY: Self = Self {
        len: 0,
        bytes: [0; N],
    };

    /// `text` as a part of the prompt; `None` when it is longer than `N`
    /// bytes or holds what a part cannot.
    pub fn new(text: &str) -> Option<Self> {
        let plain = text.chars().all(|ch| !ch.is_control() && ch != '#');
        if text.len() > N || !plain || text.trim() != text {
            return None;
        }
        let mut out = Self::EMPTY;
        out.bytes[..text.len()].copy_from_slice(text.as_bytes());
        out.len = text.len() as u8;
        Some(out)
    }

    /// `text`, known to fit, in a constant.
    const fn fixed(text: &str) -> Self {
        let bytes = text.as_bytes();
        assert!(bytes.len() <= N);
        let mut out = Self::EMPTY;
        let mut at = 0;
        while at < bytes.len() {
            out.bytes[at] = bytes[at];
            at += 1;
        }
        out.len = bytes.len() as u8;
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..self.len as usize]).unwrap_or("")
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl<const N: usize> fmt::Debug for ShellPromptTextV1<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self.as_str(), f)
    }
}

/// What the terminal's prompt says: how the command before it ended and
/// how long it took (each can be left out), the shell's name and the arrow
/// before what is typed (either can be left out, not both).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellPromptV1 {
    pub name: ShellPromptTextV1<SHELL_PROMPT_NAME_BYTES>,
    pub arrow: ShellPromptTextV1<SHELL_PROMPT_ARROW_BYTES>,
    pub status: bool,
    pub time: bool,
}

impl ShellPromptV1 {
    pub const DEFAULT: Self = Self {
        name: ShellPromptTextV1::fixed("kagi-sh"),
        arrow: ShellPromptTextV1::fixed("›"),
        status: true,
        time: true,
    };

    /// Whether a prompt says this: it keeps its name or its arrow, so the
    /// line being typed still starts somewhere one can see.
    pub const fn is_valid(&self) -> bool {
        !self.name.is_empty() || !self.arrow.is_empty()
    }
}

/// The offsets from UTC a clock can have, in minutes.
pub const SHELL_UTC_OFFSET_MIN: core::ops::RangeInclusive<i16> = -720..=840;

/// Reads an offset from UTC: `+09:00`, `-03:30`, or one of the names `utc`
/// and `jst`. `None` for anything else, also for an offset that is not a
/// multiple of a quarter of an hour or that no place on Earth has.
pub fn parse_shell_utc_offset(text: &str) -> Option<i16> {
    if text.eq_ignore_ascii_case("utc") {
        return Some(0);
    }
    if text.eq_ignore_ascii_case("jst") {
        return Some(540);
    }
    let sign = match text.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let (hours, minutes) = text.get(1..)?.split_once(':')?;
    let number = |part: &str| -> Option<i16> {
        (part.len() == 2 && part.bytes().all(|b| b.is_ascii_digit()))
            .then(|| part.parse().ok())
            .flatten()
    };
    let (hours, minutes) = (number(hours)?, number(minutes)?);
    if minutes > 59 || minutes % 15 != 0 {
        return None;
    }
    Some(sign * (hours * 60 + minutes)).filter(|offset| SHELL_UTC_OFFSET_MIN.contains(offset))
}

/// The title of a panel, given the custom panels a composition defines.
pub(super) fn panel_title(
    custom: &[ShellCustomPanelV1; SHELL_CUSTOM_PANELS],
    kind: ShellPanelKindV1,
) -> &str {
    match kind {
        ShellPanelKindV1::Frame => "フレーム",
        ShellPanelKindV1::Services => "サービス",
        ShellPanelKindV1::Leases => "貸し出し",
        ShellPanelKindV1::Windows => "窓",
        ShellPanelKindV1::Startup => "起動時間",
        ShellPanelKindV1::Counters => "主な数値",
        ShellPanelKindV1::Start => "起動項目",
        ShellPanelKindV1::Keys => "キー",
        ShellPanelKindV1::Custom(slot) => custom
            .get(slot as usize)
            .filter(|panel| panel.is_defined())
            .map_or("", |panel| panel.title.as_str()),
    }
}

const fn slot(kind: ShellPanelKindV1, enabled: bool) -> ShellPanelSlotV1 {
    ShellPanelSlotV1 { kind, enabled }
}

impl ShellConfigV1 {
    pub const DEFAULT: Self = Self {
        frame: ShellFrameV1::Auto,
        side: ShellSideV1::Right,
        light: ShellLightV1::Dawn,
        motion: true,
        mark: ShellMarkV1::Horizon,
        keyboard: ShellKeyboardV1::Us,
        // What a person can do stands in the column; what the system
        // measures about itself is in the System view, and its panels are
        // one `shell panel <name> on` away. The keys are on a sheet that
        // `?` opens; their panel stays one `shell panel key-list on` away,
        // and a composition that lists it keeps it. Behind the shown ones,
        // so that the text form reads back to the same composition.
        panels: [
            slot(ShellPanelKindV1::Start, true),
            slot(ShellPanelKindV1::Windows, true),
            slot(ShellPanelKindV1::Keys, false),
            slot(ShellPanelKindV1::Services, false),
            slot(ShellPanelKindV1::Frame, false),
            slot(ShellPanelKindV1::Counters, false),
            slot(ShellPanelKindV1::Leases, false),
            slot(ShellPanelKindV1::Startup, false),
            slot(ShellPanelKindV1::Custom(0), false),
            slot(ShellPanelKindV1::Custom(1), false),
            slot(ShellPanelKindV1::Custom(2), false),
        ],
        custom: [ShellCustomPanelV1::EMPTY; SHELL_CUSTOM_PANELS],
        trial: None,
        rail: true,
        tools: [
            Some(ShellToolV1::Light),
            Some(ShellToolV1::Side),
            Some(ShellToolV1::Edit),
            None,
            None,
            None,
        ],
        theme: ShellThemeV1::MIDNIGHT,
        light_custom: DAWN_LIGHT,
        apps: [ShellAppV1::EMPTY; SHELL_APP_SLOTS],
        aliases: [ShellAliasV1::EMPTY; SHELL_ALIAS_SLOTS],
        arrangement: ShellArrangementV1::NONE,
        utc_offset_min: 0,
        prompt: ShellPromptV1::DEFAULT,
        ai: ShellAiV1::DEFAULT,
        history: true,
        toasts: true,
        cursor: ShellCursorV1::Bar,
        cursor_blink: true,
        dock: ShellDockSetV1::DEFAULT,
    };

    /// Changes what the prompt says; `None` for a prompt with neither a
    /// name nor an arrow.
    pub fn with_ai(mut self, ai: ShellAiV1) -> Self {
        self.ai = ai;
        self
    }

    pub fn with_prompt(mut self, prompt: ShellPromptV1) -> Option<Self> {
        prompt.is_valid().then(|| {
            self.prompt = prompt;
            self
        })
    }

    /// Moves the desktop's clock; `None` for an offset it cannot have.
    pub fn with_utc_offset(mut self, minutes: i16) -> Option<Self> {
        (SHELL_UTC_OFFSET_MIN.contains(&minutes) && minutes % 15 == 0).then(|| {
            self.utc_offset_min = minutes;
            self
        })
    }

    /// Puts a tool at the end of the top bar's tools, or takes it out.
    /// `None` when the bar is full.
    pub fn with_tool(mut self, tool: ShellToolV1, shown: bool) -> Option<Self> {
        let mut kept = [None; SHELL_TOOL_SLOTS];
        let others = self.tools.into_iter().flatten().filter(|t| *t != tool);
        let mut count = 0usize;
        for (slot, other) in kept.iter_mut().zip(others) {
            *slot = Some(other);
            count += 1;
        }
        if shown {
            *kept.get_mut(count)? = Some(tool);
        }
        self.tools = kept;
        Some(self)
    }

    /// Steps to the next look. What the user overrode in the look in use
    /// (a color, the radius) carries over to the next one.
    pub fn with_theme_stepped(self) -> Self {
        let presets = ShellThemePresetV1::ALL;
        let at = presets
            .iter()
            .position(|preset| *preset == self.theme.preset)
            .unwrap_or(0);
        self.with_theme_kept(presets[(at + 1) % presets.len()])
    }

    /// Changes to another look, carrying over what the user overrode in the
    /// look in use.
    pub fn with_theme_kept(mut self, preset: ShellThemePresetV1) -> Self {
        let mut next = preset.theme();
        for (token, value) in self.theme.overrides() {
            let _ = token.set(&mut next, value);
        }
        self.theme = next;
        self
    }

    /// What a panel is called on its card, in the tray and in the palette;
    /// empty for a custom slot nothing is defined in.
    pub fn panel_title(&self, kind: ShellPanelKindV1) -> &str {
        panel_title(&self.custom, kind)
    }

    /// The glows of the light in use, low and outer first; `None` without
    /// a light.
    pub const fn glows(&self) -> Option<[ShellRgbV1; 3]> {
        match self.light.built_in() {
            Some((glows, _)) => glows,
            None => Some(self.light_custom.glows),
        }
    }

    /// Color of what is live or in progress: the theme's accent, or with
    /// `auto` the accent of the light in use.
    pub const fn accent(&self) -> ShellRgbV1 {
        match (self.theme.accent, self.light.built_in()) {
            (Some(accent), _) => accent,
            (None, Some((_, accent))) => accent,
            (None, None) => self.light_custom.accent,
        }
    }

    /// The terminal's caret: the theme's, or with `auto` the accent.
    pub const fn term_caret(&self) -> ShellRgbV1 {
        match self.theme.term_caret {
            Some(caret) => caret,
            None => self.accent(),
        }
    }

    pub const fn terminal_colors(&self) -> ShellTerminalColorsV1 {
        ShellTerminalColorsV1 {
            ground: self.theme.card,
            ink: self.theme.term_ink,
            prompt: self.theme.term_prompt,
            caret: self.term_caret(),
            composing: self.theme.attention,
        }
    }

    /// Starts over from a preset; overrides of the look before are dropped.
    pub fn with_theme(mut self, preset: ShellThemePresetV1) -> Self {
        self.theme = preset.theme();
        self
    }

    /// Overrides one token of the look; `None` for a value that is not one
    /// of that token's.
    pub fn with_theme_token(
        mut self,
        token: ShellThemeTokenV1,
        value: ShellThemeValueV1,
    ) -> Option<Self> {
        token.set(&mut self.theme, value).then_some(self)
    }

    /// Gives one color of the custom light and puts that light in use.
    pub fn with_light_part(mut self, part: ShellLightPartV1, color: ShellRgbV1) -> Self {
        part.set(&mut self.light_custom, color);
        self.light = ShellLightV1::Custom;
        self
    }

    /// True when every panel kind appears exactly once, no free custom slot
    /// is shown and no two custom panels share an id.
    pub fn is_valid(&self) -> bool {
        if self.with_utc_offset(self.utc_offset_min).is_none()
            || !self.prompt.is_valid()
            || !self.dock.is_valid()
        {
            return false;
        }
        for (at, tool) in self.tools.iter().enumerate() {
            let gap = tool.is_some() && self.tools[..at].contains(&None);
            let twice = tool.is_some() && self.tools[..at].contains(tool);
            if gap || twice {
                return false;
            }
        }
        let mut seen = [false; SHELL_PANEL_KIND_COUNT];
        for slot in self.panels {
            let i = slot.kind.index();
            if seen[i] || slot.kind != ShellPanelKindV1::ALL[i] {
                return false;
            }
            seen[i] = true;
            let free = slot
                .kind
                .custom_slot()
                .is_some_and(|at| !self.custom[at].is_defined());
            if free && slot.enabled {
                return false;
            }
        }
        for (at, app) in self.apps.iter().enumerate() {
            let gap = app.is_defined() && self.apps[..at].iter().any(|a| !a.is_defined());
            let twice = app.is_defined() && self.apps[..at].iter().any(|a| a.id == app.id);
            if gap || twice {
                return false;
            }
        }
        for (at, alias) in self.aliases.iter().enumerate() {
            let gap = alias.is_defined() && self.aliases[..at].iter().any(|a| !a.is_defined());
            let twice =
                alias.is_defined() && self.aliases[..at].iter().any(|a| a.name == alias.name);
            if gap || twice {
                return false;
            }
        }
        for (at, panel) in self.custom.iter().enumerate() {
            let taken = self.custom[..at]
                .iter()
                .any(|other| other.is_defined() && other.id == panel.id);
            let built_in = ShellPanelKindV1::from_name(panel.id.as_str()).is_some();
            if panel.is_defined() && (taken || built_in) {
                return false;
            }
        }
        self.trial_is_valid()
    }

    /// The panel a name stands for: a built-in panel's name or the id of a
    /// defined custom panel.
    pub fn panel_by_name(&self, name: &str) -> Option<ShellPanelKindV1> {
        ShellPanelKindV1::from_name(name).or_else(|| {
            self.custom
                .iter()
                .position(|panel| panel.is_defined() && panel.id.as_str() == name)
                .map(|at| ShellPanelKindV1::Custom(at as u8))
        })
    }

    /// The name `panel_by_name` finds a panel by; empty for a free slot.
    pub fn panel_name(&self, kind: ShellPanelKindV1) -> &str {
        match kind.custom_slot() {
            Some(at) => self.custom[at].id.as_str(),
            None => kind.name(),
        }
    }

    /// The definition behind a custom panel kind, when its slot is taken.
    pub fn custom_panel(&self, kind: ShellPanelKindV1) -> Option<&ShellCustomPanelV1> {
        kind.custom_slot()
            .map(|at| &self.custom[at])
            .filter(|panel| panel.is_defined())
    }

    /// Defines a custom panel. A panel with that id is replaced where it
    /// stands; a new one takes a free slot and is shown. `None` when no slot
    /// is free or the id is a built-in panel's name. A trial of that panel is
    /// over: this definition is the one that stays.
    pub fn with_custom(mut self, panel: ShellCustomPanelV1) -> Option<Self> {
        if !panel.is_defined() || ShellPanelKindV1::from_name(panel.id.as_str()).is_some() {
            return None;
        }
        if let Some(at) = self.custom.iter().position(|p| p.id == panel.id) {
            self.custom[at] = panel;
            self.trial = self.trial.filter(|trial| trial.slot() != at);
            return Some(self);
        }
        let at = self.custom.iter().position(|p| !p.is_defined())?;
        self.custom[at] = panel;
        Some(self.with_panel_enabled(ShellPanelKindV1::Custom(at as u8), true))
    }

    /// Removes the custom panel with that id and frees its slot, with the
    /// one a trial of it had set aside.
    pub fn without_custom(mut self, id: &str) -> Option<Self> {
        let at = self
            .custom
            .iter()
            .position(|p| p.is_defined() && p.id.as_str() == id)?;
        self.custom[at] = ShellCustomPanelV1::EMPTY;
        self.trial = self.trial.filter(|trial| trial.slot() != at);
        Some(self.with_panel_enabled(ShellPanelKindV1::Custom(at as u8), false))
    }

    /// The launch entries, in listing order.
    pub fn apps(&self) -> impl Iterator<Item = &ShellAppV1> {
        self.apps.iter().filter(|app| app.is_defined())
    }

    /// Adds a launch entry, or replaces the one with its id. `None` when
    /// every slot is taken.
    pub fn with_app(mut self, app: ShellAppV1) -> Option<Self> {
        if !app.is_defined() {
            return None;
        }
        let at = match self.apps.iter().position(|a| a.id == app.id) {
            Some(at) => at,
            None => self.apps.iter().position(|a| !a.is_defined())?,
        };
        self.apps[at] = app;
        Some(self)
    }

    /// Removes the launch entry with that id; the ones behind it move up.
    pub fn without_app(mut self, id: &str) -> Option<Self> {
        let at = self
            .apps
            .iter()
            .position(|a| a.is_defined() && a.id.as_str() == id)?;
        self.apps.copy_within(at + 1.., at);
        self.apps[SHELL_APP_SLOTS - 1] = ShellAppV1::EMPTY;
        Some(self)
    }

    /// The aliases, in listing order.
    pub fn aliases(&self) -> impl Iterator<Item = &ShellAliasV1> {
        self.aliases.iter().filter(|alias| alias.is_defined())
    }

    /// Adds an alias, or replaces the one with its name. Why not, when every
    /// slot is taken or it would call itself through another.
    pub fn with_alias(mut self, alias: ShellAliasV1) -> Result<Self, &'static str> {
        if !alias.is_defined() {
            return Err("名前がありません");
        }
        if shell_alias_loops(&alias, &self.aliases) {
            return Err("ほかの alias と呼び合うので作れません");
        }
        let at = match self.aliases.iter().position(|a| a.name == alias.name) {
            Some(at) => at,
            None => self
                .aliases
                .iter()
                .position(|a| !a.is_defined())
                .ok_or("alias は 8 個までです")?,
        };
        self.aliases[at] = alias;
        Ok(self)
    }

    /// Removes the alias of that name; the ones behind it move up.
    pub fn without_alias(mut self, name: &str) -> Option<Self> {
        let at = self
            .aliases
            .iter()
            .position(|a| a.is_defined() && a.name.as_str() == name)?;
        self.aliases.copy_within(at + 1.., at);
        self.aliases[SHELL_ALIAS_SLOTS - 1] = ShellAliasV1::EMPTY;
        Some(self)
    }

    fn position(&self, kind: ShellPanelKindV1) -> usize {
        self.panels
            .iter()
            .position(|slot| slot.kind == kind)
            .unwrap_or(0)
    }

    pub fn with_frame(mut self, frame: ShellFrameV1) -> Self {
        self.frame = frame;
        self
    }

    pub fn with_side(mut self, side: ShellSideV1) -> Self {
        self.side = side;
        self
    }

    pub fn with_light(mut self, light: ShellLightV1) -> Self {
        self.light = light;
        self
    }

    pub fn with_motion(mut self, motion: bool) -> Self {
        self.motion = motion;
        self
    }

    pub fn with_keyboard(mut self, keyboard: ShellKeyboardV1) -> Self {
        self.keyboard = keyboard;
        self
    }

    pub fn with_mark(mut self, mark: ShellMarkV1) -> Self {
        self.mark = mark;
        self
    }

    pub fn with_rail(mut self, rail: bool) -> Self {
        self.rail = rail;
        self
    }

    /// Keeps the typed lines on the disk, or not.
    pub fn with_history(mut self, kept: bool) -> Self {
        self.history = kept;
        self
    }

    /// Shows notices on cards too, or in the bottom bar alone.
    pub fn with_dock(mut self, dock: ShellDockSetV1) -> Self {
        self.dock = dock;
        self
    }

    pub fn with_toasts(mut self, shown: bool) -> Self {
        self.toasts = shown;
        self
    }

    /// The terminal's caret in this shape.
    pub fn with_cursor(mut self, cursor: ShellCursorV1) -> Self {
        self.cursor = cursor;
        self
    }

    /// The terminal's caret blinks, or stays shown.
    pub fn with_cursor_blink(mut self, blinks: bool) -> Self {
        self.cursor_blink = blinks;
        self
    }

    /// Shows or hides one panel, keeping its place in the order.
    pub fn with_panel_enabled(mut self, kind: ShellPanelKindV1, enabled: bool) -> Self {
        let at = self.position(kind);
        self.panels[at].enabled = enabled;
        self
    }

    /// Move an enabled panel into the enabled destination panel's position.
    pub fn with_panel_dropped(self, from: ShellPanelKindV1, to: ShellPanelKindV1) -> Self {
        let (a, b) = (self.position(from), self.position(to));
        if a == b || !self.panels[a].enabled || !self.panels[b].enabled {
            return self;
        }
        let steps = self.panels[a.min(b)..=a.max(b)]
            .iter()
            .filter(|s| s.enabled)
            .count()
            - 1;
        let direction = if a < b { 1 } else { -1 };
        (0..steps).fold(self, |cfg, _| cfg.with_panel_moved(from, direction))
    }

    /// shown; with none in that direction it stays where it is.
    pub fn with_panel_moved(mut self, kind: ShellPanelKindV1, by: i32) -> Self {
        let at = self.position(kind);
        let to = if by < 0 {
            self.panels[..at].iter().rposition(|slot| slot.enabled)
        } else {
            self.panels[at + 1..]
                .iter()
                .position(|slot| slot.enabled)
                .map(|next| at + 1 + next)
        };
        if let Some(to) = to {
            self.panels.swap(at, to);
        }
        self
    }
}

/// Why a composition's text was refused. A refused text changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellConfigErrorV1 {
    /// 1-based line of the text.
    pub line: u16,
    pub reason: &'static str,
}

/// The `key = value` lines of a composition's text with their 1-based line
/// numbers; comments and empty lines are skipped.
fn settings(
    text: &str,
) -> impl Iterator<Item = Result<(u16, &str, &str), ShellConfigErrorV1>> + '_ {
    text.lines().enumerate().filter_map(|(index, raw)| {
        let line = (index + 1).min(u16::MAX as usize) as u16;
        let content = raw.split('#').next().unwrap_or("").trim();
        if content.is_empty() {
            return None;
        }
        Some(match content.split_once('=') {
            Some((key, value)) => Ok((line, key.trim(), value.trim())),
            None => Err(ShellConfigErrorV1 {
                line,
                reason: "expected `key = value`",
            }),
        })
    })
}

/// Reads a composition from its text form. Settings the text does not
/// mention keep their defaults; panels it does not list are disabled and
/// follow the listed ones. Without a `panels` line the defined custom panels
/// are shown after the default ones. Anything it cannot read is an error.
pub fn parse_shell_config(text: &str) -> Result<ShellConfigV1, ShellConfigErrorV1> {
    let mut cfg = ShellConfigV1::DEFAULT;
    // Custom panels first, so that the `panels` line can name them wherever
    // it stands in the text.
    let mut defined = 0usize;
    let mut themed = false;
    for setting in settings(text) {
        let (line, key, value) = setting?;
        let fail = |reason| ShellConfigErrorV1 { line, reason };
        if key == "theme" {
            // The preset first too, so that `theme.<token>` lines override
            // it wherever they stand.
            if themed {
                return Err(fail("the theme is given twice"));
            }
            let preset = ShellThemePresetV1::from_name(value)
                .ok_or(fail("theme is midnight, graphite, paper or contrast"))?;
            cfg.theme = preset.theme();
            themed = true;
            continue;
        }
        let Some(id) = key.strip_prefix("custom.") else {
            continue;
        };
        let panel = parse_shell_custom_panel(id, value).map_err(fail)?;
        if ShellPanelKindV1::from_name(id).is_some() {
            return Err(fail("a custom panel cannot take a built-in panel's name"));
        }
        if cfg.custom[..defined].iter().any(|p| p.id == panel.id) {
            return Err(fail("a custom panel is defined twice"));
        }
        if defined >= SHELL_CUSTOM_PANELS {
            return Err(fail("a composition defines at most 3 custom panels"));
        }
        cfg.custom[defined] = panel;
        cfg = cfg.with_panel_enabled(ShellPanelKindV1::Custom(defined as u8), true);
        defined += 1;
    }
    for setting in settings(text) {
        let (line, key, value) = setting?;
        let fail = |reason| ShellConfigErrorV1 { line, reason };
        match key {
            _ if key.starts_with("custom.") => {}
            "theme" => {}
            _ if key.starts_with("app.") => {
                let app = parse_shell_app(&key["app.".len()..], value).map_err(fail)?;
                if cfg.apps().any(|a| a.id == app.id) {
                    return Err(fail("a launch entry is defined twice"));
                }
                cfg = cfg
                    .with_app(app)
                    .ok_or(fail("a composition holds at most 8 launch entries"))?;
            }
            _ if key.starts_with("alias.") => {
                let alias = read_shell_alias(&key["alias.".len()..], value).map_err(fail)?;
                if cfg.aliases().any(|a| a.name == alias.name) {
                    return Err(fail("an alias is defined twice"));
                }
                cfg = cfg.with_alias(alias).map_err(fail)?;
            }
            _ if key.starts_with("dock.") => {
                cfg.dock.take(&key["dock.".len()..], value).map_err(fail)?;
            }
            _ if key.starts_with("theme.") => {
                let token = ShellThemeTokenV1::from_name(&key["theme.".len()..])
                    .ok_or(fail("unknown theme token"))?;
                let parsed = token.parse(value).ok_or(fail(token.expects()))?;
                let _ = token.set(&mut cfg.theme, parsed);
            }
            _ if key.starts_with("light.") => {
                let part = ShellLightPartV1::from_name(&key["light.".len()..])
                    .ok_or(fail("light parts are low, outer, high and accent"))?;
                let color = parse_shell_color(value).ok_or(fail("a color is six hex digits"))?;
                part.set(&mut cfg.light_custom, color);
            }
            "tools" => {
                let mut tools = [None; SHELL_TOOL_SLOTS];
                let mut count = 0usize;
                for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    let tool = ShellToolV1::from_name(name).ok_or(fail(
                        "tools are light, side, edit, motion, theme and palette",
                    ))?;
                    if tools[..count].contains(&Some(tool)) {
                        return Err(fail("a tool is listed twice"));
                    }
                    *tools
                        .get_mut(count)
                        .ok_or(fail("the top bar holds at most 6 tools"))? = Some(tool);
                    count += 1;
                }
                cfg.tools = tools;
            }
            "frame" => {
                cfg.frame =
                    ShellFrameV1::from_name(value).ok_or(fail("frame is auto, desk or bench"))?;
            }
            "side" => {
                cfg.side =
                    ShellSideV1::from_name(value).ok_or(fail("side is left, right or hidden"))?;
            }
            "light" => {
                cfg.light = ShellLightV1::from_name(value)
                    .ok_or(fail("light is dawn, aurora, ember, off or custom"))?;
            }
            "motion" => {
                cfg.motion = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("motion is on or off")),
                };
            }
            "mark" => {
                cfg.mark = ShellMarkV1::from_name(value)
                    .ok_or(fail("mark is horizon, shimmer or rise"))?;
            }
            "keyboard" => {
                cfg.keyboard =
                    ShellKeyboardV1::from_name(value).ok_or(fail("keyboard is us or jis"))?;
            }
            "utc_offset" => {
                cfg.utc_offset_min = parse_shell_utc_offset(value).ok_or(fail(
                    "utc_offset is +HH:MM or -HH:MM in quarters of an hour",
                ))?;
            }
            "rail" => {
                cfg.rail = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("rail is on or off")),
                };
            }
            "history" => {
                cfg.history = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("history is on or off")),
                };
            }
            "cursor" => {
                cfg.cursor = ShellCursorV1::from_name(value)
                    .ok_or(fail("cursor is bar, underline or block"))?;
            }
            "cursor_blink" => {
                cfg.cursor_blink = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("cursor_blink is on or off")),
                };
            }
            "toasts" => {
                cfg.toasts = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("toasts is on or off")),
                };
            }
            "prompt.name" => {
                cfg.prompt.name = ShellPromptTextV1::new(value).ok_or(fail(
                    "a prompt's name is up to 32 bytes, without # or control characters",
                ))?;
                if !cfg.prompt.is_valid() {
                    return Err(fail("a prompt keeps its name or its arrow"));
                }
            }
            "prompt.arrow" => {
                cfg.prompt.arrow = ShellPromptTextV1::new(value).ok_or(fail(
                    "a prompt's arrow is up to 8 bytes, without # or control characters",
                ))?;
                if !cfg.prompt.is_valid() {
                    return Err(fail("a prompt keeps its name or its arrow"));
                }
            }
            "ai.badges" | "ai.terminal" => {
                let shown = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("ai.badges and ai.terminal are on or off")),
                };
                if key == "ai.badges" {
                    cfg.ai.badges = shown;
                } else {
                    cfg.ai.terminal = shown;
                }
            }
            "prompt.status" | "prompt.time" => {
                let shown = match value {
                    "on" => true,
                    "off" => false,
                    _ => return Err(fail("prompt.status and prompt.time are on or off")),
                };
                if key == "prompt.status" {
                    cfg.prompt.status = shown;
                } else {
                    cfg.prompt.time = shown;
                }
            }
            "panes" => {
                cfg.arrangement.panes = Some(parse_shell_panes(value).map_err(fail)?);
            }
            "tabs" => {
                cfg.arrangement.tabs = parse_shell_tabs(value).map_err(fail)?;
            }
            "panels" => {
                let mut listed = [None; SHELL_PANEL_KIND_COUNT];
                let mut count = 0usize;
                for name in value.split(',').map(str::trim).filter(|n| !n.is_empty()) {
                    let kind = cfg.panel_by_name(name).ok_or(fail("unknown panel name"))?;
                    if listed[..count].contains(&Some(kind)) {
                        return Err(fail("a panel is listed twice"));
                    }
                    listed[count] = Some(kind);
                    count += 1;
                }
                // Listed panels first, in the given order; the rest keep
                // their default order behind them, disabled.
                let mut at = 0usize;
                for kind in listed.iter().flatten() {
                    cfg.panels[at] = slot(*kind, true);
                    at += 1;
                }
                for default in ShellConfigV1::DEFAULT.panels {
                    if !listed.contains(&Some(default.kind)) {
                        cfg.panels[at] = slot(default.kind, false);
                        at += 1;
                    }
                }
            }
            _ => return Err(fail("unknown setting")),
        }
    }
    Ok(cfg)
}

/// Writes the settings of the prompt that differ from the default, or all
/// of them (`every`), as lines of the composition's text.
pub fn write_shell_prompt(
    prompt: &ShellPromptV1,
    every: bool,
    out: &mut impl fmt::Write,
) -> fmt::Result {
    let default = ShellPromptV1::DEFAULT;
    if every || prompt.name != default.name {
        writeln!(out, "prompt.name = {}", prompt.name.as_str())?;
    }
    if every || prompt.arrow != default.arrow {
        writeln!(out, "prompt.arrow = {}", prompt.arrow.as_str())?;
    }
    let on = |shown: bool| if shown { "on" } else { "off" };
    if every || prompt.status != default.status {
        writeln!(out, "prompt.status = {}", on(prompt.status))?;
    }
    if every || prompt.time != default.time {
        writeln!(out, "prompt.time = {}", on(prompt.time))?;
    }
    Ok(())
}

/// Writes a composition in its text form; `parse_shell_config` reads it back
/// to the same value. A panel that is only being tried out is not in it: the
/// text has what the end of the trial puts back.
pub fn write_shell_config(cfg: &ShellConfigV1, out: &mut impl fmt::Write) -> fmt::Result {
    let cfg = &cfg.settled();
    // Written only when it says something: a build from before the desk
    // refuses the key.
    if cfg.frame != ShellConfigV1::DEFAULT.frame {
        writeln!(out, "frame = {}", cfg.frame.name())?;
    }
    writeln!(out, "side = {}", cfg.side.name())?;
    writeln!(out, "light = {}", cfg.light.name())?;
    writeln!(out, "motion = {}", if cfg.motion { "on" } else { "off" })?;
    if cfg.mark != ShellConfigV1::DEFAULT.mark {
        writeln!(out, "mark = {}", cfg.mark.name())?;
    }
    if cfg.keyboard != ShellConfigV1::DEFAULT.keyboard {
        writeln!(out, "keyboard = {}", cfg.keyboard.name())?;
    }
    if !cfg.rail {
        out.write_str("rail = off\n")?;
    }
    // Written only when it says something, as the keys below: a build
    // from before the history was kept refuses the key.
    if !cfg.history {
        out.write_str("history = off\n")?;
    }
    // So is this one: a build from before the cards refuses the key.
    if !cfg.toasts {
        out.write_str("toasts = off\n")?;
    }
    // The caret's look: written only when it is not the default, so a
    // build from before it reads the rest.
    if cfg.cursor != ShellCursorV1::Bar {
        writeln!(out, "cursor = {}", cfg.cursor.name())?;
    }
    if !cfg.cursor_blink {
        out.write_str("cursor_blink = off\n")?;
    }
    // A build from before the clock could be moved refuses a composition
    // that names the key, so it is written only when it says something.
    if cfg.utc_offset_min != ShellConfigV1::DEFAULT.utc_offset_min {
        let offset = super::format::offset(cfg.utc_offset_min);
        writeln!(out, "utc_offset = {}", offset.as_str())?;
    }
    cfg.dock.write(out)?;
    // Like the clock: written only when it says something, for a build
    // from before the prompt could be changed refuses the keys.
    write_shell_prompt(&cfg.prompt, false, out)?;
    // The same for how the external AIs are shown.
    let on = |shown: bool| if shown { "on" } else { "off" };
    if cfg.ai.badges != ShellAiV1::DEFAULT.badges {
        writeln!(out, "ai.badges = {}", on(cfg.ai.badges))?;
    }
    if cfg.ai.terminal != ShellAiV1::DEFAULT.terminal {
        writeln!(out, "ai.terminal = {}", on(cfg.ai.terminal))?;
    }
    if cfg.tools != ShellConfigV1::DEFAULT.tools {
        out.write_str("tools =")?;
        for (at, tool) in cfg.tools.iter().flatten().enumerate() {
            write!(out, "{} {}", if at == 0 { "" } else { "," }, tool.name())?;
        }
        out.write_str("\n")?;
    }
    for part in ShellLightPartV1::ALL {
        let color = part.get(&cfg.light_custom);
        if color != part.get(&DAWN_LIGHT) {
            writeln!(
                out,
                "light.{} = {}",
                part.name(),
                ShellThemeValueV1::Color(color)
            )?;
        }
    }
    if cfg.theme != ShellThemeV1::MIDNIGHT {
        writeln!(out, "theme = {}", cfg.theme.preset.name())?;
    }
    for (token, value) in cfg.theme.overrides() {
        writeln!(out, "theme.{} = {value}", token.name())?;
    }
    for panel in cfg.custom.iter().filter(|panel| panel.is_defined()) {
        write!(out, "custom.{} = ", panel.id.as_str())?;
        write_shell_custom_panel(panel, out)?;
        out.write_str("\n")?;
    }
    for app in cfg.apps() {
        write!(out, "app.{} = ", app.id.as_str())?;
        write_shell_app(app, out)?;
        out.write_str("\n")?;
    }
    for alias in cfg.aliases() {
        write!(out, "alias.{} = ", alias.name.as_str())?;
        write_shell_alias(alias, out)?;
        out.write_str("\n")?;
    }
    write_shell_arrangement(&cfg.arrangement, out)?;
    out.write_str("panels = ")?;
    let mut first = true;
    for slot in cfg.panels.iter().filter(|slot| slot.enabled) {
        if !first {
            out.write_str(", ")?;
        }
        out.write_str(cfg.panel_name(slot.kind))?;
        first = false;
    }
    out.write_str("\n")
}

/// The composition in effect and the record of how it came to be. One lock
/// holds both, so a change and its record are one step and Undo compares
/// with the composition that is really in effect.
struct Composition {
    cfg: ShellConfigV1,
    changes: ShellChangesV1,
    worked: ShellWorkedV1,
    /// The programs all of these name, and those the saved composition does.
    modules: ShellModulesV1,
    saved: alloc::vec::Vec<ShellCodeV1>,
}

impl Composition {
    /// `cfg` with every program read that is neither here nor on its way
    /// from the disk: from here on its panel runs what the file holds now.
    fn with_programs(&mut self, mut cfg: ShellConfigV1) -> ShellConfigV1 {
        let reader = *PROGRAM_READER.lock();
        for panel in &mut cfg.custom {
            if self.modules.get(panel.code).is_some() || self.saved.contains(&panel.code) {
                continue;
            }
            panel.code = ShellCodeV1::NONE;
            if !panel.program.is_empty()
                && let Some(file) = reader.and_then(|read| read(panel.program.as_str()))
            {
                // What is no module is refused where programs are loaded,
                // and the panel says so.
                let module = super::custom::shell_program_module(&file).unwrap_or(file);
                panel.code = self.modules.put(&module);
            }
        }
        cfg
    }

    fn forget_unused_programs(&mut self) {
        let Self {
            cfg,
            changes,
            worked,
            modules,
            saved,
        } = self;
        modules.retain(|code| {
            cfg.runs(code) || worked.runs(code) || changes.runs(code) || saved.contains(&code)
        });
    }
}

static CURRENT: spin::Mutex<Composition> = spin::Mutex::new(Composition {
    cfg: ShellConfigV1::DEFAULT,
    changes: ShellChangesV1::EMPTY,
    worked: ShellWorkedV1::EMPTY,
    modules: ShellModulesV1::EMPTY,
    saved: alloc::vec::Vec::new(),
});
/// Reads a program's file, given its name.
type ProgramReader = fn(&str) -> Option<alloc::vec::Vec<u8>>;
static PROGRAM_READER: spin::Mutex<Option<ProgramReader>> = spin::Mutex::new(None);
/// How the terminals stood in the saved composition put into effect last,
/// until the window manager brought them back.
static ARRANGEMENT: spin::Mutex<Option<ShellArrangementV1>> = spin::Mutex::new(None);
static GENERATION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
/// `CURRENT`'s keyboard, read at every key without copying the composition.
static KEYBOARD_JIS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// The keyboard layout of the composition in effect.
pub fn shell_keyboard() -> ShellKeyboardV1 {
    if KEYBOARD_JIS.load(core::sync::atomic::Ordering::Acquire) {
        ShellKeyboardV1::Jis
    } else {
        ShellKeyboardV1::Us
    }
}

/// Counts the times a composition was put into effect. Whoever keeps
/// something loaded for the composition (panel programs) loads it anew when
/// this moves on.
pub fn shell_config_generation() -> u64 {
    GENERATION.load(core::sync::atomic::Ordering::Acquire)
}

/// Takes how the terminals stood in a saved composition that was put into
/// effect, for the window manager to bring them back.
pub fn take_shell_arrangement() -> Option<ShellArrangementV1> {
    ARRANGEMENT.lock().take()
}

/// Save can be requested before the window manager restores the loaded panes.
pub fn shell_arrangement_to_save(
    current: impl FnOnce() -> ShellArrangementV1,
) -> ShellArrangementV1 {
    let pending = *ARRANGEMENT.lock();
    pending.unwrap_or_else(current)
}

/// The composition in effect.
pub fn shell_config() -> ShellConfigV1 {
    CURRENT.lock().cfg
}

/// History is polled by the shell loop. Read only the flag under the configuration lock.
#[cfg(target_os = "none")]
pub(crate) fn shell_history_enabled() -> bool {
    CURRENT.lock().cfg.history
}

/// The terminal caret's shape and whether it blinks, without copying the
/// whole composition.
pub fn shell_cursor() -> (ShellCursorV1, bool) {
    let current = CURRENT.lock();
    (current.cfg.cursor, current.cfg.cursor_blink)
}

/// The colors the terminal in the work area draws with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellTerminalColorsV1 {
    pub ground: ShellRgbV1,
    pub ink: ShellRgbV1,
    pub prompt: ShellRgbV1,
    pub caret: ShellRgbV1,
    /// Text being composed in the edit line.
    pub composing: ShellRgbV1,
}

/// The terminal's colors under the composition in effect.
pub fn shell_terminal_colors() -> ShellTerminalColorsV1 {
    CURRENT.lock().cfg.terminal_colors()
}

/// The colors a command block's head and fold rows are drawn with: how it
/// ended (a recorded 0, any other status, still running) and the quiet
/// words beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellBlockColorsV1 {
    pub ok: ShellRgbV1,
    pub attention: ShellRgbV1,
    pub accent: ShellRgbV1,
    pub soft: ShellRgbV1,
    pub faint: ShellRgbV1,
    /// What a difference removes.
    pub removed: ShellRgbV1,
}

/// The block colors under the composition in effect.
pub fn shell_block_colors() -> ShellBlockColorsV1 {
    let cfg = CURRENT.lock().cfg;
    ShellBlockColorsV1 {
        ok: cfg.theme.ok,
        attention: cfg.theme.attention,
        accent: cfg.accent(),
        soft: cfg.theme.ink_soft,
        faint: cfg.theme.ink_faint,
        removed: cfg.theme.brand_low,
    }
}

fn without_arrangement(mut cfg: ShellConfigV1) -> ShellConfigV1 {
    cfg.arrangement = ShellArrangementV1::NONE;
    cfg
}

/// Leaves how the terminals stood in a saved composition for the window
/// manager. Only a composition that was read does this, and only when it
/// says something: a change or an Undo in between takes nothing away that
/// was not brought back yet.
fn hand_over(cfg: &ShellConfigV1) {
    if cfg.arrangement != ShellArrangementV1::NONE {
        *ARRANGEMENT.lock() = Some(cfg.arrangement);
    }
}

/// The one place a composition takes effect. How the terminals stood is not
/// part of what is in effect: `hand_over` gives it to the window manager.
fn put_into_effect(current: &mut Composition, cfg: ShellConfigV1) {
    KEYBOARD_JIS.store(
        cfg.keyboard == ShellKeyboardV1::Jis,
        core::sync::atomic::Ordering::Release,
    );
    current.cfg = without_arrangement(cfg);
    current.forget_unused_programs();
    GENERATION.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
}

/// Puts a composition into effect; an invalid one is refused and changes
/// nothing. The next refresh lays the shell out anew. The change is recorded
/// as one the system made by itself; a surface the user acts on says which
/// it is with `apply_shell_config`.
pub fn set_shell_config(cfg: ShellConfigV1) -> bool {
    apply_shell_config(cfg, ShellChangeSourceV1::Internal, 0)
}

/// `set_shell_config` for a change that came from `source` at `at_ms`, so
/// that the record of changes can say so.
pub fn apply_shell_config(cfg: ShellConfigV1, source: ShellChangeSourceV1, at_ms: u64) -> bool {
    if !cfg.is_valid() {
        return false;
    }
    let mut current = CURRENT.lock();
    let cfg = current.with_programs(without_arrangement(cfg));
    let before = current.cfg;
    current.changes.record(&before, &cfg, source, at_ms);
    put_into_effect(&mut current, cfg);
    true
}

/// `apply_shell_config` for a panel a program of the guest asked to be shown
/// (`requests.rs`), with the program the panel runs. `from` is the
/// composition the request was decided on; nothing changes when another one
/// is in effect by now.
pub fn apply_shell_request(
    from: &ShellConfigV1,
    cfg: ShellConfigV1,
    module: &[u8],
    at_ms: u64,
) -> bool {
    {
        let mut current = CURRENT.lock();
        if current.cfg != *from || (!module.is_empty() && current.modules.put(module).is_none()) {
            return false;
        }
    }
    apply_shell_config(cfg, ShellChangeSourceV1::Program, at_ms)
}

/// `apply_shell_config` for a saved composition that was read again: how the
/// terminals stood in it is brought back too.
pub fn load_shell_config(cfg: ShellConfigV1, source: ShellChangeSourceV1, at_ms: u64) -> bool {
    let loaded = apply_shell_config(cfg, source, at_ms);
    if loaded {
        hand_over(&cfg);
    }
    loaded
}

/// `set_shell_config` for the composition the boot brought: it is where the
/// record of changes starts, not a change to take back.
pub fn set_shell_config_baseline(cfg: ShellConfigV1) -> bool {
    if !cfg.is_valid() {
        return false;
    }
    let mut current = CURRENT.lock();
    current.changes.baseline();
    let with_programs = current.with_programs(cfg);
    put_into_effect(&mut current, with_programs);
    drop(current);
    hand_over(&cfg);
    true
}

/// A change that was taken back or done again: what it was, and the
/// compositions before and after.
pub struct ShellStepV1 {
    what: ShellText,
    pub before: ShellConfigV1,
    pub after: ShellConfigV1,
}

impl ShellStepV1 {
    pub fn what(&self) -> &str {
        self.what.as_str()
    }
}

/// Takes the last recorded change of the composition back (`undo`), or does
/// the one taken back last again.
pub fn step_shell_config(undo: bool, at_ms: u64) -> Result<ShellStepV1, ShellUndoRefusedV1> {
    let mut current = CURRENT.lock();
    let before = current.cfg;
    let what = if undo {
        current.changes.undo_label()
    } else {
        current.changes.redo_label()
    };
    let what = super::format::plain(what.unwrap_or(""));
    let after = current.changes.step(&before, undo, at_ms)?;
    put_into_effect(&mut current, after);
    Ok(ShellStepV1 {
        what,
        before,
        after,
    })
}

/// Takes one sample of the custom panels of `cfg` and what their programs
/// put out, to remember the definitions that worked.
pub fn note_shell_programs(cfg: &ShellConfigV1, programs: &[ShellProgramV1; SHELL_CUSTOM_PANELS]) {
    CURRENT.lock().worked.note(&cfg.custom, programs);
}

/// Where the programs of panels are read from. Without a reader no panel
/// runs one.
pub fn set_shell_program_reader(read: ProgramReader) {
    *PROGRAM_READER.lock() = Some(read);
}

/// The program with that code, while something still names it.
pub fn shell_program(code: ShellCodeV1) -> Option<alloc::sync::Arc<[u8]>> {
    CURRENT.lock().modules.get(code)
}

/// Takes the programs that came with the saved composition, and the
/// definitions they were saved for: those worked before the last start.
pub fn take_saved_programs(modules: &[alloc::vec::Vec<u8>], before: &[ShellCustomPanelV1]) {
    let mut current = CURRENT.lock();
    for module in modules {
        let _ = current.modules.put(module);
    }
    current.worked.remember(before);
}

/// The programs the saved composition names, which reading it again asks for.
pub fn note_saved_programs(stored: &[ShellStoredV1]) {
    CURRENT.lock().saved = stored.iter().map(|stored| stored.code).collect();
}

/// What a save of `cfg` writes to a disk whose composition names `on_disk`.
pub fn shell_save_plan_now(
    cfg: &ShellConfigV1,
    on_disk: &[ShellStoredV1],
) -> Result<ShellSavePlanV1, ShellSaveRefusedV1> {
    let current = CURRENT.lock();
    super::programs::shell_save_plan(
        cfg,
        |panel| current.worked.before(panel),
        |code| current.modules.get(code),
        on_disk,
    )
}

/// The definition of a custom panel that worked before `now`.
pub fn shell_custom_before(now: &ShellCustomPanelV1) -> Option<ShellCustomPanelV1> {
    CURRENT.lock().worked.before(now)
}

/// Reads the record of changes. `read` must not change the composition.
pub fn with_shell_changes<R>(read: impl FnOnce(&ShellChangesV1) -> R) -> R {
    read(&CURRENT.lock().changes)
}

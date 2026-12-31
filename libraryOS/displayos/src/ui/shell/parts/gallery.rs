//! The parts view: every registered part in every state it has, each with
//! its sample data, a row a part. The first cell of a row is the sample to
//! try, which answers presses; the others show the part in one state each
//! and play the change into it again when the row is shown again.
//!
//! What the view shows is sample data, and it says so: no number or word
//! in it is a record of the running system.
//!
//! Like the settings view, everything here is a pure function of the
//! layout and the pointer state: a press or a key goes in and the pointer
//! state after it comes out. What needs the clock (when a sample was shown
//! again, what a press did to the sample being tried) is left as
//! `pending` and done by `shell_parts_stamped`, which the caller runs with
//! the clock when it puts the state into effect.
//!
//! A row's samples move while the row was shown again a moment ago or is
//! the chosen one; the others rest in their final look. A frame that only
//! the motion clock changed draws again just the inside of each cell that
//! moves (`redraw_moving`), never the whole view.

extern crate alloc;

use alloc::vec::Vec;

use super::super::config::ShellConfigV1;
use super::super::format::{self, ShellText};
use super::super::layout::{ShellLayoutV1, ShellRect};
use super::super::paint::{self, Rgb, Surface};
use super::super::palette::{ShellFocusV1, ShellOutcomeV1};
use super::super::pointer::{ShellHitV1, ShellPressV1, ShellUiV1, ShellViewV1};
use super::super::snapshot::ShellSnapshotV1;
use super::super::theme::ShellThemeV1;
use super::super::widgets::{self, ButtonLevel, Touch};
use super::motion::spring::Spring;
use super::{
    CHECKLIST, CONTROLS, Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1,
    ShellPartStatusV1, kit, scaled,
};

// ---- state --------------------------------------------------------------------

/// The parts view's state while it is shown (`ShellUiV1::parts`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellPartsV1 {
    /// The group shown: 0 for every part, else 1 + the group's index.
    pub group: u8,
    /// How far the list is moved up, in pixels: rows above that are out of
    /// view. A `u32`: every part of the checklist in rows is longer than a
    /// `u16` reaches.
    pub scroll: u32,
    /// The row the keyboard is on, by its place in the group's list.
    pub chosen: u16,
    /// The control of the chosen row's sample to try that the keyboard is
    /// on.
    pub control: u8,
    /// When every sample was shown again, on the motion clock.
    pub played_ms: u64,
    /// One part shown again on its own: its place among all parts, and when.
    pub row: Option<(u16, u64)>,
    /// The sample being tried, while one is.
    pub tried: Option<ShellPartsTryV1>,
    /// What waits for the clock (`shell_parts_stamped`).
    pub pending: Option<ShellPartsPendingV1>,
    /// The keyboard types into the chosen sample's control `control`
    /// (`Controls::push_text`), and what is being composed there.
    pub typing: bool,
    pub preedit: ShellPartsTextV1,
    pub kana: bool,
    /// Where the pointer is on the shell, while it is over the view
    /// (`shell_parts_pointer`), and where and when the button went down on
    /// a sample's control, while it is held and until the press is done.
    pub pointer: Option<(i16, i16)>,
    pub grab: Option<ShellPressV1>,
}

/// What the parts view does once it knows the time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPartsPendingV1 {
    /// The view opened: every sample plays from the start.
    Open,
    /// Every sample plays again.
    ReplayAll,
    /// The samples of this part (by its place among all parts) play again.
    ReplayRow(u16),
    /// A control of this part's sample to try was pressed.
    Press(u16, u8),
    /// The keyboard steps to the next control of the chosen sample.
    NextControl,
}

/// Text typed into a sample to try: at most `ShellPartsTextV1::BYTES` bytes
/// of UTF-8, cut at a character. Kept in the pointer state, so it compares
/// and copies as a value.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ShellPartsTextV1 {
    bytes: [u8; Self::BYTES],
    len: u8,
}

impl ShellPartsTextV1 {
    pub const BYTES: usize = 72;
    pub const EMPTY: Self = Self {
        bytes: [0; Self::BYTES],
        len: 0,
    };

    /// `text`, as much of it as fits whole characters.
    pub fn of(text: &str) -> Self {
        let mut out = Self::EMPTY;
        let mut end = 0;
        for (at, ch) in text.char_indices() {
            let next = at + ch.len_utf8();
            if next > Self::BYTES {
                break;
            }
            end = next;
        }
        out.bytes[..end].copy_from_slice(&text.as_bytes()[..end]);
        out.len = end as u8;
        out
    }

    /// `chars`, as many of them as fit.
    pub fn of_chars(chars: &[char]) -> Self {
        let mut out = Self::EMPTY;
        let mut end = 0;
        for ch in chars {
            let n = ch.len_utf8();
            if end + n > Self::BYTES {
                break;
            }
            ch.encode_utf8(&mut out.bytes[end..end + n]);
            end += n;
        }
        out.len = end as u8;
        out
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }

    /// How many characters it holds.
    pub fn chars(&self) -> usize {
        self.as_str().chars().count()
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Default for ShellPartsTextV1 {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl core::fmt::Debug for ShellPartsTextV1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// The sample being tried, as its part's `press` left it: the state it is
/// in and since when, a value of its own and a spring of its own. The
/// spring is kept in thousandths of the part's unit (and per second), so
/// that the state compares exactly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellPartsTryV1 {
    /// The part, by its place among all parts.
    pub part: u16,
    pub state: ShellPartStateV1,
    pub from: Option<ShellPartStateV1>,
    pub at_ms: u64,
    pub value: u16,
    pub was: u16,
    /// When `value` last changed.
    pub changed_ms: u64,
    /// What was typed into the sample, and where the caret stands in it,
    /// in characters.
    pub text: ShellPartsTextV1,
    pub caret: u8,
    /// Where the pointer went down and was let go for the press that came
    /// last, from the sample's top left; `None` when a key pressed it.
    /// `press` reads them to take a drag: from `pointer_down` to
    /// `pointer_up`.
    pub pointer_down: Option<(i16, i16)>,
    pub pointer_up: Option<(i16, i16)>,
    pub spring_from: i32,
    pub spring_speed: i32,
    pub spring_to: i32,
    pub spring_at_ms: u64,
}

impl ShellPartsTryV1 {
    /// A sample as it starts: waiting since `at_ms`.
    pub const fn start(part: u16, at_ms: u64) -> Self {
        Self {
            part,
            state: ShellPartStateV1::Idle,
            from: None,
            at_ms,
            value: 0,
            was: 0,
            changed_ms: 0,
            text: ShellPartsTextV1::EMPTY,
            caret: 0,
            pointer_down: None,
            pointer_up: None,
            spring_from: 0,
            spring_speed: 0,
            spring_to: 0,
            spring_at_ms: 0,
        }
    }

    /// In `state` from `at_ms` on, coming from the state it was in.
    pub const fn going(self, state: ShellPartStateV1, at_ms: u64) -> Self {
        Self {
            from: Some(self.state),
            state,
            at_ms,
            ..self
        }
    }

    /// With `value` changed to `value` at `at_ms`.
    pub const fn valued(self, value: u16, at_ms: u64) -> Self {
        Self {
            was: self.value,
            value,
            changed_ms: at_ms,
            ..self
        }
    }

    /// With `text` as what was typed, the caret at its end.
    pub fn with_text(self, text: &str) -> Self {
        let text = ShellPartsTextV1::of(text);
        Self {
            caret: text.as_str().chars().count().min(usize::from(u8::MAX)) as u8,
            text,
            ..self
        }
    }

    /// The sample's spring.
    pub fn spring(&self) -> Spring {
        Spring {
            from: self.spring_from as f32 / 1000.0,
            speed: self.spring_speed as f32 / 1000.0,
            to: self.spring_to as f32 / 1000.0,
            at_ms: self.spring_at_ms,
        }
    }

    /// With `spring` as its spring.
    pub fn with_spring(self, spring: Spring) -> Self {
        let milli = |v: f32| libm::roundf(v * 1000.0) as i32;
        Self {
            spring_from: milli(spring.from),
            spring_speed: milli(spring.speed),
            spring_to: milli(spring.to),
            spring_at_ms: spring.at_ms,
            ..self
        }
    }
}

/// A key the parts view takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellPartsKeyV1 {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    /// The next control of the chosen sample to try.
    Tab,
    /// Press the control the keyboard is on.
    Enter,
    /// Show the chosen part's samples again.
    Replay,
    /// Show every sample again.
    ReplayAll,
    Esc,
    /// While the keyboard types into a sample to try: a character typed,
    /// and the two keys that take one away.
    Char(char),
    Backspace,
    Delete,
}

/// `ui` with the parts view's state made when the view is shown, and
/// dropped when it is not: a view opened again starts over.
pub fn shell_parts_opened(mut ui: ShellUiV1) -> ShellUiV1 {
    if ui.view == ShellViewV1::Parts {
        if ui.parts.is_none() {
            ui.parts = Some(ShellPartsV1 {
                pending: Some(ShellPartsPendingV1::Open),
                ..ShellPartsV1::default()
            });
        }
    } else {
        ui.parts = None;
    }
    ui
}

/// True while the keyboard types into the parts view's sample to try: then
/// every character, Backspace and Delete, Japanese composed and a paste
/// go to it (`ShellPartsKeyV1::Char` and the keys after it), and Esc only
/// stops typing.
pub fn shell_parts_typing(ui: &ShellUiV1) -> bool {
    ui.view == ShellViewV1::Parts && ui.parts.is_some_and(|parts| parts.typing)
}

/// `ui` with what the input method composes for the sample being typed
/// into, not typed yet, and whether it composes Japanese. Nothing while
/// nothing is typed into.
pub fn shell_parts_composed(mut ui: ShellUiV1, preedit: &[char], kana: bool) -> ShellUiV1 {
    if let Some(mut parts) = ui.parts {
        if parts.typing {
            parts.preedit = ShellPartsTextV1::of_chars(preedit);
            parts.kana = kana;
        } else {
            parts.preedit = ShellPartsTextV1::EMPTY;
            parts.kana = false;
        }
        ui.parts = Some(parts);
    }
    ui
}

/// `ui` with the pointer at `at` on the shell (`None` once it has left the
/// view) at `now_ms` on the motion clock: a sample to try sees where it is
/// over it, and a press held on one of its controls where and when it went
/// down (`PartLook::pointer`, `PartLook::grab`). Call it when the pointer
/// moves, goes down and comes up; a press let go keeps where it went down
/// until it is done (`shell_parts_stamped`).
pub fn shell_parts_pointer(mut ui: ShellUiV1, at: Option<(i32, i32)>, now_ms: u64) -> ShellUiV1 {
    let Some(mut parts) = ui.parts else {
        return ui;
    };
    let near = |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
    // Samples use the same layout units as hit testing. Keep gestures in
    // these units from press to release, even if the view scrolls.
    let unit = |v| near(super::super::scale::to_units(v));
    parts.pointer = at.map(|(x, y)| (unit(x), unit(y)));
    let held = matches!(ui.pressed, ShellHitV1::PartsControl(..));
    let pressing = matches!(parts.pending, Some(ShellPartsPendingV1::Press(..)));
    if held && parts.grab.is_none() {
        parts.grab = parts.pointer.map(|(x, y)| ShellPressV1 {
            x,
            y,
            at_ms: now_ms,
            sea: false,
        });
    } else if !held && !pressing {
        parts.grab = None;
    }
    ui.parts = Some(parts);
    ui
}

/// `parts` without where the pointer is: what the view's region compares
/// (a pointer that only moved draws the sample under it again, cell by
/// cell, `redraw_moving`).
pub(in super::super) fn without_pointer(parts: Option<ShellPartsV1>) -> Option<ShellPartsV1> {
    parts.map(|parts| ShellPartsV1 {
        pointer: None,
        ..parts
    })
}

/// `ui` with what the parts view left pending done at `now_ms` (the motion
/// clock), in `layout` when the caller has one.
pub fn shell_parts_stamped(
    layout: Option<&ShellLayoutV1>,
    mut ui: ShellUiV1,
    now_ms: u64,
) -> ShellUiV1 {
    let Some(mut parts) = ui.parts else {
        return ui;
    };
    let Some(pending) = parts.pending.take() else {
        return ui;
    };
    let now = now_ms.max(1);
    let th = layout.map_or(ShellThemeV1::MIDNIGHT, |layout| layout.theme);
    match pending {
        ShellPartsPendingV1::Open | ShellPartsPendingV1::ReplayAll => {
            parts.played_ms = now;
            parts.row = None;
            parts.tried = None;
            stop_typing(&mut parts);
        }
        ShellPartsPendingV1::ReplayRow(index) => {
            parts.row = Some((index, now));
            if parts.tried.is_some_and(|tried| tried.part == index) {
                parts.tried = None;
            }
            stop_typing(&mut parts);
        }
        ShellPartsPendingV1::Press(index, control) => {
            if let Some(part) = super::nth(usize::from(index)) {
                // Where the pointer went down and came up, from the
                // sample's top left, when it pressed.
                let origin =
                    layout.and_then(|layout| try_origin(&layout.in_units(), &parts, index));
                let from = |at: (i16, i16)| {
                    origin.map(|(ox, oy)| {
                        let near =
                            |v: i32| v.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
                        (near(i32::from(at.0) - ox), near(i32::from(at.1) - oy))
                    })
                };
                let grab = parts.grab.take();
                let tried = ShellPartsTryV1 {
                    pointer_down: grab.and_then(|g| from((g.x, g.y))),
                    pointer_up: grab.and(parts.pointer).and_then(from),
                    ..tried_of(&parts, index)
                };
                let controls = try_controls(&th, part, &tried, now);
                // The keyboard's control stands at the last one when the
                // sample has fewer now than when it was chosen.
                let control = kept_control(control, controls.count);
                if control < controls.count
                    && let Some(next) = (part.press)(&tried, control, now)
                {
                    parts.tried = Some(ShellPartsTryV1 {
                        part: index,
                        ..next
                    });
                }
                // A press on a control that takes what is typed gives it
                // the keyboard; any other press takes it back.
                if control < controls.count && controls.takes_text(control) {
                    parts.typing = true;
                } else {
                    stop_typing(&mut parts);
                }
                // A press that leaves fewer controls keeps the keyboard on
                // one that is there.
                let after = try_controls(&th, part, &tried_of(&parts, index), now);
                parts.control = kept_control(parts.control, after.count);
            }
        }
        ShellPartsPendingV1::NextControl => {
            stop_typing(&mut parts);
            if let Some(index) = listed_at(parts.group, usize::from(parts.chosen))
                && let Some(part) = super::nth(index)
            {
                let tried = tried_of(&parts, index as u16);
                let count = try_controls(&th, part, &tried, now).count;
                parts.control = if count == 0 {
                    0
                } else {
                    (parts.control + 1) % count
                };
            }
        }
    }
    ui.parts = Some(parts);
    ui
}

/// The control the keyboard is on among `count`: `control`, or the last
/// one when there are fewer.
const fn kept_control(control: u8, count: u8) -> u8 {
    if control >= count && count > 0 {
        count - 1
    } else {
        control
    }
}

/// The keyboard no longer types into a sample: what was composed and not
/// typed is dropped.
fn stop_typing(parts: &mut ShellPartsV1) {
    parts.typing = false;
    parts.preedit = ShellPartsTextV1::EMPTY;
    parts.kana = false;
}

/// Where the sample to try of part `index` stands in the view, its top
/// left, when it is shown.
fn try_origin(layout: &ShellLayoutV1, parts: &ShellPartsV1, index: u16) -> Option<(i32, i32)> {
    rows(layout, parts)
        .into_iter()
        .find(|row| row.index == usize::from(index))?
        .cells
        .iter()
        .flatten()
        .find(|cell| cell.kind == Kind::Try)
        .map(|cell| (cell.part.x, cell.part.y))
}

/// The sample to try of part `index` as it stands: the one being tried, or
/// one that starts when the part was last shown again.
fn tried_of(parts: &ShellPartsV1, index: u16) -> ShellPartsTryV1 {
    match parts.tried {
        Some(tried) if tried.part == index => tried,
        _ => ShellPartsTryV1::start(index, row_played(parts, usize::from(index))),
    }
}

/// The controls of a part's sample to try at `now_ms`, laid out at its own
/// size.
fn try_controls(
    th: &ShellThemeV1,
    part: &PartV1,
    tried: &ShellPartsTryV1,
    now_ms: u64,
) -> Controls {
    let Some((w, h)) = (part.try_size)(th) else {
        return Controls::NONE;
    };
    let look = (part.try_look)(tried, now_ms);
    (part.controls)(th, ShellRect { x: 0, y: 0, w, h }, &look)
}

/// What a press let go on the view's own `hit` does.
pub(in super::super) fn released(
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    hit: ShellHitV1,
) -> ShellOutcomeV1 {
    let Some(mut parts) = ui.parts else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let place = |index: u16| listed(parts.group).position(|at| at == usize::from(index));
    match hit {
        ShellHitV1::PartsTab(group) if usize::from(group) <= ShellPartGroupV1::ALL.len() => {
            parts.group = group;
            parts.scroll = 0;
            parts.chosen = 0;
            parts.control = 0;
        }
        ShellHitV1::PartsReplay => parts.pending = Some(ShellPartsPendingV1::ReplayAll),
        ShellHitV1::PartsCell(index, cell) => {
            let moved = place(index).is_some_and(|at| at != usize::from(parts.chosen));
            if let Some(at) = place(index) {
                if moved {
                    parts.control = 0;
                }
                parts.chosen = at as u16;
            }
            // A cell shows its part again; so does a part newly chosen.
            if cell != u8::MAX || moved {
                parts.pending = Some(ShellPartsPendingV1::ReplayRow(index));
            }
        }
        ShellHitV1::PartsControl(index, control) => {
            if let Some(at) = place(index) {
                parts.chosen = at as u16;
            }
            parts.control = control;
            parts.pending = Some(ShellPartsPendingV1::Press(index, control));
        }
        _ => {}
    }
    ui.parts = Some(parts);
    ShellOutcomeV1::of(cfg, ui)
}

/// What a key does in the parts view.
pub fn shell_parts_key(
    layout: &ShellLayoutV1,
    cfg: ShellConfigV1,
    mut ui: ShellUiV1,
    key: ShellPartsKeyV1,
) -> ShellOutcomeV1 {
    let Some(mut parts) = ui.parts else {
        return ShellOutcomeV1::of(cfg, ui);
    };
    let layout = &layout.in_units();
    let last = listed_count(parts.group).saturating_sub(1) as u16;
    let groups = ShellPartGroupV1::ALL.len() as u8 + 1;
    let page = (frame(layout).body.h * 4 / 5).max(1);
    let chose = |parts: &mut ShellPartsV1, at: u16| {
        if at != parts.chosen {
            parts.control = 0;
        }
        parts.chosen = at.min(last);
    };
    let at = parts.chosen;
    if parts.typing {
        // What is typed goes into the chosen sample: the shell's own rules
        // of a line of text (`shell_text_edited`).
        use super::super::settings::ShellSettingsKeyV1 as Edit;
        let edit = match key {
            ShellPartsKeyV1::Char(ch) => Some(Edit::Char(ch)),
            ShellPartsKeyV1::Backspace => Some(Edit::Backspace),
            ShellPartsKeyV1::Delete => Some(Edit::Delete),
            ShellPartsKeyV1::Left => Some(Edit::Left),
            ShellPartsKeyV1::Right => Some(Edit::Right),
            ShellPartsKeyV1::Home => Some(Edit::Home),
            ShellPartsKeyV1::End => Some(Edit::End),
            _ => None,
        };
        match (edit, listed_at(parts.group, usize::from(at))) {
            (Some(edit), Some(index)) => {
                let tried = tried_of(&parts, index as u16);
                if let Some((text, caret)) = super::super::settings::shell_text_edited(
                    tried.text.as_str(),
                    usize::from(tried.caret),
                    edit,
                ) && text.len() <= ShellPartsTextV1::BYTES
                {
                    parts.tried = Some(ShellPartsTryV1 {
                        text: ShellPartsTextV1::of(&text),
                        caret: caret.min(usize::from(u8::MAX)) as u8,
                        ..tried
                    });
                }
                ui.parts = Some(parts);
                return ShellOutcomeV1::of(cfg, ui);
            }
            (Some(_), None) => stop_typing(&mut parts),
            // Esc stops typing and stays in the view; Enter presses the
            // control typed into, which says whether typing goes on.
            (None, _) if key == ShellPartsKeyV1::Esc => {
                stop_typing(&mut parts);
                ui.parts = Some(parts);
                return ShellOutcomeV1::of(cfg, ui);
            }
            (None, _) if key == ShellPartsKeyV1::Enter => {}
            // Any other key stops typing and does what it does.
            (None, _) => stop_typing(&mut parts),
        }
    }
    match key {
        ShellPartsKeyV1::Up => chose(&mut parts, at.saturating_sub(1)),
        ShellPartsKeyV1::Down => chose(&mut parts, at.saturating_add(1)),
        ShellPartsKeyV1::Home => chose(&mut parts, 0),
        ShellPartsKeyV1::End => chose(&mut parts, last),
        ShellPartsKeyV1::PageUp | ShellPartsKeyV1::PageDown => {
            // A page of the list: the row at the top of what comes into
            // view is the chosen one.
            let by = if key == ShellPartsKeyV1::PageUp {
                -page
            } else {
                page
            };
            parts.scroll = clamped_scroll(
                layout,
                &parts,
                parts.scroll.min(i32::MAX as u32) as i32 + by,
            );
            let top = top_row(layout, &parts);
            chose(&mut parts, top);
            if parts.chosen != at
                && let Some(index) = listed_at(parts.group, usize::from(parts.chosen))
            {
                parts.pending = Some(ShellPartsPendingV1::ReplayRow(index as u16));
            }
            ui.parts = Some(parts);
            return ShellOutcomeV1::of(cfg, ui);
        }
        ShellPartsKeyV1::Left | ShellPartsKeyV1::Right => {
            let step = if key == ShellPartsKeyV1::Left {
                groups - 1
            } else {
                1
            };
            parts.group = (parts.group + step) % groups;
            parts.scroll = 0;
            parts.chosen = 0;
            parts.control = 0;
        }
        ShellPartsKeyV1::Tab => parts.pending = Some(ShellPartsPendingV1::NextControl),
        ShellPartsKeyV1::Enter => {
            if let Some(index) = listed_at(parts.group, usize::from(parts.chosen)) {
                parts.pending = Some(ShellPartsPendingV1::Press(index as u16, parts.control));
            }
        }
        ShellPartsKeyV1::Replay => {
            if let Some(index) = listed_at(parts.group, usize::from(parts.chosen)) {
                parts.pending = Some(ShellPartsPendingV1::ReplayRow(index as u16));
            }
        }
        ShellPartsKeyV1::ReplayAll => parts.pending = Some(ShellPartsPendingV1::ReplayAll),
        ShellPartsKeyV1::Esc => {
            ui.view = ui.stage();
            ui.parts = None;
            return ShellOutcomeV1 {
                focus: Some(ShellFocusV1::Terminal),
                ..ShellOutcomeV1::of(cfg, ui)
            };
        }
        // Without a sample typed into, these keys are not the view's.
        ShellPartsKeyV1::Char(_) | ShellPartsKeyV1::Backspace | ShellPartsKeyV1::Delete => {}
    }
    // A part newly chosen shows its samples again.
    if parts.chosen != at
        && parts.pending.is_none()
        && let Some(index) = listed_at(parts.group, usize::from(parts.chosen))
    {
        parts.pending = Some(ShellPartsPendingV1::ReplayRow(index as u16));
    }
    parts.scroll = fitted_scroll(layout, &parts);
    ui.parts = Some(parts);
    ShellOutcomeV1::of(cfg, ui)
}

/// `ui` with the parts view's rows moved by the wheel: `lines` up (more
/// than zero) or down.
pub fn shell_parts_wheel(layout: &ShellLayoutV1, mut ui: ShellUiV1, lines: i32) -> ShellUiV1 {
    if let Some(mut parts) = ui.parts {
        let layout = &layout.in_units();
        let step = scaled(&layout.theme, WHEEL_STEP);
        parts.scroll = clamped_scroll(
            layout,
            &parts,
            parts.scroll.min(i32::MAX as u32) as i32 - lines * step,
        );
        ui.parts = Some(parts);
    }
    ui
}

/// How far a line of the wheel moves the list.
const WHEEL_STEP: i32 = 48;

/// `scroll` kept between the top of the list and the place where its end
/// meets the bottom of the view.
fn clamped_scroll(layout: &ShellLayoutV1, parts: &ShellPartsV1, scroll: i32) -> u32 {
    let body = frame(layout).body;
    let (_, total) = content(layout, parts);
    scroll.clamp(0, (total - body.h).max(0)) as u32
}

/// The scroll that shows the chosen row: as it was when the row is in view
/// whole; else the row's top at the top, or its bottom at the bottom, as
/// far as it fits.
fn fitted_scroll(layout: &ShellLayoutV1, parts: &ShellPartsV1) -> u32 {
    let body = frame(layout).body;
    let (spans, _) = content(layout, parts);
    let Some(&(top, bottom)) = spans.get(usize::from(parts.chosen)) else {
        return clamped_scroll(layout, parts, parts.scroll.min(i32::MAX as u32) as i32);
    };
    let scroll = parts.scroll.min(i32::MAX as u32) as i32;
    let fitted = if top < scroll {
        top
    } else if bottom > scroll + body.h {
        top.min(bottom - body.h)
    } else {
        scroll
    };
    clamped_scroll(layout, parts, fitted)
}

/// The row whose top is the first in view: where a page of the list
/// starts.
fn top_row(layout: &ShellLayoutV1, parts: &ShellPartsV1) -> u16 {
    let (spans, _) = content(layout, parts);
    let scroll = parts.scroll.min(i32::MAX as u32) as i32;
    spans
        .iter()
        .position(|(top, _)| *top >= scroll)
        .unwrap_or(spans.len().saturating_sub(1)) as u16
}

// ---- the list -----------------------------------------------------------------

/// The parts a group shows, by their place among all parts.
fn listed(group: u8) -> impl Iterator<Item = usize> {
    super::all()
        .enumerate()
        .filter(move |(_, part)| group == 0 || part.group.index() + 1 == usize::from(group))
        .map(|(at, _)| at)
}

fn listed_count(group: u8) -> usize {
    listed(group).count()
}

fn listed_at(group: u8, at: usize) -> Option<usize> {
    listed(group).nth(at)
}

/// How many parts of the checklist are made, of `group` or of all.
fn made(group: Option<ShellPartGroupV1>) -> (usize, usize) {
    let listed = CHECKLIST
        .iter()
        .filter(|(_, g)| group.is_none_or(|group| *g == group))
        .count();
    let made = super::all()
        .filter(|part| group.is_none_or(|group| part.group == group))
        .filter(|part| CHECKLIST.iter().any(|(id, _)| *id == part.id))
        .count();
    (made, listed)
}

// ---- geometry -------------------------------------------------------------------

const PAD: i32 = 22;
const TITLE_CY: i32 = 34;
const TABS_Y: i32 = 58;
const TABS_H: i32 = 30;
const BODY_GAP: i32 = 12;
const FOOT_H: i32 = 34;
const BUTTON_H: i32 = 28;
const LABEL_W: i32 = 196;
const LABEL_H: i32 = 120;
/// How high the label is when it stands above the cells.
const LABEL_ABOVE_H: i32 = 46;
const STAGE_PAD: i32 = 12;
const STAGE_RADIUS: i32 = 7;
/// How far inside its stage a cell is drawn again on its own: inside the
/// rounded corners and the outline, where the stage is one color.
const STAGE_INSET: i32 = 4;
const CAPTION_H: i32 = 22;
const CELL_GAP: i32 = 10;
const ROW_PAD: i32 = 10;
const ROW_GAP: i32 = 6;
/// Most cells a row has: the sample to try and one a state.
const CELLS: usize = 1 + ShellPartStateV1::ALL.len();

struct Frame {
    title_cy: i32,
    replay: ShellRect,
    tabs: ShellRect,
    body: ShellRect,
    foot: ShellRect,
}

fn frame(layout: &ShellLayoutV1) -> Frame {
    let th = layout.theme;
    let main = layout.main;
    let pad = scaled(&th, PAD);
    let title_cy = main.y + scaled(&th, TITLE_CY);
    let bw = widgets::button_width(&th, "もう一度");
    let bh = scaled(&th, BUTTON_H);
    let foot_h = scaled(&th, FOOT_H);
    let tabs = ShellRect {
        x: main.x + pad,
        y: main.y + scaled(&th, TABS_Y),
        w: (main.w - pad * 2).max(0),
        h: scaled(&th, TABS_H),
    };
    let body_y = tabs.bottom() + scaled(&th, BODY_GAP);
    let foot = ShellRect {
        x: main.x + pad,
        y: main.bottom() - foot_h,
        w: (main.w - pad * 2).max(0),
        h: foot_h,
    };
    Frame {
        title_cy,
        replay: ShellRect {
            x: main.right() - pad - bw,
            y: title_cy - bh / 2,
            w: bw,
            h: bh,
        },
        tabs,
        body: ShellRect {
            x: main.x + pad / 2,
            y: body_y,
            w: (main.w - pad).max(0),
            h: (foot.y - body_y).max(0),
        },
        foot,
    }
}

/// What a cell shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The sample to try.
    Try,
    /// The part in one state.
    State(ShellPartStateV1),
}

#[derive(Clone, Copy, Debug)]
struct Cell {
    kind: Kind,
    /// The cell's ground, with its caption under it.
    stage: ShellRect,
    /// Where the part is drawn.
    part: ShellRect,
}

impl Cell {
    /// The inside of the stage, where it is one color: what is drawn again
    /// when only the part moved.
    fn inner(&self, th: &ShellThemeV1) -> ShellRect {
        kit::grown(self.stage, -scaled(th, STAGE_INSET))
    }
}

struct Row {
    /// The part, by its place among all parts.
    index: usize,
    /// Its place in the group's list.
    at: usize,
    rect: ShellRect,
    /// Where the part's name, its name in the checklist and its role are
    /// written: left of the cells, or above them when the cells take the
    /// whole width.
    label: ShellRect,
    cells: [Option<Cell>; CELLS],
    /// The row lies wholly inside the body.
    whole: bool,
}

/// Where each row of the group's list lies from the top of the list, top
/// and bottom, and how tall the list is with the room between the rows.
fn content(layout: &ShellLayoutV1, parts: &ShellPartsV1) -> (Vec<(i32, i32)>, i32) {
    let th = layout.theme;
    let body = frame(layout).body;
    let gap = scaled(&th, ROW_GAP);
    let mut spans = Vec::new();
    let mut y = 0;
    for (at, index) in listed(parts.group).enumerate() {
        let Some(part) = super::nth(index) else {
            break;
        };
        let row = place(&th, part, index, at, body, y);
        spans.push((y, row.rect.bottom()));
        y = row.rect.bottom() + gap;
    }
    (spans, (y - gap).max(0))
}

/// The rows of the list in view, moved up by `parts.scroll`: those that
/// show at least a part of themselves in the body. Of a row cut by the
/// body's edge, only what fits whole is drawn.
fn rows(layout: &ShellLayoutV1, parts: &ShellPartsV1) -> Vec<Row> {
    let th = layout.theme;
    let body = frame(layout).body;
    let gap = scaled(&th, ROW_GAP);
    let mut out = Vec::new();
    let mut y = body.y - parts.scroll.min(i32::MAX as u32) as i32;
    for (at, index) in listed(parts.group).enumerate() {
        if y >= body.bottom() {
            break;
        }
        let Some(part) = super::nth(index) else {
            break;
        };
        let row = place(&th, part, index, at, body, y);
        y = row.rect.bottom() + gap;
        if row.rect.bottom() > body.y {
            out.push(row);
        }
    }
    out
}

/// Where the row of `part` and its cells lie, its top at `y` in `body`.
fn place(
    th: &ShellThemeV1,
    part: &PartV1,
    index: usize,
    at: usize,
    body: ShellRect,
    y: i32,
) -> Row {
    let pad = scaled(th, ROW_PAD);
    let beside = body.x + scaled(th, LABEL_W);
    // Beside the label while the cells take one line there; above them,
    // over the whole width, when they would take more.
    let (cells, lines) = place_cells(th, part, beside, y + pad, body.right() - pad);
    let (label, cells, h) = if lines > 1 {
        let above = scaled(th, LABEL_ABOVE_H);
        let (cells, _) = place_cells(th, part, body.x + pad, y + pad + above, body.right() - pad);
        let bottom = cells_bottom(th, &cells).max(y + pad + above);
        (
            ShellRect {
                x: body.x + pad,
                y: y + pad,
                w: body.w - pad * 2,
                h: above,
            },
            cells,
            bottom + pad - y,
        )
    } else {
        let bottom = cells_bottom(th, &cells);
        (
            ShellRect {
                x: body.x + pad,
                y: y + pad,
                w: scaled(th, LABEL_W) - pad * 2,
                h: scaled(th, LABEL_H) - pad * 2,
            },
            cells,
            (bottom + pad - y).max(scaled(th, LABEL_H)),
        )
    };
    let rect = ShellRect {
        x: body.x,
        y,
        w: body.w,
        h,
    };
    Row {
        index,
        at,
        rect,
        label,
        cells,
        whole: rect.y >= body.y && rect.bottom() <= body.bottom(),
    }
}

/// The cells of `part` from `left` to `right`, their first line's top at
/// `top`, and how many lines they take.
fn place_cells(
    th: &ShellThemeV1,
    part: &PartV1,
    left: i32,
    top: i32,
    right: i32,
) -> ([Option<Cell>; CELLS], usize) {
    let gap = scaled(th, CELL_GAP);
    let stage_pad = scaled(th, STAGE_PAD);
    let caption = scaled(th, CAPTION_H);
    let caption_style = th.text(super::super::theme::SHELL_TEXT_NOTE, [0; 3]);
    let (mut x, mut top, mut line, mut lines) = (left, top, 0, 1);
    let mut cells = [None; CELLS];
    let try_size = (part.try_size)(th);
    let kinds = try_size.map(|size| (Kind::Try, size)).into_iter().chain(
        part.states
            .iter()
            .map(|state| (Kind::State(*state), (part.size)(th))),
    );
    for (n, (kind, (pw, ph))) in kinds.take(CELLS).enumerate() {
        let words = paint::measure(caption_of(kind, part, th), caption_style) + 8;
        let sw = (pw + stage_pad * 2).max(words);
        let sh = ph + stage_pad * 2;
        if x > left && x + sw > right {
            x = left;
            top += line + gap;
            line = 0;
            lines += 1;
        }
        let stage = ShellRect {
            x,
            y: top,
            w: sw,
            h: sh,
        };
        cells[n] = Some(Cell {
            kind,
            stage,
            part: ShellRect {
                x: x + (sw - pw) / 2,
                y: top + stage_pad,
                w: pw,
                h: ph,
            },
        });
        x += sw + gap;
        line = line.max(sh + caption);
    }
    (cells, lines)
}

/// Where the last line of `cells` ends, its captions included.
fn cells_bottom(th: &ShellThemeV1, cells: &[Option<Cell>; CELLS]) -> i32 {
    cells
        .iter()
        .flatten()
        .map(|cell| cell.stage.bottom() + scaled(th, CAPTION_H))
        .max()
        .unwrap_or(0)
}

/// What is written under a cell.
fn caption_of(kind: Kind, part: &PartV1, th: &ShellThemeV1) -> &'static str {
    match kind {
        Kind::Try if try_controls(th, part, &ShellPartsTryV1::start(0, 0), 0).count > 0 => {
            "試す（押せます）"
        }
        Kind::Try => "通しで見る",
        Kind::State(state) => state.title(),
    }
}

/// The color of a cell's ground: between the view's ground and a card's,
/// so a part's own card stands out from it.
fn stage_ground(th: &ShellThemeV1) -> Rgb {
    paint::mix(th.tile, th.card, 0.55)
}

// ---- looks --------------------------------------------------------------------

/// When the samples of part `index` were last shown again: what its
/// state cells play from. Trying the sample does not show them again.
fn row_played(parts: &ShellPartsV1, index: usize) -> u64 {
    let mut at = parts.played_ms;
    if let Some((row, when)) = parts.row
        && usize::from(row) == index
    {
        at = at.max(when);
    }
    at
}

/// When the sample to try of part `index` was last shown again or touched.
fn played_at(parts: &ShellPartsV1, index: usize) -> u64 {
    let mut at = row_played(parts, index);
    if let Some(tried) = parts.tried
        && usize::from(tried.part) == index
    {
        at = at.max(tried.at_ms).max(tried.changed_ms);
    }
    at
}

/// True while a cell of a row moves at `anim_ms`: the row is the chosen
/// one, or the cell's samples were shown again (or, for the sample to try,
/// touched) less than its part's `play_ms` ago. Nothing moves with motion
/// off.
fn lively(parts: &ShellPartsV1, row: &Row, cell: &Cell, part: &PartV1, anim_ms: u64) -> bool {
    let at = match cell.kind {
        Kind::Try => played_at(parts, row.index),
        _ => row_played(parts, row.index),
    };
    anim_ms != 0
        && (row.at == usize::from(parts.chosen) || anim_ms.saturating_sub(at) < part.play_ms)
}

/// How a cell's part looks at `anim_ms`.
fn look(
    th: &ShellThemeV1,
    snap: &ShellSnapshotV1,
    parts: &ShellPartsV1,
    row: &Row,
    cell: &Cell,
    part: &PartV1,
    live: Rgb,
    anim_ms: u64,
) -> PartLook {
    let now = if lively(parts, row, cell, part, anim_ms) {
        anim_ms
    } else {
        0
    };
    let mut look = match cell.kind {
        Kind::Try => {
            let tried = tried_of(parts, row.index as u16);
            let mut look = (part.try_look)(&tried, now);
            // What was typed is the view's to keep: every sample sees it.
            look.text = tried.text;
            look.caret = tried.caret;
            // Where the pointer is over the sample, or holds a press that
            // went down on it.
            let held = matches!(snap.ui.pressed,
                ShellHitV1::PartsControl(at, _) if usize::from(at) == row.index);
            let (ox, oy) = (cell.part.x, cell.part.y);
            if let Some((x, y)) = parts.pointer.map(|(x, y)| (i32::from(x), i32::from(y)))
                && (held || cell.part.contains(x, y))
            {
                look.pointer = Some((x - ox, y - oy));
            }
            if held && let Some(grab) = parts.grab {
                look.grab = Some((i32::from(grab.x) - ox, i32::from(grab.y) - oy));
                look.grab_ms = grab.at_ms;
            }
            if row.at == usize::from(parts.chosen) {
                look.focus = Some(parts.control);
                look.typing = parts.typing;
                look.preedit = parts.preedit;
                look.kana = parts.kana;
            }
            for control in 0..CONTROLS as u8 {
                let touch = snap
                    .ui
                    .touch(ShellHitV1::PartsControl(row.index as u16, control));
                if touch != Touch::Rest {
                    look.touch = Some((control, touch));
                }
            }
            look
        }
        Kind::State(state) => {
            let mut look = PartLook::at_rest(state, [0; 3], [0; 3]);
            look.from = state.before();
            look.since_ms = super::since(row_played(parts, row.index), now);
            look.clock_ms = now;
            look
        }
    };
    if now == 0 {
        look.since_ms = REST;
        look.clock_ms = 0;
    }
    look.ground = stage_ground(th);
    look.live = live;
    look
}

// ---- drawing --------------------------------------------------------------------

/// Draws the parts view in the work area.
pub(in super::super) fn draw(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    live: Rgb,
) {
    let th = surface.th;
    let parts = snap.ui.parts.unwrap_or_default();
    let f = frame(layout);
    let main = layout.main;
    let pad = scaled(&th, PAD);
    // The title, and that what follows is sample data.
    let title_w = paint::text(
        surface,
        main.x + pad,
        th.text_top(f.title_cy, 18),
        th.text(18, th.ink).semibold(),
        "部品の一覧",
        main.w / 3,
    );
    let (done, listed) = made(None);
    let count = format::text(format_args!("項目表 {listed} 件のうち {done} 件"));
    let count_style = th.text(12, th.ink_soft);
    let count_w = paint::measure(count.as_str(), count_style);
    let count_x = f.replay.x - scaled(&th, 14) - count_w;
    let _ = paint::text(
        surface,
        count_x,
        th.text_top(f.title_cy, 12),
        count_style,
        count.as_str(),
        count_w + 1,
    );
    let note_x = main.x + pad + title_w + scaled(&th, 14);
    let _ = paint::text(
        surface,
        note_x,
        th.text_top(f.title_cy + 1, 12),
        th.text(12, th.ink_faint),
        "見本のデータです。数と文言は例で、実際の記録ではありません",
        (count_x - scaled(&th, 16) - note_x).max(0),
    );
    let replay = snap.ui.touch(ShellHitV1::PartsReplay);
    widgets::button(
        surface,
        f.replay,
        "もう一度",
        ButtonLevel::Normal,
        widgets::touch_amount(replay, None, false),
        replay == Touch::Pressed,
    );
    // The groups, each with how many of its parts are made.
    let labels = tab_labels();
    let refs: Vec<&str> = labels.iter().map(|label| label.as_str()).collect();
    let _ = widgets::tabs(surface, f.tabs, &refs, usize::from(parts.group), None, live);
    // The rows.
    let shown = rows(layout, &parts);
    if shown.is_empty() {
        let cy = f.body.y + scaled(&th, 40);
        let _ = paint::text(
            surface,
            f.body.x + pad / 2,
            th.text_top(cy, 13),
            th.text(13, th.ink_soft),
            "この組の部品はまだありません",
            f.body.w - pad,
        );
        let _ = paint::text(
            surface,
            f.body.x + pad / 2,
            th.text_top(cy + scaled(&th, 22), 11),
            th.text(11, th.ink_faint),
            "作るものと入れないものは PARTS.md の表にあります",
            f.body.w - pad,
        );
    }
    for row in &shown {
        draw_row(surface, layout, snap, &parts, row, f.body, live);
    }
    // Where the chosen part stands in the list, and the keys.
    let count = listed_count(parts.group);
    let place_w = if count > 0 {
        let place = format::text(format_args!(
            "{count} 件のうち {} 件目",
            usize::from(parts.chosen).min(count - 1) + 1
        ));
        let style = th.text(11, th.ink_faint);
        paint::text_right(
            surface,
            f.foot.right(),
            th.text_top(f.foot.y + f.foot.h / 2, 11),
            style,
            place.as_str(),
            f.foot.w / 3,
        )
    } else {
        0
    };
    draw_keys(
        surface,
        ShellRect {
            w: f.foot.w - place_w - scaled(&th, 16),
            ..f.foot
        },
    );
}

/// The tabs' labels: every part, then each group, with how many are made.
fn tab_labels() -> Vec<ShellText> {
    let (done, listed) = made(None);
    let mut out = Vec::with_capacity(ShellPartGroupV1::ALL.len() + 1);
    out.push(format::text(format_args!("すべて {done}/{listed}")));
    for group in ShellPartGroupV1::ALL {
        let (done, listed) = made(Some(group));
        out.push(format::text(format_args!(
            "{} {done}/{listed}",
            group.title()
        )));
    }
    out
}

fn draw_row(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    parts: &ShellPartsV1,
    row: &Row,
    body: ShellRect,
    live: Rgb,
) {
    let th = surface.th;
    let Some(part) = super::nth(row.index) else {
        return;
    };
    let chosen = row.at == usize::from(parts.chosen);
    let visible = kit::intersect(row.rect, body);
    if chosen {
        widgets::chosen_row(surface, visible, live, Touch::Rest);
    } else {
        let touch = snap
            .ui
            .touch(ShellHitV1::PartsCell(row.index as u16, u8::MAX));
        if touch != Touch::Rest {
            paint::fill_round_rect(surface, visible, 6, th.line, touch.wash() / 2);
        }
    }
    // What the part is: its name, its name in the checklist, how far it is
    // and what it does on Dawn. Only the lines that lie whole in the body
    // are drawn.
    let label = row.label;
    let fits = |y: i32, h: i32| y >= body.y && y + h <= body.bottom().min(row.rect.bottom());
    let (x, w) = (label.x + scaled(&th, 4), label.w - scaled(&th, 4));
    let mut y = label.y + scaled(&th, 2);
    let name = th.text(13, th.ink).semibold();
    let id_style = kit::digits(th.text(11, th.ink_faint));
    let (status, color) = match part.status {
        ShellPartStatusV1::Done => ("完了", th.ok),
        ShellPartStatusV1::Making => ("作成中", th.attention),
    };
    let above = label.w > scaled(&th, LABEL_W);
    let status_line = |surface: &mut Surface<'_>, x: i32, y: i32, w: i32| {
        let id_w = paint::text(surface, x, y, id_style, part.id, w);
        let _ = paint::text(
            surface,
            x + id_w + scaled(&th, 8),
            y,
            th.text(11, color),
            status,
            (w - id_w - scaled(&th, 8)).max(0),
        );
    };
    if above {
        // One line of the name and the checklist's name, then the role.
        if fits(y, kit::line_h(name)) {
            let name_w = paint::text(surface, x, y, name, part.name, w / 2);
            let id_y = y + (kit::line_h(name) - kit::line_h(id_style)) / 2;
            status_line(surface, x + name_w + scaled(&th, 12), id_y, w / 2);
        }
        y += kit::line_h(name) + scaled(&th, 3);
    } else {
        if fits(y, kit::line_h(name)) {
            let _ = paint::text(surface, x, y, name, part.name, w);
        }
        y += kit::line_h(name) + scaled(&th, 2);
        if fits(y, kit::line_h(id_style)) {
            status_line(surface, x, y, w);
        }
        y += kit::line_h(id_style) + scaled(&th, 6);
    }
    let role = th.text(11, th.ink_soft);
    let mut lines = [""; 4];
    let n = kit::wrap(part.role, role, w, &mut lines[..if above { 2 } else { 4 }]);
    for line in &lines[..n] {
        if fits(y, kit::line_h(role)) {
            let _ = paint::text(surface, x, y, role, line, w);
        }
        y += kit::line_h(role);
    }
    for cell in row.cells.iter().flatten() {
        if shown(&th, cell, body) {
            draw_cell(surface, layout, snap, parts, row, cell, part, live);
        }
    }
}

fn draw_cell(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    parts: &ShellPartsV1,
    row: &Row,
    cell: &Cell,
    part: &PartV1,
    live: Rgb,
) {
    let th = surface.th;
    let ground = stage_ground(&th);
    let radius = scaled(&th, STAGE_RADIUS);
    paint::fill_round_rect(surface, cell.stage, radius, ground, 255);
    let (edge, strength) = if cell.kind == Kind::Try {
        (live, 110)
    } else {
        (th.line, th.line_alpha.max(26))
    };
    paint::stroke_round_rect(surface, cell.stage, radius, edge, strength);
    let caption = caption_of(cell.kind, part, &th);
    let _ = paint::text(
        surface,
        cell.stage.x + scaled(&th, 2),
        cell.stage.bottom() + scaled(&th, 4),
        th.text(
            11,
            if cell.kind == Kind::Try {
                th.ink_soft
            } else {
                th.ink_faint
            },
        ),
        caption,
        cell.stage.w,
    );
    draw_inside(
        surface,
        layout,
        snap,
        parts,
        row,
        cell,
        part,
        live,
        snap.anim_ms,
    );
}

/// The part of a cell and the keyboard's ring round its control: what lies
/// inside the stage's inner rectangle.
fn draw_inside(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    parts: &ShellPartsV1,
    row: &Row,
    cell: &Cell,
    part: &PartV1,
    live: Rgb,
    anim_ms: u64,
) {
    let th = layout.theme;
    let look = look(&th, snap, parts, row, cell, part, live, anim_ms);
    kit::inside(surface, cell.part, |surface, r| {
        (part.draw)(surface, r, &look)
    });
    if cell.kind == Kind::Try && row.at == usize::from(parts.chosen) {
        let controls = (part.controls)(&th, cell.part, &look);
        // A part that draws where the keyboard is itself gets no ring.
        if controls.count > 0 && !controls.own_focus {
            let at = usize::from(kept_control(parts.control, controls.count));
            let ring = kit::intersect(kit::grown(controls.rects[at], 3), cell.inner(&th));
            paint::stroke_round_rect(surface, ring, widgets::BUTTON_RADIUS + 3, live, 230);
        }
    }
}

fn draw_keys(surface: &mut Surface<'_>, foot: ShellRect) {
    let th = surface.th;
    let cy = foot.y + foot.h / 2;
    let mut x = foot.x;
    for (cap, what) in [
        ("↑↓", "部品"),
        ("←→", "組"),
        ("Tab", "ボタン"),
        ("Enter", "押す"),
        ("Space", "もう一度"),
        ("R", "すべてもう一度"),
        ("Esc", "端末へ"),
    ] {
        let cap_w = widgets::key_cap_width(surface, cap);
        let words = th.text(11, th.ink_faint);
        let words_w = paint::measure(what, words);
        if x + cap_w + 6 + words_w > foot.right() {
            break;
        }
        let _ = widgets::key_cap(surface, x + cap_w, cy, cap);
        let _ = paint::text(
            surface,
            x + cap_w + 6,
            th.text_top(cy, 11),
            words,
            what,
            words_w + 1,
        );
        x += cap_w + 6 + words_w + scaled(&th, 16);
    }
}

// ---- motion ---------------------------------------------------------------------

/// True while a part the view shows moves at `snap.anim_ms`: the view is
/// drawn every frame only while this holds.
pub(in super::super) fn moving_at(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> bool {
    let Some(parts) = snap.ui.parts else {
        return false;
    };
    if layout.view != ShellViewV1::Parts || snap.anim_ms == 0 {
        return false;
    }
    let layout = &layout.in_units();
    let th = layout.theme;
    let body = frame(layout).body;
    let ahead = snap.anim_ms.saturating_add(LOOK_AHEAD_MS);
    rows(layout, &parts).iter().any(|row| {
        super::nth(row.index).is_some_and(|part| {
            row.cells.iter().flatten().any(|cell| {
                let moves = |anim_ms: u64| {
                    (part.moving)(&look(
                        &th,
                        snap,
                        &parts,
                        row,
                        cell,
                        part,
                        layout.accent,
                        anim_ms,
                    ))
                };
                shown(&th, cell, body)
                    && (moves(snap.anim_ms)
                        || moves(ahead)
                        || moves(snap.anim_ms.saturating_sub(SETTLE_MS).max(1)))
            })
        })
    })
}

/// How far ahead the view looks for a part that is about to move: longer
/// than the shell waits between frames while nothing moves, so a change a
/// sample makes by itself at a time of its own is drawn on time. A sample
/// waiting for such a change need not say it moves while it waits; it says
/// so from the change on, for at least this long (`PartV1::moving`).
pub(super) const LOOK_AHEAD_MS: u64 = super::super::stage::SHELL_STAGE_AMBIENT_MS + 64;

/// How long after a part stops moving its cell is still drawn again: the
/// frames that follow show its look at rest, whatever frame its `moving`
/// ended on.
const SETTLE_MS: u64 = 200;

/// True for a cell drawn whole, caption included.
fn shown(th: &ShellThemeV1, cell: &Cell, body: ShellRect) -> bool {
    cell.stage.y >= body.y && cell.stage.bottom() + scaled(th, CAPTION_H) <= body.bottom()
}

/// Brings a frame that shows the view at `prev` up to `snap`, which differs
/// from it only in the motion clock: draws again the inside of each cell
/// whose part moved between the two, and nothing else. Returns what it
/// drew, a rectangle a row.
pub(in super::super) fn redraw_moving(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    prev: &ShellSnapshotV1,
    snap: &ShellSnapshotV1,
) -> Vec<ShellRect> {
    let mut out = Vec::new();
    let Some(parts) = snap.ui.parts else {
        return out;
    };
    if layout.view != ShellViewV1::Parts {
        return out;
    }
    let th = layout.theme;
    let body = frame(layout).body;
    let live = layout.accent;
    for row in rows(layout, &parts) {
        let Some(part) = super::nth(row.index) else {
            continue;
        };
        let mut drawn = ShellRect::EMPTY;
        for cell in row.cells.iter().flatten() {
            if !shown(&th, cell, body) {
                continue;
            }
            let moved =
                |anim: u64| (part.moving)(&look(&th, snap, &parts, &row, cell, part, live, anim));
            // A sample the pointer moved over, or drags on, is drawn again
            // too.
            let pointed = cell.kind == Kind::Try
                && prev.ui.parts.is_some_and(|before| {
                    let was = look(&th, prev, &before, &row, cell, part, live, prev.anim_ms);
                    let now = look(&th, snap, &parts, &row, cell, part, live, snap.anim_ms);
                    (was.pointer, was.grab) != (now.pointer, now.grab)
                });
            // Also a cell that stopped moving a moment ago, or is about to
            // move: a part whose `moving` ends or starts a frame off from
            // its look is drawn at rest all the same, and no stale frame of
            // it is left on the screen.
            let near = |anim: u64, back: bool| {
                anim != 0
                    && moved(if back {
                        anim.saturating_sub(SETTLE_MS).max(1)
                    } else {
                        anim.saturating_add(LOOK_AHEAD_MS)
                    })
            };
            if !pointed
                && !moved(prev.anim_ms)
                && !moved(snap.anim_ms)
                && !near(prev.anim_ms, true)
                && !near(snap.anim_ms, false)
            {
                continue;
            }
            let inner = cell.inner(&th);
            paint::fill_rect(surface, inner, stage_ground(&th));
            draw_inside(
                surface,
                layout,
                snap,
                &parts,
                &row,
                cell,
                part,
                live,
                snap.anim_ms,
            );
            drawn = if drawn.is_empty() {
                inner
            } else {
                union(drawn, inner)
            };
        }
        if !drawn.is_empty() {
            out.push(drawn);
        }
    }
    out
}

fn union(a: ShellRect, b: ShellRect) -> ShellRect {
    let x0 = a.x.min(b.x);
    let y0 = a.y.min(b.y);
    ShellRect {
        x: x0,
        y: y0,
        w: a.right().max(b.right()) - x0,
        h: a.bottom().max(b.bottom()) - y0,
    }
}

// ---- pointer ---------------------------------------------------------------------

/// The part of the view at a point.
pub(in super::super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    let parts = snap.ui.parts?;
    if !layout.main.contains(x, y) {
        return None;
    }
    let th = layout.theme;
    let f = frame(layout);
    if f.replay.contains(x, y) {
        return Some(ShellHitV1::PartsReplay);
    }
    if f.tabs.contains(x, y) {
        let labels = tab_labels();
        let refs: Vec<&str> = labels.iter().map(|label| label.as_str()).collect();
        let scroll = widgets::tab_scroll(&th, &refs, f.tabs.w, usize::from(parts.group));
        for (at, (left, w)) in widgets::tab_spans(&th, &refs, f.tabs.x, scroll).enumerate() {
            if x >= left - widgets::TAB_GAP / 2 && x < left + w + widgets::TAB_GAP / 2 {
                return Some(ShellHitV1::PartsTab(at as u8));
            }
        }
        return None;
    }
    for row in rows(layout, &parts) {
        if !kit::intersect(row.rect, f.body).contains(x, y) {
            continue;
        }
        let Some(part) = super::nth(row.index) else {
            return None;
        };
        let index = row.index as u16;
        for (at, cell) in row.cells.iter().enumerate() {
            let Some(cell) = cell else {
                continue;
            };
            if !shown(&th, cell, f.body) || !cell.stage.contains(x, y) {
                continue;
            }
            if cell.kind == Kind::Try {
                let look = look(
                    &th,
                    snap,
                    &parts,
                    &row,
                    cell,
                    part,
                    layout.accent,
                    snap.anim_ms,
                );
                if let Some(control) = (part.controls)(&th, cell.part, &look).at(x, y) {
                    return Some(ShellHitV1::PartsControl(index, control));
                }
            }
            return Some(ShellHitV1::PartsCell(index, at as u8));
        }
        return Some(ShellHitV1::PartsCell(index, u8::MAX));
    }
    None
}

/// The view's own parts the pointer can rest on or press.
pub(in super::super) const fn is_own(hit: ShellHitV1) -> bool {
    matches!(
        hit,
        ShellHitV1::PartsTab(_)
            | ShellHitV1::PartsReplay
            | ShellHitV1::PartsCell(..)
            | ShellHitV1::PartsControl(..)
    )
}

#[cfg(test)]
pub(in super::super) fn replay_rect(layout: &ShellLayoutV1) -> ShellRect {
    frame(layout).replay
}

/// For a check: the inner rectangle of every cell the view shows, with the
/// part drawn there and how it looks at `anim_ms`.
#[allow(clippy::type_complexity)]
pub(in super::super) fn shown_cells(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
) -> Vec<(ShellRect, &'static str, bool)> {
    let mut out = Vec::new();
    let Some(parts) = snap.ui.parts else {
        return out;
    };
    let th = layout.theme;
    let body = frame(layout).body;
    for row in rows(layout, &parts) {
        let Some(part) = super::nth(row.index) else {
            continue;
        };
        for cell in row.cells.iter().flatten() {
            if shown(&th, cell, body) {
                let moving = (part.moving)(&look(
                    &th,
                    snap,
                    &parts,
                    &row,
                    cell,
                    part,
                    layout.accent,
                    snap.anim_ms,
                ));
                out.push((cell.inner(&th), part.id, moving));
            }
        }
    }
    out
}

/// For a check: the stage of the sample to try of the part `id`, if shown.
pub(in super::super) fn try_cell(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    id: &str,
) -> Option<ShellRect> {
    let parts = snap.ui.parts?;
    rows(layout, &parts).into_iter().find_map(|row| {
        let part = super::nth(row.index)?;
        (part.id == id)
            .then(|| {
                row.cells
                    .iter()
                    .flatten()
                    .find(|cell| cell.kind == Kind::Try)
                    .map(|cell| cell.part)
            })
            .flatten()
    })
}

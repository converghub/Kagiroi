//! What was changed about the composition, and the way back.
//!
//! Every composition that takes effect is recorded here with what it changed
//! and which surface changed it. The values themselves are kept, not their
//! text: the text form leaves out where a hidden panel stood and which
//! custom slot was free, so reading it back would not give the same desktop.
//!
//! Undo and Redo move along the recorded values and cover the composition
//! only. Windows and where they stand, panes, tabs, the view, commands that
//! already ran and the saved `shell.conf` stay as they are. Nothing here is
//! written anywhere: the record ends with the boot.

extern crate alloc;

use alloc::vec::Vec;
use core::fmt::Write as _;

use super::config::{ShellConfigV1, ShellSideV1};
use super::format::{self, ShellText};
use super::programs::ShellCodeV1;

/// How many changes can be taken back.
pub const SHELL_UNDO_DEPTH: usize = 8;
/// How many changes the list names, taken back or not.
pub const SHELL_CHANGE_ROWS: usize = 16;

/// Where a change came from. It says which surface accepted it, and nothing
/// about who was at it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellChangeSourceV1 {
    /// A `shell ...` line in a terminal.
    Typed,
    /// An entry of the command palette.
    Palette,
    /// A tool, a panel or a button under the pointer.
    Pointer,
    /// A part of the system that names no surface.
    Internal,
    Undo,
    Redo,
    /// The settings view.
    Settings,
    /// A program of the guest that may ask for panels (`requests.rs`).
    Program,
}

impl ShellChangeSourceV1 {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Typed => "コマンド",
            Self::Palette => "パレット",
            Self::Pointer => "ポインター",
            Self::Internal => "システム",
            Self::Undo => "取り消し",
            Self::Redo => "やり直し",
            Self::Settings => "設定",
            Self::Program => "プログラム",
        }
    }
}

/// One change, as the list shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellChangeV1 {
    pub seq: u32,
    /// When it took effect, on the clock of `ShellSnapshotV1::uptime_ms`.
    pub at_ms: u64,
    pub source: ShellChangeSourceV1,
    what: ShellText,
}

impl ShellChangeV1 {
    pub fn what(&self) -> &str {
        self.what.as_str()
    }
}

/// Why nothing was taken back or done again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellUndoRefusedV1 {
    /// There is no recorded change in that direction.
    Nothing,
    /// The composition in effect is not the one the record ends in, so the
    /// recorded one would overwrite something it does not know of.
    Superseded,
}

impl ShellUndoRefusedV1 {
    pub const fn text(self, undo: bool) -> &'static str {
        match (self, undo) {
            (Self::Nothing, true) => "取り消す変更がありません",
            (Self::Nothing, false) => "やり直す変更がありません",
            (Self::Superseded, _) => "そのあと構成が変わったので、何も変えていません",
        }
    }
}

/// The recorded compositions, oldest first, and where in them the desktop
/// stands. Behind `at` is what Undo goes back to, before it what Redo does
/// again.
pub struct ShellChangesV1 {
    states: Vec<ShellConfigV1>,
    /// What turned `states[i]` into `states[i + 1]`.
    steps: Vec<ShellText>,
    at: usize,
    rows: Vec<ShellChangeV1>,
    seq: u32,
}

impl ShellChangesV1 {
    pub const EMPTY: Self = Self {
        states: Vec::new(),
        steps: Vec::new(),
        at: 0,
        rows: Vec::new(),
        seq: 0,
    };

    /// Forgets what can be taken back: the composition in effect is a new
    /// start (the saved one the boot brought). The list keeps its rows.
    pub fn baseline(&mut self) {
        self.states.clear();
        self.steps.clear();
        self.at = 0;
    }

    /// Records the change from `before` to `after`. Nothing is recorded when
    /// they are the same (`shell reload`). Without memory for the values the
    /// change is listed and can not be taken back.
    pub fn record(
        &mut self,
        before: &ShellConfigV1,
        after: &ShellConfigV1,
        source: ShellChangeSourceV1,
        at_ms: u64,
    ) {
        if before == after {
            return;
        }
        // A program that goes on with its trial makes one change of it: it
        // takes nothing from what the person can take back.
        let by = |cfg: &ShellConfigV1| cfg.trial?.by().map(|by| by.run);
        if source == ShellChangeSourceV1::Program
            && by(before).is_some()
            && by(before) == by(after)
            && self.at > 0
            && self.states.get(self.at) == Some(before)
            && let Some(row) = self.rows.last_mut().filter(|row| row.source == source)
        {
            let what = describe(&self.states[self.at - 1], after);
            (row.at_ms, row.what) = (at_ms, what);
            self.states.truncate(self.at + 1);
            self.steps.truncate(self.at);
            self.states[self.at] = *after;
            self.steps[self.at - 1] = what;
            return;
        }
        let what = describe(before, after);
        self.list(what, source, at_ms);
        // The record continues from the composition that was in effect; one
        // it does not know starts it anew.
        if self.states.get(self.at) != Some(before) {
            self.baseline();
            if self.states.try_reserve(SHELL_UNDO_DEPTH + 1).is_err() {
                return;
            }
            self.states.push(*before);
        }
        // What was taken back is gone once something else is done.
        self.states.truncate(self.at + 1);
        self.steps.truncate(self.at);
        if self.states.len() > SHELL_UNDO_DEPTH {
            self.states.remove(0);
            self.steps.remove(0);
        }
        if self.states.try_reserve(1).is_err() || self.steps.try_reserve(1).is_err() {
            self.baseline();
            return;
        }
        self.states.push(*after);
        self.steps.push(what);
        self.at = self.states.len() - 1;
    }

    /// What Undo would take back, in words.
    pub fn undo_label(&self) -> Option<&str> {
        let step = self.at.checked_sub(1)?;
        self.steps.get(step).map(ShellText::as_str)
    }

    /// What Redo would do again, in words.
    pub fn redo_label(&self) -> Option<&str> {
        self.steps.get(self.at).map(ShellText::as_str)
    }

    /// The composition one step back (`undo`) or forward; `undo_label` and
    /// `redo_label` say beforehand what that takes back or does again.
    /// `current` has to be the composition the record stands at.
    pub fn step(
        &mut self,
        current: &ShellConfigV1,
        undo: bool,
        at_ms: u64,
    ) -> Result<ShellConfigV1, ShellUndoRefusedV1> {
        let to = match undo {
            true => self.at.checked_sub(1),
            false => Some(self.at + 1).filter(|at| *at < self.states.len()),
        }
        .ok_or(ShellUndoRefusedV1::Nothing)?;
        if self.states.get(self.at) != Some(current) {
            return Err(ShellUndoRefusedV1::Superseded);
        }
        let next = *self.states.get(to).ok_or(ShellUndoRefusedV1::Nothing)?;
        let what = self.steps[self.at.min(to)];
        self.at = to;
        let source = if undo {
            ShellChangeSourceV1::Undo
        } else {
            ShellChangeSourceV1::Redo
        };
        self.list(what, source, at_ms);
        Ok(next)
    }

    fn list(&mut self, what: ShellText, source: ShellChangeSourceV1, at_ms: u64) {
        if self.rows.len() >= SHELL_CHANGE_ROWS {
            self.rows.remove(0);
        }
        if self.rows.try_reserve(1).is_err() {
            return;
        }
        self.seq = self.seq.wrapping_add(1);
        self.rows.push(ShellChangeV1 {
            seq: self.seq,
            at_ms,
            source,
            what,
        });
    }

    /// Whether a composition that can be gone back to runs that program.
    pub(super) fn runs(&self, code: ShellCodeV1) -> bool {
        self.states.iter().any(|state| state.runs(code))
    }

    /// The last changes, oldest first.
    pub fn rows(&self) -> &[ShellChangeV1] {
        &self.rows
    }
}

/// The most that the first of several changes takes of a label. With what
/// stands behind it and the palette's "取り消す: " before it, it still fits
/// one line of the palette (`ShellText`).
const HEAD_BYTES: usize = 48;

/// A name as the palette shows it: "Midnight".
fn named(name: &str) -> ShellText {
    super::palette::capitalized(name)
}

/// Where the panels stand, in the words of the palette.
const fn side(side: ShellSideV1) -> &'static str {
    match side {
        ShellSideV1::Right => "右",
        ShellSideV1::Left => "左",
        ShellSideV1::Hidden => "隠す",
    }
}

/// What turns `before` into `after`, in a few words: the first difference in
/// a fixed order, and how many more there are.
fn describe(before: &ShellConfigV1, after: &ShellConfigV1) -> ShellText {
    let mut first = ShellText::EMPTY;
    let mut count = 0u32;
    let mut note = |text: ShellText| {
        if count == 0 {
            first = text;
        }
        count += 1;
    };
    if *after == ShellConfigV1::DEFAULT {
        return format::plain("構成を既定に戻す");
    }
    if before.theme.preset != after.theme.preset {
        note(format::text(format_args!(
            "テーマ {} → {}",
            named(before.theme.preset.name()).as_str(),
            named(after.theme.preset.name()).as_str()
        )));
    } else {
        for token in super::theme::ShellThemeTokenV1::ALL {
            if token.get(&before.theme) != token.get(&after.theme) {
                note(format::text(format_args!("テーマの値 {}", token.name())));
            }
        }
    }
    if before.light != after.light {
        note(format::text(format_args!(
            "光 {} → {}",
            named(before.light.name()).as_str(),
            named(after.light.name()).as_str()
        )));
    }
    if before.light_custom != after.light_custom {
        note(format::plain("自作の光の色"));
    }
    if before.side != after.side {
        note(format::text(format_args!(
            "パネルの位置 {} → {}",
            side(before.side),
            side(after.side)
        )));
    }
    // A trial that begins or ends says so once, not also what that does to
    // the panel's slot.
    let trial = match (before.trial, after.trial) {
        (None, Some(trial)) => after.tried().map(|panel| (trial, panel, "を試す")),
        (Some(trial), None) => before.tried().map(|panel| {
            let kept = after.custom[trial.slot()] == *panel;
            (trial, panel, if kept { "を残す" } else { "をやめる" })
        }),
        _ => None,
    };
    if let Some((_, panel, verb)) = trial {
        note(format::text(format_args!(
            "自作のパネル {} {verb}",
            panel.id.as_str()
        )));
    }
    let tried = trial.map(|(trial, ..)| trial.slot());
    for slot in after.panels {
        let was = before.panels.iter().find(|s| s.kind == slot.kind);
        let told = tried.is_some() && tried == slot.kind.custom_slot();
        if !told && was.is_some_and(|was| was.enabled != slot.enabled) {
            let (cfg, verb) = if slot.enabled {
                (after, "出す")
            } else {
                (before, "隠す")
            };
            note(format::text(format_args!(
                "パネル「{}」を{verb}",
                cfg.panel_title(slot.kind)
            )));
        }
    }
    if before.panels != after.panels
        && before.panels.map(|s| s.kind) != after.panels.map(|s| s.kind)
    {
        note(format::plain("パネルの並び順"));
    }
    for (at, (was, now)) in before.custom.iter().zip(&after.custom).enumerate() {
        if was != now && tried != Some(at) {
            let panel = if now.is_defined() { now } else { was };
            note(format::text(format_args!(
                "自作のパネル {}",
                panel.id.as_str()
            )));
        }
    }
    if before.apps != after.apps {
        note(format::plain("起動項目"));
    }
    if before.tools != after.tools {
        note(format::plain("上のバーのボタン"));
    }
    if before.motion != after.motion {
        note(format::plain(if after.motion {
            "動きを入れる"
        } else {
            "動きを切る"
        }));
    }
    if before.mark != after.mark {
        note(format::text(format_args!(
            "印 {}",
            named(after.mark.name()).as_str()
        )));
    }
    if before.rail != after.rail {
        note(format::plain(if after.rail {
            "左の列を出す"
        } else {
            "左の列を隠す"
        }));
    }
    if before.keyboard != after.keyboard {
        note(format::text(format_args!(
            "キーボードの配列 {} → {}",
            before.keyboard.name(),
            after.keyboard.name()
        )));
    }
    if before.prompt != after.prompt {
        note(format::plain("プロンプト"));
    }
    if before.utc_offset_min != after.utc_offset_min {
        note(format::text(format_args!(
            "時計の時差 {}",
            format::zone(after.utc_offset_min).as_str()
        )));
    }
    match count {
        0 => format::plain("構成"),
        1 => first,
        _ => {
            let mut out = ShellText::EMPTY;
            // The end says how many more there are, so a long beginning is
            // what gives way.
            let head = first.as_str();
            let head = &head[..head.floor_char_boundary(HEAD_BYTES)];
            let _ = write!(out, "{head} ほか {} 件", count - 1);
            out
        }
    }
}

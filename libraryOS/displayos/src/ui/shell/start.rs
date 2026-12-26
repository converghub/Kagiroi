//! The Start panel: what a person can open. Recent notes first, then the
//! terminal and the palette, the programs, and the two views that say what
//! happened and how the system does. What can be pressed is `keys.rs`'s.
//!
//! The rows are a pure function of the composition and the snapshot, and
//! drawing and hit testing read the same list, so a row never does anything
//! else than it says.

use super::apps::SHELL_APP_SLOTS;
use super::format::{self, ShellText};
use super::layout::{CARD_HEAD_H, ShellLayoutV1, ShellRect};
use super::paint::{self, Surface};
use super::panels;
use super::pointer::{ShellHitV1, ShellViewV1};
use super::snapshot::{SHELL_START_PROGRAMS, ShellSnapshotV1};
use super::widgets::{self, Icon, Touch};

/// Rows of the Start panel, and their height.
pub(super) const START_ROWS: usize = 9;
pub(super) const START_ROW_H: i32 = 28;

/// What a row of the Start panel opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellOpenV1 {
    /// What was open before the restart.
    Again,
    /// The note with this id.
    Note(u16),
    /// The Memo window, with the note used last or an empty page.
    Memo,
    /// Another terminal.
    Terminal,
    /// The command palette.
    Palette,
    /// The launch entry in this slot of the composition.
    App(u8),
    /// A program, by its place in `ShellStartV1::programs`.
    Program(u8),
    /// The messages.
    Messages,
    /// The view in the work area.
    System,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct StartRow {
    pub(super) open: ShellOpenV1,
    icon: Icon,
    title: ShellText,
    /// At the right end: the key that does the same, or a state.
    hint: ShellText,
    /// The hint is a key and is drawn as one.
    key: bool,
    attention: bool,
}

/// The rows, top to bottom. The list is never longer than the panel: the
/// rows that are always there keep their places, and notes and programs
/// share the others, notes first.
pub(super) fn rows(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
) -> [Option<StartRow>; START_ROWS] {
    let mut out = [None; START_ROWS];
    let mut n = 0;
    let mut add = |row: StartRow| {
        if n < START_ROWS {
            out[n] = Some(row);
            n += 1;
        }
    };
    let plain = |open, icon, title: &str| StartRow {
        open,
        icon,
        title: format::plain(title),
        hint: ShellText::EMPTY,
        key: false,
        attention: false,
    };
    let notes = snap.start.notes.iter();
    let mut room = START_ROWS - ALWAYS;
    if !snap.start.again.is_empty() {
        add(StartRow {
            hint: format::plain(snap.start.again.as_str()),
            attention: true,
            ..plain(ShellOpenV1::Again, Icon::Windows, "続きを開く")
        });
        room -= 1;
    }
    for note in notes.take_while(|note| !note.title().is_empty()) {
        // A note may be called as the window is: the row of a note says so.
        add(StartRow {
            hint: format::plain("ノート"),
            ..plain(ShellOpenV1::Note(note.id), Icon::Note, note.title())
        });
        room -= 1;
    }
    if snap.start.memo {
        add(plain(ShellOpenV1::Memo, Icon::Note, "Memo"));
        room -= 1;
    }
    add(plain(ShellOpenV1::Terminal, Icon::Terminal, "新しい端末"));
    add(StartRow {
        hint: format::plain("Ctrl+P"),
        key: true,
        ..plain(ShellOpenV1::Palette, Icon::Search, "何でも探す")
    });
    let apps = layout
        .apps
        .iter()
        .enumerate()
        .take_while(|(_, title)| !title.is_empty())
        .take(SHELL_APP_SLOTS)
        .map(|(slot, title)| (ShellOpenV1::App(slot as u8), title));
    let programs = snap
        .start
        .programs
        .iter()
        .enumerate()
        .take_while(|(_, title)| !title.is_empty())
        .take(SHELL_START_PROGRAMS)
        .map(|(at, title)| (ShellOpenV1::Program(at as u8), title));
    for (open, title) in apps.chain(programs).take(room) {
        add(plain(open, Icon::Launch, title.as_str()));
    }
    add(StartRow {
        hint: if snap.messages == 0 {
            ShellText::EMPTY
        } else {
            format::text(format_args!("{}", snap.messages))
        },
        ..plain(ShellOpenV1::Messages, Icon::Messages, "知らせ")
    });
    let sum = panels::summary(snap);
    let attention = sum.class == panels::ServiceClass::Attention;
    add(StartRow {
        hint: if snap.live { sum.tag } else { ShellText::EMPTY },
        attention,
        ..plain(ShellOpenV1::System, Icon::Pulse, "システム")
    });
    out
}

/// The rows that are there whatever else there is.
const ALWAYS: usize = 4;

fn row_rect(card: ShellRect, at: usize) -> ShellRect {
    ShellRect {
        x: card.x + 6,
        y: card.y + CARD_HEAD_H + at as i32 * START_ROW_H,
        w: card.w - 12,
        h: START_ROW_H,
    }
}

/// The row of the Start panel at a point of its card.
pub(super) fn hit(
    layout: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    card: ShellRect,
    x: i32,
    y: i32,
) -> Option<ShellHitV1> {
    rows(layout, snap).iter().enumerate().find_map(|(at, row)| {
        let row = row.as_ref()?;
        row_rect(card, at)
            .contains(x, y)
            .then_some(ShellHitV1::Open(row.open))
    })
}

/// What the Start panel shows of the pointer.
pub(super) fn state(snap: &ShellSnapshotV1) -> (ShellHitV1, ShellHitV1) {
    let own = |hit: ShellHitV1| match hit {
        ShellHitV1::Open(_) => hit,
        _ => ShellHitV1::None,
    };
    (own(snap.ui.hover), own(snap.ui.pressed))
}

pub(super) fn draw_start(
    surface: &mut Surface<'_>,
    layout: &ShellLayoutV1,
    card: ShellRect,
    snap: &ShellSnapshotV1,
) {
    let th = surface.th;
    for (at, row) in rows(layout, snap).iter().enumerate() {
        let Some(row) = row else { continue };
        let r = row_rect(card, at);
        let touch = snap.ui.touch(ShellHitV1::Open(row.open));
        if touch != Touch::Rest {
            paint::fill_round_rect(surface, r, 7, th.line, touch.wash());
        }
        let cy = r.y + r.h / 2 + i32::from(touch == Touch::Pressed);
        let ink = if touch == Touch::Rest {
            th.ink_soft
        } else {
            th.ink
        };
        let icon_x = card.x + th.card_pad() + 9;
        widgets::icon(surface, row.icon, icon_x, cy, ink);
        let right = card.right() - th.card_pad();
        let hint = row.hint.as_str();
        let hint_w = if hint.is_empty() {
            0
        } else if row.key {
            widgets::key_cap(surface, right, cy, hint) + 12
        } else {
            let color = if row.attention {
                th.attention
            } else {
                th.ink_faint
            };
            12 + paint::text_right(
                surface,
                right,
                th.text_top(cy, 12),
                th.text(12, color),
                hint,
                160,
            )
        };
        let text_x = icon_x + 19;
        let _ = paint::text(
            surface,
            text_x,
            th.text_top(cy, 13),
            th.text(13, th.ink),
            row.title.as_str(),
            right - hint_w - text_x,
        );
    }
}

/// The view a row of the Start panel shows, when it shows one.
pub(super) const fn view_of(open: ShellOpenV1) -> Option<ShellViewV1> {
    match open {
        ShellOpenV1::System => Some(ShellViewV1::System),
        _ => None,
    }
}

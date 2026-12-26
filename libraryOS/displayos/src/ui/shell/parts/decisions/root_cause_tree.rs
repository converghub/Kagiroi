//! root-cause-tree（原因の木）: how a symptom was traced to its cause, as
//! an indented tree: the symptom on top, the guesses under it — those ruled
//! out with a dash and what ruled them out, the one followed going on down
//! — and the cause at the bottom. As the record of the tracing grows, the
//! next row comes in under the last; the row being checked turns a ring.
//! When the cause is fixed its mark becomes a check with the commit.
//!
//! The sample is the tracing of 2026-12-08: Claude Code's HTTPS stopping
//! after it connected, traced to NetworkOS not reading ICMPv6.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::base::badge::Tag;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

/// What a row of the tree is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Symptom,
    /// A guess ruled out by what the note says.
    RuledOut,
    /// A guess followed further down.
    Followed,
    /// The cause.
    Cause,
}

/// One row: how deep it is, what it is, what it says and its note.
#[derive(Clone, Copy, Debug)]
pub(in super::super) struct Row<'a> {
    pub depth: u8,
    pub kind: Kind,
    pub words: &'a str,
    pub note: &'a str,
}

const ROWS: [Row<'static>; 6] = [
    Row {
        depth: 0,
        kind: Kind::Symptom,
        words: "Claude Code の HTTPS が接続のあと止まる",
        note: "症状",
    },
    Row {
        depth: 1,
        kind: Kind::RuledOut,
        words: "TLS の実装",
        note: "同じ slot の python は 401 まで通る",
    },
    Row {
        depth: 1,
        kind: Kind::RuledOut,
        words: "ネットワークの許可",
        note: "slot は渡っている",
    },
    Row {
        depth: 1,
        kind: Kind::Followed,
        words: "接続先の選び方",
        note: "",
    },
    Row {
        depth: 2,
        kind: Kind::Followed,
        words: "IPv6 の宛先へ先に SYN を送る",
        note: "到達できない宛先",
    },
    Row {
        depth: 3,
        kind: Kind::Cause,
        words: "ICMPv6 の到達不能を読まずに待つ",
        note: "NetworkOS",
    },
];

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 17)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        scaled(th, 372),
        common::head_h(th) + row_h(th) * ROWS.len() as i32 + scaled(th, 2),
    )
}

/// How many rows the record has in `look`, how many it had before, and
/// whether the cause is fixed.
fn shown(look: &PartLook) -> (usize, usize, bool) {
    if look.trying {
        let n = (usize::from(look.value) + 1).min(ROWS.len());
        let before = common::was(look).map_or(n, |w| (usize::from(w) + 1).min(ROWS.len()));
        return (n, before, false);
    }
    match look.state {
        ShellPartStateV1::Running => (5, 3, false),
        ShellPartStateV1::Done => (ROWS.len(), ROWS.len(), true),
        _ => (ROWS.len(), ROWS.len(), false),
    }
}

fn tag(th: &ShellThemeV1, look: &PartLook) -> Tag<'static> {
    let t = |words, color, mark| Tag { words, color, mark };
    let (n, _, fixed) = shown(look);
    if fixed {
        t("b25cd1a で直した", th.ok, Some(kit::Mark::Check))
    } else if n < ROWS.len() {
        t("たどっている", th.brand_low, None)
    } else {
        t("原因が分かった", th.attention, None)
    }
}

fn step_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    common::button_at(
        th,
        r.right(),
        r.bottom() - common::button_h(th),
        "次をたどる",
    )
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let now = tag(&th, look);
    let cy = common::head(surface, r, "原因の木", None, common::tag_w(&th, &now));
    let before = look.from.map(|from| {
        let mut l = *look;
        l.state = from;
        tag(&th, &l)
    });
    common::head_tag(surface, r, cy, look, &now, before.as_ref());
    let (n, had, fixed) = shown(look);
    let rh = row_h(&th);
    let top = r.y + common::head_h(&th);
    let indent = scaled(&th, 16);
    let mark = scaled(&th, 9) as f32;
    // Rows that came since the last look come one after another.
    let since = if look.trying {
        look.value_since_ms
    } else if look.state == ShellPartStateV1::Running {
        look.since_ms
    } else {
        REST
    };
    let (lc, la) = common::rest_line(&th);
    for (at, row) in ROWS.iter().enumerate().take(n) {
        let (dy, strength) = if at >= had {
            common::coming(&th, look, since, at - had)
        } else {
            (0, 1.0)
        };
        if strength <= 0.0 {
            continue;
        }
        let y = top + at as i32 * rh + dy;
        let rcy = y + rh / 2;
        let x = r.x + i32::from(row.depth) * indent + scaled(&th, 6);
        // The line from its parent: down the parent's column, then across.
        if row.depth > 0 {
            let px = (r.x + i32::from(row.depth - 1) * indent + scaled(&th, 6)) as f32;
            let parent_y = ROWS[..at]
                .iter()
                .rposition(|p| p.depth + 1 == row.depth)
                .map_or(top, |p| top + p as i32 * rh + rh / 2);
            common::path(
                surface,
                &[
                    (px, (parent_y + scaled(&th, 6)) as f32),
                    (px, rcy as f32),
                    (x as f32 - mark / 2.0 - 2.0, rcy as f32),
                ],
                1.0,
                1.0,
                lc,
                (f32::from(la) * strength) as u8,
            );
        }
        // Its mark.
        let checking = !look.trying && look.state == ShellPartStateV1::Running && at == n - 1;
        let stand = match row.kind {
            _ if checking => Stand::At,
            Kind::RuledOut => Stand::Out,
            Kind::Cause if fixed => Stand::Ok,
            _ => Stand::Ahead,
        };
        let (mx, my) = (x as f32, rcy as f32);
        match (row.kind, stand) {
            (Kind::Symptom, _) => common::dot(surface, mx, my, mark / 3.0, th.attention, strength),
            (Kind::Followed, Stand::Ahead) => {
                common::dot(surface, mx, my, mark / 3.5, th.ink_soft, strength)
            }
            (Kind::Cause, Stand::Ahead) => paint::ring(
                surface,
                mx,
                my,
                mark / 2.0,
                1.6,
                th.attention,
                (230.0 * strength) as u8,
            ),
            _ => common::stand_mark(surface, mx, my, mark, stand, look, kit::mark_drawn(look)),
        }
        let ink: Rgb = match row.kind {
            Kind::RuledOut => th.ink_faint,
            Kind::Cause => th.ink,
            Kind::Symptom => th.ink,
            Kind::Followed => th.ink_soft,
        };
        let style = th.text(12, kit::faded(look.ground, ink, strength));
        let style = if row.kind == Kind::Cause || row.kind == Kind::Symptom {
            style.semibold()
        } else {
            style
        };
        let tx = x + scaled(&th, 10);
        let note_style = th.text(11, kit::faded(look.ground, th.ink_faint, strength));
        let note_w = paint::measure(row.note, note_style);
        let right = if look.trying && at + 1 >= ROWS.len() - 1 {
            step_rect(&th, r).x - scaled(&th, 8)
        } else {
            r.right()
        };
        let words_room = (right - tx - note_w - scaled(&th, 12)).max(scaled(&th, 60));
        let w = common::text_fit(
            surface,
            tx,
            th.text_top(rcy, 12),
            style,
            row.words,
            words_room,
        );
        if !row.note.is_empty() {
            let nx = tx + w + scaled(&th, 10);
            let _ = common::text_fit(
                surface,
                nx,
                th.text_top(rcy, 11),
                note_style,
                row.note,
                right - nx,
            );
        }
    }
    if look.trying && n < ROWS.len() {
        common::button(
            surface,
            step_rect(&th, r),
            look,
            0,
            "次をたどる",
            ButtonLevel::Normal,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS + 45);
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(MOVE_MS.max(kit::MARK_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    let (n, _, _) = shown(look);
    if n < ROWS.len() {
        out.push(step_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if usize::from(tried.value) + 1 >= ROWS.len() {
        return None;
    }
    Some(tried.valued(tried.value + 1, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "root-cause-tree",
    group: ShellPartGroupV1::Decisions,
    name: "原因の木",
    role: "症状から原因へたどった道を字下げの木で示す。外した見立ては線と理由、たどった見立ては下へ続き、原因で終わる。記録が増えると次の行が現れ、確かめている行は輪が回る。直すと印になる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + 2 * 45 + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

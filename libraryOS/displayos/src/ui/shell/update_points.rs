//! The save points of the updates view: the generations of the package store
//! along a rule, on both of its pages. A press on one says what would change
//! on the way there, and a button goes.

extern crate alloc;

use alloc::string::{String, ToString as _};
use alloc::vec::Vec;

use super::super::dots;
use super::super::layout::ShellRect;
use super::super::paint::{self, Surface};
use super::super::theme::ShellThemeV1;
use super::super::update_board::ShellUpdatesV1;
use super::super::widgets::{self, ButtonLevel, Touch};
use super::{Look, ShellUpdatesPressV1, ShellUpdatesUiV1};

/// The line that says what a point is, and a rule with its names.
const HEAD_H: i32 = 32;
const RULE_H: i32 = 52;
/// The name of a rule at its left, when there are two.
const NAME_W: i32 = 84;
const STEP_MIN: i32 = 92;
const STEP_MAX: i32 = 300;
/// The marks of the rule stand this far apart.
const TICK: i32 = 6;
const BUTTON_H: i32 = 28;

const TITLE: &str = "セーブポイント";

/// How tall the part is with one rule, the person's own programs', or with
/// the system's under it.
pub(super) const fn height(both: bool) -> i32 {
    HEAD_H + RULE_H * if both { 2 } else { 1 }
}

fn has_both(r: ShellRect) -> bool {
    r.h >= height(true)
}

/// The room of a rule.
fn rule(r: ShellRect, own: bool) -> ShellRect {
    let name = if has_both(r) { NAME_W } else { 0 };
    ShellRect {
        x: r.x + name,
        y: r.y + HEAD_H + if own { 0 } else { RULE_H },
        w: r.w - name,
        h: RULE_H,
    }
}

/// The points of a rule that have room, oldest first, and where each stands.
/// The newest ones and the one in use are always among them.
fn along(r: ShellRect, board: &ShellUpdatesV1, own: bool) -> Vec<(ShellRect, usize)> {
    let of_rule: Vec<usize> = (0..board.moments.len())
        .filter(|at| board.moments[*at].own == own)
        .collect();
    let room = (r.w / STEP_MIN).max(1) as usize;
    let now = of_rule.iter().position(|at| board.moments[*at].now);
    let first = of_rule.len().saturating_sub(room).min(now.unwrap_or(0));
    let shown = &of_rule[first..(first + room).min(of_rule.len())];
    let step = (r.w / shown.len().max(1) as i32).clamp(STEP_MIN, STEP_MAX);
    (0..)
        .zip(shown)
        .map(|(place, at)| {
            let x = r.x + place * step;
            (ShellRect { x, w: step, ..r }, *at)
        })
        .collect()
}

fn center(cell: ShellRect) -> i32 {
    cell.x + 8
}

/// Where the state in use stands on the rule of the person's own programs.
pub(super) fn now_spot(r: ShellRect, board: &ShellUpdatesV1) -> Option<(f32, f32)> {
    let row = rule(r, true);
    let (cell, _) = along(row, board, true)
        .into_iter()
        .find(|(_, at)| board.moments[*at].now)?;
    Some((center(cell) as f32, (row.y + 20) as f32))
}

/// The button that goes to the point looked at.
fn go_button(
    th: &ShellThemeV1,
    r: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Option<(ShellRect, ShellUpdatesPressV1, &'static str)> {
    let (own, number) = ui.at?;
    let moment = board.moment(own, number).filter(|moment| !moment.now)?;
    let now = board.moments.iter().find(|m| m.own == own && m.now)?;
    let label = if moment.number < now.number {
        "ここに戻す"
    } else {
        "ここに進む"
    };
    let w = widgets::button_width(th, label) + 12;
    let place = ShellRect {
        x: r.right() - w,
        y: r.y - 2,
        w,
        h: BUTTON_H,
    };
    Some((place, ShellUpdatesPressV1::Go(own, number), label))
}

/// Every part that acts, in the order of the Tab key.
pub(super) fn presses(
    th: &ShellThemeV1,
    r: ShellRect,
    board: &ShellUpdatesV1,
    ui: &ShellUpdatesUiV1,
) -> Vec<(ShellRect, ShellUpdatesPressV1)> {
    let mut out = Vec::new();
    if r.is_empty() {
        return out;
    }
    if let Some((place, press, _)) = go_button(th, r, board, ui) {
        out.push((place, press));
    }
    let rules: &[bool] = if has_both(r) { &[true, false] } else { &[true] };
    for own in rules {
        for (cell, at) in along(rule(r, *own), board, *own) {
            let press = ShellUpdatesPressV1::Moment(*own, board.moments[at].number);
            out.push((cell, press));
        }
    }
    out
}

pub(super) fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &Look<'_>) {
    if r.is_empty() {
        return;
    }
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    let cy = r.y + 12;
    let title_w = paint::text(
        surface,
        r.x,
        th.text_top(cy, 13),
        th.text(13, th.ink).semibold(),
        TITLE,
        r.w,
    );
    let go = go_button(&th, r, look.board, ui);
    let looked = ui
        .at
        .and_then(|(own, number)| look.board.moment(own, number));
    let (text, ink) = match looked {
        Some(moment) if moment.now => ("いまの状態です".to_string(), th.ink_faint),
        Some(moment) if moment.turns.is_empty() => ("いまと同じ中身です".to_string(), th.ink_faint),
        Some(moment) => {
            let failed = if moment.failed {
                "うまく動かなかった時点です。"
            } else {
                ""
            };
            let mut said = String::from(failed);
            said.push_str(&moment.turns.join("、"));
            (said, th.ink)
        }
        None => (
            "選ぶと、戻したときに変わる物が先に分かります".to_string(),
            th.ink_faint,
        ),
    };
    let x = r.x + title_w + 16;
    let right = go.map_or(r.right(), |(b, ..)| b.x - 14);
    let _ = paint::text(
        surface,
        x,
        th.text_top(cy, 13),
        th.text(13, ink),
        &text,
        right - x,
    );
    if let Some((b, press, label)) = go {
        let touch = look.touch(press);
        widgets::button(
            surface,
            b,
            label,
            ButtonLevel::Primary,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
        look.focus(surface, b, press);
    }
    let rules: &[bool] = if has_both(r) { &[true, false] } else { &[true] };
    for own in rules {
        let row = rule(r, *own);
        if rules.len() > 1 {
            let _ = paint::text(
                surface,
                r.x,
                th.text_top(row.y + 20, 12),
                th.text(12, th.ink_soft),
                if *own { "アプリ" } else { "システム" },
                NAME_W - 8,
            );
        }
        draw_rule(surface, row, *own, look);
    }
}

fn draw_rule(surface: &mut Surface<'_>, r: ShellRect, own: bool, look: &Look<'_>) {
    let th = surface.th;
    let ui = &look.snap.ui.updates;
    let shown = along(r, look.board, own);
    let y = r.y + 20;
    let Some((last, _)) = shown.last() else {
        let _ = paint::text(
            surface,
            r.x,
            th.text_top(y, 12),
            th.text(12, th.ink_faint),
            "まだ何も入れていません。入れると、ここに点が増えます",
            r.w,
        );
        return;
    };
    let spot = |at: Option<(bool, u64)>| {
        let here = |moment: usize| {
            let moment = &look.board.moments[moment];
            match at.filter(|(of, _)| *of == own) {
                Some((_, number)) => moment.number == number,
                None => moment.now,
            }
        };
        shown
            .iter()
            .find(|(_, at)| here(*at))
            .map(|(cell, _)| center(*cell) as f32)
    };
    let now = spot(None);
    // The hand stands at the point looked at, else at the state in use, and
    // travels from one to the other.
    let hand = spot(ui.at).or(now).map(|to| {
        let from = spot(ui.was.at).unwrap_or(to);
        dots::lerp(from, to, dots::spring(look.moved))
    });
    let end = center(*last);
    for x in (center(shown[0].0)..=end).step_by(TICK as usize) {
        let near = hand.map_or(0.0, |hand| {
            let off = (x as f32 - hand) / 26.0;
            libm::expf(-off * off)
        });
        // What lies ahead of the state in use, after a step back, is faint.
        let ahead = now.is_some_and(|now| x as f32 > now + 1.0);
        let rest = if ahead { 0.28 } else { 0.62 };
        let high = 4.0 + 13.0 * near;
        let color = paint::mix(th.ink_faint, look.live, near);
        let strength = dots::lerp(rest, 1.0, near);
        paint::line(
            surface,
            (x as f32, y as f32 + 5.0),
            (x as f32, y as f32 + 5.0 - high),
            1.0,
            color,
            (strength * 255.0) as u8,
        );
    }
    for (cell, at) in &shown {
        let moment = &look.board.moments[*at];
        let press = ShellUpdatesPressV1::Moment(own, moment.number);
        let touch = look.touch(press);
        let looked = ui.at == Some((own, moment.number));
        let focused = ui.focus == Some(press);
        let (cx, cy) = (center(*cell) as f32, y as f32);
        let color = if moment.failed {
            th.attention
        } else if moment.now || looked {
            look.live
        } else {
            th.ink_soft
        };
        if moment.now {
            let room = ShellRect {
                x: center(*cell) - 24,
                y: r.y,
                w: 48,
                h: 44,
            };
            dots::glow(surface, room, cx, cy, 22.0, look.live, 0.34);
        }
        diamond(surface, cx, cy, 9.0, th.tile, true);
        diamond(surface, cx, cy, 6.0, color, moment.now);
        if looked || focused || touch != Touch::Rest {
            diamond(surface, cx, cy, 10.5, look.live, false);
        }
        let ink = if looked || moment.now {
            th.ink
        } else {
            th.ink_faint
        };
        let mut x = cell.x;
        let foot = th.text_top(y + 24, 12);
        if moment.now {
            let style = th.text(12, look.live).semibold();
            x += paint::text(surface, x, foot, style, "いま", cell.w) + 6;
        }
        let (style, room) = (th.text(12, ink), cell.right() - 10 - x);
        let text = match &*moment.brought {
            "" => "はじめ",
            // What it is of can be left out sooner than which one it is.
            whole if paint::measure(whole, style) > room => {
                whole.split_once(' ').map_or(whole, |(_, version)| version)
            }
            whole => whole,
        };
        let _ = paint::text(surface, x, foot, style, text, room);
    }
}

/// A square standing on its corner: a point of the rule.
fn diamond(surface: &mut Surface<'_>, cx: f32, cy: f32, side: f32, color: [u8; 3], full: bool) {
    let corner = [(0.0, -side), (side, 0.0), (0.0, side), (-side, 0.0)];
    if full {
        let mut row = -side + 0.5;
        while row < side {
            let half = side - libm::fabsf(row);
            paint::line(
                surface,
                (cx - half, cy + row),
                (cx + half, cy + row),
                1.1,
                color,
                255,
            );
            row += 1.0;
        }
        return;
    }
    for at in 0..4 {
        let (a, b) = (corner[at], corner[(at + 1) % 4]);
        paint::line(
            surface,
            (cx + a.0, cy + a.1),
            (cx + b.0, cy + b.1),
            1.5,
            color,
            255,
        );
    }
}

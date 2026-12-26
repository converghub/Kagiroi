//! judge-bracket（比べ合い）: candidates of a self-improvement compared two
//! at a time, the one that measured better going on, until one is left.
//! Each match says what decided it. A match decided draws the winner's
//! line on to the next round; the losers fade. The final at work turns a
//! ring; the one left carries a mark.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::ButtonLevel;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::common::{self, Stand};

const CANDIDATES: [&str; 4] = [
    "A 接続を待つ",
    "B 10 ms ごと",
    "C 1 ms ごと",
    "D 読み口を分ける",
];
/// The matches of the first round: the winner of each pair, and why.
const FIRST: [(usize, &str); 2] = [(0, "CPU 0.01 < 0.05 コア"), (3, "CPU 0.02 < 0.31 コア")];
/// The final: the winner, and why.
const FINAL: (usize, &str) = (0, "遅れ 0.47 < 0.61 ms");

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 372), scaled(th, 134))
}

fn node_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 18)
}

/// The nodes: the four candidates, the two that went on, the one left.
fn places(th: &ShellThemeV1, r: ShellRect) -> ([ShellRect; 4], [ShellRect; 2], ShellRect) {
    let h = node_h(th);
    let step = h + scaled(th, 4);
    let top = r.y + common::head_h(th) + scaled(th, 2);
    let w0 = scaled(th, 112);
    let w1 = scaled(th, 112);
    let x1 = r.x + w0 + scaled(th, 26);
    let x2 = x1 + w1 + scaled(th, 26);
    let first = core::array::from_fn(|i| ShellRect {
        x: r.x,
        y: top + step * i as i32,
        w: w0,
        h,
    });
    let second = core::array::from_fn(|i| ShellRect {
        x: x1,
        y: top + step * (2 * i as i32) + step / 2,
        w: w1,
        h,
    });
    let last = ShellRect {
        x: x2,
        y: top + step * 3 / 2,
        w: r.right() - x2,
        h,
    };
    (first, second, last)
}

/// How many rounds are decided in `look`, and since when the last one.
fn decided(look: &PartLook) -> (usize, u64) {
    if look.trying {
        let since = if look.clock_ms == 0 {
            REST
        } else {
            look.value_since_ms
        };
        return (usize::from(look.value).min(2), since);
    }
    let since = if look.clock_ms == 0 {
        REST
    } else {
        look.since_ms
    };
    match look.state {
        ShellPartStateV1::Running => (1, since),
        ShellPartStateV1::Done => (2, since),
        _ => (0, REST),
    }
}

fn step_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    common::button_at(
        th,
        r.right(),
        r.bottom() - common::button_h(th),
        "次の比べ合い",
    )
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let _ = common::head(
        surface,
        r,
        "候補の比べ合い",
        Some("複製した VM の計測で"),
        0,
    );
    let (first, second, last) = places(&th, r);
    let (rounds, since) = decided(look);
    let drawn = |round: usize| -> f32 {
        if rounds <= round {
            0.0
        } else if rounds > round + 1 || since == REST {
            1.0
        } else if rounds == round + 1 {
            super::super::super::motion::ease_out(super::super::motion::progress(since, SHOW_MS))
        } else {
            0.0
        }
    };
    let (lc, la) = common::rest_line(&th);
    // The lines of the first round: each pair to the node it goes on to.
    for (m, (win, why)) in FIRST.iter().enumerate() {
        let to = common::side(second[m], false);
        let t = drawn(0);
        for k in 0..2 {
            let from = common::side(first[2 * m + k], true);
            common::elbow(surface, from, to, 1.0, 1.0, lc, la);
            if 2 * m + k == *win && t > 0.0 {
                common::elbow(surface, from, to, t, 2.2, look.live, 230);
            }
        }
        if t >= 1.0 {
            let _ = common::text_fit(
                surface,
                second[m].x,
                th.text_top(second[m].bottom() + scaled(&th, 7), 11),
                th.text(11, th.ink_faint),
                why,
                second[m].w + scaled(&th, 20),
            );
        }
    }
    let t = drawn(1);
    for (m, node) in second.iter().enumerate() {
        let from = common::side(*node, true);
        let to = common::side(last, false);
        common::elbow(surface, from, to, 1.0, 1.0, lc, la);
        if FIRST[m].0 == FINAL.0 && t > 0.0 {
            common::elbow(surface, from, to, t, 2.2, look.live, 230);
        }
    }
    // The candidates: the losers fade once their match is decided.
    for (i, node) in first.iter().enumerate() {
        let m = i / 2;
        let lost = FIRST[m].0 != i;
        let fade = if lost { drawn(0) } else { 0.0 };
        let ink = kit::faded(look.ground, th.ink, 1.0 - 0.55 * fade);
        let edge = if !lost && drawn(0) > 0.0 {
            (look.live, (200.0 * drawn(0)) as u8)
        } else {
            common::rest_line(&th)
        };
        common::node(surface, *node, CANDIDATES[i], ink, edge, 0);
    }
    for (m, node) in second.iter().enumerate() {
        if drawn(0) <= 0.0 {
            common::node(surface, *node, "", th.ink, common::rest_line(&th), 0);
            continue;
        }
        let who = FIRST[m].0;
        let lost = who != FINAL.0;
        let fade = if lost { drawn(1) } else { 0.0 };
        let ink = kit::faded(look.ground, th.ink, drawn(0) * (1.0 - 0.55 * fade));
        common::node(
            surface,
            *node,
            CANDIDATES[who],
            ink,
            common::rest_line(&th),
            0,
        );
    }
    // The one left, the final at work, or nothing yet.
    let size = scaled(&th, 10) as f32;
    if t > 0.0 {
        common::node(
            surface,
            last,
            CANDIDATES[FINAL.0],
            kit::faded(look.ground, th.ink, t),
            (th.ok, (200.0 * t) as u8),
            (20.0 * t) as u8,
        );
        paint::fill_circle(
            surface,
            last.right() as f32 - size,
            last.y as f32,
            size * 0.7,
            look.ground,
            255,
        );
        common::stand_mark(
            surface,
            last.right() as f32 - size,
            last.y as f32,
            size,
            Stand::Ok,
            look,
            if look.trying || since == REST {
                1.0
            } else {
                kit::mark_drawn(look)
            },
        );
        let _ = common::text_fit(
            surface,
            last.x,
            th.text_top(last.bottom() + scaled(&th, 7), 11),
            th.text(11, kit::faded(look.ground, th.ink_faint, t)),
            FINAL.1,
            last.w,
        );
    } else {
        common::node(surface, last, "", th.ink, common::rest_line(&th), 0);
        if rounds == 1 && !look.trying {
            common::stand_mark(
                surface,
                (last.x + last.w / 2) as f32,
                (last.y + last.h / 2) as f32,
                size,
                Stand::At,
                look,
                1.0,
            );
        }
    }
    if look.trying {
        let b = step_rect(&th, r);
        if rounds < 2 {
            common::button(surface, b, look, 0, "次の比べ合い", ButtonLevel::Normal);
        } else {
            common::button(surface, b, look, 0, "初めから", ButtonLevel::Quiet);
        }
    } else {
        let says = match rounds {
            0 => "2 つずつ比べ、計測のよい方が残る",
            1 => "A と D が残った。決勝を計測している",
            _ => "A 接続を待つ が残った",
        };
        common::foot(
            surface,
            r,
            r.x,
            last.x - scaled(&th, 8),
            None,
            says,
            th.text(11, th.ink_soft),
            1.0,
            look.ground,
        );
    }
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS.max(kit::MARK_MS));
    }
    match look.state {
        ShellPartStateV1::Running => look.moves(),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(kit::MARK_MS).max(MOVE_MS)),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    out.push(step_rect(th, r));
    out
}

fn press(tried: &ShellPartsTryV1, _control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    Some(tried.valued(if tried.value >= 2 { 0 } else { tried.value + 1 }, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "judge-bracket",
    group: ShellPartGroupV1::Decisions,
    name: "比べ合い",
    role: "自己改善の候補を二つずつ計測で比べ、よい方を次へ進める。決まった組は勝った方の線が先へ引かれ、負けた方は淡くなる。決勝の計測中は輪が回り、残った一つに印が付く",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: SHOW_MS + kit::MARK_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! agent-lanes（作業のレーン）: the host's agents of 2026-12-08 side by
//! side, one lane each, on the hours of the day: a bar from when the lane
//! began to when it ended, or to now. The commits are ticks on it; a lane
//! that ended has its mark at its end, one that is still at work has a ring
//! at the line of now, which turns only while the record says it works.
//! How many work at once at now is written by the line. Picking a lane says
//! its branch, its head and how many commits.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The hours shown: from, to (minutes of the day).
const FROM: i32 = 10 * 60;
const TO: i32 = 22 * 60;
/// Now, at rest.
const NOW: i32 = 18 * 60;

/// A lane: its name, when it began, when it ended (`None`: at work), its
/// commits (minutes), and what is said of it.
type Lane = (&'static str, i32, Option<i32>, &'static [i32], &'static str);

const LANES: [Lane; 6] = [
    (
        "pkg",
        10 * 60 + 20,
        None,
        &[11 * 60 + 40, 13 * 60 + 10, 14 * 60 + 50, 16 * 60 + 10],
        "pkg · feature/pkg · 0da12ea · 作業中",
    ),
    (
        "live-swap",
        11 * 60 + 30,
        None,
        &[13 * 60 + 30, 15 * 60 + 40, 16 * 60 + 45, 17 * 60 + 34],
        "live-swap · feature/live-swap · fe49203 · 窓の引き継ぎを作業中",
    ),
    (
        "parts-base",
        12 * 60 + 40,
        Some(15 * 60 + 39),
        &[
            13 * 60 + 30,
            14 * 60 + 5,
            14 * 60 + 40,
            15 * 60 + 10,
            15 * 60 + 39,
        ],
        "parts-base · 99a5e08 · 6 コミット · 基本 26/26",
    ),
    (
        "parts-runs",
        13 * 60 + 10,
        Some(17 * 60 + 33),
        &[
            14 * 60 + 20,
            15 * 60 + 30,
            16 * 60 + 5,
            16 * 60 + 50,
            17 * 60 + 33,
        ],
        "parts-runs · 425ec98 · 8 コミット · 実行 25/25",
    ),
    (
        "parts-chat",
        15 * 60 + 30,
        None,
        &[16 * 60 + 40, 17 * 60 + 35],
        "parts-chat · feature/parts-chat · 作業中（残り 23）",
    ),
    (
        "parts-graphs",
        17 * 60 + 35,
        None,
        &[],
        "parts-graphs · feature/parts-graphs · この組 25 件",
    ),
];

/// The end of each lane after the change of `state`, the lane that
/// changed, and how it stands.
fn ends(state: ShellPartStateV1) -> ([Option<(i32, Work)>; 6], Option<usize>, Work) {
    let mut out: [Option<(i32, Work)>; 6] =
        core::array::from_fn(|k| LANES[k].2.map(|end| (end, Work::Done)));
    let (lane, work) = match state {
        ShellPartStateV1::Running => (None, Work::Running),
        ShellPartStateV1::Done => {
            out[5] = Some((NOW, Work::Done));
            (Some(5), Work::Done)
        }
        ShellPartStateV1::Failed => {
            out[1] = Some((NOW - 25, Work::Failed));
            (Some(1), Work::Failed)
        }
        _ => (None, Work::Waiting),
    };
    (out, lane, work)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

fn name_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 66)
}

fn axis_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 14)
}

fn lane_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + axis_h(th);
    let h = (f.body.bottom() - top) / LANES.len() as i32;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

/// The span of the hours across.
fn span(th: &ShellThemeV1, r: ShellRect) -> (i32, i32) {
    let f = diagram::frame(th, r);
    (f.body.x + name_w(th), f.body.right() - scaled(th, 6))
}

fn x_of(th: &ShellThemeV1, r: ShellRect, minute: i32) -> f32 {
    let (x0, x1) = span(th, r);
    x0 as f32 + (x1 - x0) as f32 * (minute - FROM) as f32 / (TO - FROM) as f32
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (lane_ends, changed, work) = ends(look.state);
    let at_once = lane_ends.iter().filter(|e| e.is_none()).count();
    let aside = super::super::super::format::text(format_args!("12-08 · 同時 {at_once} 本"));
    diagram::head(surface, f.head, "作業のレーン", aside.as_str());
    let (chosen, chose_t) = diagram::chosen(look);
    // The hours.
    let first = lane_rect(&th, r, 0);
    let last = lane_rect(&th, r, LANES.len() - 1);
    for hour in (FROM / 60..=TO / 60).step_by(3) {
        let x = x_of(&th, r, hour * 60);
        paint::line(
            surface,
            (x, first.y as f32),
            (x, last.bottom() as f32),
            1.0,
            th.line,
            diagram::line_alpha(&th) / 2,
        );
        let label = super::super::super::format::text(format_args!("{hour}:00"));
        diagram::fit_center(
            surface,
            x as i32,
            th.text_top(f.body.y + axis_h(&th) / 2 - 1, 11),
            kit::digits(diagram::note(&th, th.ink_dim)),
            label.as_str(),
            scaled(&th, 40),
        );
    }
    // Now.
    let now_x = x_of(&th, r, NOW);
    diagram::dashed(
        surface,
        (now_x, first.y as f32),
        (now_x, last.bottom() as f32),
        1.2,
        look.live,
        200,
        diagram::Dash::of(&th),
        1.0,
    );
    let grow = if look.trying || look.state == ShellPartStateV1::Idle {
        1.0
    } else {
        look.out(0, MOVE_MS * 2)
    };
    for (at, (name, start, _, commits, _)) in LANES.iter().enumerate() {
        let row = lane_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        let mine = changed == Some(at);
        let _ = diagram::fit(
            surface,
            row.x + scaled(&th, 4),
            th.text_top(cy, 11),
            diagram::note(&th, if on || mine { th.ink } else { th.ink_soft }),
            name,
            name_w(&th) - scaled(&th, 6),
        );
        let (end, how) = match lane_ends[at] {
            Some((end, how)) => (end, how),
            None => (
                NOW,
                if work == Work::Running {
                    Work::Running
                } else {
                    Work::Waiting
                },
            ),
        };
        // The bar grows to its new end when the record says it ended.
        let end_now = if mine {
            let was = LANES[at].2.unwrap_or(NOW);
            was as f32 + (end - was) as f32 * grow
        } else {
            end as f32
        };
        let x0 = x_of(&th, r, *start);
        let x1 = x_of(&th, r, 0) + (x_of(&th, r, 60) - x_of(&th, r, 0)) * end_now / 60.0;
        let bar_h = scaled(&th, 6) as f32;
        let color = match how {
            Work::Done => th.ok,
            Work::Failed => th.attention,
            _ => {
                if on {
                    look.live
                } else {
                    th.ink_faint
                }
            }
        };
        paint::line(
            surface,
            (x0 + bar_h / 2.0, cy as f32),
            ((x1 - bar_h / 2.0).max(x0 + bar_h / 2.0), cy as f32),
            bar_h,
            color,
            if how == Work::Done { 120 } else { 150 },
        );
        // The commits.
        for minute in commits.iter() {
            if (*minute as f32) <= end_now {
                let x = x_of(&th, r, *minute);
                paint::line(
                    surface,
                    (x, cy as f32 - bar_h / 2.0 - 1.0),
                    (x, cy as f32 + bar_h / 2.0 + 1.0),
                    1.4,
                    th.ink,
                    200,
                );
            }
        }
        // Its end: a mark, or a ring at now.
        let size = scaled(&th, 9) as f32;
        let show = match how {
            Work::Waiting => lane_ends[at].is_none(),
            _ => true,
        };
        if show && (lane_ends[at].is_none() || mine || how != Work::Done) {
            let ring_work = if how == Work::Waiting {
                Work::Running
            } else {
                how
            };
            let mut still = *look;
            if how == Work::Waiting {
                still.clock_ms = 0;
            }
            diagram::work_mark(
                surface,
                x1 + size / 2.0 + 1.0,
                cy as f32,
                size,
                ring_work,
                &still,
                look.ground,
            );
        } else if how == Work::Done {
            kit::mark(
                surface,
                x1 + 1.0,
                cy as f32 - size / 2.0,
                size,
                kit::Mark::Check,
                1.0,
                th.ok,
            );
        }
    }
    let said = |c: Option<usize>| match c {
        Some(c) => LANES[c].4,
        None => match look.state {
            ShellPartStateV1::Running => "4 本が作業中。点線が今（18:00）",
            ShellPartStateV1::Done => "parts-graphs が終わりました",
            ShellPartStateV1::Failed => "live-swap が止まりました。原因の分からない退行",
            _ => "縦の線はコミット。レーンを選ぶと枝と先頭が出ます",
        },
    };
    let style = diagram::note(
        &th,
        if work == Work::Failed && chosen.is_none() {
            th.attention
        } else {
            th.ink_soft
        },
    );
    let old = (look.trying && look.value != look.was).then(|| said(diagram::was_chosen(look)));
    diagram::foot(
        surface,
        f.foot,
        old,
        said(chosen),
        style,
        chose_t,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    diagram::moving(look, MOVE_MS * 2, ends(look.state).2 == Work::Running)
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..LANES.len() {
        out.push(lane_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, LANES.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-lanes",
    group: ShellPartGroupV1::Graphs,
    name: "作業のレーン",
    role: "ホスト側の担当を 1 本ずつレーンにし、始めから終わり（または今）までの棒とコミットの刻みで並べる。作業中のレーンは今の線で輪を持ち、記録が作業中と言う間だけ回る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: 1_200,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

//! delegate-board（任せた作業の板）: what the person handed to the agents,
//! one row a request — in their own words, to whom, and how far: not
//! started, at work, waiting for the person, done — as four pips. The pips
//! fill as the record says the request moved on; a ring turns only on the
//! one at work. Whether it went in by itself or waits for the person (and
//! why) is the verdict handed on, never decided here. With going ahead by
//! itself stopped, every row waits for the person.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Actor, Work};

/// The steps of a request.
const STEPS: [&str; 4] = ["未着手", "作業中", "確認待ち", "済み"];

/// A request: the person's words, to whom, its step at rest, and what is
/// said of it.
type Request = (&'static str, Actor, usize, &'static str);

const REQUESTS: [Request; 5] = [
    (
        "待機中の CPU を直して",
        Actor::Guest,
        3,
        "displayos の accept4 · 自動で入れた（範囲の中、6 条件）",
    ),
    (
        "rg を入れて",
        Actor::Pkgd,
        1,
        "pkg add ripgrep · 照合しています",
    ),
    (
        "perl が空のファイル",
        Actor::Host,
        1,
        "rootfs の perl が 0 バイト · ホストで組み直し中",
    ),
    (
        "Ctrl+R の文字が出ない",
        Actor::Guest,
        2,
        "履歴検索の表示 · 範囲の外（権限を広げる）で確認待ち",
    ),
    (
        "夜に回数を見張って",
        Actor::Lead,
        0,
        "夜間の自動実行 · 利用量がかかるので、始める前に確認",
    ),
];

/// The step of each request after the change of `state`, the request that
/// moved, and how it stands.
fn steps(state: ShellPartStateV1) -> ([usize; 5], Option<usize>, Work) {
    match state {
        ShellPartStateV1::Running => ([3, 1, 1, 2, 1], Some(4), Work::Running),
        ShellPartStateV1::Done => ([3, 3, 1, 2, 0], Some(1), Work::Done),
        ShellPartStateV1::Failed => ([3, 1, 1, 2, 0], Some(2), Work::Failed),
        ShellPartStateV1::Disabled => ([3, 2, 2, 2, 0], None, Work::Waiting),
        _ => ([3, 1, 1, 2, 0], None, Work::Waiting),
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 160))
}

fn row_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let f = diagram::frame(th, r);
    let top = f.body.y + scaled(th, 14);
    let h = (f.body.bottom() - top) / REQUESTS.len() as i32;
    ShellRect {
        x: f.body.x - scaled(th, 2),
        y: top + h * at as i32,
        w: f.body.w + scaled(th, 4),
        h,
    }
}

/// Where the pips start across, and how far apart they are.
fn pips(th: &ShellThemeV1, r: ShellRect) -> (i32, i32) {
    let f = diagram::frame(th, r);
    let step = scaled(th, 16);
    (f.body.right() - scaled(th, 62) - step * 3, step)
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let disabled = look.state == ShellPartStateV1::Disabled;
    diagram::head(
        surface,
        f.head,
        "任せた作業",
        if disabled {
            "自動は止めた · 毎回確認"
        } else {
            "自動で進める: 範囲の中"
        },
    );
    let (chosen, chose_t) = diagram::chosen(look);
    let (now, mover, work) = steps(look.state);
    let (pip_x, step) = pips(&th, r);
    // The steps' names over the pips, the first and the last.
    let cap_y = th.text_top(f.body.y + scaled(&th, 6), 11);
    for (k, name) in STEPS.iter().enumerate() {
        if k == 0 || k == 3 {
            diagram::fit_center(
                surface,
                pip_x + step * k as i32,
                cap_y,
                diagram::note(&th, th.ink_dim),
                name,
                scaled(&th, 44),
            );
        }
    }
    let moved = look.out(0, SHOW_MS);
    for (at, (words, who, rest, _)) in REQUESTS.iter().enumerate() {
        let row = row_rect(&th, r, at);
        let cy = row.y + row.h / 2;
        let (lit, held) = diagram::touch(look, at as u8);
        let on = chosen == Some(at);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, row, scaled(&th, 4), th.line, wash);
        }
        let strength = if disabled { 0.6 } else { 1.0 };
        let (_, appear) = diagram::appear(&th, look, at);
        let s = strength * appear;
        diagram::glyph(
            surface,
            (row.x + scaled(&th, 9)) as f32,
            cy as f32,
            scaled(&th, 8) as f32,
            who.shape(),
            who.color(&th),
            s,
        );
        let x = row.x + scaled(&th, 18);
        let _ = diagram::fit(
            surface,
            x,
            th.text_top(cy, 11),
            diagram::note(&th, kit::faded(look.ground, th.ink, s)),
            words,
            pip_x - scaled(&th, 10) - x,
        );
        // The pips: filled up to the step, the one that moved filling.
        let target = now[at];
        let from = *rest;
        let fill_to = if mover == Some(at) && !look.trying {
            from as f32 + (target as f32 - from as f32) * moved
        } else {
            target as f32
        };
        let mine = mover == Some(at);
        let color = if mine {
            diagram::work_color(&th, work, look.live)
        } else if target == 3 {
            th.ok
        } else if target == 2 {
            th.attention
        } else {
            th.ink_soft
        };
        if pip_x > x {
            paint::line(
                surface,
                (pip_x as f32, cy as f32),
                ((pip_x + step * 3) as f32, cy as f32),
                1.0,
                th.line,
                diagram::line_alpha(&th),
            );
            if fill_to > 0.0 {
                paint::line(
                    surface,
                    (pip_x as f32, cy as f32),
                    (pip_x as f32 + step as f32 * fill_to, cy as f32),
                    2.0,
                    kit::faded(look.ground, color, s),
                    220,
                );
            }
        }
        for k in 0..4 {
            let px = (pip_x + step * k as i32) as f32;
            let reached = k as f32 <= fill_to + 0.001;
            let radius = scaled(&th, 3) as f32;
            paint::fill_circle(surface, px, cy as f32, radius + 1.5, look.ground, 255);
            if reached {
                paint::fill_circle(
                    surface,
                    px,
                    cy as f32,
                    radius,
                    kit::faded(look.ground, color, s),
                    255,
                );
            } else {
                paint::ring(surface, px, cy as f32, radius, 1.1, th.ink_dim, 170);
            }
        }
        if mine && work != Work::Waiting {
            let size = scaled(&th, 10) as f32;
            diagram::work_mark(
                surface,
                (pip_x + step * target as i32) as f32,
                cy as f32,
                size,
                work,
                look,
                look.ground,
            );
        }
        // The step in words, at the right.
        let word = if mine && work == Work::Failed {
            "止まった"
        } else {
            STEPS[target]
        };
        let _ = diagram::fit(
            surface,
            pip_x + step * 3 + scaled(&th, 10),
            th.text_top(cy, 11),
            diagram::note(
                &th,
                kit::faded(
                    look.ground,
                    if mine && work == Work::Failed {
                        th.attention
                    } else {
                        th.ink_soft
                    },
                    s,
                ),
            ),
            word,
            row.right() - (pip_x + step * 3 + scaled(&th, 10)),
        );
    }
    let said = |c: Option<usize>| match c {
        Some(c) => REQUESTS[c].3,
        None => match look.state {
            ShellPartStateV1::Running => "夜の見張りを始めました。利用量の上限は本人が決めた値",
            ShellPartStateV1::Done => "rg が入りました（範囲の中、自動）",
            ShellPartStateV1::Failed => "perl の組み直しが止まりました。証拠つきで報告",
            ShellPartStateV1::Disabled => "自動で進めるのを止めています。入れる前に毎回確認",
            _ => "5 件を任せています。行を選ぶと中身が出ます",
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
    diagram::moving(
        look,
        SHOW_MS.max(diagram::appear_ms(REQUESTS.len())).max(MOVE_MS),
        steps(look.state).2 == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    for at in 0..REQUESTS.len() {
        out.push(row_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, REQUESTS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "delegate-board",
    group: ShellPartGroupV1::Graphs,
    name: "任せた作業の板",
    role: "本人が任せた頼みを 1 行ずつ、本人の言葉と任せた先、未着手・作業中・確認待ち・済みの 4 つの点で示す。自動で入ったか、確認待ちか（理由つき）は渡された判定をそのまま出す。自動を止めると全部が確認待ちになる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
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

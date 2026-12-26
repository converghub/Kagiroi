//! agent-loop（作業の繰り返し）: the round one self-improvement goes —
//! look into it, ask the host, build, compare on a cloned VM, the gate,
//! swap, make sure — and back to looking. The stops stand on a ring; the
//! token at the stop the record is in moves round on a spring when the
//! record says the work moved on, and the ring fills behind it. Its ring
//! turns only while that stop works. A swap taken back ends the round with
//! a cross and a dashed way back to the start; beside the ring, which
//! round it is and where it stands.

use super::super::super::layout::ShellRect;
use super::super::super::motion::MOVE_MS;
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::diagram::{self, Work};

/// The stops, and what is done at each.
const STOPS: [(&str, &str); 7] = [
    ("調べる", "調べる · 回数と KLog2 を、動かしたまま見る"),
    (
        "頼む",
        "頼む · 証拠を付けて、ホスト側の Claude にビルドを頼む",
    ),
    ("作る", "作る · ホストで直してビルド（11.3 秒）、check"),
    ("比べる", "比べる · 複製した VM で、基準と候補を交互に"),
    ("関門", "関門 · 6 条件。範囲の中なら確認なしで進む"),
    ("入れ替え", "入れ替え · 動かしたまま替え、20 秒正常を待つ"),
    (
        "確かめる",
        "確かめる · 回数が 0 になったかを見て、本人に知らせる",
    ),
];

/// Where the round stands in `state`: the stop, how it stands, and the
/// round's number.
fn round(state: ShellPartStateV1) -> (usize, Work, u32) {
    match state {
        ShellPartStateV1::Running => (3, Work::Running, 2),
        ShellPartStateV1::Done => (6, Work::Done, 2),
        ShellPartStateV1::Failed => (5, Work::Failed, 1),
        _ => (0, Work::Waiting, 3),
    }
}

/// How long the token takes to settle at its stop.
const TOKEN_MS: u64 = 900;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 272), scaled(th, 176))
}

/// The ring: its middle and its two radii.
fn ring(th: &ShellThemeV1, r: ShellRect) -> (f32, f32, f32, f32) {
    let f = diagram::frame(th, r);
    let rx = scaled(th, 58) as f32;
    let ry = (f.body.h as f32 / 2.0 - scaled(th, 10) as f32).max(8.0);
    let cx = f.body.x as f32 + scaled(th, 64) as f32 + rx;
    let cy = f.body.y as f32 + f.body.h as f32 / 2.0;
    (cx, cy, rx, ry)
}

/// The point at `at` stops round the ring (0 at the top, clockwise).
fn point(ring: (f32, f32, f32, f32), at: f32) -> (f32, f32) {
    let (cx, cy, rx, ry) = ring;
    let a = at / STOPS.len() as f32 * core::f32::consts::TAU;
    (cx + libm::sinf(a) * rx, cy - libm::cosf(a) * ry)
}

/// The box of stop `at`'s label, which is also its control.
fn stop_rect(th: &ShellThemeV1, r: ShellRect, at: usize) -> ShellRect {
    let rg = ring(th, r);
    let (x, y) = point(rg, at as f32);
    let w = scaled(th, 56);
    let h = scaled(th, 16);
    let a = at as f32 / STOPS.len() as f32 * core::f32::consts::TAU;
    let (s, c) = (libm::sinf(a), libm::cosf(a));
    let gap = scaled(th, 8) as f32;
    let (lx, ly) = if s > 0.35 {
        (x + gap, y - h as f32 / 2.0)
    } else if s < -0.35 {
        (x - gap - w as f32, y - h as f32 / 2.0)
    } else if c > 0.0 {
        // The top: beside it, where the ring leaves room.
        (x + gap, y - h as f32 / 2.0)
    } else {
        (x - w as f32 / 2.0, y + gap)
    };
    let f = diagram::frame(th, r);
    ShellRect {
        x: (lx as i32).clamp(f.body.x, f.body.right() - w),
        y: (ly as i32).clamp(f.body.y, f.body.bottom() - h),
        w,
        h,
    }
}

/// Where the token stands, in stops.
fn token(look: &PartLook) -> f32 {
    let (at, _, _) = round(look.state);
    if look.trying || look.at_rest_now() || look.clock_ms == 0 || at == 0 {
        return at as f32;
    }
    // Drawn where it goes once it stays within a pixel of it: its last
    // swings would only flip a pixel there and back (`kit::spring_settled`).
    let spring = Spring {
        from: (at - 1) as f32,
        speed: 0.0,
        to: at as f32,
        at_ms: 0,
    };
    kit::spring_settled(&spring, look.since_ms, STOP_PX).0
}

/// About how far apart two stops are along the ring, in pixels at the
/// look's normal text size: the token's spring rests by them.
const STOP_PX: f32 = 50.0;

fn arc(
    surface: &mut Surface<'_>,
    rg: (f32, f32, f32, f32),
    from: f32,
    to: f32,
    thick: f32,
    color: Rgb,
    alpha: u8,
) {
    if to <= from {
        return;
    }
    let steps = libm::ceilf((to - from) * 10.0).max(1.0) as usize;
    let mut last = point(rg, from);
    for k in 1..=steps {
        let p = point(rg, from + (to - from) * k as f32 / steps as f32);
        paint::line(surface, last, p, thick, color, alpha);
        last = p;
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let f = diagram::frame(&th, r);
    let (at, work, no) = round(look.state);
    diagram::head(surface, f.head, "作業の繰り返し", "displayos の accept4");
    let (chosen, chose_t) = diagram::chosen(look);
    let rg = ring(&th, r);
    let n = STOPS.len() as f32;
    let drawn = diagram::drawn(look, 0);
    // The whole ring, quiet, drawn in as the state shows.
    arc(
        surface,
        rg,
        0.0,
        n * drawn,
        1.2,
        th.line,
        diagram::line_alpha(&th),
    );
    // Behind the token, filled.
    let tk = token(look);
    let color = diagram::work_color(&th, work, look.live);
    if work != Work::Waiting {
        arc(surface, rg, 0.0, tk.max(0.0), 2.4, color, 220);
    }
    // A swap taken back: the rest of the round is skipped, dashed, back to
    // the start.
    if work == Work::Failed {
        let left = (n - at as f32) * diagram::drawn(look, 3);
        let steps = libm::ceilf(left * 10.0).max(1.0) as usize;
        let mut last = point(rg, at as f32);
        for k in 1..=steps {
            let p = point(rg, at as f32 + left * k as f32 / steps as f32);
            if k % 2 == 1 {
                paint::line(surface, last, p, 1.6, th.attention, 200);
            }
            last = p;
        }
    }
    // The stops.
    for (k, (name, _)) in STOPS.iter().enumerate() {
        let p = point(rg, k as f32);
        let reached = work != Work::Waiting && (k as f32) <= tk + 0.001;
        let on = chosen == Some(k);
        let (lit, held) = diagram::touch(look, k as u8);
        let rect = stop_rect(&th, r, k);
        let wash = diagram::wash(lit, held) + if on { (20.0 * chose_t) as u8 } else { 0 };
        if wash > 0 {
            paint::fill_round_rect(surface, rect, scaled(&th, 4), th.line, wash);
        }
        let dot = scaled(&th, 3) as f32;
        paint::fill_circle(surface, p.0, p.1, dot + 1.5, look.ground, 255);
        if reached {
            paint::fill_circle(surface, p.0, p.1, dot, color, 255);
        } else {
            paint::ring(surface, p.0, p.1, dot, 1.2, th.ink_faint, 200);
        }
        let ink = if on || k == at && work != Work::Waiting {
            th.ink
        } else {
            th.ink_soft
        };
        let (_, strength) = diagram::appear(&th, look, k);
        diagram::fit_center(
            surface,
            rect.x + rect.w / 2,
            th.text_top(rect.y + rect.h / 2, 11),
            diagram::note(&th, kit::faded(look.ground, ink, strength)),
            name,
            rect.w,
        );
    }
    // The token.
    if work != Work::Waiting {
        let p = point(rg, tk);
        let size = scaled(&th, 12) as f32;
        diagram::work_mark(surface, p.0, p.1, size, work, look, look.ground);
    } else {
        let p = point(rg, 0.0);
        paint::ring(
            surface,
            p.0,
            p.1,
            scaled(&th, 6) as f32,
            1.6,
            th.ink_faint,
            220,
        );
    }
    // In the middle: the round.
    let round_words = super::super::super::format::text(format_args!("{no} 周目"));
    diagram::fit_center(
        surface,
        rg.0 as i32,
        th.text_top(rg.1 as i32 - scaled(&th, 6), 12),
        diagram::value(&th, th.ink),
        round_words.as_str(),
        scaled(&th, 64),
    );
    let now = match work {
        Work::Waiting => "待機",
        Work::Running => "比べている",
        Work::Done => "直った",
        Work::Failed => "戻した",
    };
    diagram::fit_center(
        surface,
        rg.0 as i32,
        th.text_top(rg.1 as i32 + scaled(&th, 8), 11),
        diagram::note(
            &th,
            if work == Work::Failed {
                th.attention
            } else {
                th.ink_soft
            },
        ),
        now,
        scaled(&th, 64),
    );
    let said = |c: Option<usize>| match c {
        Some(c) => STOPS[c].1,
        None => match look.state {
            ShellPartStateV1::Running => "2 周目、比べています。複製した VM 1 台",
            ShellPartStateV1::Done => "確かめた: accept4 は 0 回。この周で終わり",
            ShellPartStateV1::Failed => "1 周目は入れ替えで戻り、調べるに戻った",
            _ => "前の 2 周で直った。止まりを選ぶと中身が出ます",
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
    let (_, work, _) = round(look.state);
    if !look.trying && work != Work::Waiting && look.within(TOKEN_MS) {
        return true;
    }
    diagram::moving(
        look,
        diagram::drawn_ms(3)
            .max(diagram::appear_ms(STOPS.len()))
            .max(MOVE_MS),
        work == Work::Running,
    )
}

fn controls(th: &ShellThemeV1, r: ShellRect, _look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    for at in 0..STOPS.len() {
        out.push(stop_rect(th, r, at));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    diagram::choose(tried, control, STOPS.len(), now_ms)
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "agent-loop",
    group: ShellPartGroupV1::Graphs,
    name: "作業の繰り返し",
    role: "調べる、頼む、作る、比べる、関門、入れ替え、確かめる、の輪と、今の位置と何周目か。印は記録が次へ進んだと言うときだけばねで回り、戻したときは始めへの点線と 戻した印",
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

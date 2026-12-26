//! collaboration-stream（共同の作業の流れ）: what passed between Claude
//! Code in the guest, Claude on the host and the person, in the order it
//! happened: a row each, with its time, who it came from and went to on
//! three lanes, and what it was. A row that arrives puts its dot on its
//! sender's lane, then draws its line to whom it went, and its words come
//! up; the stream moves up to keep the newest in view. Something that did
//! not reach the other side ends its line in a cross and says why.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, STROKE_MS, ease_out};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::text_field::{eased, landed};
use super::super::motion::progress;
use super::super::{
    PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1, ShellPartsTryV1, kit,
    scaled,
};
use super::ai_answer::{self, Who, arrived, coming};

/// One thing that passed: when, from whom, to whom (none: said for all),
/// what, and whether it reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) struct Passed<'a> {
    pub when: &'a str,
    pub from: Who,
    pub to: Option<Who>,
    pub what: &'a str,
    pub reached: bool,
}

/// The lanes, left to right.
const LANES: [Who; 3] = [Who::Person, Who::Guest, Who::Host];

fn lane_of(who: Who) -> usize {
    LANES.iter().position(|w| *w == who).unwrap_or(1)
}

fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 24)
}

fn head_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 20)
}

fn time_w(th: &ShellThemeV1) -> i32 {
    scaled(th, 36)
}

fn lane_gap(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

/// The middle of lane `k` in a stream drawn from `x`.
fn lane_x(th: &ShellThemeV1, x: i32, k: usize) -> i32 {
    x + time_w(th) + scaled(th, 8) + k as i32 * lane_gap(th)
}

/// The lanes' heads and guides in `r`.
fn draw_lanes(surface: &mut Surface<'_>, r: ShellRect, list: ShellRect) {
    let th = surface.th;
    let cy = r.y + head_h(&th) / 2;
    for (k, who) in LANES.iter().enumerate() {
        let cx = lane_x(&th, r.x, k);
        let style = th.text(10, th.ink_faint);
        let w = paint::measure(who.short(), style);
        let _ = paint::text(
            surface,
            cx - w / 2,
            th.text_top(cy, 10),
            style,
            who.short(),
            w + 1,
        );
        paint::blend_rect(
            surface,
            ShellRect {
                x: cx,
                y: list.y,
                w: 1,
                h: list.h,
            },
            th.line,
            th.line_alpha.max(24),
        );
    }
}

/// One row with its middle at `cy`: drawn `t` of the way (its dot, then
/// its line, then its words), `strength` strong.
fn draw_passed(
    surface: &mut Surface<'_>,
    r: ShellRect,
    cy: i32,
    passed: &Passed<'_>,
    arrival: Option<u64>,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let (dy, strength) = coming(&th, arrival);
    if strength <= 0.0 {
        return;
    }
    let cy = cy + dy;
    let line = arrival.map_or(1.0, |t| eased(Some(t), SHOW_MS / 2, STROKE_MS));
    let mark = arrival.map_or(1.0, |t| {
        landed(Some(t.saturating_sub(SHOW_MS / 2 + STROKE_MS)))
    });
    let time = kit::digits(th.text(10, kit::faded(ground, th.ink_faint, strength)));
    let _ = paint::text(
        surface,
        r.x,
        th.text_top(cy, 10),
        time,
        passed.when,
        time_w(&th),
    );
    let from_x = lane_x(&th, r.x, lane_of(passed.from));
    let hue = kit::faded(ground, passed.from.hue(&th, accent), strength);
    if let Some(to) = passed.to {
        let to_x = lane_x(&th, r.x, lane_of(to));
        let color = if passed.reached {
            kit::faded(ground, th.ink_faint, strength)
        } else {
            th.attention
        };
        let end = from_x as f32 + (to_x - from_x) as f32 * line;
        paint::line(
            surface,
            (from_x as f32, cy as f32),
            (end, cy as f32),
            1.2,
            color,
            255,
        );
        if line >= 1.0 {
            let dir = if to_x > from_x { -1.0 } else { 1.0 };
            let arm = scaled(&th, 3) as f32;
            if passed.reached {
                for dyy in [-arm, arm] {
                    paint::line(
                        surface,
                        (end, cy as f32),
                        (end + dir * arm, cy as f32 + dyy),
                        1.2,
                        color,
                        255,
                    );
                }
            } else {
                let size = scaled(&th, 9) as f32;
                kit::mark(
                    surface,
                    end - size / 2.0,
                    cy as f32 - size / 2.0,
                    size,
                    kit::Mark::Cross,
                    mark,
                    th.attention,
                );
            }
        }
    }
    paint::fill_circle(
        surface,
        from_x as f32,
        cy as f32,
        scaled(&th, 3) as f32 + 0.5,
        hue,
        255,
    );
    let words_x = lane_x(&th, r.x, LANES.len() - 1) + scaled(&th, 14);
    let words_s = strength * arrival.map_or(1.0, |t| eased(Some(t), SHOW_MS / 2, SHOW_MS));
    let ink = if passed.reached {
        th.ink_soft
    } else {
        th.attention
    };
    let style = th.text(12, kit::faded(ground, ink, words_s));
    let shown = ai_answer::fit(passed.what, style, r.right() - words_x);
    let _ = paint::text(
        surface,
        words_x,
        th.text_top(cy, 12),
        style,
        &shown,
        r.right() - words_x,
    );
}

// ---- the sample: the night the busy accept4 was mended ----------------------------------

const STREAM: [Passed<'static>; 6] = [
    Passed {
        when: "12:04",
        from: Who::Guest,
        to: Some(Who::Host),
        what: "依頼 1 件、証拠 2 件",
        reached: true,
    },
    Passed {
        when: "12:04",
        from: Who::Host,
        to: None,
        what: "受け取りました",
        reached: true,
    },
    Passed {
        when: "12:05",
        from: Who::Host,
        to: None,
        what: "ビルド 11.3 秒 · check 合格",
        reached: true,
    },
    Passed {
        when: "12:06",
        from: Who::Host,
        to: Some(Who::Guest),
        what: "候補 9c41e0",
        reached: true,
    },
    Passed {
        when: "12:06",
        from: Who::Guest,
        to: Some(Who::Person),
        what: "確認待ち 1 件",
        reached: true,
    },
    Passed {
        when: "12:07",
        from: Who::Person,
        to: Some(Who::Guest),
        what: "入れる",
        reached: true,
    },
];
const LOST: Passed<'static> = Passed {
    when: "12:06",
    from: Who::Host,
    to: Some(Who::Guest),
    what: "届かない（MCP の接続が切れた）",
    reached: false,
};
/// Most rows in view.
const ROWS: usize = 5;
/// When each row arrives in the sample to try.
const ARRIVALS: [u64; 6] = [0, 500, 1_100, 1_700, 2_300, 3_000];
/// How long a row takes from arriving to its words being there.
const LAND_MS: u64 = SHOW_MS / 2 + STROKE_MS + kit::MARK_MS;

fn width(th: &ShellThemeV1) -> i32 {
    scaled(th, 272)
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (
        width(th),
        head_h(th) + row_h(th) * ROWS as i32 + scaled(th, 2),
    )
}

/// Draws the stream: `rows` (each with since when it arrived), moved up
/// `scroll` rows.
fn draw_stream(
    surface: &mut Surface<'_>,
    r: ShellRect,
    look: &PartLook,
    rows: &[(Passed<'_>, Option<u64>)],
    scroll: f32,
) {
    let th = surface.th;
    let list = ShellRect {
        y: r.y + head_h(&th),
        h: row_h(&th) * ROWS as i32,
        ..r
    };
    draw_lanes(surface, r, list);
    let top = list.y - libm::roundf(scroll * row_h(&th) as f32) as i32;
    kit::inside(surface, list, |surface, at| {
        let (dx, dy) = (at.x - list.x, at.y - list.y);
        for (k, (passed, since)) in rows.iter().enumerate() {
            let cy = top + dy + k as i32 * row_h(&th) + row_h(&th) / 2;
            if cy + row_h(&th) < at.y || cy - row_h(&th) > at.bottom() {
                continue;
            }
            draw_passed(
                surface,
                ShellRect {
                    x: list.x + dx,
                    ..list
                },
                cy,
                passed,
                *since,
                look.live,
                look.ground,
            );
        }
    });
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = moving.then_some(look.since_ms);
    let landing = t.filter(|t| *t < LAND_MS);
    let mut rows = [(STREAM[0], None); 6];
    for (k, slot) in rows.iter_mut().enumerate() {
        slot.0 = STREAM[k];
    }
    match look.state {
        ShellPartStateV1::Running => {
            // The fifth row has just arrived.
            rows[4].1 = landing;
            draw_stream(surface, r, look, &rows[..5], 0.0);
        }
        ShellPartStateV1::Done => {
            // The person's answer arrives and the stream moves up for it.
            rows[5].1 = landing;
            let scroll = ease_out(progress(t.unwrap_or(u64::MAX), MOVE_MS));
            draw_stream(surface, r, look, &rows, scroll);
        }
        ShellPartStateV1::Failed => {
            rows[3] = (LOST, landing);
            draw_stream(surface, r, look, &rows[..4], 0.0);
        }
        _ => draw_stream(surface, r, look, &rows[..5], 0.0),
    }
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let moving = look.clock_ms != 0 && !look.at_rest_now();
    let t = if moving { look.since_ms } else { u64::MAX };
    let (n, _) = arrived(&ARRIVALS, t);
    let mut rows = [(STREAM[0], None); 6];
    for (k, slot) in rows.iter_mut().enumerate() {
        let s = t.saturating_sub(ARRIVALS[k]);
        *slot = (STREAM[k], (moving && s < LAND_MS).then_some(s));
    }
    let scroll = if n > ROWS {
        ease_out(progress(t - ARRIVALS[ROWS], MOVE_MS))
    } else {
        0.0
    };
    draw_stream(surface, r, look, &rows[..n.max(1)], scroll);
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        if look.trying {
            draw_try(surface, r, look);
        } else {
            draw_state(surface, r, look);
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.within(ARRIVALS[5] + LAND_MS.max(MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Running | ShellPartStateV1::Failed => look.within(LAND_MS),
        ShellPartStateV1::Done => look.within(LAND_MS.max(MOVE_MS)),
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    look.state = if !look.at_rest_now() && look.since_ms < ARRIVALS[5] + LAND_MS {
        ShellPartStateV1::Running
    } else {
        ShellPartStateV1::Done
    };
    look
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "collaboration-stream",
    group: ShellPartGroupV1::Chat,
    name: "共同の作業の流れ",
    role: "ゲストの Claude、ホスト側の Claude、本人の間を渡ったもの（依頼、結果、確認）を、時刻と送り手・受け手のレーンで時系列に並べる",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
    ],
    size,
    draw,
    moving,
    play_ms: ARRIVALS[5] + LAND_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    try_look,
    ..PartV1::BASE
};

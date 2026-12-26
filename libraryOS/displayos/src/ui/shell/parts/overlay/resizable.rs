//! resizable（大きさを変える境）: the edge between two panes of the work
//! area — the terminal and the panels — that sets how wide each is. The
//! pointer comes near and the edge lights; picked up, the places it snaps
//! to show as seats in dots, as a carried panel's do, and wherever it is
//! dropped it settles on the spring. The keys move it a step at a time; at
//! the narrowest a pane may be it stops, springs back a little and says
//! so. While it is dragged both panes follow it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TICKER_MS, TOUCH_MS, ease_out};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::{progress, spring::Spring};
use super::super::{
    Controls, PartLook, PartV1, REST, SPRING, ShellPartGroupV1, ShellPartStateV1,
    ShellPartStatusV1, ShellPartsTryV1, kit, scaled,
};
use super::popover::{self, draw_keys, key_rects, ticker_ms};

/// Where the edge stands as the sample starts, the places it snaps to,
/// how far a key moves it, and the narrowest a pane may be.
const START: f32 = 0.62;
const SNAPS: [f32; 4] = [0.3, 0.5, 0.62, 0.7];
const STEP: f32 = 0.05;
const LEAST: f32 = 0.25;

/// How fast the edge bounces back at the narrowest, in widths a second.
const BOUNCE: f32 = 0.9;

/// The pixels the area is across at the normal text size (`full_size`): the
/// spring moves in widths and rests by the pixels they are drawn as.
const AREA_PX: f32 = 380.0;

/// The spring of a state's cell let go at half, and of one that bounced
/// off the narrowest the panels may be.
const LET_GO: Spring = Spring {
    from: 0.53,
    speed: -0.4,
    to: 0.5,
    at_ms: 0,
};
const BOUNCED: Spring = Spring {
    from: 1.0 - LEAST,
    speed: BOUNCE,
    to: 1.0 - LEAST,
    at_ms: 0,
};

const KEYS: [&str; 3] = ["←", "→", "Esc"];

/// How large the sample to try is; a state's cell leaves out the keys.
fn size(th: &ShellThemeV1) -> (i32, i32) {
    let (w, h) = full_size(th);
    (w, h - super::popover::keys_room(th))
}

fn full_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 380), scaled(th, 222))
}

/// The area the panes share.
fn area(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x,
        y: r.y + scaled(th, 24),
        w: r.w,
        h: r.h - scaled(th, 24) - scaled(th, 30),
    }
}

/// Where the edge stands when it is `at` of the way across.
fn edge_x(th: &ShellThemeV1, r: ShellRect, at: f32) -> i32 {
    let a = area(th, r);
    a.x + libm::roundf(a.w as f32 * at) as i32
}

fn grip(th: &ShellThemeV1, r: ShellRect, at: f32) -> ShellRect {
    let a = area(th, r);
    let x = edge_x(th, r, at);
    let w = scaled(th, 12);
    ShellRect {
        x: x - w / 2,
        y: a.y + scaled(th, 4),
        w,
        h: a.h - scaled(th, 8),
    }
}

/// The seat of the place `at` the edge snaps to.
fn seat(th: &ShellThemeV1, r: ShellRect, at: f32) -> ShellRect {
    let a = area(th, r);
    let x = edge_x(th, r, at);
    let w = scaled(th, 16);
    ShellRect {
        x: x - w / 2,
        y: a.y + scaled(th, 10),
        w,
        h: a.h - scaled(th, 20),
    }
}

fn keys_at(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    key_rects(
        th,
        r.x + scaled(th, 2),
        r.bottom() - scaled(th, 11),
        r.right(),
        KEYS,
    )
}

/// What the sample shows in `look`.
struct Shown {
    /// Where the edge stands, and where it goes.
    at: f32,
    to: f32,
    /// Where it was before its last move, for the digits.
    from: f32,
    moved_ms: u64,
    /// It is held, and since when its seats show.
    held: Option<u64>,
    /// It stopped at the narrowest, on this side (-1 left, 1 right).
    stopped: Option<(i32, u64)>,
    lit: f32,
    disabled: bool,
}

/// The pointer's path in a state's cell while the edge is dragged: from
/// where it starts toward the left, past half way, back to half.
fn dragged_at(since_ms: u64) -> f32 {
    let t = progress(since_ms, DRAG_MS);
    let ease = |p: f32| ease_out(p.clamp(0.0, 1.0));
    if t < 0.6 {
        START + (0.44 - START) * ease(t / 0.6)
    } else {
        0.44 + (0.5 - 0.44) * ease((t - 0.6) / 0.4)
    }
}

const DRAG_MS: u64 = 900;

fn shown(look: &PartLook) -> Shown {
    let clock = look.clock_ms;
    let since = if clock == 0 { REST } else { look.since_ms };
    if look.trying {
        let spring = look.spring;
        let (at, _) = look.spring_settled(AREA_PX);
        let held = look.value & 1 != 0;
        let side = match (look.value >> 1) & 3 {
            1 => Some(-1),
            2 => Some(1),
            _ => None,
        };
        return Shown {
            at,
            to: spring.to,
            from: spring.from,
            moved_ms: if clock == 0 {
                REST
            } else {
                clock.saturating_sub(spring.at_ms)
            },
            held: held.then_some(since),
            stopped: side.map(|s| (s, since)),
            lit: match look.touch_of(0) {
                Touch::Rest => 0.0,
                _ => 1.0,
            },
            disabled: false,
        };
    }
    let base = Shown {
        at: START,
        to: START,
        from: START,
        moved_ms: REST,
        held: None,
        stopped: None,
        lit: 0.0,
        disabled: false,
    };
    match look.state {
        ShellPartStateV1::Hover => Shown {
            lit: look.out(0, TOUCH_MS),
            ..base
        },
        ShellPartStateV1::Pressed => Shown {
            held: Some(since),
            lit: 1.0,
            ..base
        },
        // Dragged: both panes follow the pointer.
        ShellPartStateV1::Running => {
            let at = if since == REST {
                0.5
            } else {
                dragged_at(since)
            };
            Shown {
                at,
                to: at,
                held: Some(REST),
                lit: 1.0,
                ..base
            }
        }
        // Let go at half: it settles on the spring, the digits roll.
        ShellPartStateV1::Done => {
            let (at, _) = kit::spring_settled(&LET_GO, since, AREA_PX);
            Shown {
                at,
                to: 0.5,
                from: START,
                moved_ms: since,
                ..base
            }
        }
        // At the narrowest the panels may be: it bounces back and says so.
        ShellPartStateV1::Failed => {
            let (at, _) = kit::spring_settled(&BOUNCED, since, AREA_PX);
            Shown {
                at,
                to: 1.0 - LEAST,
                from: 1.0 - LEAST,
                stopped: Some((1, since)),
                ..base
            }
        }
        ShellPartStateV1::Disabled => Shown {
            disabled: true,
            ..base
        },
        _ => base,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        draw_inside(surface, super::popover::with_keys(&th, r, look), look)
    });
}

fn draw_inside(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let s = shown(look);
    let a = area(&th, r);
    // How wide each is, the digits rolling to where it goes.
    let pct = |f: f32| libm::roundf(f * 100.0) as u32;
    let style = kit::digits(th.text(12, th.ink_soft));
    let rolling = (s.moved_ms != REST && pct(s.from) != pct(s.to)).then_some(s.moved_ms);
    let cy = r.y + scaled(&th, 10);
    let mut x = r.x + scaled(&th, 4);
    for (k, (name, value, was)) in [
        ("端末", pct(s.to), pct(s.from)),
        ("パネル", 100 - pct(s.to), 100 - pct(s.from)),
    ]
    .iter()
    .enumerate()
    {
        if k == 1 {
            x += paint::text(
                surface,
                x,
                th.text_top(cy, 12),
                th.text(12, th.ink_faint),
                "・",
                scaled(&th, 20),
            ) + scaled(&th, 4);
        }
        x += paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            name,
            scaled(&th, 60),
        ) + scaled(&th, 6);
        let w2 = kit::ticker_width(style, 2);
        kit::ticker(
            surface,
            x + w2,
            th.text_top(cy, 12),
            style,
            super::super::super::format::text(format_args!("{was}")).as_str(),
            super::super::super::format::text(format_args!("{value}")).as_str(),
            2,
            rolling,
            TICKER_MS,
        );
        x += w2 + scaled(&th, 2);
        x += paint::text(
            surface,
            x,
            th.text_top(cy, 12),
            th.text(12, th.ink_soft),
            "%",
            scaled(&th, 20),
        ) + scaled(&th, 10);
    }
    if let Some((side, since)) = s.stopped {
        let t = if since == REST {
            1.0
        } else {
            ease_out(progress(since, MOVE_MS))
        };
        let words = if side < 0 {
            "端末は 25% より狭くできません"
        } else {
            "パネルは 25% より狭くできません"
        };
        let _ = paint::text_right(
            surface,
            r.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            th.text(11, kit::faded(look.ground, th.attention, t)),
            words,
            r.w / 2,
        );
    } else if s.disabled {
        let _ = paint::text_right(
            surface,
            r.right() - scaled(&th, 4),
            th.text_top(cy, 11),
            th.text(11, th.ink_faint),
            "全画面の窓があるので動かせません",
            r.w / 2,
        );
    }
    // The panes: the terminal on the left, the panels on the right.
    let ex = edge_x(&th, r, s.at);
    let gap = scaled(&th, 3);
    let left = ShellRect {
        x: a.x,
        y: a.y,
        w: ex - gap - a.x,
        h: a.h,
    };
    let right = ShellRect {
        x: ex + gap,
        y: a.y,
        w: a.right() - ex - gap,
        h: a.h,
    };
    widgets::card(surface, left);
    widgets::card(surface, right);
    popover::clipped(surface, kit::grown(left, -2), |surface| {
        for (k, line) in [
            "kagi-sh › pkg gens",
            "43  ripgrep を入れた",
            "42  displayos を 9c41e0 に",
            "kagi-sh › ",
        ]
        .iter()
        .enumerate()
        {
            let _ = paint::text(
                surface,
                left.x + scaled(&th, 10),
                left.y + scaled(&th, 10) + k as i32 * scaled(&th, 18),
                kit::digits(th.text(12, if k % 3 == 0 { th.ink } else { th.ink_soft })),
                line,
                left.w - scaled(&th, 16),
            );
        }
    });
    popover::clipped(surface, kit::grown(right, -2), |surface| {
        for k in 0..3 {
            let c = ShellRect {
                x: right.x + scaled(&th, 8),
                y: right.y + scaled(&th, 8) + k * scaled(&th, 40),
                w: right.w - scaled(&th, 16),
                h: scaled(&th, 32),
            };
            paint::fill_round_rect(surface, c, th.radius(), th.line, 12);
            let _ = paint::text(
                surface,
                c.x + scaled(&th, 8),
                th.text_top(c.y + c.h / 2, 11),
                th.text(11, th.ink_faint),
                ["フレーム", "サービス", "窓"][k as usize],
                c.w - scaled(&th, 12),
            );
        }
    });
    // The seats, while it is held.
    if let Some(since) = s.held {
        let t = if since == REST {
            1.0
        } else {
            ease_out(progress(since, SHOW_MS))
        };
        for snap in SNAPS {
            if (snap - s.to).abs() < 0.001 && !look.trying {
                continue;
            }
            let color = kit::faded(look.ground, look.live, t);
            widgets::seat(surface, seat(&th, r, snap), color);
        }
    }
    // The edge: a line, and the grip on it, lit when touched and held.
    let held = s.held.is_some();
    let g = grip(&th, r, s.at);
    let lit = if held { 1.0 } else { s.lit };
    let color = if s.disabled {
        th.ink_dim
    } else if held {
        look.live
    } else {
        paint::mix(th.ink_faint, th.ink, lit)
    };
    paint::fill_rect(
        surface,
        ShellRect {
            x: ex - 1 + i32::from(lit < 0.5),
            y: a.y + scaled(&th, 6),
            w: if lit >= 0.5 { 2 } else { 1 },
            h: a.h - scaled(&th, 12),
        },
        kit::faded(look.ground, color, 0.5 + 0.5 * lit),
    );
    let pill = ShellRect {
        x: g.x + g.w / 2 - scaled(&th, 3),
        y: g.y + g.h / 2 - scaled(&th, 13),
        w: scaled(&th, 6),
        h: scaled(&th, 26),
    };
    paint::fill_round_rect(surface, pill, pill.w / 2, th.card, 255);
    paint::stroke_round_rect(surface, pill, pill.w / 2, color, 220);
    // The keys.
    let live = look.trying;
    let k = |i: u8| live.then_some(i);
    draw_keys(
        surface,
        look,
        r.x + scaled(&th, 2),
        r.bottom() - scaled(&th, 11),
        &KEYS,
        &keys_at(&th, r),
        &[k(1), k(2), if live && held { Some(3) } else { None }],
    );
}

fn moving(look: &PartLook) -> bool {
    let s = shown(look);
    let rolling = s.moved_ms != REST && s.moved_ms < ticker_ms(2);
    if look.trying {
        let springing = !look.spring_settled(AREA_PX).1;
        let seats = s.held.is_some_and(|since| since != REST && since < SHOW_MS);
        let said = s
            .stopped
            .is_some_and(|(_, since)| since != REST && since < MOVE_MS);
        return springing || rolling || seats || said;
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(SHOW_MS),
        ShellPartStateV1::Running => look.within(DRAG_MS),
        ShellPartStateV1::Done => {
            look.moves() && (look.since_ms < kit::spring_rest_ms(&LET_GO, AREA_PX) || rolling)
        }
        ShellPartStateV1::Failed => {
            look.moves()
                && (look.since_ms < kit::spring_rest_ms(&BOUNCED, AREA_PX) || look.within(MOVE_MS))
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.spring_at_ms == 0 && tried.spring_to == 0 {
        look.spring = Spring::at_rest(START);
    }
    look.state = ShellPartStateV1::Idle;
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if !look.trying {
        return out;
    }
    let s = shown(look);
    out.push(grip(th, r, s.at));
    let keys = keys_at(th, r);
    out.push(keys[0]);
    out.push(keys[1]);
    if s.held.is_some() {
        out.push(keys[2]);
        for snap in SNAPS {
            out.push(seat(th, r, snap));
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let spring = if tried.spring_at_ms == 0 && tried.spring_to == 0 {
        Spring::at_rest(START)
    } else {
        tried.spring()
    };
    let held = tried.value & 1 != 0;
    let to = spring.to;
    // Where it was when it was picked up, in thousandths.
    let picked = f32::from(tried.was) / 1000.0;
    let go = |target: f32, held: bool| {
        ShellPartsTryV1 {
            value: 0x8000 | u16::from(held),
            at_ms: if held { tried.at_ms } else { now_ms },
            ..*tried
        }
        .with_spring(spring.retarget(SPRING, target, now_ms))
    };
    let step = |by: f32| {
        let target = to + by;
        let lo = LEAST;
        let hi = 1.0 - LEAST;
        if target < lo - 0.001 || target > hi + 0.001 {
            // The narrowest: it bounces back from where it stands and says
            // which pane is at its least.
            let side: u16 = if target < lo { 1 } else { 2 };
            let edge = target.clamp(lo, hi);
            let bounce = Spring {
                from: spring.position(SPRING, now_ms).clamp(lo, hi),
                speed: BOUNCE * by.signum(),
                to: edge,
                at_ms: now_ms,
            };
            return ShellPartsTryV1 {
                value: 0x8000 | u16::from(held) | (side << 1),
                at_ms: now_ms,
                ..*tried
            }
            .with_spring(bounce);
        }
        go(target, held)
    };
    match control {
        // Picked up, or let go where it is.
        0 if held => Some(go(to, false)),
        0 => Some(
            ShellPartsTryV1 {
                value: 0x8001,
                was: libm::roundf(to * 1000.0) as u16,
                at_ms: now_ms,
                ..*tried
            }
            .with_spring(spring),
        ),
        1 => Some(step(-STEP)),
        2 => Some(step(STEP)),
        // Esc: back to where it was picked up.
        3 if held => Some(go(picked, false)),
        // A seat: let go there.
        4..=7 if held => Some(go(SNAPS[usize::from(control - 4)], false)),
        _ => None,
    }
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "resizable",
    group: ShellPartGroupV1::Overlay,
    name: "大きさを変える境",
    role: "作業域の二つのペイン（端末とパネル）の境。指が近づくと光り、持ち上げると止まれる位置が点の席で出て、離した所でばねで落ち着く。キーで一段ずつ動き、いちばん狭い所では跳ね返って理由を示す",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Running,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(full_size(th)),
    try_look,
    controls,
    press,
};

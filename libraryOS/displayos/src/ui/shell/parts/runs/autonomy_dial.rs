//! autonomy-dial（任せる度合い）: whether Claude Code in the guest may put
//! a change in without asking — ask every time, or let what lies inside the
//! set range go ahead by itself, which is how it starts (the person's
//! decision of 2026-12-08). The knob goes to the stop chosen on a spring:
//! chosen again on its way, it carries on from where it is. Under it, the
//! six conditions of the range, to be read: while the range is in use each
//! carries its mark; asking every time, they give it up one after another.
//! The range itself is not changed here: that is the person's to decide
//! apart, and nothing here widens it.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{
    MOVE_MS, SHOW_MS, STAGGER_MS, STROKE_MS, TOUCH_MS, ease_out, ease_spring,
};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, REST, SPRING, ShellPartGroupV1, ShellPartStateV1,
    ShellPartStatusV1, ShellPartsTryV1, kit, scaled,
};
use super::run_controls::{ALWAYS_ASKED, RANGE, swap_words, text_fit, touch};

/// The stops: ask every time, or let the range go ahead by itself.
const STOPS: [&str; 2] = ["毎回確認する", "決めた範囲は自動で進める"];
/// The stop a person starts at: the range.
const AUTO: usize = 1;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 440), scaled(th, 256))
}

struct Geometry {
    track_y: i32,
    left: i32,
    col: i32,
    rows_y: i32,
    row_h: i32,
}

fn geometry(th: &ShellThemeV1, r: ShellRect) -> Geometry {
    let pad = scaled(th, 12);
    let col = (r.w - pad * 2) / STOPS.len() as i32;
    let track_y = r.y + pad + scaled(th, 32);
    Geometry {
        track_y,
        left: r.x + pad,
        col,
        rows_y: track_y + scaled(th, 64),
        row_h: scaled(th, 20),
    }
}

/// Where the knob stands, in stops, the stop in effect and the one before.
fn knob(look: &PartLook) -> (f32, usize, usize) {
    if look.trying {
        // Where it goes once it stays within a pixel of it: its last swings
        // would only flip a pixel there and back (`kit::spring_settled`).
        let (at, _) = look.spring_settled(STOP_PX);
        return (
            at,
            usize::from(look.value).min(STOPS.len() - 1),
            usize::from(look.was).min(STOPS.len() - 1),
        );
    }
    match look.state {
        // The person went back to asking every time.
        ShellPartStateV1::Done => {
            let at = if look.at_rest_now() || look.clock_ms == 0 {
                0.0
            } else {
                kit::spring_settled(&spring_back(), look.since_ms, STOP_PX).0
            };
            (at, 0, AUTO)
        }
        // Without the package service's verdict nothing goes ahead by itself.
        ShellPartStateV1::Disabled => (0.0, 0, 0),
        _ => (AUTO as f32, AUTO, AUTO),
    }
}

/// The spring of the state `Done`: from the range back to asking.
fn spring_back() -> Spring {
    Spring {
        from: AUTO as f32,
        speed: 0.0,
        to: 0.0,
        at_ms: 0,
    }
}

/// How long ago the stop in effect changed; `REST`: long ago.
fn changed_ms(look: &PartLook) -> u64 {
    if look.trying {
        look.value_since_ms
    } else if look.state == ShellPartStateV1::Done {
        look.since_ms
    } else {
        REST
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| draw_in(surface, r, look));
}

fn draw_in(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let g = geometry(&th, r);
    let pad = scaled(&th, 12);
    let disabled = look.state == ShellPartStateV1::Disabled;
    let (at, stop, was) = knob(look);
    let since = changed_ms(look);
    let changing = since != REST && look.clock_ms != 0 && stop != was;
    // The head.
    let head_cy = r.y + pad + scaled(&th, 6);
    let title_w = paint::text(
        surface,
        r.x + pad,
        th.text_top(head_cy, 13),
        th.text(13, if disabled { th.ink_soft } else { th.ink })
            .semibold(),
        "任せる度合い",
        r.w / 2,
    );
    let _ = text_fit(
        surface,
        r.x + pad + title_w + scaled(&th, 10),
        th.text_top(head_cy, 11),
        th.text(11, th.ink_faint),
        "ゲスト内の Claude の入れ替え",
        r.w - pad * 2 - title_w - scaled(&th, 10),
    );
    // The track, filled up to the knob, and the two stops.
    let x_of = |s: f32| g.left as f32 + g.col as f32 * (s + 0.5);
    let accent = if disabled { th.ink_dim } else { look.live };
    paint::line(
        surface,
        (x_of(0.0), g.track_y as f32),
        (x_of(1.0), g.track_y as f32),
        2.0,
        th.line,
        th.line_alpha.max(50),
    );
    let knob_x = x_of(at.clamp(-0.15, 1.15));
    if knob_x > x_of(0.0) {
        paint::line(
            surface,
            (x_of(0.0), g.track_y as f32),
            (knob_x, g.track_y as f32),
            2.5,
            accent,
            255,
        );
    }
    for (s, name) in STOPS.iter().enumerate() {
        let cx = x_of(s as f32);
        paint::fill_circle(
            surface,
            cx,
            g.track_y as f32,
            scaled(&th, 3) as f32,
            if (s as f32) <= at + 0.02 {
                accent
            } else {
                kit::faded(look.ground, th.line, 0.35)
            },
            255,
        );
        let (lit, held) = if disabled {
            (0.0, false)
        } else {
            touch(look, s as u8)
        };
        if lit > 0.0 {
            paint::fill_round_rect(
                surface,
                ShellRect {
                    x: cx as i32 - g.col / 2 + scaled(&th, 4),
                    y: g.track_y - scaled(&th, 12),
                    w: g.col - scaled(&th, 8),
                    h: scaled(&th, 42),
                },
                scaled(&th, 6),
                th.line,
                (12.0 * lit + if held { 10.0 } else { 0.0 }) as u8,
            );
        }
        let ink = if disabled {
            th.ink_dim
        } else if s == stop {
            th.ink
        } else {
            kit::faded(look.ground, th.ink_soft, 0.8 + 0.2 * lit)
        };
        let style = th.text(12, ink);
        let style = if s == stop { style.semibold() } else { style };
        let w = paint::measure(name, style).min(g.col);
        let _ = text_fit(
            surface,
            cx as i32 - w / 2,
            g.track_y + scaled(&th, 12) + i32::from(held),
            style,
            name,
            g.col,
        );
    }
    let knob_r = scaled(&th, 7) as f32;
    paint::fill_circle(
        surface,
        knob_x,
        g.track_y as f32,
        knob_r + 1.5,
        th.card,
        255,
    );
    paint::fill_circle(surface, knob_x, g.track_y as f32, knob_r, accent, 255);
    paint::fill_circle(
        surface,
        knob_x,
        g.track_y as f32,
        knob_r * 0.4,
        th.card,
        255,
    );
    // The range, to be read: in use, each condition has its mark.
    let in_use = stop == AUTO && !disabled;
    let label_y = g.rows_y - scaled(&th, 20);
    let label_style = th.text(11, th.ink_faint);
    let label = |s: usize| {
        if s == AUTO {
            "自動で進める範囲（6 つの条件を全部満たすもの）"
        } else {
            "自動で進める範囲（今は使っていない。毎回確認する）"
        }
    };
    swap_words(
        surface,
        ShellRect {
            x: g.left,
            y: label_y - 1,
            w: r.w - pad * 2,
            h: kit::line_h(label_style) + 2,
        },
        g.left,
        label_y,
        changing.then_some(label(was)),
        label(if disabled { 0 } else { stop }),
        label_style,
        if changing {
            ease_out(super::super::motion::progress(since, MOVE_MS))
        } else {
            1.0
        },
        look.ground,
    );
    for (row, (_, full)) in RANGE.iter().enumerate() {
        let y = g.rows_y + row as i32 * g.row_h;
        let cy = y + g.row_h / 2;
        // The marks turn one after another when the stop changes.
        let delay = STAGGER_MS * row as u64;
        let t = if changing {
            ease_out(super::super::motion::progress(
                since.saturating_sub(delay),
                MOVE_MS,
            ))
        } else {
            1.0
        };
        let size = scaled(&th, 11) as f32;
        let mx = (g.left + scaled(&th, 2)) as f32;
        let strength = match (changing, in_use) {
            (true, true) => t,
            (true, false) => 1.0 - t,
            (false, true) => 1.0,
            (false, false) => 0.0,
        };
        if strength > 0.0 {
            let drawn = if changing && in_use {
                ease_spring(super::super::motion::progress(
                    since.saturating_sub(delay + 60),
                    STROKE_MS,
                ))
                .clamp(0.0, 1.0)
            } else {
                1.0
            };
            kit::mark(
                surface,
                mx,
                cy as f32 - size / 2.0,
                size,
                kit::Mark::Check,
                drawn,
                kit::faded(look.ground, th.ok, strength),
            );
        }
        if strength < 1.0 {
            paint::ring(
                surface,
                mx + size / 2.0,
                cy as f32,
                size * 0.3,
                1.2,
                th.ink_faint,
                (200.0 * (1.0 - strength)) as u8,
            );
        }
        let ink = if disabled {
            th.ink_dim
        } else {
            paint::mix(th.ink_soft, th.ink, strength)
        };
        let _ = text_fit(
            surface,
            g.left + scaled(&th, 20),
            th.text_top(cy, 12),
            th.text(12, ink),
            full,
            r.w - pad * 2 - scaled(&th, 20),
        );
    }
    // What holds whatever the stop.
    let note_y = g.rows_y + g.row_h * RANGE.len() as i32 + scaled(&th, 6);
    let note_style = th.text(11, if disabled { th.attention } else { th.ink_faint });
    let _ = text_fit(
        surface,
        g.left,
        note_y,
        note_style,
        if disabled {
            "pkgd が応答しないので範囲を判定できません。毎回確認で動いています"
        } else {
            ALWAYS_ASKED
        },
        r.w - pad * 2,
    );
    let _ = text_fit(
        surface,
        g.left,
        note_y + kit::line_h(note_style),
        th.text(11, th.ink_faint),
        "範囲を変えるのは、本人が別に決めます",
        r.w - pad * 2,
    );
}

/// The pixels between the stops at the look's normal size: the spring
/// moves in stops, and rests by the pixels they are apart.
const STOP_PX: f32 = 208.0;

fn rows_turning_ms() -> u64 {
    STAGGER_MS * RANGE.len() as u64 + MOVE_MS.max(60 + STROKE_MS)
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let springing =
            look.clock_ms != 0 && look.clock_ms < kit::spring_rest_ms(&look.spring, STOP_PX);
        return springing || look.value_within(rows_turning_ms().max(SHOW_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => {
            look.moves()
                && (look.since_ms < kit::spring_rest_ms(&spring_back(), STOP_PX)
                    || look.since_ms < rows_turning_ms())
        }
        _ => false,
    }
}

fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.changed_ms == 0 {
        // As it starts: the range in use, at rest.
        look.value = AUTO as u16;
        look.was = AUTO as u16;
        look.spring = Spring::at_rest(AUTO as f32);
    }
    look
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.state == ShellPartStateV1::Disabled {
        return out;
    }
    let g = geometry(th, r);
    for s in 0..STOPS.len() as i32 {
        out.push(ShellRect {
            x: g.left + g.col * s + scaled(th, 4),
            y: g.track_y - scaled(th, 12),
            w: g.col - scaled(th, 8),
            h: scaled(th, 42),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let stop = usize::from(control);
    if stop >= STOPS.len() {
        return None;
    }
    let look = try_look(tried, now_ms);
    let current = usize::from(look.value);
    if stop == current {
        return None;
    }
    let spring = if tried.changed_ms == 0 {
        Spring::at_rest(AUTO as f32)
    } else {
        tried.spring()
    }
    .retarget(SPRING, stop as f32, now_ms);
    Some(
        ShellPartsTryV1 {
            state: ShellPartStateV1::Done,
            value: current as u16,
            ..*tried
        }
        .valued(stop as u16, now_ms)
        .with_spring(spring),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "autonomy-dial",
    group: ShellPartGroupV1::Runs,
    name: "任せる度合い",
    role: "入れ替えを本人の確認なしで進めてよいかを選ぶ。既定は「決めた範囲は自動で進める」で、毎回確認に戻せる。範囲の 6 つの条件を読める。範囲を広げる操作は置かない",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_600,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

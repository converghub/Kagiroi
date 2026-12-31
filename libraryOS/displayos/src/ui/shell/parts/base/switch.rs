//! switch（入・切のつまみ）: a setting that takes effect at once. The knob
//! moves on the parts' spring, so a switch pressed again on its way turns
//! back from where it is at the speed it has; held down, the knob stretches
//! toward where it will go. A change that could not be written goes on its
//! way and is sent back, and the line under it says why.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::motion::spring::Spring;
use super::super::{
    Controls, PartLook, PartV1, SPRING, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How a switch shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super::super) struct Knob {
    /// Where the knob stands: 0.0 off, 1.0 on; past either end on a spring.
    pub at: f32,
    /// How far the pointer's touch has come, and how far the knob is held
    /// down, 0.0 to 1.0.
    pub lit: f32,
    pub held: f32,
    /// How strongly it says the change was not taken, 0.0 to 1.0.
    pub wrong: f32,
    pub dim: bool,
}

/// How large a switch's track is.
pub(in super::super::super) fn track(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 34), scaled(th, 20))
}

/// How far the knob travels at the look's normal text size, in pixels: the
/// spring moves in a share of it and rests by the pixels it is drawn as.
const TRAVEL_PX: f32 = 14.0;

/// A switch's track in `r` and its knob as `knob` says, on `ground`.
pub(in super::super::super) fn draw_switch(
    surface: &mut Surface<'_>,
    r: ShellRect,
    knob: Knob,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let on = knob.at.clamp(0.0, 1.0);
    let radius = r.h / 2;
    let off_color = kit::faded(ground, th.ink_faint, if knob.dim { 0.16 } else { 0.32 });
    let on_color = if knob.dim {
        kit::faded(ground, th.ink_dim, 0.5)
    } else {
        accent
    };
    paint::fill_round_rect(surface, r, radius, paint::mix(off_color, on_color, on), 255);
    if knob.lit > 0.0 && !knob.dim {
        paint::stroke_round_rect(
            surface,
            r,
            radius,
            th.ink_faint,
            (150.0 * knob.lit * (1.0 - on)) as u8,
        );
    }
    if knob.wrong > 0.0 {
        paint::stroke_round_rect(
            surface,
            kit::grown(r, 2),
            radius + 2,
            th.attention,
            (200.0 * knob.wrong) as u8,
        );
    }
    // The knob: a circle that stretches into a pill while held, toward the
    // end it will go to.
    let inset = scaled(&th, 3);
    let d = r.h - inset * 2;
    let travel = (r.w - inset * 2 - d) as f32;
    let stretch = knob.held.clamp(0.0, 1.0) * scaled(&th, 5) as f32;
    let left =
        r.x as f32 + inset as f32 + knob.at * travel - if knob.at > 0.5 { stretch } else { 0.0 };
    let pill = ShellRect {
        x: libm::roundf(left) as i32,
        y: r.y + inset,
        w: d + libm::roundf(stretch) as i32,
        h: d,
    };
    let knob_color = if knob.dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_soft, th.card, on)
    };
    if knob.lit > 0.0 && !knob.dim {
        paint::fill_round_rect(
            surface,
            kit::grown(pill, scaled(&th, 3)),
            d / 2 + scaled(&th, 3),
            th.line,
            (f32::from(Touch::Hover.wash()) * knob.lit) as u8,
        );
    }
    paint::fill_round_rect(surface, pill, d / 2, knob_color, 255);
}

/// Where a spring stands at `now_ms`, and whether it rests there: a spring
/// at rest stands exactly where it went, as it is drawn with motion off.
fn spring_at(spring: &Spring, now_ms: u64) -> (f32, bool) {
    kit::spring_settled(spring, now_ms, TRAVEL_PX)
}

/// When `spring` comes to rest for good.
fn rest_at(spring: &Spring) -> u64 {
    kit::spring_rest_ms(spring, TRAVEL_PX)
}

// ---- the sample: whether the input's history is kept -------------------------------

const LABEL: &str = "入力の履歴を次の起動にも残す";
const OFF: &str = "この起動の間だけ覚えます";
const ON: &str = "次の起動でも ↑ で呼び出せます";
const NOT_WRITTEN: &str = "履歴の置き場に書けませんでした";
const NO_PLACE: &str = "残しておく置き場が無いので選べません";

/// When a change that is not taken is sent back.
const REFUSED_AT_MS: u64 = MOVE_MS;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 304), scaled(th, 44))
}

fn track_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let (w, h) = track(th);
    ShellRect {
        x: r.x + scaled(th, 6),
        y: r.y + (r.h - h) / 2,
        w,
        h,
    }
}

/// The spring of the knob for a state shown on its own: on its way on, or
/// on its way and sent back.
fn spring_of(state: ShellPartStateV1) -> Option<(Spring, Option<Spring>)> {
    let going = Spring {
        from: 0.0,
        speed: 0.0,
        to: 1.0,
        at_ms: 0,
    };
    match state {
        ShellPartStateV1::Done => Some((going, None)),
        ShellPartStateV1::Failed => Some((going, Some(going.retarget(SPRING, 0.0, REFUSED_AT_MS)))),
        _ => None,
    }
}

/// Where the knob of a state shown on its own stands, and whether it rests.
fn knob_at(look: &PartLook) -> (f32, bool) {
    let Some((going, back)) = spring_of(look.state) else {
        return (0.0, true);
    };
    let last = back.unwrap_or(going);
    if look.at_rest_now() || look.clock_ms == 0 {
        return (last.to, true);
    }
    match back {
        Some(back) if look.since_ms >= REFUSED_AT_MS => spring_at(&back, look.since_ms),
        Some(_) => (going.position(SPRING, look.since_ms), false),
        None => spring_at(&going, look.since_ms),
    }
}

/// The words beside a switch: what it is, and what it does now, the line
/// under it making way when it changes.
fn words(
    surface: &mut Surface<'_>,
    r: ShellRect,
    x: i32,
    now: (&str, Rgb),
    before: Option<&str>,
    t: f32,
    dim: bool,
    ground: Rgb,
) {
    let th = surface.th;
    let cy = r.y + r.h / 2;
    let label = th.text(13, if dim { th.ink_dim } else { th.ink });
    let _ = kit::text_in(
        surface,
        r,
        x,
        th.text_top(cy - scaled(&th, 8), 13),
        label,
        LABEL,
    );
    let note = th.text(11, now.1);
    let top = th.text_top(cy + scaled(&th, 10), 11);
    let line = ShellRect {
        x,
        y: cy + scaled(&th, 2),
        w: r.right() - x,
        h: r.bottom() - cy - scaled(&th, 2),
    };
    let old = before.map(|words| (words, th.text(11, th.ink_faint)));
    kit::text_swap(
        surface,
        line,
        x,
        top,
        old,
        (now.0, note),
        t,
        SWAP_PX * th.font_scale as f32 / 100.0 * 0.6,
        ground,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let (at, _) = knob_at(look);
    let knob = Knob {
        at,
        lit: match state {
            ShellPartStateV1::Hover => look.out(0, TOUCH_MS),
            ShellPartStateV1::Pressed => 1.0,
            _ => 0.0,
        },
        held: if state == ShellPartStateV1::Pressed {
            look.out(0, TOUCH_MS)
        } else {
            0.0
        },
        wrong: if state == ShellPartStateV1::Failed {
            look.out(REFUSED_AT_MS, TOUCH_MS)
        } else {
            0.0
        },
        dim: state == ShellPartStateV1::Disabled,
    };
    let t = track_rect(&th, r);
    draw_switch(surface, t, knob, look.live, look.ground);
    let x = t.right() + scaled(&th, 12);
    let (now, before, swap) = match state {
        ShellPartStateV1::Done => ((ON, th.ink_faint), Some(OFF), look.out(0, MOVE_MS)),
        ShellPartStateV1::Failed => (
            (NOT_WRITTEN, th.attention),
            Some(OFF),
            look.out(REFUSED_AT_MS, MOVE_MS),
        ),
        ShellPartStateV1::Disabled => ((NO_PLACE, th.ink_dim), None, 1.0),
        _ => ((OFF, th.ink_faint), None, 1.0),
    };
    words(
        surface,
        r,
        x,
        now,
        before,
        swap,
        state == ShellPartStateV1::Disabled,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        let springing = look.clock_ms != 0 && look.clock_ms < rest_at(&look.spring);
        return springing || look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Done => {
            look.within(rest_at(&spring_of(look.state).unwrap().0).max(MOVE_MS))
        }
        ShellPartStateV1::Failed => {
            let (_, back) = spring_of(look.state).unwrap();
            look.within(rest_at(&back.unwrap()).max(REFUSED_AT_MS + MOVE_MS))
        }
        _ => false,
    }
}

// ---- the sample to try -----------------------------------------------------------

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let touch = look.touch_of(0);
    let (at, _) = look.spring_settled(TRAVEL_PX);
    let on = look.value == 1;
    let t = track_rect(&th, r);
    draw_switch(
        surface,
        t,
        Knob {
            at,
            lit: widgets::touch_amount(touch, None, false),
            held: if touch == Touch::Pressed { 1.0 } else { 0.0 },
            wrong: 0.0,
            dim: false,
        },
        look.live,
        look.ground,
    );
    let changed = look.value != look.was;
    words(
        surface,
        r,
        t.right() + scaled(&th, 12),
        (if on { ON } else { OFF }, th.ink_faint),
        changed.then_some(if on { OFF } else { ON }),
        look.value_out(MOVE_MS),
        false,
        look.ground,
    );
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

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        let t = track_rect(th, r);
        out.push(ShellRect {
            x: t.x - scaled(th, 4),
            y: r.y + scaled(th, 2),
            w: r.w - scaled(th, 4),
            h: r.h - scaled(th, 4),
        });
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    if control != 0 {
        return None;
    }
    let to = if tried.value == 1 { 0 } else { 1 };
    let spring = tried.spring().retarget(SPRING, f32::from(to), now_ms);
    Some(tried.valued(to, now_ms).with_spring(spring))
}

pub(in super::super::super) const PART: PartV1 = PartV1 {
    id: "switch",
    group: ShellPartGroupV1::Base,
    name: "入・切のつまみ",
    role: "動き・レールのように、すぐ効く入・切",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Failed,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw,
    moving,
    play_ms: 1_400,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

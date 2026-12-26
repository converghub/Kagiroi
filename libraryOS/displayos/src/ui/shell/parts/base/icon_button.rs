//! icon-button（印のボタン）: a square button with a sign and no words, as
//! in the top bar and the rail (`widgets::tool_button`). The pointer brings
//! a wash and, a moment later, the button's name beside it; a press sinks
//! the sign a pixel. A button that switches something on takes the accent:
//! its ground grows out from the middle, the sign shows the new state and
//! the name says what the next press does.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, SWAP_PX, TOUCH_MS, ease_out, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Icon, Touch};
use super::super::motion::progress;
use super::super::{
    Controls, PartLook, PartV1, REST, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// How an icon button shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Face {
    /// How far the pointer's wash has come, 0.0 to 1.0.
    pub lit: f32,
    pub pressed: bool,
    /// How far it is switched on, 0.0 to 1.0, eased by the caller; a little
    /// past 1.0 on the way is a ground that grows past its place and back.
    pub on: f32,
    /// It cannot be used now.
    pub dim: bool,
}

/// The side of a button.
pub(in super::super) fn side(th: &ShellThemeV1) -> i32 {
    scaled(th, 30)
}

/// Corner radius of a button, as `widgets::tool_button`'s.
const RADIUS: i32 = 8;

/// A button in `r` with what `sign` draws in the middle, in the color it is
/// given: the sign of the button.
pub(in super::super) fn draw_face(
    surface: &mut Surface<'_>,
    r: ShellRect,
    face: Face,
    accent: Rgb,
    sign: impl FnOnce(&mut Surface<'_>, i32, i32, Rgb),
) {
    let th = surface.th;
    let on = face.on.max(0.0);
    if on > 0.0 && !face.dim {
        // The accent's ground grows out from the middle.
        let scale = 0.55 + 0.45 * on;
        let w = libm::roundf(r.w as f32 * scale) as i32;
        let h = libm::roundf(r.h as f32 * scale) as i32;
        let ground = ShellRect {
            x: r.x + (r.w - w) / 2,
            y: r.y + (r.h - h) / 2,
            w,
            h,
        };
        let strength = on.min(1.0);
        paint::fill_round_rect(
            surface,
            ground,
            RADIUS,
            accent,
            ((34.0 + f32::from(Touch::Hover.wash()) / 2.0 * face.lit) * strength) as u8,
        );
        paint::stroke_round_rect(surface, ground, RADIUS, accent, (96.0 * strength) as u8);
    }
    let wash = if face.dim {
        0.0
    } else {
        f32::from(Touch::Hover.wash()) * face.lit * (1.0 - on.min(1.0))
            + if face.pressed {
                f32::from(Touch::Pressed.wash() - Touch::Hover.wash())
            } else {
                0.0
            }
    };
    if wash > 0.0 {
        paint::fill_round_rect(surface, r, RADIUS, th.line, wash as u8);
    }
    let ink = if face.dim {
        th.ink_dim
    } else {
        let touched = paint::mix(th.ink_soft, th.ink, face.lit);
        paint::mix(touched, accent, on.min(1.0))
    };
    sign(
        surface,
        r.x + r.w / 2,
        r.y + r.h / 2 + i32::from(face.pressed),
        ink,
    );
}

/// The side column's sign: its frame, and the column's bar in it rising
/// from its middle as the column is shown, `shown` (0.0 to 1.0) of the way.
fn side_sign(surface: &mut Surface<'_>, cx: i32, cy: i32, ink: Rgb, shown: f32) {
    let frame = ShellRect {
        x: cx - 8,
        y: cy - 6,
        w: 16,
        h: 12,
    };
    paint::stroke_round_rect(surface, frame, 3, ink, 255);
    let shown = shown.clamp(0.0, 1.0);
    let h = libm::roundf(8.0 * shown) as i32;
    if h > 0 {
        let bar = ShellRect {
            x: cx + 2,
            y: cy - h / 2,
            w: 4,
            h,
        };
        paint::fill_round_rect(surface, bar, 1, ink, (255.0 * shown) as u8);
    }
}

/// The name beside a button, `strength` of the way in, moved `dx` left of
/// its place: it comes in from the button's side.
fn name(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    words: &str,
    strength: f32,
    dx: f32,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let style = th.text(11, kit::faded(ground, th.ink_soft, strength));
    let _ = kit::text_in(
        surface,
        clip,
        x - libm::roundf(dx) as i32,
        th.text_top(cy, 11),
        style,
        words,
    );
}

/// When the name shows after the pointer came: a moment later, so that a
/// pointer passing over does not flash it.
const NAME_DELAY_MS: u64 = super::super::super::motion::NAME_DELAY_MS;
/// When the name is all there.
const NAME_MS: u64 = NAME_DELAY_MS + SHOW_MS;

// ---- the sample: the side column's button -------------------------------------------

const SHOW: &str = "側列を出す";
const HIDE: &str = "側列を隠す";

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 188), scaled(th, 40))
}

fn button_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let s = side(th);
    ShellRect {
        x: r.x + scaled(th, 6),
        y: r.y + (r.h - s) / 2,
        w: s,
        h: s,
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        let b = button_rect(&th, r);
        let state = look.state;
        let (lit, pressed) = match state {
            ShellPartStateV1::Hover => (look.out(0, TOUCH_MS), false),
            ShellPartStateV1::Pressed => (1.0, true),
            _ => (0.0, false),
        };
        let switching = state == ShellPartStateV1::Done;
        let on = if switching {
            look.springy(0, SHOW_MS)
        } else {
            0.0
        };
        let shown = if switching { look.out(0, MOVE_MS) } else { 0.0 };
        draw_face(
            surface,
            b,
            Face {
                lit,
                pressed,
                on,
                dim: state == ShellPartStateV1::Disabled,
            },
            look.live,
            |surface, cx, cy, ink| side_sign(surface, cx, cy, ink, shown),
        );
        let x = b.right() + scaled(&th, 10);
        let cy = b.y + b.h / 2;
        let travel = SWAP_PX * th.font_scale as f32 / 100.0 * 0.4;
        match state {
            ShellPartStateV1::Hover => {
                let t = look.out(NAME_DELAY_MS, SHOW_MS);
                name(surface, r, x, cy, SHOW, t, travel * (1.0 - t), look.ground);
            }
            ShellPartStateV1::Pressed => name(surface, r, x, cy, SHOW, 1.0, 0.0, look.ground),
            ShellPartStateV1::Done => {
                // What the next press does: the name makes way for it.
                let t = look.out(0, MOVE_MS);
                let style = th.text(11, th.ink_soft);
                let line = ShellRect {
                    x,
                    y: cy - kit::line_h(style),
                    w: r.right() - x,
                    h: kit::line_h(style) * 2,
                };
                kit::text_swap(
                    surface,
                    line,
                    x,
                    th.text_top(cy, 11),
                    Some((SHOW, style)),
                    (HIDE, style),
                    t,
                    SWAP_PX * th.font_scale as f32 / 100.0,
                    look.ground,
                );
            }
            ShellPartStateV1::Disabled => {
                let style = th.text(11, th.ink_faint);
                let _ = kit::text_in(
                    surface,
                    r,
                    x,
                    th.text_top(cy, 11),
                    style,
                    "全画面の間は使えません",
                );
            }
            _ => {}
        }
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(SHOW_MS.max(MOVE_MS));
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(NAME_MS),
        ShellPartStateV1::Done => look.within(SHOW_MS.max(MOVE_MS)),
        _ => false,
    }
}

// ---- the sample to try: three buttons of the top bar ---------------------------------

/// The buttons to try: the side column, motion and the light. Each switches
/// one thing on and off.
#[derive(Clone, Copy)]
struct Toggle {
    on: &'static str,
    off: &'static str,
}

const TOGGLES: [Toggle; 3] = [
    Toggle {
        on: "側列を出しました",
        off: "側列を隠しました",
    },
    Toggle {
        on: "動きを入れました",
        off: "動きを切りました",
    },
    Toggle {
        on: "光を入れました",
        off: "光を消しました",
    },
];

/// Which are on as the sample starts: the side column and motion.
const AT_START: u16 = 0b011;

fn is_on(value: u16, at: usize) -> bool {
    (value ^ AT_START) >> at & 1 == 1
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 236), scaled(th, 64))
}

fn try_buttons(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let s = side(th);
    let gap = scaled(th, 4);
    let x0 = r.x + scaled(th, 6);
    core::array::from_fn(|at| ShellRect {
        x: x0 + at as i32 * (s + gap),
        y: r.y + scaled(th, 4),
        w: s,
        h: s,
    })
}

/// The button whose state changed last, if any: at rest too, so that what
/// the last press said stays.
fn changed(look: &PartLook) -> Option<usize> {
    let diff = look.value ^ look.was;
    (diff != 0).then(|| diff.trailing_zeros() as usize)
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    kit::inside(surface, r, |surface, r| {
        let buttons = try_buttons(&th, r);
        let last = changed(look);
        let t = value_progress(look, SHOW_MS);
        let moved = look.value_out(MOVE_MS);
        for (at, b) in buttons.iter().enumerate() {
            let touch = look.touch_of(at as u8);
            let now_on = is_on(look.value, at);
            let (on, shown) = if last == Some(at) {
                if now_on {
                    (ease_spring(t), moved)
                } else {
                    (1.0 - ease_out(t), 1.0 - moved)
                }
            } else if now_on {
                (1.0, 1.0)
            } else {
                (0.0, 0.0)
            };
            draw_face(
                surface,
                *b,
                Face {
                    lit: widgets::touch_amount(touch, None, false),
                    pressed: touch == Touch::Pressed,
                    on,
                    dim: false,
                },
                look.live,
                |surface, cx, cy, ink| match at {
                    0 => side_sign(surface, cx, cy, ink, shown),
                    1 => widgets::icon(surface, Icon::Motion(now_on), cx, cy, ink),
                    _ => widgets::icon(surface, Icon::Light(now_on.then_some(ink)), cx, cy, ink),
                },
            );
        }
        // What the last press did, under the buttons.
        if let Some(at) = last {
            let words = if is_on(look.value, at) {
                TOGGLES[at].on
            } else {
                TOGGLES[at].off
            };
            let strength = look.value_out(SHOW_MS);
            let style = th.text(11, kit::faded(look.ground, th.ink_soft, strength));
            let rise = SWAP_PX * th.font_scale as f32 / 100.0 * 0.5 * (1.0 - strength);
            let y = buttons[0].bottom() + scaled(&th, 8);
            let _ = kit::text_in(
                surface,
                r,
                r.x + scaled(&th, 8),
                y + libm::roundf(rise) as i32,
                style,
                words,
            );
        }
    });
}

/// How far a change of the sample's value of `length_ms` is, not eased:
/// 1.0 at rest.
fn value_progress(look: &PartLook, length_ms: u64) -> f32 {
    if look.value_since_ms == REST || look.clock_ms == 0 {
        1.0
    } else {
        progress(look.value_since_ms, length_ms)
    }
}

fn try_draw_or_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    if look.trying {
        draw_try(surface, r, look);
    } else {
        draw(surface, r, look);
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        for b in try_buttons(th, r) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    (usize::from(control) < TOGGLES.len())
        .then(|| tried.valued(tried.value ^ (1 << control), now_ms))
}

/// How long the sample plays after it was shown again.
const PLAY_MS: u64 = NAME_MS + MOVE_MS;

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "icon-button",
    group: ShellPartGroupV1::Base,
    name: "印のボタン",
    role: "上のバーやレールの、印だけのボタン。名前は指を置くと出る",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
        ShellPartStateV1::Disabled,
    ],
    size,
    draw: try_draw_or_state,
    moving,
    play_ms: PLAY_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

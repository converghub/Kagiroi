//! breadcrumb（場所の道筋）: where one stands in the settings or a list, as
//! the way down to it: 設定 › 見た目 › テーマ. The last is where one is;
//! the others lead back up. The pointer underlines one as it comes;
//! pressed, the steps after it go off to the right as it becomes where one
//! is, and a step gone into comes in from the right.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, ButtonLevel, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// Size of a step's words.
const PX: u16 = 12;

/// How a way shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Trail<'a> {
    pub steps: &'a [&'a str],
    /// How many of `steps` are there: where one is, from 1.
    pub depth: usize,
    /// How many were there before, and how far the change has come (0.0
    /// to 1.0): the steps between the two come or go.
    pub was: usize,
    pub t: f32,
    /// The step the pointer is on, how far its touch has come, and whether
    /// it is held down.
    pub lit: Option<(usize, f32, bool)>,
    pub dim: bool,
}

/// Where each step of `steps` starts from `x`, and how wide it is.
pub(in super::super) fn spans(th: &ShellThemeV1, steps: &[&str], x: i32) -> [(i32, i32); 6] {
    let mut out = [(0, 0); 6];
    let mut at = x;
    let style = th.text(PX, [0; 3]);
    let joint = scaled(th, 18);
    for (slot, step) in out.iter_mut().zip(steps) {
        let w = paint::measure(step, style.semibold()) + scaled(th, 4);
        *slot = (at, w);
        at += w + joint;
    }
    out
}

/// The way from `x` with its middle at `cy`, cut to `clip`.
pub(in super::super) fn draw_trail(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    trail: &Trail<'_>,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let s = spans(&th, trail.steps, x);
    let travel = SWAP_PX * th.font_scale as f32 / 100.0;
    let joint = scaled(&th, 18);
    let t = trail.t.clamp(0.0, 1.0);
    let shown = trail.depth.max(trail.was).min(trail.steps.len());
    for (k, step) in trail.steps.iter().enumerate().take(shown) {
        // A step past where one is now goes off to the right; one past
        // where one was comes in from there.
        let (strength, dx) = if k >= trail.depth {
            (1.0 - t, travel * t)
        } else if k >= trail.was {
            (t, travel * (1.0 - t))
        } else {
            (1.0, 0.0)
        };
        if strength <= 0.0 {
            continue;
        }
        let (sx, sw) = s[k];
        let sx = sx + libm::roundf(dx) as i32;
        let here = k + 1 == trail.depth;
        let was_here = k + 1 == trail.was;
        // Where one is: strong. A step that leads back: softer, and
        // strong as the pointer comes.
        let (lit, held) = match trail.lit {
            Some((on, amount, held)) if on == k && !trail.dim => (amount, held),
            _ => (0.0, false),
        };
        let emphasis = if here {
            if was_here || trail.was == 0 { 1.0 } else { t }
        } else if was_here && k < trail.depth {
            1.0 - t
        } else {
            0.0
        };
        let ink = if trail.dim {
            th.ink_dim
        } else {
            paint::mix(paint::mix(th.ink_soft, th.ink, lit), th.ink, emphasis)
        };
        let style = th.text(PX, kit::faded(ground, ink, strength));
        let style = if here { style.semibold() } else { style };
        if held {
            paint::fill_round_rect(
                surface,
                kit::intersect(
                    ShellRect {
                        x: sx - scaled(&th, 4),
                        y: cy - scaled(&th, 11),
                        w: sw + scaled(&th, 4),
                        h: scaled(&th, 22),
                    },
                    clip,
                ),
                scaled(&th, 5),
                th.line,
                Touch::Pressed.wash(),
            );
        }
        let w = kit::text_in(surface, clip, sx, th.text_top(cy, PX), style, step);
        if lit > 0.0 && !here {
            // The underline comes from the left.
            let line = kit::intersect(
                ShellRect {
                    x: sx,
                    y: cy + scaled(&th, 8),
                    w: libm::roundf(w as f32 * lit) as i32,
                    h: 1,
                },
                clip,
            );
            if !line.is_empty() {
                paint::fill_rect(surface, line, accent);
            }
        }
        if k + 1 < shown {
            let next = if k + 1 >= trail.depth {
                1.0 - t
            } else if k + 1 >= trail.was {
                t
            } else {
                1.0
            };
            let joint_style = th.text(11, kit::faded(ground, th.ink_faint, next.min(strength)));
            let jx = sx + sw + (joint - paint::measure("›", joint_style)) / 2 - scaled(&th, 2);
            let _ = kit::text_in(surface, clip, jx, th.text_top(cy, 11), joint_style, "›");
        }
    }
}

// ---- the sample: down into the settings ------------------------------------------------

const STEPS: [&str; 3] = ["設定", "見た目", "テーマ"];

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 232), scaled(th, 36))
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let state = look.state;
    let trail = Trail {
        steps: &STEPS,
        depth: if state == ShellPartStateV1::Done {
            2
        } else {
            3
        },
        was: 3,
        t: kit::eased(since, 0, MOVE_MS),
        lit: match state {
            ShellPartStateV1::Hover => Some((1, kit::eased(since, 0, TOUCH_MS), false)),
            ShellPartStateV1::Pressed => Some((1, 1.0, true)),
            _ => None,
        },
        dim: state == ShellPartStateV1::Disabled,
    };
    draw_trail(
        surface,
        r,
        r.x + scaled(&th, 8),
        r.y + r.h / 2,
        &trail,
        look.live,
        look.ground,
    );
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

// ---- the sample to try: back up, and down again ---------------------------------------

/// How deep the sample stands: its value counts the steps gone back up.
fn depth(value: u16) -> usize {
    STEPS.len() - usize::from(value).min(STEPS.len() - 1)
}

fn try_size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 320), scaled(th, 36))
}

/// The button that goes down again, while there is a step to go down to.
fn deeper(th: &ShellThemeV1, r: ShellRect, value: u16) -> Option<(ShellRect, &'static str)> {
    let d = depth(value);
    (d < STEPS.len()).then(|| {
        let words = if d == 1 {
            "見た目へ"
        } else {
            "テーマへ"
        };
        let w = widgets::button_width(th, words);
        let h = scaled(th, 26);
        (
            ShellRect {
                x: r.right() - w - scaled(th, 4),
                y: r.y + (r.h - h) / 2,
                w,
                h,
            },
            words,
        )
    })
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let d = depth(look.value);
    let lit = (0..d.saturating_sub(1)).find_map(|k| match look.touch_of(k as u8) {
        Touch::Rest => None,
        touch => Some((k, 1.0, touch == Touch::Pressed)),
    });
    let trail = Trail {
        steps: &STEPS,
        depth: d,
        was: if since.is_some() { depth(look.was) } else { d },
        t: kit::eased(since, 0, MOVE_MS),
        lit,
        dim: false,
    };
    let button = deeper(&th, r, look.value);
    let clip = ShellRect {
        w: button.map_or(r.w, |(b, _)| b.x - r.x - scaled(&th, 6)),
        ..r
    };
    draw_trail(
        surface,
        clip,
        r.x + scaled(&th, 8),
        r.y + r.h / 2,
        &trail,
        look.live,
        look.ground,
    );
    if let Some((b, words)) = button {
        let control = (d - 1) as u8;
        let touch = look.touch_of(control);
        widgets::button(
            surface,
            b,
            words,
            ButtonLevel::Quiet,
            widgets::touch_amount(touch, None, false),
            touch == Touch::Pressed,
        );
    }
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
        let d = depth(look.value);
        let s = spans(th, &STEPS, r.x + scaled(th, 8));
        for (x, w) in s.iter().take(d - 1) {
            out.push(ShellRect {
                x: x - scaled(th, 4),
                y: r.y + scaled(th, 4),
                w: w + scaled(th, 4),
                h: r.h - scaled(th, 8),
            });
        }
        if let Some((b, _)) = deeper(th, r, look.value) {
            out.push(b);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let d = depth(tried.value);
    let control = usize::from(control);
    let to = if control + 1 < d {
        // Back up to the step pressed.
        control + 1
    } else if control + 1 == d && d < STEPS.len() {
        // Down one step.
        d + 1
    } else {
        return None;
    };
    Some(tried.valued((STEPS.len() - to) as u16, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "breadcrumb",
    group: ShellPartGroupV1::Base,
    name: "場所の道筋",
    role: "設定や一覧の中で、今いる階層（設定 › 見た目 › テーマ）を示し、押すとそこへ戻る",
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
    play_ms: MOVE_MS + TOUCH_MS,
    try_size: |th| Some(try_size(th)),
    controls,
    press,
    ..PartV1::BASE
};

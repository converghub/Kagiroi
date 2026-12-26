//! reaction-bar（短い返事の並び）: a few short answers to what an agent
//! said, in words, one of which is sent back to it. Pressed, the reply
//! fills with the accent and a ring turns in it while it goes to the agent;
//! when it has arrived the ring gives way to a check, and the others step
//! back. A reply that did not arrive shows a cross and says so.
//!
//! Read for Kagiroi: not emoji, but the words of a short reply.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, SHOW_MS, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::super::widgets::{self, Touch};
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::spinner::{self, Spin};

/// How a reply's chip shows at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Chip {
    /// How far it is the reply given, 0.0 to 1.0.
    pub given: f32,
    /// What its sign does: waiting (none), turning while it goes, or the
    /// mark of how it went.
    pub spin: Option<Spin>,
    /// How far it steps back because another was given.
    pub back: f32,
    pub lit: f32,
    pub pressed: bool,
    pub dim: bool,
}

fn chip_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

/// How wide the chip of `words` is, with room for its sign.
pub(in super::super) fn chip_w(th: &ShellThemeV1, words: &str) -> i32 {
    paint::measure(words, th.text(12, [0; 3])) + scaled(th, 24) + scaled(th, 18)
}

/// A reply's chip in `r`.
pub(in super::super) fn draw_chip(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    chip: Chip,
    accent: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let radius = r.h / 2;
    let given = chip.given.clamp(0.0, 1.0);
    let back = chip.back.clamp(0.0, 1.0);
    if chip.dim {
        paint::stroke_round_rect(surface, r, radius, th.line, th.line_alpha.max(40) / 2);
    } else {
        paint::fill_round_rect(
            surface,
            r,
            radius,
            th.line,
            (10.0
                + f32::from(if chip.pressed {
                    Touch::Pressed.wash()
                } else {
                    Touch::Hover.wash()
                }) * chip.lit) as u8,
        );
        paint::stroke_round_rect(
            surface,
            r,
            radius,
            th.line,
            (44.0 * (1.0 - given) * (1.0 - 0.5 * back)) as u8,
        );
        if given > 0.0 {
            paint::fill_round_rect(surface, r, radius, accent, (40.0 * given) as u8);
            paint::stroke_round_rect(surface, r, radius, accent, (130.0 * given) as u8);
        }
    }
    let ink = if chip.dim {
        th.ink_dim
    } else {
        kit::faded(
            ground,
            paint::mix(paint::mix(th.ink_soft, th.ink, chip.lit), th.ink, given),
            1.0 - 0.5 * back,
        )
    };
    let style = th.text(12, ink);
    let pad = scaled(&th, 12);
    let cy = r.y + r.h / 2 + i32::from(chip.pressed);
    let _ = kit::text_in(surface, r, r.x + pad, th.text_top(cy, 12), style, words);
    if let Some(spin) = chip.spin {
        let size = scaled(&th, 12) as f32;
        let cx = (r.right() - pad - scaled(&th, 6)) as f32;
        spinner::draw_ring(surface, cx, cy as f32, size, spin);
    }
}

// ---- the sample: replies to an answer -------------------------------------------------

const REPLIES: [&str; 3] = ["了解", "やり直して", "保留"];

/// How long the sample's reply takes to reach the agent.
const SEND_MS: u64 = 700;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 300), scaled(th, 58))
}

fn chips(th: &ShellThemeV1, r: ShellRect) -> [ShellRect; 3] {
    let h = chip_h(th);
    let mut x = r.x + scaled(th, 4);
    core::array::from_fn(|at| {
        let w = chip_w(th, REPLIES[at]);
        let c = ShellRect {
            x,
            y: r.y + scaled(th, 4),
            w,
            h,
        };
        x += w + scaled(th, 6);
        c
    })
}

fn line(
    surface: &mut Surface<'_>,
    r: ShellRect,
    words: &str,
    color: Rgb,
    strength: f32,
    ground: Rgb,
) {
    if strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let _ = kit::text_in(
        surface,
        r,
        r.x + scaled(&th, 6),
        r.y + scaled(&th, 38),
        th.text(11, kit::faded(ground, color, strength)),
        words,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    for (at, c) in chips(&th, r).iter().enumerate() {
        let mut chip = Chip {
            given: 0.0,
            spin: None,
            back: 0.0,
            lit: 0.0,
            pressed: false,
            dim: state == ShellPartStateV1::Disabled,
        };
        match (state, at) {
            (ShellPartStateV1::Hover, 0) => chip.lit = kit::eased(since, 0, TOUCH_MS),
            (ShellPartStateV1::Pressed, 0) => {
                chip.lit = 1.0;
                chip.pressed = true;
            }
            (ShellPartStateV1::Running | ShellPartStateV1::Done | ShellPartStateV1::Failed, 0) => {
                chip.given = if state == ShellPartStateV1::Running {
                    kit::eased(since, 0, TOUCH_MS)
                } else {
                    1.0
                };
                chip.spin = Some(Spin::of(look));
            }
            (ShellPartStateV1::Done, _) => chip.back = kit::eased(since, 0, MOVE_MS),
            _ => {}
        }
        draw_chip(surface, *c, REPLIES[at], chip, look.live, look.ground);
    }
    let (words, color, strength) = match state {
        ShellPartStateV1::Running => ("Claude に返しています", th.ink_soft, 1.0),
        ShellPartStateV1::Done => (
            "Claude が受け取りました",
            th.ink_soft,
            kit::eased(since, 0, SHOW_MS),
        ),
        ShellPartStateV1::Failed => (
            "届きませんでした。つながりが戻ったらもう一度押してください",
            th.attention,
            kit::eased(since, 0, SHOW_MS),
        ),
        ShellPartStateV1::Disabled => ("答えが終わるまで返せません", th.ink_faint, 1.0),
        _ => ("答えへの返事を一つ選ぶ", th.ink_faint, 1.0),
    };
    line(surface, r, words, color, strength, look.ground);
}

fn moving(look: &PartLook) -> bool {
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Running => look.clock_ms != 0 && !look.at_rest_now(),
        ShellPartStateV1::Done | ShellPartStateV1::Failed => {
            look.within(MOVE_MS.max(kit::MARK_MS).max(SHOW_MS))
        }
        _ => false,
    }
}

// ---- the sample to try: give a reply ------------------------------------------------------

/// The sample's value: the reply given, from 1.
fn try_look(tried: &ShellPartsTryV1, now_ms: u64) -> PartLook {
    let mut look = super::super::default_try_look(tried, now_ms);
    if tried.state == ShellPartStateV1::Running && (look.at_rest_now() || look.since_ms >= SEND_MS)
    {
        look.state = ShellPartStateV1::Done;
        look.from = Some(ShellPartStateV1::Running);
        if !look.at_rest_now() {
            look.since_ms -= SEND_MS;
        }
    }
    look
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let given = usize::from(look.value).checked_sub(1);
    let was = usize::from(look.was).checked_sub(1);
    for (at, c) in chips(&th, r).iter().enumerate() {
        let touch = look.touch_of(at as u8);
        let mut chip = Chip {
            given: 0.0,
            spin: None,
            back: 0.0,
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            dim: false,
        };
        if given == Some(at) {
            chip.given = if state == ShellPartStateV1::Running && was != given {
                kit::eased(since, 0, TOUCH_MS)
            } else {
                1.0
            };
            chip.spin = Some(Spin::of(look));
        } else if given.is_some() && state == ShellPartStateV1::Done {
            chip.back = kit::eased(since, 0, MOVE_MS);
        } else if was == Some(at) && state == ShellPartStateV1::Running {
            // The reply given before lets its accent go.
            chip.given = 1.0 - kit::eased(since, 0, TOUCH_MS);
        }
        draw_chip(surface, *c, REPLIES[at], chip, look.live, look.ground);
    }
    let (words, color, strength) = match (state, given) {
        (ShellPartStateV1::Running, _) => ("Claude に返しています", th.ink_soft, 1.0),
        (ShellPartStateV1::Done, Some(at)) => (
            match at {
                0 => "「了解」を Claude が受け取りました",
                1 => "「やり直して」を Claude が受け取りました",
                _ => "「保留」を Claude が受け取りました",
            },
            th.ink_soft,
            kit::eased(since, 0, SHOW_MS),
        ),
        _ => (
            "答えへの返事を一つ選ぶ（押すと送ります）",
            th.ink_faint,
            1.0,
        ),
    };
    line(surface, r, words, color, strength, look.ground);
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

fn try_moving(look: &PartLook) -> bool {
    if look.trying && look.value == 0 {
        return false;
    }
    moving(look)
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying && look.state != ShellPartStateV1::Running {
        for c in chips(th, r) {
            out.push(c);
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let look = try_look(tried, now_ms);
    if look.state == ShellPartStateV1::Running || usize::from(control) >= REPLIES.len() {
        return None;
    }
    let reply = u16::from(control) + 1;
    if tried.value == reply {
        return None;
    }
    Some(
        tried
            .valued(reply, now_ms)
            .going(ShellPartStateV1::Running, now_ms),
    )
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "reaction-bar",
    group: ShellPartGroupV1::Base,
    name: "短い返事の並び",
    role: "答えへの短い返事（了解・やり直し・保留）を押して返す",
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
    moving: try_moving,
    play_ms: SEND_MS + kit::MARK_MS + SHOW_MS,
    try_size: |th| Some(size(th)),
    try_look,
    controls,
    press,
    ..PartV1::BASE
};

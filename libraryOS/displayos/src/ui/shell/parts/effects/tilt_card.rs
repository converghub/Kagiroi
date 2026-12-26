//! tilt-card（傾くカード）, read as a card that shows it is under the hand:
//! it leans a little toward the pointer, its light toward it and its
//! shadow away, and pressed it sinks. With motion off it stays flat.
//!
//! The lean is drawn in a form the CPU draws: the card's outline as a
//! four-sided surface filled row by row (`flow::quad`), whose side toward
//! the pointer stands out and the other side in, with the words moved a
//! little toward the pointer. What is missing for a true tilt is a way to
//! draw what is already drawn onto a leaning plane (mapping a picture
//! through a perspective): neither `paint` nor the draw list has one, so
//! the words lean with the card only by moving, not by bending.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{LEAN_PX, MOVE_MS, TOUCH_MS};
use super::super::super::paint::{self, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};
use super::flow;

const TITLE: &str = "kagi-sh のレーン（見本）";
const LINES: [&str; 2] = ["枝 feature/parts-kit", "先頭 81672ff・試験 67 件"];
/// Where the pointer stands in the state that shows it, from the card's
/// middle (-1.0 to 1.0 across and down).
const POINTED: (f32, f32) = (0.7, -0.5);
/// The sample's value: the card is chosen.
const CHOSEN: u16 = 1;

fn size(th: &ShellThemeV1) -> (i32, i32) {
    (scaled(th, 240), scaled(th, 112))
}

/// The card inside `r`, with room to lean and for its shadow.
fn card_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    kit::grown(r, -scaled(th, 10))
}

/// How a card shows at one moment: its lean toward (-1.0 to 1.0 across and
/// down, times how far), how far it has sunk, and how chosen it looks.
#[derive(Clone, Copy)]
struct Lean {
    toward: (f32, f32),
    sunk: f32,
    chosen: f32,
}

fn draw_card(surface: &mut Surface<'_>, r: ShellRect, lean: Lean, live: [u8; 3]) {
    let th = surface.th;
    let card = card_rect(&th, r);
    let d = LEAN_PX * th.font_scale as f32 / 100.0;
    let (lx, ly) = (
        lean.toward.0.clamp(-1.0, 1.0),
        lean.toward.1.clamp(-1.0, 1.0),
    );
    let (x0, y0) = (card.x as f32, card.y as f32);
    let (x1, y1) = (card.right() as f32, card.bottom() as f32);
    // The side toward the pointer stands out, the other one in: across,
    // the near side grows taller; down, the near edge grows wider.
    let corners = [
        (x0 + d * ly, y0 + d * lx),
        (x1 - d * ly, y0 - d * lx),
        (x1 + d * ly, y1 + d * lx),
        (x0 - d * ly, y1 - d * lx),
    ];
    // Its shadow, away from the pointer and smaller as it sinks.
    let lift = 1.0 - lean.sunk;
    let shadow = ShellRect {
        x: card.x - libm::roundf(lx * d * 2.0) as i32,
        y: card.y + scaled(&th, 3) - libm::roundf(ly * d * 2.0) as i32,
        ..card
    };
    let shadow_a = if th.dark() { 70.0 } else { 34.0 };
    // The shadow is the darkest of the look: its ground, or on a light
    // look its ink.
    let shade = if th.dark() { th.ground } else { th.ink };
    paint::fill_round_rect(
        surface,
        kit::grown(shadow, 1),
        th.radius(),
        shade,
        (shadow_a * lift) as u8,
    );
    flow::quad(surface, corners, th.card, 255);
    // The light toward the pointer.
    let (cx, cy) = (
        card.x as f32 + card.w as f32 * (0.5 + lx * 0.4),
        card.y as f32 + card.h as f32 * (0.5 + ly * 0.4),
    );
    // On a light look the card is as light as it gets: only its shadow
    // and outline lean.
    let strength = if th.dark() {
        libm::sqrtf(lx * lx + ly * ly).min(1.0)
    } else {
        0.0
    };
    if strength > 0.0 {
        paint::radial_glow(
            surface,
            card,
            cx,
            cy,
            card.w as f32 * 0.6,
            th.line,
            (if th.dark() { 26.0 } else { 40.0 } * strength) as u8,
            (0.0, 0.0),
        );
    }
    let edge = paint::mix(th.line, live, lean.chosen);
    let edge_a = th.line_alpha.max(30) as f32 * (1.0 - lean.chosen) + 200.0 * lean.chosen;
    for k in 0..4 {
        paint::line(
            surface,
            corners[k],
            corners[(k + 1) % 4],
            1.0 + lean.chosen,
            edge,
            edge_a as u8,
        );
    }
    // The words move a little toward the pointer.
    let (dx, dy) = (
        libm::roundf(lx * d * 0.6) as i32,
        libm::roundf(ly * d * 0.6) as i32,
    );
    let pad = scaled(&th, 14);
    let clip = kit::grown(card, -pad / 2);
    let x = card.x + pad + dx;
    let mut y = card.y + pad + dy;
    let _ = kit::text_in(surface, clip, x, y, th.text(13, th.ink).semibold(), TITLE);
    y += scaled(&th, 24);
    for line in LINES {
        let _ = kit::text_in(surface, clip, x, y, th.text(11, th.ink_soft), line);
        y += scaled(&th, 18);
    }
}

fn draw(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    kit::inside(surface, r, |surface, r| {
        let th = surface.th;
        // Nothing leans with motion off.
        let moving = look.clock_ms != 0;
        let lean = if look.trying {
            let card = card_rect(&th, r);
            let toward = match look.pointer {
                Some((px, py)) if moving => (
                    ((r.x + px - card.x) as f32 / card.w.max(1) as f32 * 2.0 - 1.0)
                        .clamp(-1.0, 1.0),
                    ((r.y + py - card.y) as f32 / card.h.max(1) as f32 * 2.0 - 1.0)
                        .clamp(-1.0, 1.0),
                ),
                _ => (0.0, 0.0),
            };
            let held = look.touch_of(0) == super::super::super::widgets::Touch::Pressed;
            let chosen = if look.value & CHOSEN != 0 {
                look.value_eased(0, MOVE_MS)
            } else {
                1.0 - look.value_eased(0, MOVE_MS)
            };
            Lean {
                toward,
                sunk: if held { 0.6 } else { 0.0 },
                chosen: if look.value == look.was {
                    f32::from(u8::from(look.value & CHOSEN != 0))
                } else {
                    chosen
                },
            }
        } else {
            let t = look.out(0, TOUCH_MS);
            let toward = |k: f32| {
                if moving || look.at_rest_now() {
                    (POINTED.0 * k, POINTED.1 * k)
                } else {
                    (0.0, 0.0)
                }
            };
            match look.state {
                ShellPartStateV1::Hover => Lean {
                    toward: toward(t),
                    sunk: 0.0,
                    chosen: 0.0,
                },
                ShellPartStateV1::Pressed => Lean {
                    toward: toward(1.0),
                    sunk: t * 0.6,
                    chosen: 0.0,
                },
                ShellPartStateV1::Done => Lean {
                    toward: (0.0, 0.0),
                    sunk: 0.0,
                    chosen: look.out(0, MOVE_MS),
                },
                _ => Lean {
                    toward: (0.0, 0.0),
                    sunk: 0.0,
                    chosen: 0.0,
                },
            }
        };
        draw_card(surface, r, lean, look.live);
    });
}

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(MOVE_MS);
    }
    match look.state {
        ShellPartStateV1::Hover | ShellPartStateV1::Pressed => look.within(TOUCH_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

fn controls(th: &ShellThemeV1, r: ShellRect, look: &PartLook) -> Controls {
    let mut out = Controls::NONE;
    if look.trying {
        out.push(card_rect(th, r));
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    (control == 0).then(|| tried.valued(tried.value ^ CHOSEN, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "tilt-card",
    group: ShellPartGroupV1::Effects,
    name: "傾くカード",
    role: "選べるカード（レーンの一枚）が指の下にあることを、指の方へ少し傾いて示す。光は指の側、影は反対側、押すと沈み、選ぶと縁が光る。動きを切ると平ら。CPU で描ける形（縁を台形に塗る）で、中身は曲げずに少しずらす",
    status: ShellPartStatusV1::Done,
    states: &[
        ShellPartStateV1::Idle,
        ShellPartStateV1::Hover,
        ShellPartStateV1::Pressed,
        ShellPartStateV1::Done,
    ],
    size,
    draw,
    moving,
    play_ms: MOVE_MS + TOUCH_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

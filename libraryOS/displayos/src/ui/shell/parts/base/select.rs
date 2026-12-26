//! select（選択の一覧）: a value chosen from a few, as the look of the
//! shell. Closed, it shows the value and a chevron; pressed, the list
//! unfolds under it with the value checked, and the chevron turns over.
//! Choosing another folds the list away while the value makes way for the
//! new one.
//!
//! The open list is drawn here, under the box, inside the part: the menu
//! that lies over everything else is the overlay group's.

use super::super::super::layout::ShellRect;
use super::super::super::motion::{MOVE_MS, STAGGER_MS, SWAP_PX, TOUCH_MS};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::{ShellThemePresetV1, ShellThemeV1};
use super::super::super::widgets::{self, Touch};
use super::super::field::{self, Frame};
use super::super::motion::stagger;
use super::super::{
    Controls, PartLook, PartV1, ShellPartGroupV1, ShellPartStateV1, ShellPartStatusV1,
    ShellPartsTryV1, kit, scaled,
};

/// The chevron at the right end of a box, turned over `open` (0.0 to 1.0)
/// of the way, its middle at (`cx`, `cy`).
pub(in super::super) fn draw_chevron(
    surface: &mut Surface<'_>,
    cx: i32,
    cy: i32,
    open: f32,
    ink: Rgb,
) {
    let th = surface.th;
    let arm = scaled(&th, 4) as f32;
    let tip = arm * 0.6 * (1.0 - 2.0 * open.clamp(0.0, 1.0));
    let (cx, cy) = (cx as f32, cy as f32);
    paint::line(surface, (cx - arm, cy - tip), (cx, cy + tip), 1.4, ink, 255);
    paint::line(surface, (cx, cy + tip), (cx + arm, cy - tip), 1.4, ink, 255);
}

/// How high a row of the open list is.
pub(in super::super) fn row_h(th: &ShellThemeV1) -> i32 {
    scaled(th, 26)
}

/// The open list of `rows` under a box, in `r` (as high as all of it),
/// shown down to `open` (0.0 to 1.0) of its height: a sheet with its rows,
/// the chosen one checked, the one the pointer or the keys stand on washed
/// in the accent. `row` draws what a row says from its left edge.
pub(in super::super) fn draw_list(
    surface: &mut Surface<'_>,
    r: ShellRect,
    count: usize,
    chosen: usize,
    lit: Option<(usize, f32)>,
    open: f32,
    since_ms: Option<u64>,
    accent: Rgb,
    mut row: impl FnMut(&mut Surface<'_>, usize, ShellRect, f32),
) {
    let th = surface.th;
    let h = libm::roundf(r.h as f32 * open.clamp(0.0, 1.0)) as i32;
    if h <= 0 {
        return;
    }
    let shown = ShellRect { h, ..r };
    kit::inside(surface, shown, |surface, at| {
        let list = ShellRect { h: r.h, ..at };
        paint::fill_round_rect(surface, list, th.radius(), th.card, 255);
        paint::stroke_round_rect(surface, list, th.radius(), th.line, th.line_alpha.max(40));
        let rh = row_h(&th);
        let inset = scaled(&th, 4);
        for at_row in 0..count {
            let line = ShellRect {
                x: list.x + inset,
                y: list.y + inset + at_row as i32 * rh,
                w: list.w - inset * 2,
                h: rh,
            };
            // Rows come one after another as the list unfolds.
            let strength = match since_ms {
                Some(t) => super::super::super::motion::ease_out(stagger::stagger(
                    t,
                    at_row,
                    STAGGER_MS / 2,
                    MOVE_MS,
                )),
                None => 1.0,
            };
            if let Some((on, amount)) = lit
                && on == at_row
                && amount > 0.0
            {
                paint::fill_round_rect(
                    surface,
                    line,
                    scaled(&th, 5),
                    accent,
                    (f32::from(widgets::CHOSEN_WASH) * amount) as u8,
                );
            }
            row(surface, at_row, line, strength);
            if at_row == chosen {
                let size = scaled(&th, 12);
                kit::mark(
                    surface,
                    (line.right() - scaled(&th, 8) - size) as f32,
                    (line.y + (rh - size) / 2) as f32,
                    size as f32,
                    kit::Mark::Check,
                    strength,
                    accent,
                );
            }
        }
    });
}

/// How high the open list of `count` rows is.
pub(in super::super) fn list_h(th: &ShellThemeV1, count: usize) -> i32 {
    row_h(th) * count as i32 + scaled(th, 8)
}

// ---- the sample: the shell's look ---------------------------------------------------

const PRESETS: [(ShellThemePresetV1, &str); 4] = [
    (ShellThemePresetV1::Midnight, "Midnight"),
    (ShellThemePresetV1::Graphite, "Graphite"),
    (ShellThemePresetV1::Paper, "Paper"),
    (ShellThemePresetV1::Contrast, "Contrast"),
];

/// A look's swatch: its ground with its light on it, as a small disc.
fn swatch(surface: &mut Surface<'_>, cx: i32, cy: i32, preset: ShellThemePresetV1, strength: f32) {
    let th = surface.th;
    let look = preset.theme();
    let radius = scaled(&th, 6) as f32;
    let a = (255.0 * strength) as u8;
    paint::fill_circle(surface, cx as f32, cy as f32, radius, look.card, a);
    paint::fill_circle(
        surface,
        cx as f32 + radius * 0.35,
        cy as f32 - radius * 0.35,
        radius * 0.42,
        look.brand,
        a,
    );
    paint::ring(
        surface,
        cx as f32,
        cy as f32,
        radius,
        1.0,
        th.line,
        (60.0 * strength) as u8,
    );
}

/// What the box says for a look: its swatch and its name.
fn value(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    at: usize,
    strength: f32,
    dy: i32,
    ink: Rgb,
    ground: Rgb,
) {
    let th = surface.th;
    let s = scaled(&th, 6);
    kit::inside(surface, clip, |surface, inner| {
        let (dx, dyy) = (inner.x - clip.x, inner.y - clip.y);
        swatch(surface, x + s + dx, cy + dy + dyy, PRESETS[at].0, strength);
    });
    let style = th.text(field::PX, kit::faded(ground, ink, strength));
    let _ = kit::text_in(
        surface,
        clip,
        x + s * 2 + scaled(&th, 8),
        th.text_top(cy, field::PX) + dy,
        style,
        PRESETS[at].1,
    );
}

fn box_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    ShellRect {
        x: r.x + scaled(th, 4),
        y: r.y + scaled(th, 4),
        w: r.w - scaled(th, 8),
        h: field::height(th),
    }
}

fn list_rect(th: &ShellThemeV1, r: ShellRect) -> ShellRect {
    let b = box_rect(th, r);
    ShellRect {
        y: b.bottom() + scaled(th, 4),
        h: list_h(th, PRESETS.len()),
        ..b
    }
}

fn size(th: &ShellThemeV1) -> (i32, i32) {
    let b = field::height(th);
    (
        scaled(th, 216),
        scaled(th, 4) + b + scaled(th, 4) + list_h(th, PRESETS.len()) + scaled(th, 4),
    )
}

/// The box: its frame, the value (making way for another `swap` of the way
/// from `before`) and the chevron.
fn draw_box(
    surface: &mut Surface<'_>,
    b: ShellRect,
    frame: Frame,
    now: usize,
    before: Option<usize>,
    swap: f32,
    open: f32,
    accent: Rgb,
) {
    let th = surface.th;
    field::draw_frame(surface, b, frame, accent);
    let cy = b.y + b.h / 2;
    let pad = field::pad(&th);
    let ink = if frame.dim { th.ink_dim } else { th.ink };
    let clip = ShellRect {
        x: b.x + 1,
        y: b.y + 1,
        w: b.w - pad * 2 - scaled(&th, 10),
        h: b.h - 2,
    };
    let travel = SWAP_PX * th.font_scale as f32 / 100.0;
    match before.filter(|was| *was != now && swap < 1.0) {
        Some(was) => {
            let place = super::super::motion::swap::swap(swap, travel);
            value(
                surface,
                clip,
                b.x + pad,
                cy,
                was,
                place.old_strength,
                libm::roundf(place.old_dy) as i32,
                ink,
                th.card,
            );
            value(
                surface,
                clip,
                b.x + pad,
                cy,
                now,
                place.new_strength,
                libm::roundf(place.new_dy) as i32,
                ink,
                th.card,
            );
        }
        None => value(surface, clip, b.x + pad, cy, now, 1.0, 0, ink, th.card),
    }
    let chevron_ink = if frame.dim {
        th.ink_dim
    } else {
        paint::mix(th.ink_faint, th.ink, frame.lit.max(open))
    };
    draw_chevron(
        surface,
        b.right() - pad - scaled(&th, 4),
        cy,
        open,
        chevron_ink,
    );
}

fn row_words(surface: &mut Surface<'_>, at: usize, line: ShellRect, strength: f32) {
    let th = surface.th;
    let pad = scaled(&th, 8);
    value(
        surface,
        line,
        line.x + pad - scaled(&th, 2),
        line.y + line.h / 2,
        at,
        strength,
        0,
        th.ink,
        th.card,
    );
}

fn draw_state(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let state = look.state;
    let since = (!look.at_rest_now() && look.clock_ms != 0).then_some(look.since_ms);
    let b = box_rect(&th, r);
    let (frame, open, now, before, swap) = match state {
        ShellPartStateV1::Hover => (
            Frame {
                lit: kit::eased(since, 0, TOUCH_MS),
                ..Frame::REST
            },
            0.0,
            0,
            None,
            1.0,
        ),
        // Pressed, it opens.
        ShellPartStateV1::Pressed => (
            Frame {
                lit: 1.0,
                pressed: true,
                focus: 1.0,
                ..Frame::REST
            },
            kit::eased(since, 0, MOVE_MS),
            0,
            None,
            1.0,
        ),
        // Chosen: the list folds as the value makes way.
        ShellPartStateV1::Done => (
            Frame::REST,
            1.0 - kit::eased(since, 0, MOVE_MS),
            2,
            Some(0),
            kit::eased(since, 0, MOVE_MS),
        ),
        ShellPartStateV1::Disabled => (
            Frame {
                dim: true,
                ..Frame::REST
            },
            0.0,
            0,
            None,
            1.0,
        ),
        _ => (Frame::REST, 0.0, 0, None, 1.0),
    };
    draw_box(surface, b, frame, now, before, swap, open, look.live);
    if open > 0.0 {
        let lit = if state == ShellPartStateV1::Done {
            Some((2, 1.0))
        } else {
            Some((0, 1.0))
        };
        draw_list(
            surface,
            list_rect(&th, r),
            PRESETS.len(),
            now,
            lit,
            open,
            since.filter(|_| state == ShellPartStateV1::Pressed),
            look.live,
            row_words,
        );
    }
}

/// How long the list takes to unfold with its rows.
const OPEN_MS: u64 = STAGGER_MS / 2 * 3 + MOVE_MS;

fn moving(look: &PartLook) -> bool {
    if look.trying {
        return look.value_within(OPEN_MS);
    }
    match look.state {
        ShellPartStateV1::Hover => look.within(TOUCH_MS),
        ShellPartStateV1::Pressed => look.within(OPEN_MS),
        ShellPartStateV1::Done => look.within(MOVE_MS),
        _ => false,
    }
}

// ---- the sample to try ---------------------------------------------------------------

/// The sample's value: the look chosen (two bits) and whether it is open.
const OPEN: u16 = 4;

fn chosen(value: u16) -> usize {
    usize::from(value & 3)
}

fn draw_try(surface: &mut Surface<'_>, r: ShellRect, look: &PartLook) {
    let th = surface.th;
    let since = look.value_since();
    let (now, was) = (look.value, look.was);
    let t = kit::eased(since, 0, MOVE_MS);
    let open = match (was & OPEN != 0, now & OPEN != 0) {
        (false, true) => t,
        (true, false) => 1.0 - t,
        (_, on) => f32::from(u8::from(on)),
    };
    let touch = look.touch_of(0);
    let b = box_rect(&th, r);
    draw_box(
        surface,
        b,
        Frame {
            lit: widgets::touch_amount(touch, None, false),
            pressed: touch == Touch::Pressed,
            focus: open,
            ..Frame::REST
        },
        chosen(now),
        Some(chosen(was)),
        if since.is_some() { t } else { 1.0 },
        open,
        look.live,
    );
    if open > 0.0 {
        let lit = (0..PRESETS.len())
            .find(|at| look.touch_of(*at as u8 + 1) != Touch::Rest)
            .map(|at| (at, 1.0));
        draw_list(
            surface,
            list_rect(&th, r),
            PRESETS.len(),
            chosen(now),
            lit,
            open,
            since.filter(|_| now & OPEN != 0 && was & OPEN == 0),
            look.live,
            row_words,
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
        out.push(box_rect(th, r));
        if look.value & OPEN != 0 {
            let list = list_rect(th, r);
            let rh = row_h(th);
            let inset = scaled(th, 4);
            for at in 0..PRESETS.len() {
                out.push(ShellRect {
                    x: list.x + inset,
                    y: list.y + inset + at as i32 * rh,
                    w: list.w - inset * 2,
                    h: rh,
                });
            }
        }
    }
    out
}

fn press(tried: &ShellPartsTryV1, control: u8, now_ms: u64) -> Option<ShellPartsTryV1> {
    let v = tried.value;
    let next = match control {
        0 => v ^ OPEN,
        1..=4 if v & OPEN != 0 => u16::from(control - 1),
        _ => return None,
    };
    Some(tried.valued(next, now_ms))
}

pub(in super::super) const PART: PartV1 = PartV1 {
    id: "select",
    group: ShellPartGroupV1::Base,
    name: "選択の一覧",
    role: "テーマ・光・字体のような選択肢を開いて選ぶ",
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
    play_ms: OPEN_MS + MOVE_MS,
    try_size: |th| Some(size(th)),
    controls,
    press,
    ..PartV1::BASE
};

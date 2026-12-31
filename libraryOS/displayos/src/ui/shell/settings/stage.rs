//! The live pictures of the settings view: what a choice will look like,
//! drawn by the parts that draw the desktop itself or after them. Every one
//! is at rest; what moves in the view is the ring around the chosen one.

use super::super::config::{
    ShellConfigV1, ShellCursorV1, ShellKeyboardV1, ShellLightV1, ShellPromptV1,
};
use super::super::dock_set::{ShellDockSetV1, ShellDockShowV1};
use super::super::dots::{self, ShellMarkV1};
use super::super::home::{self, Air, ShellDockPlaceV1};
use super::super::layout::{ShellLayoutV1, ShellRect};
use super::super::paint::{self, Rgb, Surface};
use super::super::theme::{ShellThemePresetV1, ShellThemeV1};
use crate::ui::text::vector::VectorFace;

const WHITE: Rgb = [255; 3];
/// A miniature loses most of the space between the signs and around the
/// dock. Give both the glass and the optional blocks a distinct edge.
const GLASS: Rgb = [0x1C, 0x1D, 0x25];
const BLOCK: Rgb = [0x40, 0x42, 0x50];
const SIGN: Rgb = [0xD8, 0xD8, 0xE0];

fn dock_pane(surface: &mut Surface<'_>, r: ShellRect, radius: i32) {
    paint::fill_round_rect(surface, r, radius, GLASS, 236);
    paint::stroke_round_rect(surface, r, radius, WHITE, 96);
}

fn dock_block(surface: &mut Surface<'_>, r: ShellRect, radius: i32) {
    paint::fill_round_rect(surface, r, radius, BLOCK, 255);
    paint::stroke_round_rect(surface, r, radius, WHITE, 40);
}

/// What the pictures have in common: which desktop they show, at what hour
/// and in what light.
#[derive(Clone, Copy)]
pub(in super::super) struct Scene {
    /// The desktop is a home with a dock; else the terminal among its panels.
    desk: bool,
    hour: f32,
    air: Air,
}

impl Scene {
    pub(in super::super) fn of(layout: &ShellLayoutV1) -> Self {
        Self {
            desk: layout.desk.is_some(),
            hour: layout.desk.map_or(20.0, |desk| desk.hour()),
            air: Air::of(layout),
        }
    }

    /// The same desktop in `light`, and what is live there.
    pub(in super::super) fn lit(self, light: ShellLightV1, layout: &ShellLayoutV1) -> (Self, Rgb) {
        if light == layout.light {
            return (self, layout.accent);
        }
        let there = ShellConfigV1::DEFAULT.with_light(light);
        let air = Air {
            light,
            glows: there.glows(),
        };
        (Self { air, ..self }, there.accent())
    }
}

/// Draws a picture in `r` and rounds its corners: what lies around it, the
/// one color `around`, comes back over them.
pub(in super::super) fn rounded(
    surface: &mut Surface<'_>,
    r: ShellRect,
    radius: i32,
    around: Rgb,
    draw: impl FnOnce(&mut Surface<'_>),
) {
    surface.inside(r, draw);
    let reach = radius as f32 * 0.45 + 2.0;
    let (left, right) = (r.x + radius, r.right() - radius);
    let (top, bottom) = (r.y + radius, r.bottom() - radius);
    for (x, y, cx, cy) in [
        (r.x, r.y, left, top),
        (right, r.y, right, top),
        (r.x, bottom, left, bottom),
        (right, bottom, right, bottom),
    ] {
        let corner = ShellRect {
            x,
            y,
            w: radius,
            h: radius,
        };
        surface.inside(corner, |s| {
            paint::ring(
                s,
                cx as f32,
                cy as f32,
                radius as f32 + reach / 2.0,
                reach,
                around,
                255,
            );
        });
    }
}

/// A line of words, as a bar.
fn bar(surface: &mut Surface<'_>, x: i32, y: i32, w: i32, color: Rgb, alpha: u8) {
    let r = ShellRect { x, y, w, h: 3 };
    paint::fill_round_rect(surface, r, 1, color, alpha);
}

/// A window of the look `th`, `k` times as large as in a picture 351 wide: a
/// list with one chosen, a heading in the look's own letters, a few words, a
/// switch that is on and a button.
fn window(surface: &mut Surface<'_>, r: ShellRect, th: &ShellThemeV1, live: Rgb, k: f32) {
    let u = |n: f32| (libm::roundf(n * k) as i32).max(1);
    let outline = |surface: &mut Surface<'_>, r: ShellRect, radius: i32| {
        if th.outlined() {
            paint::stroke_round_rect(surface, r, radius, th.line, th.line_alpha.max(60));
        }
    };
    let round = u(9.0);
    for (grow, alpha) in [(9.0, 14u8), (5.0, 22), (2.0, 40)] {
        let grow = u(grow);
        let shade = ShellRect {
            x: r.x - grow,
            y: r.y - grow + u(5.0),
            w: r.w + grow * 2,
            h: r.h + grow * 2,
        };
        paint::fill_round_rect(surface, shade, round + grow, [0; 3], alpha);
    }
    paint::fill_round_rect(surface, r, round, th.tile, 255);
    outline(surface, r, round);
    // Its name, and the sign that closes it.
    let head = u(22.0);
    let cy = r.y + head / 2 + 1;
    bar(surface, r.x + u(11.0), cy - 1, u(34.0), th.ink, 200);
    let (x, reach) = ((r.right() - u(14.0)) as f32, 2.8 * k);
    for up in [-1.0, 1.0] {
        paint::line(
            surface,
            (x - reach, cy as f32 - reach * up),
            (x + reach, cy as f32 + reach * up),
            1.1,
            th.ink_faint,
            255,
        );
    }
    let (list, wide) = (r.x + u(8.0), u(58.0));
    for (at, words) in [26.0f32, 32.0, 22.0, 29.0].into_iter().enumerate() {
        let line = ShellRect {
            x: list,
            y: r.y + head + at as i32 * u(18.0),
            w: wide,
            h: u(16.0),
        };
        if line.bottom() > r.bottom() - u(6.0) {
            break;
        }
        let ink = if at == 1 {
            let wash = if th.dark() { 26 } else { 20 };
            paint::fill_round_rect(surface, line, u(4.0), th.line, wash);
            let band = ShellRect {
                y: line.y + u(4.0),
                w: u(2.0),
                h: line.h - u(8.0),
                ..line
            };
            paint::fill_rect(surface, band, live);
            th.ink
        } else {
            th.ink_soft
        };
        let cy = line.y + line.h / 2;
        let sign = ShellRect {
            x: line.x + u(7.0),
            y: cy - u(6.0) / 2,
            w: u(6.0),
            h: u(6.0),
        };
        paint::fill_round_rect(surface, sign, u(2.0), ink, 180);
        bar(surface, line.x + u(18.0), cy - 1, u(words), ink, 160);
    }
    let left = list + wide + u(8.0);
    let card = ShellRect {
        x: left,
        y: r.y + head,
        w: r.right() - u(8.0) - left,
        h: r.h - head - u(8.0),
    };
    paint::fill_round_rect(surface, card, u(6.0), th.card, 255);
    outline(surface, card, u(6.0));
    let (left, room) = (card.x + u(12.0), card.w - u(24.0));
    let px = u(17.0) as u16;
    let _ = paint::text(
        surface,
        left,
        th.text_top(card.y + u(17.0), px),
        th.text(px, th.ink).semibold(),
        "おはよう",
        room,
    );
    for (line, share) in [82, 58].into_iter().enumerate() {
        let y = card.y + u(33.0) + line as i32 * u(9.0);
        bar(surface, left, y, room * share / 100, th.ink_soft, 130);
    }
    let track = ShellRect {
        x: left,
        y: card.bottom() - u(25.0),
        w: u(25.0),
        h: u(14.0),
    };
    let half = track.h as f32 / 2.0;
    paint::fill_round_rect(surface, track, track.h / 2, live, 255);
    paint::fill_circle(
        surface,
        track.right() as f32 - half,
        track.y as f32 + half,
        half * 0.68,
        th.card,
        255,
    );
    let press = ShellRect {
        x: card.right() - u(12.0) - u(46.0),
        y: card.bottom() - u(27.0),
        w: u(46.0),
        h: u(18.0),
    };
    paint::fill_round_rect(surface, press, u(5.0), th.ink, 255);
    bar(
        surface,
        press.x + u(12.0),
        press.y + press.h / 2 - 1,
        press.w - u(24.0),
        th.card,
        255,
    );
}

/// What stands on a sign of the dock in a picture: a ring, words, a disk or
/// a wedge, `reach` from its middle to its side.
fn on_sign(surface: &mut Surface<'_>, (cx, cy): (f32, f32), reach: f32, kind: usize, ink: Rgb) {
    match kind % 4 {
        0 => paint::ring(surface, cx, cy, reach * 0.85, reach * 0.42, ink, 255),
        1 => {
            for line in 0..3 {
                let y = cy + (line as f32 - 1.0) * reach * 0.72;
                let half = reach * if line == 2 { 0.4 } else { 0.95 };
                paint::line(
                    surface,
                    (cx - reach * 0.95, y),
                    (cx - reach * 0.95 + half * 2.0, y),
                    reach * 0.34,
                    ink,
                    255,
                );
            }
        }
        2 => paint::fill_circle(surface, cx, cy, reach * 0.95, ink, 255),
        _ => {
            for side in [-1.0, 1.0] {
                paint::line(
                    surface,
                    (cx - reach * 0.7, cy + reach * 0.75 * side),
                    (cx + reach * 0.25, cy),
                    reach * 0.4,
                    ink,
                    255,
                );
            }
        }
    }
}

/// The desktop in the look of `preset`.
pub(in super::super) fn look(
    surface: &mut Surface<'_>,
    r: ShellRect,
    preset: ShellThemePresetV1,
    scene: Scene,
    accent: Rgb,
) {
    let th = preset.theme();
    // A look with an accent of its own shows that, the others the light's.
    let live = th.accent.unwrap_or(accent);
    if scene.desk {
        const N: i32 = 7;
        home::draw_small(surface, r, scene.hour, scene.air);
        let k = r.w as f32 / 351.0;
        let u = |n: f32| (libm::roundf(n * k) as i32).max(1);
        bar(surface, r.x + u(10.0), r.y + u(7.0), u(16.0), WHITE, 120);
        bar(
            surface,
            r.right() - u(26.0),
            r.y + u(7.0),
            u(16.0),
            WHITE,
            120,
        );
        let place = ShellRect {
            x: r.x + r.w * 15 / 100,
            y: r.y + r.h * 12 / 100,
            w: r.w * 70 / 100,
            h: r.h * 64 / 100,
        };
        window(surface, place, &th, live, k);
        let (size, gap, pad) = (u(14.0), u(4.0), u(4.0));
        let long = N * size + (N - 1) * gap + pad * 2;
        let dock = ShellRect {
            x: r.x + (r.w - long) / 2,
            y: r.bottom() - size - pad * 2 - u(5.0),
            w: long,
            h: size + pad * 2,
        };
        dock_pane(surface, dock, u(7.0));
        for at in 0..N {
            let sign = ShellRect {
                x: dock.x + pad + at * (size + gap),
                y: dock.y + pad,
                w: size,
                h: size,
            };
            dock_block(surface, sign, u(4.0));
            let middle = (
                sign.x as f32 + size as f32 / 2.0,
                sign.y as f32 + size as f32 / 2.0,
            );
            let ink = if at == 1 { live } else { SIGN };
            on_sign(surface, middle, size as f32 * 0.24, at as usize, ink);
        }
    } else {
        // The bench: the terminal between the bars, and two of its panels.
        paint::fill_rect(surface, r, th.ground);
        let gap = 5;
        let side = r.w * 32 / 100;
        let main = ShellRect {
            x: r.x + gap + 1,
            y: r.y + 14,
            w: r.w - side - gap * 3 - 2,
            h: r.h - 14 - gap - 1,
        };
        bar(surface, r.x + 9, r.y + 6, 14, th.ink, 200);
        paint::fill_round_rect(surface, main, 5, th.card, 255);
        for (line, share) in [38, 72, 56, 64].into_iter().enumerate() {
            let y = main.y + 10 + line as i32 * 9;
            let ink = if line % 2 == 0 { live } else { th.ink_soft };
            bar(surface, main.x + 8, y, 5, ink, 220);
            bar(
                surface,
                main.x + 16,
                y,
                (main.w - 26) * share / 100,
                th.ink,
                130,
            );
        }
        let half = (main.h - gap) / 2;
        for at in 0..2 {
            let card = ShellRect {
                x: main.right() + gap,
                y: main.y + at * (half + gap),
                w: side,
                h: half,
            };
            paint::fill_round_rect(surface, card, 5, th.card, 255);
            bar(surface, card.x + 7, card.y + 7, card.w / 2, th.ink, 190);
            bar(
                surface,
                card.x + 7,
                card.y + 15,
                card.w - 14,
                th.ink_soft,
                110,
            );
            if th.outlined() {
                paint::stroke_round_rect(surface, card, 5, th.line, th.line_alpha.max(60));
            }
        }
        if th.outlined() {
            paint::stroke_round_rect(surface, main, 5, th.line, th.line_alpha.max(60));
        }
    }
}

/// The sky in the light of `scene`, and a switch that is on in the color of
/// what is live there.
pub(in super::super) fn sky(surface: &mut Surface<'_>, r: ShellRect, scene: Scene, live: Rgb) {
    if scene.desk {
        home::draw_small(surface, r, scene.hour, scene.air);
    } else {
        let th = surface.th;
        paint::fill_rect(surface, r, th.ground);
        if let Some(glows) = scene.air.glows {
            let (w, h) = (r.w as f32, r.h as f32);
            for (color, (x, y), wide) in [
                (glows[2], (0.16, 0.0), 0.7),
                (glows[1], (0.92, 0.30), 0.62),
                (glows[0], (0.42, 1.05), 0.74),
            ] {
                paint::radial_glow(
                    surface,
                    r,
                    r.x as f32 + w * x,
                    r.y as f32 + h * y,
                    w * wide,
                    color,
                    120,
                    (0.0, 0.0),
                );
            }
        }
    }
    let track = ShellRect {
        x: r.right() - 10 - 28,
        y: r.bottom() - 10 - 16,
        w: 28,
        h: 16,
    };
    paint::fill_round_rect(surface, track, 8, live, 255);
    paint::fill_circle(
        surface,
        (track.right() - 8) as f32,
        track.y as f32 + 8.0,
        5.5,
        paint::ink_on(live),
        255,
    );
}

/// A mark of the top bar, large.
pub(super) fn mark(surface: &mut Surface<'_>, r: ShellRect, kind: ShellMarkV1) {
    let ground = paint::mix(surface.th.tile, surface.th.line, 0.05);
    paint::fill_rect(surface, r, ground);
    dots::mark_large(
        surface,
        (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0),
        9.0,
        kind,
    );
}

/// An arrow of the pointer with its tip at (`x`, `y`).
fn pointer(surface: &mut Surface<'_>, x: f32, y: f32) {
    for (grow, color) in [(1.3f32, [0x10, 0x10, 0x14]), (0.0, WHITE)] {
        for step in 0..11 {
            let down = step as f32;
            // Down to the ninth line it widens, then only the stem is left.
            let (from, to) = if step < 8 {
                (0.0, down * 0.78)
            } else {
                (down - 6.6, down - 4.2)
            };
            paint::line(
                surface,
                (x + from - grow, y + down),
                (x + to + grow, y + down),
                1.2 + grow,
                color,
                255,
            );
        }
    }
}

/// The desk on a screen in `r`, with the dock as `dock` sets it and the
/// time `now` (empty while it is not known).
pub(in super::super) fn desk(
    surface: &mut Surface<'_>,
    r: ShellRect,
    scene: Scene,
    dock: &ShellDockSetV1,
    now: &str,
    live: Rgb,
) {
    /// How many signs the picture shows.
    const N: usize = 7;
    // As large as it is there: the screen in the picture is 1280 across.
    let k = r.w as f32 / 1280.0;
    let size = f32::from(dock.size) * k;
    let (gap, pad) = (6.0 * k + 1.0, 8.0 * k + 1.0);
    let thick = size + pad * 2.0;
    let hides = dock.show == ShellDockShowV1::Edge;
    let margin = if hides { -thick * 0.52 } else { 6.0 };
    home::draw_small(surface, r, scene.hour, scene.air);
    if !now.is_empty() {
        // The time stands clear of a dock at its side, as at home.
        let left = match (dock.place, dock.show) {
            (ShellDockPlaceV1::Left, ShellDockShowV1::Always) => margin + thick + 11.0,
            _ => 0.0,
        };
        home::small_time(
            surface,
            (r.x as f32 + left.max(22.0), r.y as f32 + r.h as f32 * 0.24),
            30.0,
            now,
            (scene.hour, scene.air),
        );
    }
    // The bar at the top.
    bar(surface, r.x + 10, r.y + 6, 16, WHITE, 120);
    bar(surface, r.right() - 26, r.y + 6, 16, WHITE, 120);
    if dock.show == ShellDockShowV1::Never {
        return;
    }
    // The sea is dark in every look, and so is the dock: a color made for a
    // white page is lifted for it.
    let live = if paint::luminance(live) < 0.48 {
        paint::mix(live, WHITE, 0.4)
    } else {
        live
    };
    // The pointer is over the fifth sign: that one and its neighbors swell.
    let over = 4usize;
    let swell = |at: usize| {
        if hides || dock.grow <= 100 {
            return 1.0;
        }
        let far = at.abs_diff(over);
        1.0 + (f32::from(dock.grow) / 100.0 - 1.0) * [1.0, 0.56, 0.16, 0.0][far.min(3)]
    };
    let long: f32 =
        (0..N).map(|at| size * swell(at)).sum::<f32>() + gap * (N - 1) as f32 + pad * 2.0;
    let bottom = dock.place == ShellDockPlaceV1::Bottom;
    let (across, along) = if bottom {
        (r.bottom() as f32, r.x as f32 + (r.w as f32 - long) / 2.0)
    } else {
        (
            if dock.place == ShellDockPlaceV1::Left {
                r.x as f32
            } else {
                r.right() as f32
            },
            r.y as f32 + 8.0 + (r.h as f32 - 8.0 - long) / 2.0,
        )
    };
    // From the edge of the screen inwards.
    let inwards = |from: f32, deep: f32| {
        let near = match dock.place {
            ShellDockPlaceV1::Left => across + from,
            _ => across - from - deep,
        };
        libm::roundf(near) as i32
    };
    let place = |from: f32, deep: f32, at: f32, wide: f32| {
        let (near, at) = (inwards(from, deep), libm::roundf(at) as i32);
        let (deep, wide) = (libm::roundf(deep) as i32, libm::roundf(wide) as i32);
        if bottom {
            ShellRect {
                x: at,
                y: near,
                w: wide,
                h: deep,
            }
        } else {
            ShellRect {
                x: near,
                y: at,
                w: deep,
                h: wide,
            }
        }
    };
    let pane = place(margin, thick, along, long);
    let radius = libm::roundf(thick * 0.3) as i32;
    dock_pane(surface, pane, radius);
    let mut at = along + pad;
    let mut tip = None;
    for sign in 0..N {
        let side = size * swell(sign);
        let r = place(margin + pad, side, at, side);
        if dock.blocks {
            let round = (r.w * 26 / 100).max(2);
            dock_block(surface, r, round);
        }
        let (cx, cy) = (r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0);
        let reach = side * if dock.blocks { 0.24 } else { 0.36 };
        let ink = if sign == 1 || sign == over {
            live
        } else {
            SIGN
        };
        on_sign(surface, (cx, cy), reach, sign, ink);
        // The open ones have a light at the edge of the screen's side.
        if sign == 1 || sign == over {
            let lamp = place(margin + pad * 0.24, 2.0, at + side / 2.0 - 1.0, 2.0);
            paint::fill_circle(
                surface,
                lamp.x as f32 + 1.0,
                lamp.y as f32 + 1.0,
                1.3,
                live,
                255,
            );
        }
        if sign == over {
            tip = Some((cx, cy));
        }
        at += side + gap;
    }
    if let Some((x, y)) = tip {
        let (x, y) = if hides {
            // At the edge, where it comes out.
            match dock.place {
                ShellDockPlaceV1::Bottom => (x, r.bottom() as f32 - 9.0),
                ShellDockPlaceV1::Left => (r.x as f32 + 2.0, y),
                ShellDockPlaceV1::Right => (r.right() as f32 - 9.0, y),
            }
        } else {
            (x + size * 0.1, y + size * 0.16)
        };
        pointer(surface, x, y);
    }
}

// ---- the keyboard -----------------------------------------------------------------

/// A key: how wide it is, in quarters of a letter's, what is printed on it,
/// and whether it is one by which the two layouts are told apart.
type Key = (i32, &'static str, bool);

const US: [&[Key]; 5] = [
    &[
        (4, "`", true),
        (4, "1", false),
        (4, "2", false),
        (4, "3", false),
        (4, "4", false),
        (4, "5", false),
        (4, "6", false),
        (4, "7", false),
        (4, "8", false),
        (4, "9", false),
        (4, "0", false),
        (4, "-", false),
        (4, "=", true),
        (8, "Back", false),
    ],
    &[
        (6, "Tab", false),
        (4, "Q", false),
        (4, "W", false),
        (4, "E", false),
        (4, "R", false),
        (4, "T", false),
        (4, "Y", false),
        (4, "U", false),
        (4, "I", false),
        (4, "O", false),
        (4, "P", false),
        (4, "[", true),
        (4, "]", true),
        (6, "\\", true),
    ],
    &[
        (7, "Caps", false),
        (4, "A", false),
        (4, "S", false),
        (4, "D", false),
        (4, "F", false),
        (4, "G", false),
        (4, "H", false),
        (4, "J", false),
        (4, "K", false),
        (4, "L", false),
        (4, ";", false),
        (4, "'", true),
        (9, "Enter", true),
    ],
    &[
        (9, "Shift", false),
        (4, "Z", false),
        (4, "X", false),
        (4, "C", false),
        (4, "V", false),
        (4, "B", false),
        (4, "N", false),
        (4, "M", false),
        (4, ",", false),
        (4, ".", false),
        (4, "/", false),
        (11, "Shift", false),
    ],
    &[
        (5, "Ctrl", false),
        (5, "", false),
        (5, "Alt", false),
        (25, "", false),
        (5, "Alt", false),
        (5, "", false),
        (5, "", false),
        (5, "Ctrl", false),
    ],
];

/// The Enter of a Japanese keyboard goes over two rows: here only its upper
/// part, and in the row below the room for the rest (an empty name of the
/// width `ENTER_REST`).
const ENTER_REST: i32 = -5;

const JIS: [&[Key]; 5] = [
    &[
        (4, "半/全", true),
        (4, "1", false),
        (4, "2", false),
        (4, "3", false),
        (4, "4", false),
        (4, "5", false),
        (4, "6", false),
        (4, "7", false),
        (4, "8", false),
        (4, "9", false),
        (4, "0", false),
        (4, "-", false),
        (4, "^", true),
        (4, "¥", true),
        (4, "Back", false),
    ],
    &[
        (6, "Tab", false),
        (4, "Q", false),
        (4, "W", false),
        (4, "E", false),
        (4, "R", false),
        (4, "T", false),
        (4, "Y", false),
        (4, "U", false),
        (4, "I", false),
        (4, "O", false),
        (4, "P", false),
        (4, "@", true),
        (4, "[", true),
        (6, "Enter", true),
    ],
    &[
        (7, "Caps", false),
        (4, "A", false),
        (4, "S", false),
        (4, "D", false),
        (4, "F", false),
        (4, "G", false),
        (4, "H", false),
        (4, "J", false),
        (4, "K", false),
        (4, "L", false),
        (4, ";", false),
        (4, ":", true),
        (4, "]", true),
        (ENTER_REST, "", true),
    ],
    &[
        (9, "Shift", false),
        (4, "Z", false),
        (4, "X", false),
        (4, "C", false),
        (4, "V", false),
        (4, "B", false),
        (4, "N", false),
        (4, "M", false),
        (4, ",", false),
        (4, ".", false),
        (4, "/", false),
        (4, "_", true),
        (7, "Shift", false),
    ],
    &[
        (5, "Ctrl", false),
        (5, "", false),
        (5, "Alt", false),
        (5, "無変換", true),
        (15, "", false),
        (5, "変換", true),
        (5, "かな", true),
        (5, "Alt", false),
        (5, "", false),
        (5, "Ctrl", false),
    ],
];

/// What is printed on the key of `kind` that types `ch`: a blank for the
/// long one, and `YEN_OR_BAR` where two keys type the same.
pub(in super::super) fn key_of(kind: ShellKeyboardV1, ch: char) -> Option<&'static str> {
    let (rows, shifted): (_, &[(char, &str)]) = match kind {
        ShellKeyboardV1::Us => (
            &US,
            &[
                ('~', "`"),
                ('!', "1"),
                ('@', "2"),
                ('#', "3"),
                ('$', "4"),
                ('%', "5"),
                ('^', "6"),
                ('&', "7"),
                ('*', "8"),
                ('(', "9"),
                (')', "0"),
                ('_', "-"),
                ('+', "="),
                ('{', "["),
                ('}', "]"),
                ('|', "\\"),
                (':', ";"),
                ('"', "'"),
            ],
        ),
        ShellKeyboardV1::Jis => (
            &JIS,
            &[
                ('!', "1"),
                ('"', "2"),
                ('#', "3"),
                ('$', "4"),
                ('%', "5"),
                ('&', "6"),
                ('\'', "7"),
                ('(', "8"),
                (')', "9"),
                ('=', "-"),
                ('~', "^"),
                ('|', "¥"),
                ('`', "@"),
                ('{', "["),
                ('+', ";"),
                ('*', ":"),
                ('}', "]"),
                ('\\', YEN_OR_BAR),
            ],
        ),
    };
    let both = [('<', ","), ('>', "."), ('?', "/"), (' ', " ")];
    if let Some((_, name)) = shifted.iter().chain(&both).find(|(own, _)| *own == ch) {
        return Some(name);
    }
    let mut buf = [0u8; 4];
    let own: &str = ch.to_ascii_uppercase().encode_utf8(&mut buf);
    let mut keys = rows.iter().flat_map(|row| row.iter());
    keys.find(|(_, name, _)| *name == own)
        .map(|(_, name, _)| *name)
}

/// The two keys of a Japanese keyboard that type a backslash: one can not be
/// told from the other by what arrives.
pub(in super::super) const YEN_OR_BAR: &str = "¥_";

/// How high the keyboard is at a width of `w`.
pub(in super::super) fn keys_height(w: i32) -> i32 {
    let unit = w as f32 / 15.0;
    libm::ceilf(unit * 0.92 * 5.0) as i32
}

/// The keyboard `kind` in `r`: the keys that tell it from the other one are
/// in the color of what is live, and the key with `down` on it is held (a
/// blank for the long one).
pub(in super::super) fn keys(
    surface: &mut Surface<'_>,
    r: ShellRect,
    kind: ShellKeyboardV1,
    live: Rgb,
    down: Option<&str>,
) {
    const GAP: f32 = 4.0;
    let th = surface.th;
    let unit = r.w as f32 / 15.0;
    let high = unit * 0.92;
    let rows = match kind {
        ShellKeyboardV1::Us => &US,
        ShellKeyboardV1::Jis => &JIS,
    };
    let plain = paint::mix(th.card, th.line, if th.dark() { 0.09 } else { 0.07 });
    let own = paint::mix(plain, live, 0.34);
    for (row, line) in rows.iter().enumerate() {
        let mut at = 0.0f32;
        for (quarters, name, tells) in line.iter() {
            let wide = quarters.abs() as f32 / 4.0 * unit;
            let left = r.x as f32 + at + GAP / 2.0;
            let top = r.y as f32 + row as f32 * high + GAP / 2.0;
            let mut key = ShellRect {
                x: libm::roundf(left) as i32,
                y: libm::roundf(top) as i32,
                w: libm::roundf(left + wide - GAP) as i32 - libm::roundf(left) as i32,
                h: libm::roundf(top + high - GAP) as i32 - libm::roundf(top) as i32,
            };
            at += wide;
            // The rest of the tall Enter joins the part above it.
            let rest = *quarters == ENTER_REST;
            if rest {
                key.y -= GAP as i32 + 6;
                key.h += GAP as i32 + 6;
            }
            let held = down.is_some_and(|down| match down {
                " " => name.is_empty() && *quarters >= 15,
                YEN_OR_BAR => matches!(*name, "¥" | "_"),
                // The keyboard of a Mac has it where others have this one.
                "英数" => *name == "無変換",
                _ => !name.is_empty() && *name == down,
            });
            let color = match (held, *tells) {
                (true, _) => live,
                (_, true) => own,
                (_, false) => plain,
            };
            paint::fill_round_rect(surface, key, 5, color, 255);
            if th.outlined() && !rest {
                paint::stroke_round_rect(surface, key, 5, th.line, th.line_alpha.max(60));
            }
            if name.is_empty() {
                continue;
            }
            let px = if name.chars().count() > 1 { 10 } else { 13 };
            let ink = if held {
                paint::ink_on(live)
            } else if *tells {
                th.ink
            } else if name.chars().count() > 1 {
                th.ink_faint
            } else {
                th.ink_soft
            };
            let style = th.text(px, ink);
            let w = paint::measure(name, style).min(key.w - 2);
            let _ = paint::text(
                surface,
                key.x + (key.w - w) / 2,
                th.text_top(key.y + key.h / 2, px),
                style,
                name,
                key.w - 2,
            );
        }
    }
}

// ---- the prompt -------------------------------------------------------------------

/// How high the terminal's sample is.
pub(super) const PROMPT_H: i32 = 108;

/// A few lines of the terminal in `r`: a command that was typed, what it
/// said, and the prompt after it, as it is set.
pub(super) fn prompt(
    surface: &mut Surface<'_>,
    r: ShellRect,
    prompt: &ShellPromptV1,
    cursor: ShellCursorV1,
    live: Rgb,
) {
    let th = surface.th;
    let mono = |color: Rgb| th.text(14, color).face(VectorFace::FiraMono);
    let left = r.x + 20;
    let write = |surface: &mut Surface<'_>, x: &mut i32, cy: i32, words: &str, color: Rgb| {
        if words.is_empty() {
            return;
        }
        let style = mono(color);
        let room = (r.right() - 20 - *x).max(0);
        *x += paint::text(surface, *x, th.text_top(cy, 14), style, words, room)
            + paint::measure(" ", style);
    };
    let head = |surface: &mut Surface<'_>, x: &mut i32, cy: i32| {
        write(surface, x, cy, prompt.name.as_str(), th.term_prompt);
        write(surface, x, cy, prompt.arrow.as_str(), live);
    };
    let line = |at: i32| r.y + 26 + at * 28;
    let mut x = left;
    head(surface, &mut x, line(0));
    write(surface, &mut x, line(0), "ls films", th.ink);
    let mut x = left;
    write(
        surface,
        &mut x,
        line(1),
        "summer.mp4   winter.mp4",
        th.ink_soft,
    );
    let mut x = left;
    if prompt.status {
        write(surface, &mut x, line(2), "✓", th.ok);
    }
    if prompt.time {
        write(surface, &mut x, line(2), "0.2秒", th.ink_faint);
    }
    head(surface, &mut x, line(2));
    let cell = paint::measure("0", mono(live)).max(7);
    let caret = match cursor {
        ShellCursorV1::Bar => ShellRect {
            x,
            y: line(2) - 9,
            w: 2,
            h: 18,
        },
        ShellCursorV1::Underline => ShellRect {
            x,
            y: line(2) + 7,
            w: cell,
            h: 2,
        },
        ShellCursorV1::Block => ShellRect {
            x,
            y: line(2) - 9,
            w: cell,
            h: 18,
        },
    };
    paint::fill_rect(surface, caret, live);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_dock_rim_and_the_blocks_are_distinct_in_a_small_picture() {
        let pane = ShellRect {
            x: 0,
            y: 0,
            w: 40,
            h: 20,
        };
        let block = ShellRect {
            x: 4,
            y: 4,
            w: 12,
            h: 12,
        };
        // Even the darkest sea and the lightest sky behind a side dock.
        for ground in [0, 0x00FF_FFFF] {
            let mut px = [ground; 40 * 20];
            let mut surface =
                Surface::sized(&mut px, (40, 20), (40, 20), ShellConfigV1::DEFAULT.theme).unwrap();
            dock_pane(&mut surface, pane, 5);
            dock_block(&mut surface, block, 3);
            let light = |x: usize, y: usize| {
                let p = px[y * 40 + x];
                paint::luminance([(p >> 16) as u8, (p >> 8) as u8, p as u8])
            };
            let glass = light(20, 10);
            assert!(light(20, 0) > glass + 0.25);
            assert!(light(10, 10) > glass + 0.06);
            assert!(light(10, 4) > light(10, 10) + 0.08);
        }
    }

    /// As at home, the time stands beside a dock at the left, not under it.
    #[test]
    fn the_time_in_the_picture_keeps_clear_of_a_dock_at_its_side() {
        let (w, h) = (368usize, 207usize);
        let cfg = ShellConfigV1::DEFAULT;
        let scene = Scene {
            desk: true,
            hour: 9.0,
            air: Air {
                light: cfg.light,
                glows: cfg.glows(),
            },
        };
        let whole = ShellRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        };
        let draw = |dock: &ShellDockSetV1, now: &str| {
            let mut px = std::vec![0u32; w * h];
            let units = (whole.w, whole.h);
            let mut surface = Surface::sized(&mut px, units, (w, h), cfg.theme).unwrap();
            desk(&mut surface, whole, scene, dock, now, [0x7A, 0xA2, 0xFF]);
            px
        };
        for size in [38u8, 56, 76] {
            let dock = ShellDockSetV1 {
                place: ShellDockPlaceV1::Left,
                size,
                ..ShellDockSetV1::DEFAULT
            };
            let (told, untold) = (draw(&dock, "10:09"), draw(&dock, ""));
            let first = (0..w * h)
                .filter(|at| told[*at] != untold[*at])
                .map(|at| at % w)
                .min()
                .expect("the time is drawn");
            // The dock's pane: its margin, its pads and the signs.
            let k = w as f32 / 1280.0;
            let pane = 6.0 + f32::from(size) * k + (8.0 * k + 1.0) * 2.0;
            assert!(first as f32 >= pane + 2.0, "{size}: {first} {pane}");
        }
    }
}

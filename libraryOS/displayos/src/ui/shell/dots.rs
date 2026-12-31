//! The dots every moving part of the shell is drawn with.
//!
//! One vocabulary: small round dots on a fixed pitch. A quantity is a field
//! of dots with a bright leading edge, a number is dots, a history is
//! columns of dots, and what arrives or leaves travels as grains. Motion is
//! the state itself: a dot is bright because its value is new, a bar grows
//! because its step is running.
//!
//! Everything here is a pure function of its arguments and a clock in
//! milliseconds, so any frame can be drawn again. `ms` is the motion clock
//! (`ShellSnapshotV1::anim_ms`); zero draws the state at rest.

extern crate alloc;

use alloc::vec::Vec;

use super::layout::ShellRect;
use super::paint::{self, Rgb, Surface};

/// Distance between the centers of two dots of a field.
pub(super) const PITCH: i32 = 6;

/// A dot that carries a quantity, as the scene that assembles the desktop
/// takes it over: where it stands, how large and in which color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellDotV1 {
    pub x: i16,
    pub y: i16,
    /// Radius in hundredths of a pixel.
    pub radius100: u8,
    exact_style: Option<[u32; 2]>,
    pub alpha: u8,
    pub color: [u8; 3],
}

/// Dots a frame can hand over. More are drawn in place.
pub const SHELL_DOT_LIMIT: usize = 1_400;

pub(super) fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

/// How far `t` has come from `a` to `b`: 0 before, 1 after.
pub(super) fn seg(t: f32, a: f32, b: f32) -> f32 {
    if b <= a {
        return if t >= b { 1.0 } else { 0.0 };
    }
    clamp01((t - a) / (b - a))
}

pub(super) fn lerp(a: f32, b: f32, k: f32) -> f32 {
    a + (b - a) * k
}

/// Fast at first, then a long gentle arrival.
pub(super) fn out_expo(t: f32) -> f32 {
    let t = clamp01(t);
    if t >= 1.0 {
        1.0
    } else {
        1.0 - libm::powf(2.0, -10.0 * t)
    }
}

/// Rest at both ends: a pause before the motion and one after it.
pub(super) fn in_out(t: f32) -> f32 {
    let t = clamp01(t);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let u = -2.0 * t + 2.0;
        1.0 - u * u * u / 2.0
    }
}

/// Goes a little too far and settles.
pub(super) fn spring(t: f32) -> f32 {
    let t = clamp01(t);
    if t >= 1.0 {
        return 1.0;
    }
    let (z, w) = (0.62f32, 13.0f32);
    let wd = w * libm::sqrtf(1.0 - z * z);
    1.0 - libm::expf(-z * w * t)
        * (libm::cosf(wd * t) + z / libm::sqrtf(1.0 - z * z) * libm::sinf(wd * t))
}

/// A fixed number in `[0, 1)` for a pair of integers: which dots are lit,
/// how a grain bends. The same pair always gives the same number.
pub(super) fn hash(a: i32, b: i32) -> f32 {
    let mut h = (a as u32).wrapping_mul(0x9E37_79B1) ^ (b as u32).wrapping_mul(0x85EB_CA77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 / 16_777_216.0
}

/// A slow wave through a field, 0 to 1: the dots breathe. At rest (`ms`
/// zero) every dot stands at the middle.
pub(super) fn breath(ms: u64, col: i32, row: i32) -> f32 {
    if ms == 0 {
        return 0.5;
    }
    let phase = (ms % 6_912) as f32 / 1_100.0;
    0.5 + 0.5 * libm::sinf(phase - col as f32 * 0.33 + row as f32 * 0.6)
}

/// One grain of a picture: a dot that stands where the picture has it, not
/// on the nearest unit. A display with a scale has room between two units,
/// and rows of grains keep even distances there; without a scale a grain
/// lies on whole pixels like every other dot.
pub(super) fn grain(
    surface: &mut Surface<'_>,
    x: f32,
    y: f32,
    radius: f32,
    color: Rgb,
    alpha: f32,
) {
    if alpha <= 0.01 || radius <= 0.05 {
        return;
    }
    let Some((mut dense, map)) = surface.dense() else {
        return dot(surface, x, y, radius, color, alpha);
    };
    let (mut cx, mut cy, r) = (map.real(x), map.real(y), map.real(radius));
    if r < GRAIN_BETWEEN {
        // Between two pixels so small a one is only fainter: a field of them
        // would shimmer.
        cx = libm::floorf(cx) + 0.5;
        cy = libm::floorf(cy) + 0.5;
    }
    paint::fill_circle(&mut dense, cx, cy, r, color, (alpha.min(1.0) * 255.0) as u8);
}

/// From this radius on, in device pixels, a grain may stand between two.
const GRAIN_BETWEEN: f32 = 1.5;

/// One round dot centered in the pixel that holds (`x`, `y`). Small dots
/// take a fixed footprint of at most 5 x 5 pixels and no square root, which
/// keeps thousands of them cheap in an unoptimized build.
pub(super) fn dot(surface: &mut Surface<'_>, x: f32, y: f32, radius: f32, color: Rgb, alpha: f32) {
    if alpha <= 0.01 || radius <= 0.05 {
        return;
    }
    if radius <= 2.
        && surface.map.is_none()
        && let Some(scene) = surface.scene.as_mut()
    {
        let snap = |v: f32| libm::floorf(libm::floorf(v * 64. + 0.5) / 64.);
        let x = snap(x);
        let y = snap(y);
        scene.push(
            ShellRect {
                x: x as i32 - 2,
                y: y as i32 - 2,
                w: 5,
                h: 5,
            },
            [x, y, radius, 0.],
            super::draw_list::CIRCLE,
            [1., 0., 0.],
            color,
            alpha.min(1.) * 255.,
        );
        return;
    }
    let strength = alpha.min(1.0) * 255.0;
    if radius > 2.0 {
        paint::fill_circle(surface, x, y, radius, color, strength as u8);
        return;
    }
    let snap = |v: f32| libm::floorf(libm::floorf(v * 64.0 + 0.5) / 64.0) as i32;
    let (cx, cy) = (snap(x), snap(y));
    if surface.map.is_some() {
        // On a display with a scale the same dot, round at its device size:
        // its center is the middle of the unit it stands on.
        paint::fill_circle(
            surface,
            cx as f32 + 0.5,
            cy as f32 + 0.5,
            radius,
            color,
            strength as u8,
        );
        return;
    }
    let cover = |distance: f32| ((radius - distance + 0.5).clamp(0.0, 1.0) * strength) as u32;
    // By squared distance from the center pixel: 0, 1, 2, 4, 5.
    let by = [
        cover(0.0),
        cover(1.0),
        cover(core::f32::consts::SQRT_2),
        cover(2.0),
        cover(2.2361),
    ];
    let reach = if by[3] != 0 || by[4] != 0 { 2 } else { 1 };
    for dy in -reach..=reach {
        for dx in -reach..=reach {
            let a = match dx * dx + dy * dy {
                0 => by[0],
                1 => by[1],
                2 => by[2],
                4 => by[3],
                5 => by[4],
                _ => 0,
            };
            if a != 0 {
                paint::blend_px(surface, cx + dx, cy + dy, color, a);
            }
        }
    }
}

impl ShellDotV1 {
    fn new(x: f32, y: f32, radius: f32, color: Rgb, alpha: f32) -> Self {
        Self {
            x: libm::floorf(x) as i16,
            y: libm::floorf(y) as i16,
            exact_style: None,
            radius100: (radius * 100.0).clamp(1.0, 255.0) as u8,
            alpha: (clamp01(alpha) * 255.0) as u8,
            color,
        }
    }

    pub(super) fn radius(&self) -> f32 {
        self.exact_style
            .map_or(f32::from(self.radius100) / 100., |v| f32::from_bits(v[0]))
    }

    pub(super) fn strength(&self) -> f32 {
        self.exact_style
            .map_or(f32::from(self.alpha) / 255., |v| f32::from_bits(v[1]))
    }

    pub(super) fn center(&self) -> (f32, f32) {
        (f32::from(self.x) + 0.5, f32::from(self.y) + 0.5)
    }

    /// Draws the dot where it stands.
    pub(super) fn draw(&self, surface: &mut Surface<'_>) {
        let (x, y) = self.center();
        dot(surface, x, y, self.radius(), self.color, self.strength());
    }
}

/// A dot that carries a quantity. The scene that assembles the desktop
/// takes these over (`Surface::dots`) and flies them in; otherwise they are
/// drawn where they stand, exactly as that scene leaves them.
pub(super) fn lit(surface: &mut Surface<'_>, x: f32, y: f32, radius: f32, color: Rgb, alpha: f32) {
    if alpha <= 0.01 {
        return;
    }
    let placed = ShellDotV1::new(x, y, radius, color, alpha);
    if let Some(list) = surface.dots.as_deref_mut() {
        if list.len() < SHELL_DOT_LIMIT {
            list.push(placed);
            return;
        }
    }
    placed.draw(surface);
}

/// Soft light around a point, inside `clip`.
pub(super) fn glow(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: f32,
    y: f32,
    radius: f32,
    color: Rgb,
    alpha: f32,
) {
    if alpha <= 0.01 {
        return;
    }
    let near = ShellRect {
        x: libm::floorf(x - radius) as i32,
        y: libm::floorf(y - radius) as i32,
        w: libm::ceilf(radius * 2.0) as i32 + 2,
        h: libm::ceilf(radius * 2.0) as i32 + 2,
    };
    let x0 = near.x.max(clip.x);
    let y0 = near.y.max(clip.y);
    let x1 = near.right().min(clip.right());
    let y1 = near.bottom().min(clip.bottom());
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    paint::radial_glow(
        surface,
        ShellRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        },
        x,
        y,
        radius,
        color,
        (alpha.min(1.0) * 255.0) as u8,
        (0.0, 0.0),
    );
}

/// The whole surface as a clip.
pub(super) fn everywhere(surface: &Surface<'_>) -> ShellRect {
    ShellRect {
        x: 0,
        y: 0,
        w: surface.w as i32,
        h: surface.h as i32,
    }
}

// ---- a wave from a press ------------------------------------------------------

/// A ring that spreads from where the button went down. `age` runs 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Ripple {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) age: f32,
    /// How far the ring gets, in pixels.
    pub(super) reach: f32,
}

impl Ripple {
    /// How strongly the ring touches a dot at (`x`, `y`): 0 to 1.
    pub(super) fn at(&self, x: f32, y: f32) -> f32 {
        if self.age <= 0.0 || self.age >= 1.0 {
            return 0.0;
        }
        let (dx, dy) = (x - self.x, y - self.y);
        // Quick at first, slowing as it spreads.
        let ring = (1.0 - (1.0 - self.age) * (1.0 - self.age)) * self.reach;
        let off = libm::fabsf(libm::sqrtf(dx * dx + dy * dy) - ring);
        if off >= 14.0 {
            0.0
        } else {
            (1.0 - off / 14.0) * (1.0 - self.age)
        }
    }
}

fn rippled(ripple: Option<Ripple>, x: f32, y: f32) -> f32 {
    ripple.map_or(0.0, |r| r.at(x, y))
}

// ---- numbers ------------------------------------------------------------------

const GLYPH_COLS: i32 = 5;
const GLYPH_ROWS: i32 = 7;

/// A character as seven rows of five dots, the leftmost dot in bit 4.
fn glyph(ch: char) -> [u8; 7] {
    match ch {
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ':' => [0x00, 0x04, 0x04, 0x00, 0x04, 0x04, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x0E, 0x00, 0x00, 0x00],
        _ => [0; 7],
    }
}

/// Width of `count` characters at `pitch`.
pub(super) fn digits_width(count: usize, pitch: f32) -> i32 {
    if count == 0 {
        return 0;
    }
    libm::ceilf((count as f32 * (GLYPH_COLS + 1) as f32 - 1.0) * pitch) as i32
}

/// Height of a line of dot characters at `pitch`.
pub(super) fn digits_height(pitch: f32) -> i32 {
    libm::ceilf(GLYPH_ROWS as f32 * pitch) as i32
}

/// The character in place `at` of `s` set flush right in `cells` places.
fn digit_cell(s: &str, cells: usize, at: usize) -> char {
    let lead = cells.saturating_sub(s.chars().count());
    if at < lead {
        ' '
    } else {
        s.chars().nth(at - lead).unwrap_or(' ')
    }
}

/// What a number in dots changes from, and how far the change has come.
#[derive(Clone, Copy, Debug)]
pub(super) struct DigitsFrom<'a> {
    /// The earlier text and the places it was set in.
    pub(super) text: &'a str,
    pub(super) cells: usize,
    /// The motion's own clock, 0 to 1. The dots of a changed character
    /// arrive one after another on it, so their arrival spans the motion.
    pub(super) t: f32,
    /// The same clock eased: the characters slide to their places on it.
    pub(super) eased: f32,
}

/// A number in dots, its top left at (`x`, `y`), set flush right in
/// `cells` places. While it changes (`from`), only the characters that
/// differ change: their dots arrive bright one after another while the old
/// ones go out. The two texts are matched from the right, so a decimal stays
/// with the decimal, and each character slides from its place in the old
/// layout to its place in the new one. The first frame of a change is the
/// old number as it stood and the last is the new one as it stands, also
/// when the two have different lengths.
pub(super) fn digits(
    surface: &mut Surface<'_>,
    (x, y): (i32, i32),
    pitch: f32,
    (now, cells): (&str, usize),
    from: Option<DigitsFrom<'_>>,
    color: Rgb,
    alpha: f32,
) {
    let th = surface.th;
    let Some(from) = from.filter(|f| f.t < 1.0 && (f.text != now || f.cells != cells)) else {
        for at in 0..cells {
            let bits = glyph(digit_cell(now, cells, at));
            for row in 0..GLYPH_ROWS {
                for col in 0..GLYPH_COLS {
                    let on = bits[row as usize] & (0x10 >> col) != 0;
                    let cx = x as f32
                        + (at as i32 * (GLYPH_COLS + 1) + col) as f32 * pitch
                        + pitch / 2.0;
                    let cy = y as f32 + row as f32 * pitch + pitch / 2.0;
                    if on {
                        let radius = pitch * 0.36;
                        if let Some(list) = surface.dots.as_deref_mut()
                            && list.len() < SHELL_DOT_LIMIT
                        {
                            let mut placed = ShellDotV1::new(cx, cy, radius, color, alpha);
                            placed.exact_style = Some([radius.to_bits(), alpha.to_bits()]);
                            list.push(placed);
                        } else {
                            dot(surface, cx, cy, radius, color, alpha);
                        }
                    } else {
                        dot(surface, cx, cy, pitch * 0.14, th.ink, alpha * 0.07);
                    }
                }
            }
        }
        return;
    };
    let hot = th.hot();
    let clip = everywhere(surface);
    let (t, e) = (from.t.max(0.0), clamp01(from.eased));
    // Places counted from the right; a place only one text has comes or
    // goes with it, faint grid and all.
    for place in 0..cells.max(from.cells) {
        let at_new = (place < cells).then(|| cells - 1 - place);
        let at_old = (place < from.cells).then(|| from.cells - 1 - place);
        let new = at_new.map_or(' ', |at| digit_cell(now, cells, at));
        let old = at_old.map_or(' ', |at| digit_cell(from.text, from.cells, at));
        let (left, presence) = match (at_old, at_new) {
            (Some(o), Some(n)) => (lerp(o as f32, n as f32, e), 1.0),
            (Some(o), None) => (o as f32, 1.0 - e),
            (None, Some(n)) => (n as f32, e),
            (None, None) => continue,
        };
        let (bits, old_bits) = (glyph(new), glyph(old));
        let changes = new != old;
        for row in 0..GLYPH_ROWS {
            for col in 0..GLYPH_COLS {
                let on = bits[row as usize] & (0x10 >> col) != 0;
                let was_on = old_bits[row as usize] & (0x10 >> col) != 0;
                let cx =
                    x as f32 + (left * (GLYPH_COLS + 1) as f32 + col as f32) * pitch + pitch / 2.0;
                let cy = y as f32 + row as f32 * pitch + pitch / 2.0;
                let faint = alpha * 0.07 * presence;
                if !changes {
                    if on {
                        dot(surface, cx, cy, pitch * 0.36, color, alpha);
                    } else {
                        dot(surface, cx, cy, pitch * 0.14, th.ink, faint);
                    }
                    continue;
                }
                // The dots of a changing character arrive one after another.
                let delay = hash(row * 5 + col, place as i32) * 0.45;
                let k = seg(t, delay, delay + 0.5);
                if on && k > 0.0 {
                    let heat = 1.0 - k;
                    dot(
                        surface,
                        cx,
                        cy,
                        pitch * (0.36 + 0.1 * heat),
                        paint::mix(color, hot, heat),
                        alpha,
                    );
                    if heat > 0.5 && pitch >= 3.0 {
                        glow(
                            surface,
                            clip,
                            cx,
                            cy,
                            pitch * 2.4,
                            th.warm(),
                            alpha * (heat - 0.5) * 0.6,
                        );
                    }
                } else if was_on && k < 1.0 {
                    dot(
                        surface,
                        cx,
                        cy,
                        pitch * 0.36,
                        color,
                        alpha * (1.0 - k) * (1.0 - k),
                    );
                } else {
                    dot(surface, cx, cy, pitch * 0.14, th.ink, faint);
                }
            }
        }
    }
}

// ---- the mark -------------------------------------------------------------------

/// The sign in the top bar, drawn in the same dots as everything else.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ShellMarkV1 {
    /// Light over a horizon.
    #[default]
    Horizon,
    /// A round field that shimmers like hot air.
    Shimmer,
    /// A light that rises and crosses the sky.
    Rise,
}

impl ShellMarkV1 {
    pub const ALL: [Self; 3] = [Self::Horizon, Self::Shimmer, Self::Rise];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Horizon => "horizon",
            Self::Shimmer => "shimmer",
            Self::Rise => "rise",
        }
    }

    /// What a person is told it is.
    pub const fn said(self) -> &'static str {
        match self {
            Self::Horizon => "地平線",
            Self::Shimmer => "陽炎",
            Self::Rise => "日の出",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mark| mark.name() == name)
    }
}

/// Where point (`i`, `j`) of the mark centered on (`cx`, `cy`) stands: a
/// 2px square on a 4px pitch, at whole pixels.
pub fn shell_mark_point(cx: i32, cy: i32, i: i32, j: i32) -> super::layout::ShellRect {
    super::layout::ShellRect {
        x: cx - 9 + i * 4,
        y: cy - 9 + j * 4,
        w: 2,
        h: 2,
    }
}

/// Draws the mark centered on (`cx`, `cy`): five by five 2px squares on a
/// 4px pitch whose light moves slowly with `ms`, as their opacity. `size`
/// is the room it stands in.
pub(super) fn mark(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    size: f32,
    ms: u64,
    kind: ShellMarkV1,
    alpha: f32,
) {
    let _ = size;
    let (mx, my) = (libm::roundf(cx) as i32, libm::roundf(cy) as i32);
    for i in 0..5i32 {
        for j in 0..5i32 {
            let (v, color) = mark_cell(&surface.th, kind, i, j, ms);
            if v < 0.03 {
                continue;
            }
            super::paint::blend_rect(
                surface,
                shell_mark_point(mx, my, i, j),
                color,
                (clamp01(v * alpha) * 255.0) as u8,
            );
        }
    }
}

/// The mark at rest as a picture: its points round, `pitch` apart.
pub(super) fn mark_large(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    pitch: f32,
    kind: ShellMarkV1,
) {
    for i in 0..5i32 {
        for j in 0..5i32 {
            let (v, color) = mark_cell(&surface.th, kind, i, j, 0);
            if v < 0.03 {
                continue;
            }
            super::paint::fill_circle(
                surface,
                cx + (i - 2) as f32 * pitch,
                cy + (j - 2) as f32 * pitch,
                pitch * (0.2 + 0.18 * v),
                color,
                (clamp01(0.15 + 0.85 * v) * 255.0) as u8,
            );
        }
    }
}

/// How bright point (`i`, `j`) of the mark is at `ms`, and its color.
fn mark_cell(
    th: &super::theme::ShellThemeV1,
    kind: ShellMarkV1,
    i: i32,
    j: i32,
    ms: u64,
) -> (f32, Rgb) {
    let (warm, low) = (th.warm(), th.brand_low);
    // At rest the light stands where it is strongest.
    let ph = if ms == 0 {
        1.428
    } else {
        (ms % 3_600_000) as f32 / 1000.0
    };
    let dx = (i - 2) as f32;
    match kind {
        ShellMarkV1::Horizon => {
            if j == 3 {
                (0.62 + 0.24 * (2.0 - libm::fabsf(dx)) / 2.0, low)
            } else if j < 3 {
                let dy = (j - 3) as f32;
                let d = libm::sqrtf(dx * dx + dy * dy);
                let v = clamp01(1.12 + 0.1 * libm::sinf(ph * 1.1) - d / 2.35);
                (if v > 0.0 { 0.32 + 0.68 * v } else { 0.0 }, warm)
            } else {
                (0.0, warm)
            }
        }
        ShellMarkV1::Shimmer => {
            let dy = (j - 2) as f32;
            if libm::sqrtf(dx * dx + dy * dy) > 2.6 {
                (0.0, warm)
            } else {
                let wave = libm::sinf(ph * 1.5 - j as f32 * 1.15 + i as f32 * 0.45);
                (
                    0.2 + 0.8 * clamp01(0.5 + 0.5 * wave),
                    if j < 2 { warm } else { low },
                )
            }
        }
        ShellMarkV1::Rise => {
            if j == 4 {
                (0.4, low)
            } else {
                let a = (ph * 0.32) - libm::floorf(ph * 0.32);
                let angle = core::f32::consts::PI * (1.0 - a);
                let (sx, sy) = (
                    i as f32 - (2.0 + 2.0 * libm::cosf(angle)),
                    j as f32 - (3.4 - 3.0 * libm::sinf(angle)),
                );
                (clamp01(1.0 - libm::sqrtf(sx * sx + sy * sy) / 1.5), warm)
            }
        }
    }
}

// ---- a quantity as a field of dots ------------------------------------------------

/// One share of a meter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Share {
    pub(super) value: u32,
    pub(super) color: Rgb,
}

/// What moves a field besides its values.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Stir {
    /// The motion clock; zero draws the field at rest.
    pub(super) ms: u64,
    /// How much of the filled part shows, 0 to 1: the field fills from the
    /// left behind a bright edge while a value is new.
    pub(super) front: f32,
    pub(super) ripple: Option<Ripple>,
}

impl Stir {
    pub(super) const REST: Self = Self {
        ms: 0,
        front: 1.0,
        ripple: None,
    };
}

/// Columns and rows of dots that fit `r`.
pub(super) fn field_size(r: ShellRect) -> (i32, i32) {
    ((r.w / PITCH).max(0), (r.h / PITCH).max(0))
}

/// The shares of a meter and what they are shares of.
#[derive(Clone, Copy)]
pub(super) struct Shares<'a> {
    pub(super) parts: &'a [Share],
    pub(super) total: u32,
}

impl Shares<'_> {
    /// The share that column `col` of `cols` belongs to, by index.
    fn at(&self, col: i32, cols: i32) -> Option<usize> {
        let total = u64::from(self.total.max(1));
        let mut sum = 0u64;
        for (index, share) in self.parts.iter().enumerate() {
            sum += u64::from(share.value);
            let edge = ((sum.min(total) * cols as u64 + total / 2) / total) as i32;
            if col < edge {
                return Some(index);
            }
        }
        None
    }
}

/// A meter: the shares of a total as a field of dots filling `r` from the
/// left, each share in its color. About half the dots of a share are lit
/// and breathe; the rest stand dim, so the field reads as a texture and not
/// as a bar. What is not filled shows as faint dots.
///
/// While the shares change, `was` is what they change from and `stir.front`
/// how far the change has come: a bright edge crosses the field from the
/// left, with the new shares behind it and the old ones still ahead of it.
pub(super) fn meter(
    surface: &mut Surface<'_>,
    r: ShellRect,
    now: Shares<'_>,
    was: Option<Shares<'_>>,
    stir: Stir,
) {
    let th = surface.th;
    let (hot, warm) = (th.hot(), th.warm());
    let (cols, rows) = field_size(r);
    if cols == 0 || rows == 0 {
        return;
    }
    let crossing = was.filter(|_| stir.front < 1.0);
    let front = cols as f32 * clamp01(stir.front);
    for col in 0..cols {
        let behind = (col as f32) < front;
        let shares = match crossing {
            Some(old) if !behind => old,
            _ => now,
        };
        let share = shares.at(col, cols);
        // The edge itself: the last few columns behind the front.
        let lead = match crossing {
            Some(_) if behind => front - col as f32,
            _ => 99.0,
        };
        for row in 0..rows {
            let cx = (r.x + col * PITCH) as f32 + PITCH as f32 / 2.0;
            let cy = (r.y + row * PITCH) as f32 + PITCH as f32 / 2.0;
            let wave = rippled(stir.ripple, cx, cy);
            if lead < 5.0 {
                let k = 1.0 - lead / 5.0;
                let flicker = 0.5 + 0.5 * hash(col + row, (stir.ms / 60) as i32);
                dot(
                    surface,
                    cx,
                    cy,
                    1.3 + k * 0.9,
                    hot,
                    0.35 + 0.65 * k * flicker,
                );
                if row == rows / 2 {
                    let clip = everywhere(surface);
                    glow(surface, clip, cx, cy, 12.0, warm, k * 0.3);
                }
                continue;
            }
            let Some(share) = share else {
                dot(
                    surface,
                    cx,
                    cy,
                    0.9 + wave * 1.2,
                    if wave > 0.3 { hot } else { th.ink },
                    0.07 + wave * 0.6,
                );
                continue;
            };
            let color = shares.parts[share].color;
            if hash(col, row) < 0.55 {
                let alpha = 0.6 + 0.4 * breath(stir.ms, col, row) + wave * 0.5;
                lit(
                    surface,
                    cx,
                    cy,
                    1.4 + wave,
                    if wave > 0.35 { hot } else { color },
                    alpha,
                );
            } else {
                dot(surface, cx, cy, 1.0 + wave, color, 0.2 + wave * 0.5);
            }
        }
    }
}

/// One dot for each of `count` things, `bright` of them lit: the processes
/// and the ones running. Fills `r` row by row; things beyond its room are
/// not shown, and room beyond the things shows as faint dots. While the
/// numbers change, `was` is what they change from and `stir.front` how far
/// the change has come, dot by dot from the first.
pub(super) fn tally(
    surface: &mut Surface<'_>,
    r: ShellRect,
    (count, bright): (u32, u32),
    was: Option<(u32, u32)>,
    color: Rgb,
    stir: Stir,
) {
    let th = surface.th;
    let hot = th.hot();
    let (cols, rows) = field_size(r);
    let crossing = was.filter(|_| stir.front < 1.0);
    let reach = crossing.map_or(0.0, |old| {
        count.max(old.0).max(bright.max(old.1)) as f32 * clamp01(stir.front)
    });
    for row in 0..rows {
        for col in 0..cols {
            let at = (row * cols + col) as u32;
            let cx = (r.x + col * PITCH) as f32 + PITCH as f32 / 2.0;
            let cy = (r.y + row * PITCH) as f32 + PITCH as f32 / 2.0;
            let wave = rippled(stir.ripple, cx, cy);
            let (count, bright) = match crossing {
                Some(old) if at as f32 >= reach => old,
                _ => (count, bright),
            };
            if at >= count {
                dot(surface, cx, cy, 0.9 + wave, th.ink, 0.07 + wave * 0.6);
            } else if at < bright {
                let pulse = breath(stir.ms.saturating_mul(2), col * 3, row);
                lit(surface, cx, cy, 1.5 + wave, hot, 0.7 + 0.3 * pulse);
            } else {
                lit(surface, cx, cy, 1.3 + wave, color, 0.55 + wave * 0.4);
            }
        }
    }
}

/// Rows of a chart in `r` that a value of `v` takes at `scale_max`.
fn chart_level(r: ShellRect, v: u32, scale_max: u32) -> i32 {
    let rows = field_size(r).1;
    if v == 0 || rows == 0 {
        return 0;
    }
    let max = scale_max.max(1) as f32;
    (libm::ceilf((v as f32).min(max) * rows as f32 / max) as i32).clamp(1, rows)
}

/// Center of the row of dots where a chart in `r` shows the level `v`.
pub(super) fn chart_level_y(r: ShellRect, v: u32, scale_max: u32) -> i32 {
    let rows = field_size(r).1;
    r.y + (rows - chart_level(r, v, scale_max)) * PITCH + PITCH / 2
}

/// A history as columns of dots, the newest at the right: each sample is a
/// column as high as its value, brightest at its top, and the newest one a
/// little brighter than the rest. `scale_max` is the value that fills `r`.
/// `guide` draws a level across the field in its color.
///
/// While a new sample enters, `enter` is the sample it pushed out and how
/// far it has come, 0 to 1: the columns step one place to the left, the new
/// one arrives bright at the right end and the oldest leaves at the left.
/// At 0 this is the chart before the sample came, at 1 the chart with it.
pub(super) fn chart(
    surface: &mut Surface<'_>,
    r: ShellRect,
    values: &[u16],
    scale_max: u32,
    color: Rgb,
    guide: Option<(u32, Rgb)>,
    enter: Option<(u16, f32)>,
    stir: Stir,
    caption: ShellRect,
) {
    let th = surface.th;
    let hot = th.hot();
    let (cols, rows) = field_size(r);
    if cols == 0 || rows == 0 {
        return;
    }
    let level_of = |v: u32| chart_level(r, v, scale_max);
    let guide_row = guide.map(|(level, color)| (rows - level_of(level), color));
    let n = values.len() as i32;
    let enter = enter.filter(|(_, t)| *t < 1.0 && n > 0);
    let arrival = enter.map_or(1.0, |(_, t)| clamp01(t));
    // How far to the right of its place everything still stands.
    let slide = enter.map_or(0.0, |(_, t)| (1.0 - out_expo(t)) * PITCH as f32);
    // The sample in a place: the newest stands in the last one, older ones
    // to its left. While a sample enters, the one it pushed out still has
    // the place before the oldest.
    let sample_at = |place: i32| n - (cols - place);
    let level_at = |place: i32| -> i32 {
        let sample = sample_at(place);
        if sample == -1 {
            enter.map_or(0, |(dropped, _)| level_of(u32::from(dropped)))
        } else if sample >= 0 && sample < n {
            level_of(u32::from(values[sample as usize]))
        } else {
            0
        }
    };
    // The ground: faint dots and the level, on the fixed grid. A place
    // shows no ground where a column stands. While the columns step left, a
    // place is being left by one column and taken by the next: its ground
    // goes or comes with them.
    for col in 0..cols {
        let (leaving, coming) = if enter.is_some() {
            (level_at(col - 1), level_at(col))
        } else {
            (level_at(col), level_at(col))
        };
        for row in 0..(rows - leaving.min(coming)) {
            let free_before = row < rows - leaving;
            let free_after = row < rows - coming;
            let presence = match (free_before, free_after) {
                (true, true) => 1.0,
                (true, false) => 1.0 - arrival,
                (false, true) => arrival,
                (false, false) => 0.0,
            };
            let cx = (r.x + col * PITCH) as f32 + PITCH as f32 / 2.0;
            let cy = (r.y + row * PITCH) as f32 + PITCH as f32 / 2.0;
            // The faint ground leaves the caption's box free, so that its
            // words do not stand on dots; the level and the columns do not.
            let is_guide = guide_row.is_some_and(|(at, _)| at == row);
            if !is_guide && caption.contains(cx as i32, cy as i32) {
                continue;
            }
            let wave = rippled(stir.ripple, cx, cy);
            match guide_row {
                Some((at, guide_color)) if at == row => dot(
                    surface,
                    cx,
                    cy,
                    0.9 + wave,
                    guide_color,
                    (0.5 + wave * 0.4) * presence,
                ),
                _ => dot(
                    surface,
                    cx,
                    cy,
                    0.8 + wave,
                    th.ink,
                    (0.06 + wave * 0.5) * presence,
                ),
            }
        }
    }
    // The columns. `first` is the leaving sample's place while one enters.
    let first = if enter.is_some() { -1 } else { 0 };
    for place in first..cols {
        let level = level_at(place);
        if level == 0 {
            continue;
        }
        let cx = (r.x + place * PITCH) as f32 + PITCH as f32 / 2.0 + slide;
        // How much of the newest sample's brightness this column has: all
        // of it for the newest, and what is left of it for the one before
        // while the newest is still arriving.
        let fresh = if place == cols - 1 {
            1.0
        } else if place == cols - 2 {
            1.0 - arrival
        } else {
            0.0
        };
        // The newest fades in as it arrives and the leaving one fades out.
        let presence = if place == cols - 1 {
            arrival
        } else if place < 0 || sample_at(place) < 0 {
            1.0 - arrival
        } else {
            1.0
        };
        for from_top in 0..level {
            let row = rows - level + from_top;
            let cy = (r.y + row * PITCH) as f32 + PITCH as f32 / 2.0;
            let wave = rippled(stir.ripple, cx, cy);
            // Brightest at the top of the column, fading toward its foot.
            let depth = from_top as f32 / level as f32;
            let alpha = (0.9 - 0.68 * depth + 0.25 * fresh).min(1.0) * presence;
            let heat = if place == cols - 1 {
                1.0 - arrival
            } else {
                0.0
            };
            let dot_color = paint::mix(paint::mix(color, th.warm(), fresh), hot, heat);
            let radius = if from_top == 0 { 1.45 } else { 1.05 } + 0.2 * fresh + 0.5 * heat;
            lit(
                surface,
                cx,
                cy,
                radius + wave,
                dot_color,
                alpha + wave * 0.4,
            );
        }
    }
    // A light where the new sample lands, strongest midway.
    if let Some((_, t)) = enter {
        let level = level_at(cols - 1);
        let cx = (r.x + (cols - 1) * PITCH) as f32 + PITCH as f32 / 2.0 + slide;
        let cy = (r.y + (rows - level) * PITCH) as f32 + PITCH as f32 / 2.0;
        glow(
            surface,
            r,
            cx,
            cy,
            14.0,
            th.warm(),
            seg(t, 0.0, 0.3) * (1.0 - t) * 0.6,
        );
    }
}

// ---- a step of work as a bar of dots ------------------------------------------------

/// Where a step of the timetable stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Step {
    /// Not begun.
    Wait,
    /// Running since `from`, as a share of the track's span.
    Run { from: f32, now: f32 },
    /// Done: it ran from `from` to `to`.
    Done { from: f32, to: f32 },
    /// Left out: the boot went on without it.
    Skip,
}

/// Distance between the dots of a bar.
pub(super) const BAR_PITCH: i32 = 5;

/// The sign at the head of a timetable row, centered on (`cx`, `cy`): a
/// faint dot while waiting, dots going round while running, a check when
/// done, a dash when left out.
pub(super) fn step_sign(
    surface: &mut Surface<'_>,
    (cx, cy): (f32, f32),
    step: Step,
    ms: u64,
    alpha: f32,
) {
    let th = surface.th;
    let a8 = |v: f32| (clamp01(v * alpha) * 255.0) as u8;
    match step {
        Step::Wait => dot(surface, cx, cy, 1.1, th.ink_dim, alpha),
        Step::Run { .. } => {
            let head = ((ms / 90) % 8) as i32;
            for k in 0..8i32 {
                let angle = k as f32 * core::f32::consts::FRAC_PI_4;
                let behind = (head - k).rem_euclid(8) as f32;
                let strength = (1.0 - behind / 5.0).max(0.12);
                dot(
                    surface,
                    cx + 4.0 * libm::cosf(angle),
                    cy + 4.0 * libm::sinf(angle),
                    if behind == 0.0 { 1.2 } else { 0.9 },
                    if behind == 0.0 { th.hot() } else { th.warm() },
                    strength * alpha,
                );
            }
        }
        Step::Done { .. } => {
            paint::line(
                surface,
                (cx - 3.5, cy + 0.2),
                (cx - 1.0, cy + 2.8),
                1.5,
                th.ok,
                a8(1.0),
            );
            paint::line(
                surface,
                (cx - 1.0, cy + 2.8),
                (cx + 3.8, cy - 2.8),
                1.5,
                th.ok,
                a8(1.0),
            );
        }
        Step::Skip => {
            paint::line(
                surface,
                (cx - 3.0, cy),
                (cx + 3.0, cy),
                1.4,
                th.ink_faint,
                a8(1.0),
            );
        }
    }
}

/// The bar of a timetable row on the track from `x0` to `x1`, centered on
/// `cy`. A running bar has a bright head that leads it; a finished one
/// rests in the color of what is in order. `pulse` (0 to 1) brightens every
/// dot at once: the table's last breath before it comes apart.
pub(super) fn step_bar(
    surface: &mut Surface<'_>,
    (x0, x1): (i32, i32),
    cy: f32,
    step: Step,
    pulse: f32,
    alpha: f32,
) {
    let th = surface.th;
    let (hot, warm) = (th.hot(), th.warm());
    let span = (x1 - x0).max(1) as f32;
    let (from, to, running) = match step {
        Step::Run { from, now } => (from, now, true),
        Step::Done { from, to } => (from, to, false),
        Step::Wait | Step::Skip => return,
    };
    let start = x0 as f32 + span * clamp01(from);
    let end = x0 as f32 + span * clamp01(to);
    // Dots stand on the track's own grid, so bars of different rows line up.
    let first = (libm::ceilf((start - x0 as f32) / BAR_PITCH as f32) as i32).max(0);
    let mut k = first;
    let clip = everywhere(surface);
    loop {
        let x = x0 as f32 + (k * BAR_PITCH) as f32;
        if x > end || x > x1 as f32 {
            break;
        }
        let head = if running {
            clamp01(1.0 - (end - x) / 26.0)
        } else {
            0.0
        };
        let bright = head > 0.5 || pulse > 0.5;
        let color = if bright {
            hot
        } else if running {
            warm
        } else {
            th.ok
        };
        let strength = if running { 0.95 } else { 0.7 + pulse * 0.3 };
        lit(
            surface,
            x + 0.5,
            cy,
            1.5 + head * 0.9 + pulse * 0.8,
            color,
            strength * alpha,
        );
        k += 1;
    }
    if running && end > start {
        glow(surface, clip, end, cy, 11.0, warm, 0.5 * alpha);
    }
    if pulse > 0.0 && end > start {
        glow(
            surface,
            clip,
            (start + end) / 2.0,
            cy,
            30.0,
            hot,
            pulse * 0.22 * alpha,
        );
    }
}

// ---- grains ---------------------------------------------------------------------

/// Where a grain is on its curved way from `from` to `to`, `e` of the way
/// along. `bend` pushes the middle of the path sideways.
pub(super) fn flight(from: (f32, f32), to: (f32, f32), bend: (f32, f32), e: f32) -> (f32, f32) {
    let bend_weight = 2.0 * ((1.0 - e) * e);
    (
        libm::fmaf(bend.0, bend_weight, libm::fmaf(to.0 - from.0, e, from.0)),
        libm::fmaf(bend.1, bend_weight, libm::fmaf(to.1 - from.1, e, from.1)),
    )
}

/// One soft pool of light on the top bar's fixed dots (`BAR_PITCH` apart).
/// A dot takes its brightness and its size from how near it is to the pool,
/// over a flat core and cosine shoulders, so nothing switches on or off at
/// an edge. While the pool moves, the side it comes from fades over a longer
/// run (`tail`) and its core turns white (`heat`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Pool {
    /// Center, in surface pixels.
    pub(super) c: f32,
    /// Half width of the fully lit core.
    pub(super) hw: f32,
    /// Where it is heading: -1 left, 1 right, 0 at rest.
    pub(super) dir: i8,
    /// Extra length of the shoulder behind it, in pixels.
    pub(super) tail: f32,
    /// 0..1: how white the core is.
    pub(super) heat: f32,
}

impl Pool {
    /// Width of a shoulder at rest.
    pub(super) const SOFT: f32 = 9.0;

    /// A pool at rest over the span (`center`, `half width`).
    pub(super) const fn still(span: (f32, f32)) -> Self {
        Self {
            c: span.0,
            hw: span.1,
            dir: 0,
            tail: 0.0,
            heat: 0.0,
        }
    }

    /// Brightness 0..1 of a dot at `x`.
    pub(super) fn at(&self, x: f32) -> f32 {
        let d = x - self.c;
        let behind = self.dir != 0 && d * f32::from(self.dir) < 0.0;
        let shoulder = if behind {
            Self::SOFT + self.tail
        } else {
            Self::SOFT
        };
        let over = libm::fabsf(d) - self.hw;
        if over <= -shoulder {
            return 1.0;
        }
        if over >= shoulder {
            return 0.0;
        }
        let v = 0.5 - 0.5 * libm::sinf(core::f32::consts::FRAC_PI_2 * over / shoulder);
        // The tail thins out faster than it shortens.
        if behind { v * v } else { v }
    }
}

/// Draws `pool` on the row of dots at `y`, inside `clip`: `color` for the
/// dots, `hot` for the core while it moves, `alpha` for the whole.
pub(super) fn pool(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    pool: Pool,
    y: f32,
    color: Rgb,
    hot: Rgb,
    alpha: f32,
) {
    if alpha <= 0.01 || pool.hw < 1.0 {
        return;
    }
    let reach = pool.hw + Pool::SOFT + pool.tail;
    let first = libm::ceilf((pool.c - reach).max(clip.x as f32) / BAR_PITCH as f32) as i32;
    let last =
        libm::floorf((pool.c + reach).min((clip.right() - 1) as f32) / BAR_PITCH as f32) as i32;
    // A little of the light falls on the bar under it.
    let band = ShellRect {
        x: clip.x,
        y: (y as i32 - 5).max(clip.y),
        w: clip.w,
        h: (y as i32 + 3).min(clip.bottom()) - (y as i32 - 5).max(clip.y),
    };
    if !band.is_empty() {
        glow(
            surface,
            band,
            pool.c,
            y,
            pool.hw + 16.0,
            color,
            alpha * (0.07 + 0.08 * pool.heat),
        );
    }
    for k in first..=last {
        let x = (k * BAR_PITCH) as f32;
        let v = pool.at(x);
        if v <= 0.015 {
            continue;
        }
        dot(surface, x + 0.5, y, 0.7 + 0.6 * v, color, alpha * v);
        if pool.heat > 0.02 && v > 0.5 {
            dot(
                surface,
                x + 0.5,
                y,
                0.5 + 0.5 * v,
                hot,
                alpha * pool.heat * (v - 0.5) * 2.0,
            );
        }
    }
}

/// Timing of a glide: a short ease in and a long soft landing with no
/// overshoot (the cubic bezier .3, 0, .1, 1).
pub(super) fn landing(t: f32) -> f32 {
    let t = clamp01(t);
    let mut u = t;
    for _ in 0..6 {
        let v = 1.0 - u;
        let x = 0.9 * u * v * v + 0.3 * u * u * v + u * u * u;
        let dx = 0.9 * v * v - 1.2 * u * v + 2.7 * u * u;
        if libm::fabsf(dx) < 1e-5 {
            break;
        }
        u = clamp01(u - (x - t) / dx);
    }
    3.0 * u * u * (1.0 - u) + u * u * u
}

/// Where a pool stands `q` of the way from the span `from` to the span `to`
/// (each `center`, `half width`). Its tail and its heat follow its speed,
/// and at both ends it is exactly the pool at rest.
pub(super) fn glide(from: (f32, f32), to: (f32, f32), q: f32) -> Pool {
    if q <= 0.0 {
        return Pool::still(from);
    }
    if q >= 1.0 {
        return Pool::still(to);
    }
    let e = landing(q);
    let speed = (landing(q + 0.02) - landing(q - 0.02)) / 0.04;
    let distance = libm::fabsf(to.0 - from.0);
    Pool {
        c: lerp(from.0, to.0, e),
        hw: lerp(from.1, to.1, e),
        dir: if to.0 >= from.0 { 1 } else { -1 },
        tail: (distance * 0.22 * speed).min(90.0),
        heat: (speed * 0.42).min(1.0),
    }
}

/// Takes the dots a frame handed over out of `list` in the order they
/// should leave: by row, then by column, so that neighbors travel together.
pub(super) fn ordered(mut list: Vec<ShellDotV1>) -> Vec<ShellDotV1> {
    list.sort_unstable_by_key(|d| (d.y, d.x));
    list
}

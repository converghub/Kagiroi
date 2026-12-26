//! What the charts of this group draw with: a reading that may be missing
//! in one of three ways, the scale a chart's values stand on and its ticks,
//! axes that say their unit, rules and dashed lines, lines drawn part of
//! the way, the marks that tell one series from another, fills that differ
//! by their pattern as well as their color, a legend, bars that take their
//! new length on a spring, and numbers written with their thousands.
//!
//! Not a part: the group's own drawing, used by its parts alone (the
//! contract lets a group keep the drawing of its charts in one file). What
//! other groups may want too is listed in the group's report for the
//! foundation to move into `kit.rs`.
//!
//! Every chart draws what it is given and nothing more. A value that does
//! not exist, one that has not come yet and one that could not be measured
//! are each drawn as such, never as zero, and nothing grows while no value
//! comes.

extern crate alloc;

use super::super::super::format::{self, ShellText};
use super::super::super::layout::ShellRect;
use super::super::super::motion::{BAR_MS, ease_spring};
use super::super::super::paint::{self, Rgb, Surface};
use super::super::super::theme::ShellThemeV1;
use super::super::base::spinner::{self, Spin};
use super::super::{PartLook, REST, ShellPartStateV1, kit, scaled};
use crate::ui::text::vector::VectorTextStyle;

// ---- readings ---------------------------------------------------------------

/// One reading of a measure, as a chart is given it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) enum Reading {
    /// Measured: the value.
    Value(f32),
    /// There is no such value: nothing was there to measure.
    Absent,
    /// Asked for and not come yet.
    Pending,
    /// Measuring it failed.
    Failed,
}

impl Reading {
    pub(in super::super) const fn value(self) -> Option<f32> {
        match self {
            Self::Value(v) => Some(v),
            _ => None,
        }
    }
}

// ---- numbers ----------------------------------------------------------------

/// `v` rounded to `decimals` places, its whole part with a comma between
/// each three digits: "1,057,849,416", "2.52", "-0.26".
pub(in super::super) fn number(v: f64, decimals: u8) -> ShellText {
    let mut out = ShellText::EMPTY;
    write_number(&mut out, v, decimals);
    out
}

/// `number` with its sign always written: "+0.08", "-0.23", "0.00".
pub(in super::super) fn signed(v: f64, decimals: u8) -> ShellText {
    let mut out = ShellText::EMPTY;
    let scale = libm::pow(10.0, f64::from(decimals));
    if libm::round(v * scale) > 0.0 {
        let _ = core::fmt::Write::write_str(&mut out, "+");
    }
    write_number(&mut out, v, decimals);
    out
}

fn write_number(out: &mut ShellText, v: f64, decimals: u8) {
    use core::fmt::Write;
    let scale = 10u64.pow(u32::from(decimals.min(6)));
    let n = libm::round(libm::fabs(v) * scale as f64) as u64;
    if v < 0.0 && n != 0 {
        let _ = out.write_str("-");
    }
    let whole = n / scale;
    write_grouped(out, whole);
    if decimals > 0 {
        let frac = n % scale;
        let _ = write!(out, ".{frac:0width$}", width = usize::from(decimals.min(6)));
    }
}

fn write_grouped(out: &mut ShellText, whole: u64) {
    use core::fmt::Write;
    let mut groups = [0u16; 7];
    let mut n = 0;
    let mut rest = whole;
    loop {
        groups[n] = (rest % 1000) as u16;
        n += 1;
        rest /= 1000;
        if rest == 0 || n == groups.len() {
            break;
        }
    }
    let _ = write!(out, "{}", groups[n - 1]);
    for at in (0..n - 1).rev() {
        let _ = write!(out, ",{:03}", groups[at]);
    }
}

/// A whole number with its thousands: "1,057,849,416".
pub(in super::super) fn count(n: u64) -> ShellText {
    let mut out = ShellText::EMPTY;
    write_grouped(&mut out, n);
    out
}

/// `a` then `b`: two pieces of text as one.
pub(in super::super) fn join(a: &str, b: &str) -> ShellText {
    format::text(format_args!("{a}{b}"))
}

// ---- the scale --------------------------------------------------------------

/// The values a chart stands on: from `lo` to `hi`, a tick each `step`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(in super::super) struct Scale {
    pub lo: f32,
    pub hi: f32,
    pub step: f32,
}

impl Scale {
    pub(in super::super) const fn new(lo: f32, hi: f32, step: f32) -> Self {
        Self { lo, hi, step }
    }

    /// The scale of round steps (1, 2, 2.5 or 5 times a power of ten) that
    /// holds `lo` to `hi` in at most `most` steps, its ends on ticks.
    pub(in super::super) fn fit(lo: f32, hi: f32, most: u32) -> Self {
        let span = (hi - lo).max(f32::EPSILON);
        let raw = span / most.max(1) as f32;
        let mag = libm::powf(10.0, libm::floorf(libm::log10f(raw)));
        let f = raw / mag;
        let nice = if f <= 1.0 {
            1.0
        } else if f <= 2.0 {
            2.0
        } else if f <= 2.5 {
            2.5
        } else if f <= 5.0 {
            5.0
        } else {
            10.0
        };
        let step = nice * mag;
        let lo = libm::floorf(lo / step + 1e-4) * step;
        let hi = libm::ceilf(hi / step - 1e-4) * step;
        Self { lo, hi, step }
    }

    /// Where `v` stands between `a` (at `lo`) and `b` (at `hi`).
    pub(in super::super) fn at(&self, v: f32, a: f32, b: f32) -> f32 {
        let span = self.hi - self.lo;
        if span == 0.0 {
            return a;
        }
        a + (b - a) * (v - self.lo) / span
    }

    /// How many ticks: `lo`, each step, and `hi`.
    pub(in super::super) fn ticks(&self) -> usize {
        if self.step <= 0.0 {
            return 1;
        }
        (libm::floorf((self.hi - self.lo) / self.step + 1e-3) as usize + 1).min(24)
    }

    pub(in super::super) fn tick(&self, k: usize) -> f32 {
        self.lo + self.step * k as f32
    }

    /// How many decimals a tick needs to be written exactly.
    pub(in super::super) fn decimals(&self) -> u8 {
        let mut d = 0u8;
        let mut s = self.step;
        while d < 3 && libm::fabsf(s - libm::roundf(s)) > 1e-3 {
            s *= 10.0;
            d += 1;
        }
        d
    }
}

// ---- type -------------------------------------------------------------------

/// The words of ticks and notes: small and faint.
pub(in super::super) fn note(th: &ShellThemeV1, color: Rgb) -> VectorTextStyle {
    th.text(super::super::super::theme::SHELL_TEXT_NOTE, color)
}

/// Numbers of ticks and values: every digit as wide as the others.
pub(in super::super) fn digits(th: &ShellThemeV1, px: u16, color: Rgb) -> VectorTextStyle {
    kit::digits(th.text(px, color))
}

/// The line box top that centers words of `px` on `cy`.
pub(in super::super) fn top(th: &ShellThemeV1, cy: i32, px: u16) -> i32 {
    th.text_top(cy, px)
}

/// Words cut to `clip`, their middle on `cy`. Returns the advance.
pub(in super::super) fn words(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    style: VectorTextStyle,
    s: &str,
) -> i32 {
    let th = surface.th;
    let px = (u32::from(style.px) * 100 / u32::from(th.font_scale.max(1))) as u16;
    kit::text_in(surface, clip, x, th.text_top(cy, px), style, s)
}

/// Words ending at `right`, cut to `clip`, their middle on `cy`. Returns
/// their width.
pub(in super::super) fn words_right(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    right: i32,
    cy: i32,
    style: VectorTextStyle,
    s: &str,
) -> i32 {
    let w = paint::measure(s, style);
    let _ = words(surface, clip, right - w, cy, style, s);
    w
}

/// Words centered on `cx`, cut to `clip`. Returns their width.
pub(in super::super) fn words_mid(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    cx: i32,
    cy: i32,
    style: VectorTextStyle,
    s: &str,
) -> i32 {
    let w = paint::measure(s, style);
    let _ = words(surface, clip, cx - w / 2, cy, style, s);
    w
}

/// A small tag at the top right of `r` that says the values are an
/// example: "例".
pub(in super::super) fn example_tag(surface: &mut Surface<'_>, r: ShellRect, ground: Rgb) {
    let th = surface.th;
    let style = note(&th, kit::faded(ground, th.ink_faint, 0.9));
    let w = paint::measure("例", style) + scaled(&th, 8);
    let h = scaled(&th, 15);
    let tag = ShellRect {
        x: r.right() - w,
        y: r.y,
        w,
        h,
    };
    paint::stroke_round_rect(
        surface,
        tag,
        scaled(&th, 4),
        th.line,
        th.line_alpha.max(30) * 2,
    );
    let _ = words_mid(surface, tag, tag.x + w / 2, tag.y + h / 2, style, "例");
}

/// How wide `example_tag` is.
pub(in super::super) fn example_w(th: &ShellThemeV1) -> i32 {
    paint::measure("例", note(th, [0; 3])) + scaled(th, 8)
}

// ---- cut to a rectangle -----------------------------------------------------

/// Runs `f` with what it draws cut to `clip`. `kit::inside` may hand `f` a
/// surface of its own, on which `clip` lies elsewhere: `f` gets how far to
/// move a point given in the caller's place (`moved`, `at`).
pub(in super::super) fn clipped(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    f: impl FnOnce(&mut Surface<'_>, (f32, f32)),
) {
    kit::inside(surface, clip, |surface, there| {
        f(
            surface,
            ((there.x - clip.x) as f32, (there.y - clip.y) as f32),
        )
    });
}

/// `p` moved by `by`.
pub(in super::super) fn at(p: (f32, f32), by: (f32, f32)) -> (f32, f32) {
    (p.0 + by.0, p.1 + by.1)
}

/// `points` moved by `by`.
pub(in super::super) fn moved(
    points: &[Option<(f32, f32)>],
    by: (f32, f32),
) -> alloc::vec::Vec<Option<(f32, f32)>> {
    points.iter().map(|p| p.map(|p| at(p, by))).collect()
}

// ---- rules and lines --------------------------------------------------------

/// A rule one pixel high from `x0` to `x1` at `y`.
pub(in super::super) fn hrule(
    surface: &mut Surface<'_>,
    x0: i32,
    x1: i32,
    y: i32,
    color: Rgb,
    alpha: u8,
) {
    paint::blend_rect(
        surface,
        ShellRect {
            x: x0.min(x1),
            y,
            w: (x1 - x0).abs(),
            h: 1,
        },
        color,
        alpha,
    );
}

/// A rule one pixel wide from `y0` to `y1` at `x`.
pub(in super::super) fn vrule(
    surface: &mut Surface<'_>,
    x: i32,
    y0: i32,
    y1: i32,
    color: Rgb,
    alpha: u8,
) {
    paint::blend_rect(
        surface,
        ShellRect {
            x,
            y: y0.min(y1),
            w: 1,
            h: (y1 - y0).abs(),
        },
        color,
        alpha,
    );
}

/// A dashed rule from `x0` to `x1` at `y`: `dash` on, `gap` off.
pub(in super::super) fn hdash(
    surface: &mut Surface<'_>,
    x0: i32,
    x1: i32,
    y: i32,
    color: Rgb,
    alpha: u8,
    dash: i32,
    gap: i32,
) {
    let mut x = x0;
    while x < x1 {
        hrule(surface, x, (x + dash).min(x1), y, color, alpha);
        x += dash + gap;
    }
}

/// A dashed rule from `y0` to `y1` at `x`.
pub(in super::super) fn vdash(
    surface: &mut Surface<'_>,
    x: i32,
    y0: i32,
    y1: i32,
    color: Rgb,
    alpha: u8,
    dash: i32,
    gap: i32,
) {
    let mut y = y0;
    while y < y1 {
        vrule(surface, x, y, (y + dash).min(y1), color, alpha);
        y += dash + gap;
    }
}

/// How a series' line is drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Dash {
    Solid,
    Dashed,
    Dotted,
}

/// The pattern of `dash` for a line `thick` wide: on, off.
fn pattern(dash: Dash, thick: f32) -> Option<(f32, f32)> {
    match dash {
        Dash::Solid => None,
        Dash::Dashed => Some((thick * 3.2 + 2.5, thick * 2.0 + 2.0)),
        Dash::Dotted => Some((0.01, thick * 2.0 + 1.5)),
    }
}

/// The line through `points`, drawn from its start to `drawn` (0.0 to 1.0)
/// of its length, as `dash` says. Points of `None` break the line.
pub(in super::super) fn line(
    surface: &mut Surface<'_>,
    points: &[Option<(f32, f32)>],
    drawn: f32,
    thick: f32,
    color: Rgb,
    alpha: u8,
    dash: Dash,
) {
    let mut total = 0.0;
    for pair in points.windows(2) {
        if let (Some(a), Some(b)) = (pair[0], pair[1]) {
            total += dist(a, b);
        }
    }
    let mut left = total * drawn.clamp(0.0, 1.0);
    // The pattern runs on along the whole line, across its breaks.
    let mut phase = 0.0;
    for pair in points.windows(2) {
        let (Some(a), Some(b)) = (pair[0], pair[1]) else {
            continue;
        };
        if left <= 0.0 {
            break;
        }
        let len = dist(a, b);
        let part = (left / len.max(1e-3)).min(1.0);
        let end = (a.0 + (b.0 - a.0) * part, a.1 + (b.1 - a.1) * part);
        phase = stroke_dashed(surface, a, end, thick, color, alpha, dash, phase);
        left -= len;
    }
}

fn dist(a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    libm::sqrtf(dx * dx + dy * dy)
}

/// One stroke from `a` to `b` as `dash` says, the pattern `phase` along;
/// returns how far along the pattern its end is.
pub(in super::super) fn stroke_dashed(
    surface: &mut Surface<'_>,
    a: (f32, f32),
    b: (f32, f32),
    thick: f32,
    color: Rgb,
    alpha: u8,
    dash: Dash,
    phase: f32,
) -> f32 {
    let Some((on, off)) = pattern(dash, thick) else {
        paint::line(surface, a, b, thick, color, alpha);
        return 0.0;
    };
    let len = dist(a, b);
    if len <= 0.0 {
        return phase;
    }
    let period = on + off;
    let at = |s: f32| (a.0 + (b.0 - a.0) * s / len, a.1 + (b.1 - a.1) * s / len);
    let mut s = -phase;
    while s < len {
        let from = s.max(0.0);
        let to = (s + on).min(len);
        if to > from || (dash == Dash::Dotted && s >= 0.0) {
            paint::line(surface, at(from), at(to.max(from)), thick, color, alpha);
        }
        s += period;
    }
    (phase + len) % period
}

// ---- marks of a series ------------------------------------------------------

/// The mark at each point of a series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Marker {
    Circle,
    Square,
    Diamond,
    Triangle,
}

/// `marker` round (`cx`, `cy`), `size` across, in `color`; `hollow` draws
/// its outline on `ground`. `grow` (eased, may pass 1.0 a little) is how far
/// it has come up.
pub(in super::super) fn marker(
    surface: &mut Surface<'_>,
    kind: Marker,
    cx: f32,
    cy: f32,
    size: f32,
    color: Rgb,
    hollow: bool,
    ground: Rgb,
    grow: f32,
) {
    let size = size * grow.max(0.0);
    if size < 0.5 {
        return;
    }
    let shape = |s: f32| -> ([(f32, f32); 4], usize) {
        let h = s / 2.0;
        match kind {
            Marker::Circle => ([(0.0, 0.0); 4], 0),
            Marker::Square => {
                let h = h * 0.88;
                (
                    [
                        (cx - h, cy - h),
                        (cx + h, cy - h),
                        (cx + h, cy + h),
                        (cx - h, cy + h),
                    ],
                    4,
                )
            }
            Marker::Diamond => {
                let h = h * 1.18;
                ([(cx, cy - h), (cx + h, cy), (cx, cy + h), (cx - h, cy)], 4)
            }
            Marker::Triangle => {
                let h = h * 1.15;
                (
                    [
                        (cx, cy - h),
                        (cx + h, cy + h * 0.78),
                        (cx - h, cy + h * 0.78),
                        (0.0, 0.0),
                    ],
                    3,
                )
            }
        }
    };
    let ring = (size * 0.22).clamp(1.2, 2.0);
    if kind == Marker::Circle {
        paint::fill_circle(surface, cx, cy, size / 2.0, color, 255);
        if hollow {
            paint::fill_circle(surface, cx, cy, size / 2.0 - ring, ground, 255);
        }
        return;
    }
    let (pts, n) = shape(size);
    fill_poly(surface, &pts[..n], color, 255);
    if hollow {
        let (inner, n) = shape((size - ring * 2.4).max(0.0));
        fill_poly(surface, &inner[..n], ground, 255);
    }
}

/// An arrow pointing up (or down) at (`cx`, `y`): a value past the top (or
/// bottom) of the scale.
pub(in super::super) fn beyond(
    surface: &mut Surface<'_>,
    cx: f32,
    y: f32,
    size: f32,
    up: bool,
    color: Rgb,
) {
    let h = size / 2.0;
    let d = if up { -1.0 } else { 1.0 };
    let pts = [
        (cx, y + d * h * 0.2),
        (cx + h, y - d * h * 1.4),
        (cx - h, y - d * h * 1.4),
    ];
    fill_poly(surface, &pts, color, 255);
}

/// Fills the polygon through `points`, its edges smoothed.
pub(in super::super) fn fill_poly(
    surface: &mut Surface<'_>,
    points: &[(f32, f32)],
    color: Rgb,
    alpha: u8,
) {
    if points.len() < 3 || alpha == 0 {
        return;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f32::MAX, f32::MIN, f32::MAX, f32::MIN);
    for (x, y) in points {
        x0 = x0.min(*x);
        x1 = x1.max(*x);
        y0 = y0.min(*y);
        y1 = y1.max(*y);
    }
    let left = libm::floorf(x0) as i32;
    let width = (libm::ceilf(x1) as i32 - left + 1).max(1) as usize;
    let mut cover = alloc::vec![0f32; width];
    const SUB: usize = 4;
    for py in libm::floorf(y0) as i32..libm::ceilf(y1) as i32 {
        cover.iter_mut().for_each(|c| *c = 0.0);
        for s in 0..SUB {
            let sy = py as f32 + (s as f32 + 0.5) / SUB as f32;
            let mut xs = [0f32; 16];
            let mut n = 0;
            for k in 0..points.len() {
                let a = points[k];
                let b = points[(k + 1) % points.len()];
                if (a.1 <= sy && b.1 > sy) || (b.1 <= sy && a.1 > sy) {
                    if n < xs.len() {
                        xs[n] = a.0 + (sy - a.1) * (b.0 - a.0) / (b.1 - a.1);
                        n += 1;
                    }
                }
            }
            let xs = &mut xs[..n];
            xs.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap_or(core::cmp::Ordering::Equal));
            for pair in xs.chunks_exact(2) {
                let (a, b) = (pair[0], pair[1]);
                let mut px = libm::floorf(a) as i32;
                while (px as f32) < b {
                    let over = (b.min(px as f32 + 1.0) - a.max(px as f32)).max(0.0);
                    if let Some(c) = cover.get_mut((px - left) as usize) {
                        *c += over / SUB as f32;
                    }
                    px += 1;
                }
            }
        }
        for (i, c) in cover.iter().enumerate() {
            if *c > 0.0 {
                paint::blend_px(
                    surface,
                    left + i as i32,
                    py,
                    color,
                    (c.min(1.0) * f32::from(alpha)) as u32,
                );
            }
        }
    }
}

// ---- fills ------------------------------------------------------------------

/// How an area is filled: told apart by its pattern, not only its color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Fill {
    Solid,
    /// Stripes going up to the right over a faint wash.
    Stripes,
    /// A grid of dots over a faint wash.
    Dots,
    /// Only the outline.
    Outline,
}

/// `r` filled as `fill` in `color` at `strength` (0.0 to 1.0).
pub(in super::super) fn fill(
    surface: &mut Surface<'_>,
    r: ShellRect,
    kind: Fill,
    color: Rgb,
    strength: f32,
) {
    if r.is_empty() || strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let a = |v: f32| (v * strength).clamp(0.0, 255.0) as u8;
    let radius = scaled(&th, 2).min(r.h / 2).min(r.w / 2);
    match kind {
        Fill::Solid => paint::fill_round_rect(surface, r, radius, color, a(255.0)),
        Fill::Stripes => {
            paint::fill_round_rect(surface, r, radius, color, a(46.0));
            stripes(surface, r, color, a(230.0), scaled(&th, 4).max(3));
        }
        Fill::Dots => {
            paint::fill_round_rect(surface, r, radius, color, a(40.0));
            dots(surface, r, color, a(235.0), scaled(&th, 3).max(3));
        }
        Fill::Outline => {
            if r.w >= 2 && r.h >= 2 {
                paint::stroke_round_rect(surface, r, radius, color, a(220.0));
            } else {
                paint::blend_rect(surface, r, color, a(220.0));
            }
        }
    }
}

/// Stripes across `r` going up to the right, `pitch` apart.
pub(in super::super) fn stripes(
    surface: &mut Surface<'_>,
    r: ShellRect,
    color: Rgb,
    alpha: u8,
    pitch: i32,
) {
    let pitch = pitch.max(2);
    for y in r.y..r.bottom() {
        for x in r.x..r.right() {
            let d = (x + y).rem_euclid(pitch);
            let a = match d {
                0 => u32::from(alpha),
                1 => u32::from(alpha) / 3,
                _ => continue,
            };
            paint::blend_px(surface, x, y, color, a);
        }
    }
}

/// Dots over `r`, `pitch` apart.
pub(in super::super) fn dots(
    surface: &mut Surface<'_>,
    r: ShellRect,
    color: Rgb,
    alpha: u8,
    pitch: i32,
) {
    let pitch = pitch.max(2);
    for y in r.y..r.bottom() {
        if (y - r.y).rem_euclid(pitch) != pitch / 2 {
            continue;
        }
        for x in r.x..r.right() {
            if (x - r.x + (y - r.y) / pitch).rem_euclid(pitch) == pitch / 2 {
                paint::blend_px(surface, x, y, color, u32::from(alpha));
            }
        }
    }
}

// ---- legend -----------------------------------------------------------------

/// What a legend entry shows of its series.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Key {
    /// A short stretch of its line with its mark.
    Line(Dash, Marker),
    /// A small square of its fill.
    Area(Fill),
    /// Its mark alone.
    Mark(Marker),
    /// A short upright rule: a goal or a limit across a bar.
    Tick,
    /// A short stretch of a line with no mark.
    Stroke(Dash),
}

/// How wide the key of an entry is.
pub(in super::super) fn key_w(th: &ShellThemeV1, key: Key) -> i32 {
    match key {
        Key::Line(..) | Key::Stroke(_) => scaled(th, 20),
        Key::Area(_) | Key::Mark(_) => scaled(th, 9),
        Key::Tick => scaled(th, 5),
    }
}

/// How wide an entry of `key` and `name` is.
pub(in super::super) fn entry_w(th: &ShellThemeV1, key: Key, name: &str) -> i32 {
    key_w(th, key) + scaled(th, 5) + paint::measure(name, note(th, [0; 3]))
}

/// One legend entry with its left at `x` and its middle on `cy`, cut to
/// `clip`: the key in `color`, then `name`. `strength` fades it (a series
/// hidden). Returns its width.
pub(in super::super) fn entry(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    x: i32,
    cy: i32,
    key: Key,
    color: Rgb,
    name: &str,
    ground: Rgb,
    strength: f32,
) -> i32 {
    let th = surface.th;
    let color = kit::faded(ground, color, strength);
    let kw = key_w(&th, key);
    match key {
        Key::Line(dash, mark) => {
            let y = cy as f32 + 0.5;
            stroke_dashed(
                surface,
                (x as f32 + 1.0, y),
                ((x + kw) as f32 - 1.0, y),
                1.6,
                color,
                255,
                dash,
                0.0,
            );
            marker(
                surface,
                mark,
                x as f32 + kw as f32 / 2.0,
                y,
                scaled(&th, 6) as f32,
                color,
                false,
                ground,
                1.0,
            );
        }
        Key::Area(kind) => {
            let s = kw;
            fill(
                surface,
                ShellRect {
                    x,
                    y: cy - s / 2,
                    w: s,
                    h: s,
                },
                kind,
                color,
                1.0,
            );
        }
        Key::Mark(mark) => marker(
            surface,
            mark,
            x as f32 + kw as f32 / 2.0,
            cy as f32 + 0.5,
            scaled(&th, 7) as f32,
            color,
            false,
            ground,
            1.0,
        ),
        Key::Stroke(dash) => {
            let y = cy as f32 + 0.5;
            stroke_dashed(
                surface,
                (x as f32 + 1.0, y),
                ((x + kw) as f32 - 1.0, y),
                1.6,
                color,
                255,
                dash,
                0.0,
            );
        }
        Key::Tick => {
            let h = scaled(&th, 6);
            paint::blend_rect(
                surface,
                ShellRect {
                    x: x + kw / 2 - 1,
                    y: cy - h,
                    w: 2,
                    h: h * 2,
                },
                color,
                255,
            );
        }
    }
    let ink = kit::faded(ground, th.ink_soft, strength);
    let w = words(
        surface,
        clip,
        x + kw + scaled(&th, 5),
        cy,
        note(&th, ink),
        name,
    );
    kw + scaled(&th, 5) + w
}

// ---- axes -------------------------------------------------------------------

/// How strong the faint lines of a scale are in the look `th`.
pub(in super::super) fn grid_alpha(th: &ShellThemeV1) -> u8 {
    (u32::from(th.line_alpha.max(14)) * 3 / 2).min(90) as u8
}

/// The value axis along the bottom of `plot`: a faint line up through the
/// plot at each tick (the zero line stronger), the tick's value under it,
/// and `unit` after the last value, all cut to `clip`. `labels_y` is the
/// middle of the values' line.
pub(in super::super) fn x_axis(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    plot: ShellRect,
    scale: &Scale,
    labels_y: i32,
    unit: &str,
    grid: bool,
) {
    let th = surface.th;
    let decimals = scale.decimals();
    let style = digits(&th, 11, th.ink_faint);
    let n = scale.ticks();
    let mut last_right = i32::MIN;
    for k in 0..n {
        let v = scale.tick(k);
        let x = libm::roundf(scale.at(v, plot.x as f32, (plot.right() - 1) as f32)) as i32;
        if grid {
            let strong = libm::fabsf(v) < scale.step * 1e-3;
            vrule(
                surface,
                x,
                plot.y,
                plot.bottom(),
                th.line,
                if strong {
                    grid_alpha(&th).saturating_mul(2)
                } else {
                    grid_alpha(&th)
                },
            );
        }
        let text = number(f64::from(v), decimals);
        let w = paint::measure(text.as_str(), style);
        let mut left = x - w / 2;
        if k == 0 {
            left = left.max(clip.x);
        }
        if k + 1 == n {
            left = left.min(clip.right() - w - unit_room(&th, unit));
        }
        if left <= last_right + scaled(&th, 4) {
            continue;
        }
        let _ = words(surface, clip, left, labels_y, style, text.as_str());
        last_right = left + w;
        if k + 1 == n && !unit.is_empty() {
            let _ = words(
                surface,
                clip,
                last_right + scaled(&th, 3),
                labels_y,
                note(&th, th.ink_faint),
                unit,
            );
        }
    }
}

fn unit_room(th: &ShellThemeV1, unit: &str) -> i32 {
    if unit.is_empty() {
        0
    } else {
        paint::measure(unit, note(th, [0; 3])) + scaled(th, 3)
    }
}

/// The value axis left of `plot`: a faint line across the plot at each
/// tick, the tick's value ending `gap` left of the plot, and `unit` above
/// the top value, all cut to `clip`.
pub(in super::super) fn y_axis(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    plot: ShellRect,
    scale: &Scale,
    unit: &str,
    grid: bool,
) {
    let th = surface.th;
    let decimals = scale.decimals();
    let style = digits(&th, 11, th.ink_faint);
    let right = plot.x - scaled(&th, 5);
    for k in 0..scale.ticks() {
        let v = scale.tick(k);
        let y = libm::roundf(scale.at(v, (plot.bottom() - 1) as f32, plot.y as f32)) as i32;
        if grid {
            let strong = libm::fabsf(v) < scale.step * 1e-3;
            hrule(
                surface,
                plot.x,
                plot.right(),
                y,
                th.line,
                if strong {
                    grid_alpha(&th).saturating_mul(2)
                } else {
                    grid_alpha(&th)
                },
            );
        }
        let text = number(f64::from(v), decimals);
        let _ = words_right(surface, clip, right, y, style, text.as_str());
    }
    if !unit.is_empty() {
        let _ = words_right(
            surface,
            clip,
            right,
            plot.y - scaled(&th, 11),
            note(&th, th.ink_faint),
            unit,
        );
    }
}

/// How wide the values of `scale` are on a y axis.
pub(in super::super) fn y_labels_w(th: &ShellThemeV1, scale: &Scale) -> i32 {
    let style = digits(th, 11, [0; 3]);
    (0..scale.ticks())
        .map(|k| {
            paint::measure(
                number(f64::from(scale.tick(k)), scale.decimals()).as_str(),
                style,
            )
        })
        .max()
        .unwrap_or(0)
        + scaled(th, 5)
}

// ---- motion -----------------------------------------------------------------

/// How far a bar's change is `since` into it: along `ease_spring` over
/// `BAR_MS` (a little past the end, then back); 1.0 at rest.
pub(in super::super) fn bar_t(since: Option<u64>) -> f32 {
    match since {
        Some(t) => ease_spring(super::super::motion::progress(t, BAR_MS)),
        None => 1.0,
    }
}

/// How long ago the state began, when its change still plays.
pub(in super::super) fn since(look: &PartLook) -> Option<u64> {
    (look.since_ms != REST && look.clock_ms != 0).then_some(look.since_ms)
}

/// How long ago `value` changed, when its change still plays.
pub(in super::super) fn value_since(look: &PartLook) -> Option<u64> {
    (look.value_since_ms != REST && look.clock_ms != 0).then_some(look.value_since_ms)
}

/// The longer of two lengths, for a part's constants.
pub(in super::super) const fn longest(a: u64, b: u64) -> u64 {
    if a > b { a } else { b }
}

/// `a` to `b`, `t` of the way.
pub(in super::super) fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

// ---- what stands for a value that is not there --------------------------------

/// What stands where a value would be, round (`cx`, `cy`), `size` across:
/// a short dash for one that does not exist, a ring (turning while the
/// clock runs) for one being measured, a cross for one that could not be
/// measured, drawn stroke by stroke `drawn` of the way.
pub(in super::super) fn missing(
    surface: &mut Surface<'_>,
    reading: Reading,
    cx: f32,
    cy: f32,
    size: f32,
    look: &PartLook,
    drawn: f32,
) {
    let th = surface.th;
    match reading {
        Reading::Value(_) => {}
        Reading::Absent => {
            paint::line(
                surface,
                (cx - size * 0.35, cy),
                (cx + size * 0.35, cy),
                1.6,
                th.ink_dim,
                220,
            );
        }
        Reading::Pending => {
            let spin = if look.state == ShellPartStateV1::Running && look.clock_ms != 0 {
                Spin::Turning(Some(look.clock_ms))
            } else {
                Spin::Turning(None)
            };
            spinner::draw_ring(surface, cx, cy, size, spin);
        }
        Reading::Failed => {
            kit::mark(
                surface,
                cx - size / 2.0,
                cy - size / 2.0,
                size,
                kit::Mark::Cross,
                drawn,
                th.attention,
            );
        }
    }
}

/// The words a chart writes for a reading that is not there.
pub(in super::super) const fn missing_words(reading: Reading) -> &'static str {
    match reading {
        Reading::Value(_) => "",
        Reading::Absent => "無し",
        Reading::Pending => "測っています",
        Reading::Failed => "測れず",
    }
}

/// A plot with nothing to show: its frame faint, and what is missing in
/// its middle, with why under it.
pub(in super::super) fn nothing(surface: &mut Surface<'_>, plot: ShellRect, what: &str, why: &str) {
    let th = surface.th;
    let radius = scaled(&th, 4);
    paint::stroke_round_rect(surface, plot, radius, th.line, th.line_alpha.max(20));
    let cy = plot.y + plot.h / 2;
    let lh = kit::line_h(note(&th, th.ink_faint));
    let (a, b) = if why.is_empty() {
        (cy, cy)
    } else {
        (cy - lh / 2, cy + lh / 2 + 1)
    };
    let inner = kit::grown(plot, -2);
    let _ = words_mid(
        surface,
        inner,
        plot.x + plot.w / 2,
        a,
        th.text(12, th.ink_soft),
        what,
    );
    if !why.is_empty() {
        let _ = words_mid(
            surface,
            inner,
            plot.x + plot.w / 2,
            b,
            note(&th, th.ink_faint),
            why,
        );
    }
}

// ---- chips ------------------------------------------------------------------

/// Small chips to choose with, side by side from `x` at the bottom of `r`:
/// where each lies.
pub(in super::super) fn chip_rects<const N: usize>(
    th: &ShellThemeV1,
    r: ShellRect,
    names: &[&str; N],
) -> [ShellRect; N] {
    let h = scaled(th, 20);
    let mut x = r.x;
    core::array::from_fn(|k| {
        let w = paint::measure(names[k], note(th, [0; 3])) + scaled(th, 16);
        let out = ShellRect {
            x,
            y: r.bottom() - h,
            w,
            h,
        };
        x += w + scaled(th, 6);
        out
    })
}

/// The chips at `rects`: the chosen one filled, a touched one lit (by the
/// part's own controls `first` on).
pub(in super::super) fn chips(
    surface: &mut Surface<'_>,
    rects: &[ShellRect],
    names: &[&str],
    chosen: usize,
    look: &PartLook,
    first: u8,
) {
    let th = surface.th;
    for (k, (rect, name)) in rects.iter().zip(names).enumerate() {
        let on = k == chosen;
        let lit = look.lit(first + k as u8);
        let radius = rect.h / 2;
        if on {
            paint::fill_round_rect(surface, *rect, radius, th.ink, 30);
            paint::stroke_round_rect(surface, *rect, radius, th.ink_soft, 140);
        } else {
            paint::fill_round_rect(surface, *rect, radius, th.line, (12.0 + 18.0 * lit) as u8);
            paint::stroke_round_rect(surface, *rect, radius, th.line, th.line_alpha.max(30) * 2);
        }
        let _ = words_mid(
            surface,
            *rect,
            rect.x + rect.w / 2,
            rect.y + rect.h / 2,
            note(&th, if on { th.ink } else { th.ink_soft }),
            name,
        );
    }
}

// ---- a ring cut into parts ----------------------------------------------------

/// The part of a ring round (`cx`, `cy`) between radii `r0` and `r1`, from
/// angle `a0` to `a1` (radians, clockwise from the top), filled as `kind`
/// in `color` at `strength`: the same fills as `fill`, so that the parts of
/// a ring differ by their pattern as well as their color.
pub(in super::super) fn sector(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    r0: f32,
    r1: f32,
    a0: f32,
    a1: f32,
    kind: Fill,
    color: Rgb,
    strength: f32,
) {
    use core::f32::consts::TAU;
    if a1 <= a0 || r1 <= r0 || strength <= 0.0 {
        return;
    }
    let th = surface.th;
    let pitch = scaled(&th, 4).max(3);
    let dot = scaled(&th, 3).max(3);
    for y in libm::floorf(cy - r1 - 1.0) as i32..libm::ceilf(cy + r1 + 1.0) as i32 {
        for x in libm::floorf(cx - r1 - 1.0) as i32..libm::ceilf(cx + r1 + 1.0) as i32 {
            let (dx, dy) = (x as f32 + 0.5 - cx, y as f32 + 0.5 - cy);
            let d = libm::sqrtf(dx * dx + dy * dy);
            let radial = (r1 - d + 0.5).clamp(0.0, 1.0) * (d - r0 + 0.5).clamp(0.0, 1.0);
            if radial <= 0.0 {
                continue;
            }
            let mut a = libm::atan2f(dx, -dy);
            if a < 0.0 {
                a += TAU;
            }
            let along = ((a - a0) * d + 0.5).clamp(0.0, 1.0) * ((a1 - a) * d + 0.5).clamp(0.0, 1.0);
            let cover = radial * along;
            if cover <= 0.0 {
                continue;
            }
            let edge = (r1 - d) < 1.2 || (d - r0) < 1.2 || (a - a0) * d < 1.2 || (a1 - a) * d < 1.2;
            let alpha = match kind {
                Fill::Solid => 255.0,
                Fill::Stripes => {
                    if (x + y).rem_euclid(pitch) == 0 {
                        230.0
                    } else {
                        46.0
                    }
                }
                Fill::Dots => {
                    let on =
                        y.rem_euclid(dot) == dot / 2 && (x + y / dot).rem_euclid(dot) == dot / 2;
                    if on { 235.0 } else { 40.0 }
                }
                Fill::Outline => {
                    if edge {
                        220.0
                    } else {
                        0.0
                    }
                }
            };
            let a = (alpha * cover * strength).clamp(0.0, 255.0) as u32;
            if a > 0 {
                paint::blend_px(surface, x, y, color, a);
            }
        }
    }
}

// ---- a band between two places --------------------------------------------------

/// A band that flows from `x0`, between `from.0` and `from.1`, to `x1`,
/// between `to.0` and `to.1`, along a smooth step, filled as `kind`; drawn
/// from its left up to `reach` (0.0 to 1.0) of its length.
pub(in super::super) fn flow(
    surface: &mut Surface<'_>,
    x0: f32,
    x1: f32,
    from: (f32, f32),
    to: (f32, f32),
    kind: Fill,
    color: Rgb,
    strength: f32,
    reach: f32,
) {
    if x1 <= x0 || strength <= 0.0 || reach <= 0.0 {
        return;
    }
    let th = surface.th;
    let pitch = scaled(&th, 4).max(3);
    let dot = scaled(&th, 3).max(3);
    let end = x0 + (x1 - x0) * reach.clamp(0.0, 1.0);
    for x in libm::floorf(x0) as i32..libm::ceilf(end) as i32 {
        let t = ((x as f32 + 0.5 - x0) / (x1 - x0)).clamp(0.0, 1.0);
        let s = t * t * (3.0 - 2.0 * t);
        let top = from.0 + (to.0 - from.0) * s;
        let bottom = (from.1 + (to.1 - from.1) * s).max(top + 1.0);
        let across = ((end - x as f32).clamp(0.0, 1.0)) * ((x as f32 + 1.0 - x0).clamp(0.0, 1.0));
        for y in libm::floorf(top) as i32..libm::ceilf(bottom) as i32 {
            let cover =
                ((y as f32 + 1.0).min(bottom) - (y as f32).max(top)).clamp(0.0, 1.0) * across;
            let edge = y as f32 - top < 1.0 || bottom - (y as f32 + 1.0) < 1.0;
            let alpha = match kind {
                Fill::Solid => 255.0,
                Fill::Stripes => {
                    if (x + y).rem_euclid(pitch) == 0 {
                        230.0
                    } else {
                        46.0
                    }
                }
                Fill::Dots => {
                    let on =
                        y.rem_euclid(dot) == dot / 2 && (x + y / dot).rem_euclid(dot) == dot / 2;
                    if on { 235.0 } else { 40.0 }
                }
                Fill::Outline => {
                    if edge {
                        220.0
                    } else {
                        0.0
                    }
                }
            };
            let a = (alpha * cover * strength).clamp(0.0, 255.0) as u32;
            if a > 0 {
                paint::blend_px(surface, x, y, color, a);
            }
        }
    }
}

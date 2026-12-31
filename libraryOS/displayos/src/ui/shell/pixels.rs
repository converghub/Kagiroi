//! What the desktop lays over its windows, as pixels of its own: images of
//! premultiplied ARGB8888, the form the compositor takes, and the few shapes
//! the dock and the signs on it are made of. Holds no state and touches no
//! system.

use alloc::vec;
use alloc::vec::Vec;

pub type Rgb = [u8; 3];

/// A place in pixels; its edges may lie between two of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Place {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// The place `by` larger on every side.
    pub fn grown(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            w: self.w + by * 2.0,
            h: self.h + by * 2.0,
        }
    }

    pub fn moved(self, x: f32, y: f32) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
            ..self
        }
    }
}

/// `t` of the way from `a` to `b`.
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    core::array::from_fn(|i| {
        let (a, b) = (f32::from(a[i]), f32::from(b[i]));
        (a + (b - a) * t + 0.5) as u8
    })
}

/// A rounded rectangle as the distance to its edge: below 0 inside.
#[derive(Clone, Copy)]
pub(crate) struct Round {
    cx: f32,
    cy: f32,
    /// Half its size, less the radius.
    hx: f32,
    hy: f32,
    radius: f32,
}

impl Round {
    pub(crate) fn new(at: Place, radius: f32) -> Self {
        let radius = radius.clamp(0.0, (at.w.min(at.h) / 2.0).max(0.0));
        Self {
            cx: at.x + at.w / 2.0,
            cy: at.y + at.h / 2.0,
            hx: at.w / 2.0 - radius,
            hy: at.h / 2.0 - radius,
            radius,
        }
    }

    /// How much of the pixel around a point it covers.
    #[inline]
    pub(crate) fn covers(&self, x: f32, y: f32) -> f32 {
        covered(self.away(x, y))
    }

    #[inline]
    fn away(&self, x: f32, y: f32) -> f32 {
        let qx = (x - self.cx).abs() - self.hx;
        let qy = (y - self.cy).abs() - self.hy;
        if qx > 0.0 && qy > 0.0 {
            libm::sqrtf(qx * qx + qy * qy) - self.radius
        } else {
            qx.max(qy) - self.radius
        }
    }
}

#[inline]
fn covered(away: f32) -> f32 {
    (0.5 - away).clamp(0.0, 1.0)
}

/// Premultiplied ARGB8888 rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

impl Image {
    pub fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![0; w * h],
        }
    }

    /// The same image without anything on it, at a size of its own. Keeps
    /// its memory.
    pub fn renew(&mut self, w: usize, h: usize) {
        self.w = w;
        self.h = h;
        self.px.clear();
        self.px.resize(w * h, 0);
    }

    /// The pixels `at` touches, inside the image: `x0, y0, x1, y1`.
    fn touched(&self, at: Place) -> (usize, usize, usize, usize) {
        let from = |v: f32, to: usize| (libm::floorf(v).max(0.0) as usize).min(to);
        let to = |v: f32, to: usize| (libm::ceilf(v).max(0.0) as usize).min(to);
        (
            from(at.x, self.w),
            from(at.y, self.h),
            to(at.x + at.w, self.w),
            to(at.y + at.h, self.h),
        )
    }

    /// Lays `color` over pixel `at`, `alpha` (0 to 1) strong.
    #[inline]
    pub(crate) fn lay(&mut self, at: usize, color: Rgb, alpha: f32) {
        let a = (alpha * 256.0) as u32;
        if a == 0 {
            return;
        }
        if let Some(px) = self.px.get_mut(at) {
            *px = laid(*px, packed(color), a.min(256));
        }
    }

    /// Fills a rounded rectangle; `ink` gives the color and the strength at
    /// a row, from 0 at its top to 1 at its foot.
    pub fn round(&mut self, at: Place, radius: f32, ink: impl Fn(f32) -> (Rgb, f32)) {
        let round = Round::new(at, radius);
        let (x0, y0, x1, y1) = self.touched(at.grown(1.0));
        // Between the corners a row has one strength from end to end.
        let (from, to) = between_corners(round.cx - round.hx, round.cx + round.hx, x0, x1);
        for y in y0..y1 {
            let fy = y as f32 + 0.5;
            let (color, strength) = ink(((fy - at.y) / at.h.max(1.0)).clamp(0.0, 1.0));
            let ink = packed(color);
            let whole = (covered(round.away(round.cx, fy)) * strength * 256.0) as u32;
            let row = &mut self.px[y * self.w..][..self.w];
            spread(&mut row[from..to], ink, whole);
            for x in (x0..from).chain(to..x1) {
                let fx = x as f32 + 0.5;
                let a = (covered(round.away(fx, fy)) * strength * 256.0) as u32;
                spread(&mut row[x..=x], ink, a);
            }
        }
    }

    /// The shadow a rounded rectangle casts around itself, `soft` pixels
    /// wide at its edge. Nothing falls under the rectangle.
    pub fn shadow(&mut self, at: Place, radius: f32, fall: (f32, f32), soft: f32, strength: f32) {
        let cast = Round::new(at.moved(fall.0, fall.1), radius);
        let own = Round::new(at, radius);
        let soft = soft.max(1.0);
        let (x0, y0, x1, y1) = self.touched(at.moved(fall.0, fall.1).grown(soft));
        let (left, right) = (
            (own.cx - own.hx).max(cast.cx - cast.hx),
            (own.cx + own.hx).min(cast.cx + cast.hx),
        );
        let (from, to) = between_corners(left, right, x0, x1);
        let at = |fx: f32, fy: f32| {
            let t = (0.5 - cast.away(fx, fy) / (soft * 2.0)).clamp(0.0, 1.0);
            t * t * (3.0 - 2.0 * t) * strength * (1.0 - covered(own.away(fx, fy)))
        };
        for y in y0..y1 {
            let fy = y as f32 + 0.5;
            let whole = (at((left + right) / 2.0, fy) * 256.0) as u32;
            let row = &mut self.px[y * self.w..][..self.w];
            spread(&mut row[from..to], 0xFF00_0000, whole);
            for x in (x0..from).chain(to..x1) {
                let a = (at(x as f32 + 0.5, fy) * 256.0) as u32;
                spread(&mut row[x..=x], 0xFF00_0000, a);
            }
        }
    }

    /// A line `thick` wide along the inside of a rounded rectangle's edge;
    /// `strong` says how strong it is at a point.
    fn rim(
        &mut self,
        at: Place,
        radius: f32,
        thick: f32,
        within: Place,
        strong: impl Fn(f32, f32) -> f32,
        color: Rgb,
    ) {
        let round = Round::new(at, radius);
        let (x0, y0, x1, y1) = self.touched(at.grown(1.0));
        let (wx0, wy0, wx1, wy1) = self.touched(within);
        let (x0, y0, x1, y1) = (x0.max(wx0), y0.max(wy0), x1.min(wx1), y1.min(wy1));
        for y in y0..y1 {
            let fy = y as f32 + 0.5;
            for x in x0..x1 {
                let fx = x as f32 + 0.5;
                // Far inside there is no line, and no root to take.
                let qx = (fx - round.cx).abs() - round.hx;
                let qy = (fy - round.cy).abs() - round.hy;
                if (qx <= 0.0 || qy <= 0.0) && qx.max(qy) < round.radius - thick - 1.0 {
                    continue;
                }
                let away = round.away(fx, fy);
                let line = covered(away) - covered(away + thick);
                if line > 0.0 {
                    let at = y * self.w + x;
                    self.lay(at, color, line * strong(fx, fy));
                }
            }
        }
    }

    /// An even line along the inside of a rounded rectangle's edge.
    pub fn outline(&mut self, at: Place, radius: f32, thick: f32, color: Rgb, strength: f32) {
        self.rim(at, radius, thick, at, |_, _| strength, color);
    }

    /// The line a light above leaves on the upper edge, and none below.
    pub fn top_light(&mut self, at: Place, radius: f32, thick: f32, strength: f32) {
        let band = Place {
            h: radius.max(thick) + 1.0,
            ..at
        };
        let middle = at.y + radius.max(1.0);
        self.rim(
            at,
            radius,
            thick,
            band,
            |_, y| strength * ((middle - y) / radius.max(1.0)).clamp(0.0, 1.0),
            [255; 3],
        );
    }

    /// The light the pointer at `from` leaves on the edge, fading out over
    /// `reach`.
    pub fn edge_light(
        &mut self,
        at: Place,
        radius: f32,
        thick: f32,
        from: (f32, f32),
        reach: f32,
        strength: f32,
    ) {
        if strength <= 0.0 || reach <= 0.0 {
            return;
        }
        let near = Place::new(from.0, from.1, 0.0, 0.0).grown(reach);
        self.rim(
            at,
            radius,
            thick,
            near,
            |x, y| {
                let (dx, dy) = (x - from.0, y - from.1);
                let away = libm::sqrtf(dx * dx + dy * dy) / reach;
                strength * (1.0 - away).max(0.0)
            },
            [255; 3],
        );
    }

    /// A line `thick` wide along the circle in `at`, from one share of a
    /// turn to another, clockwise from the top, with round ends.
    pub fn arc(&mut self, at: Place, thick: f32, from: f32, to: f32, color: Rgb, strength: f32) {
        use core::f32::consts::TAU;
        let (from, to) = (from.clamp(0.0, 1.0), to.clamp(0.0, 1.0));
        if from >= to || strength <= 0.0 {
            return;
        }
        let (cx, cy) = (at.x + at.w / 2.0, at.y + at.h / 2.0);
        let (radius, half) = (at.w / 2.0, thick / 2.0);
        let whole = to - from >= 1.0;
        let end = |turn: f32| {
            let angle = turn * TAU;
            (
                cx + libm::sinf(angle) * radius,
                cy - libm::cosf(angle) * radius,
            )
        };
        let ends = [end(from), end(to)];
        let (x0, y0, x1, y1) = self.touched(at.grown(half + 1.0));
        for y in y0..y1 {
            let fy = y as f32 + 0.5 - cy;
            for x in x0..x1 {
                let fx = x as f32 + 0.5 - cx;
                let away = libm::sqrtf(fx * fx + fy * fy) - radius;
                let line = covered(libm::fabsf(away) - half);
                if line <= 0.0 {
                    continue;
                }
                let turn = libm::atan2f(fx, -fy) / TAU;
                let turn = if turn < 0.0 { turn + 1.0 } else { turn };
                let on = if whole || (from..to).contains(&turn) {
                    line
                } else {
                    let near = |(ex, ey): (f32, f32)| {
                        let (dx, dy) = (fx + cx - ex, fy + cy - ey);
                        covered(libm::sqrtf(dx * dx + dy * dy) - half)
                    };
                    near(ends[0]).max(near(ends[1]))
                };
                if on > 0.0 {
                    self.lay(y * self.w + x, color, on * strength);
                }
            }
        }
    }

    /// A soft light around `at` in the form of an ellipse, kept inside a
    /// rounded rectangle.
    pub fn glow_inside(
        &mut self,
        frame: Place,
        radius: f32,
        center: (f32, f32),
        reach: (f32, f32),
        color: Rgb,
        strength: f32,
    ) {
        let round = Round::new(frame, radius);
        let light = Place::new(
            center.0 - reach.0,
            center.1 - reach.1,
            reach.0 * 2.0,
            reach.1 * 2.0,
        );
        let (x0, y0, x1, y1) = self.touched(frame);
        let (lx0, ly0, lx1, ly1) = self.touched(light);
        for y in y0.max(ly0)..y1.min(ly1) {
            let fy = y as f32 + 0.5;
            let dy = (fy - center.1) / reach.1.max(1.0);
            for x in x0.max(lx0)..x1.min(lx1) {
                let fx = x as f32 + 0.5;
                let dx = (fx - center.0) / reach.0.max(1.0);
                let away = dx * dx + dy * dy;
                if away < 1.0 {
                    let a = (1.0 - libm::sqrtf(away)) * strength;
                    self.lay(y * self.w + x, color, a * covered(round.away(fx, fy)));
                }
            }
        }
    }

    /// A round light, soft from its middle to its edge.
    pub fn glow(&mut self, x: f32, y: f32, radius: f32, color: Rgb, strength: f32) {
        let at = Place::new(x, y, 0.0, 0.0).grown(radius);
        self.glow_inside(
            at.grown(1.0),
            0.0,
            (x, y),
            (radius, radius),
            color,
            strength,
        );
    }

    pub fn disc(&mut self, x: f32, y: f32, radius: f32, color: Rgb, strength: f32) {
        let at = Place::new(x, y, 0.0, 0.0).grown(radius);
        self.round(at, radius, |_| (color, strength));
    }

    /// Lays `other` over this with its top left at (`x`, `y`).
    pub fn image(&mut self, other: &Image, x: i32, y: i32, strength: f32) {
        let a = (strength.clamp(0.0, 1.0) * 256.0) as u32;
        if a == 0 || other.w == 0 {
            return;
        }
        let (left, top) = (x.max(0), y.max(0));
        let right = (x + other.w as i32).min(self.w as i32);
        let foot = (y + other.h as i32).min(self.h as i32);
        if left >= right {
            return;
        }
        for row in top..foot {
            let from = (row - y) as usize * other.w + (left - x) as usize;
            let to = row as usize * self.w + left as usize;
            let long = (right - left) as usize;
            let source = &other.px[from..from + long];
            for (px, &own) in self.px[to..to + long].iter_mut().zip(source) {
                *px = over(*px, dimmed(own, a));
            }
        }
    }

    /// `image_at`, with the light of `other` at `lit` of what it is.
    pub fn image_lit(&mut self, other: &Image, at: Place, strength: f32, lit: f32) {
        if lit >= 1.0 {
            return self.image_at(other, at, strength);
        }
        let a = (lit.clamp(0.0, 1.0) * 256.0) as u32;
        let mut darker = Image::new(other.w, other.h);
        for (to, px) in darker.px.iter_mut().zip(&other.px) {
            *to = (*px & 0xFF00_0000) | (dimmed(*px, a) & 0x00FF_FFFF);
        }
        self.image_at(&darker, at, strength);
    }

    /// Lays `other` over this, shown at `at` whatever its own size.
    pub fn image_at(&mut self, other: &Image, at: Place, strength: f32) {
        let a = (strength.clamp(0.0, 1.0) * 256.0) as u32;
        if a == 0 || other.w == 0 || other.h == 0 || at.w < 0.5 || at.h < 0.5 {
            return;
        }
        let whole = |v: f32| libm::fabsf(v - libm::roundf(v)) < 0.004;
        if whole(at.x)
            && whole(at.y)
            && libm::fabsf(at.w - other.w as f32) < 0.01
            && libm::fabsf(at.h - other.h as f32) < 0.01
        {
            return self.image(
                other,
                libm::roundf(at.x) as i32,
                libm::roundf(at.y) as i32,
                strength,
            );
        }
        let (x0, y0, x1, y1) = self.touched(at);
        // Where a pixel's middle lies in `other`, in 1/256 of its pixels.
        let (sx, sy) = (other.w as f32 / at.w, other.h as f32 / at.h);
        let step = (sx * 65536.0) as i64;
        let first = (((x0 as f32 + 0.5 - at.x) * sx - 0.5) * 65536.0) as i64;
        for y in y0..y1 {
            let v = ((y as f32 + 0.5 - at.y) * sy - 0.5) * 256.0;
            let v = libm::floorf(v) as i64;
            let (row, fy) = (v >> 8, (v & 255) as u32);
            let above = other.row(row);
            let below = other.row(row + 1);
            let to = y * self.w;
            let mut u = first;
            for px in &mut self.px[to + x0..to + x1] {
                let (col, fx) = (u >> 16, ((u >> 8) & 255) as u32);
                u += step;
                let top = between(texel(above, col), texel(above, col + 1), fx);
                let foot = between(texel(below, col), texel(below, col + 1), fx);
                let own = between(top, foot, fy);
                if own != 0 {
                    *px = over(*px, dimmed(own, a));
                }
            }
        }
    }

    /// Lays `other` over this, shown at `at` and cut to its round corners.
    pub fn image_round(&mut self, other: &Image, at: Place, radius: f32) {
        let (x0, y0, x1, y1) = self.touched(at.grown(1.0));
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let own = Place::new(at.x - x0 as f32, at.y - y0 as f32, at.w, at.h);
        let mut cut = Image::new(x1 - x0, y1 - y0);
        // A little larger, so that the edge is the round's own and not a
        // second one of the picture.
        cut.image_at(other, own.grown(0.6), 1.0);
        cut.keep_inside(own, radius);
        self.image(&cut, x0 as i32, y0 as i32, 1.0);
    }

    /// Row `at`, nothing above the first and below the last.
    #[inline]
    fn row(&self, at: i64) -> &[u32] {
        if at < 0 || at >= self.h as i64 {
            return &[];
        }
        let from = at as usize * self.w;
        &self.px[from..from + self.w]
    }

    /// Takes away what lies outside a rounded rectangle.
    pub fn keep_inside(&mut self, at: Place, radius: f32) {
        let round = Round::new(at, radius);
        for y in 0..self.h {
            for x in 0..self.w {
                let keep = covered(round.away(x as f32 + 0.5, y as f32 + 0.5));
                if keep < 1.0 {
                    let px = &mut self.px[y * self.w + x];
                    *px = dimmed(*px, (keep * 256.0) as u32);
                }
            }
        }
    }
}

#[inline]
fn texel(row: &[u32], at: i64) -> u32 {
    if at < 0 {
        return 0;
    }
    row.get(at as usize).copied().unwrap_or(0)
}

/// A window's pixels (XRGB8888 rows of `stride`) at the smaller size
/// `to`, each pixel the mean of those it stands for.
pub fn reduced(px: &[u32], stride: usize, from: (usize, usize), to: (usize, usize)) -> Image {
    let mut out = Image::new(to.0, to.1);
    if from.0 == 0 || from.1 == 0 || stride < from.0 {
        return out;
    }
    for y in 0..to.1 {
        let (y0, y1) = (y * from.1 / to.1, ((y + 1) * from.1).div_ceil(to.1));
        // Large steps look at a few rows of each block, spread over it.
        let hop = ((y1 - y0) / 4).max(1);
        for x in 0..to.0 {
            let (x0, x1) = (x * from.0 / to.0, ((x + 1) * from.0).div_ceil(to.0));
            let (mut rb, mut g, mut n) = (0_u64, 0_u64, 0_u64);
            let mut row = y0;
            while row < y1 {
                let at = row * stride;
                if let Some(line) = px.get(at + x0..at + x1) {
                    for &p in line {
                        rb += u64::from(p & 0x00FF_00FF) & 0xFF | (u64::from(p >> 16) & 0xFF) << 32;
                        g += u64::from((p >> 8) & 0xFF);
                        n += 1;
                    }
                }
                row += hop;
            }
            if n > 0 {
                let r = ((rb >> 32) / n) as u32;
                let b = ((rb & 0xFFFF_FFFF) / n) as u32;
                out.px[y * to.0 + x] = 0xFF00_0000 | r << 16 | ((g / n) as u32) << 8 | b;
            }
        }
    }
    out
}

#[inline]
fn packed(c: Rgb) -> u32 {
    0xFF00_0000 | u32::from(c[0]) << 16 | u32::from(c[1]) << 8 | u32::from(c[2])
}

const EVEN: u32 = 0x00FF_00FF;

/// `px` at `a` of 256 of its strength.
#[inline]
pub(crate) fn dimmed(px: u32, a: u32) -> u32 {
    if a >= 256 {
        return px;
    }
    // `a` is below 256 here: no part passes into the next, and none is lost.
    let low = ((px & EVEN).wrapping_mul(a) >> 8) & EVEN;
    let high = ((px >> 8) & EVEN).wrapping_mul(a) & 0xFF00_FF00;
    low | high
}

/// `t` of 256 of the way from `a` to `b`, channel by channel.
#[inline]
pub(crate) fn between(a: u32, b: u32, t: u32) -> u32 {
    if a == b {
        return a;
    }
    let s = 256 - t;
    let low = (((a & EVEN) * s + (b & EVEN) * t) >> 8) & EVEN;
    let high = (((a >> 8) & EVEN) * s + ((b >> 8) & EVEN) * t) & 0xFF00_FF00;
    low | high
}

/// Premultiplied `own` over `px`.
#[inline]
pub(crate) fn over(px: u32, own: u32) -> u32 {
    let a = own >> 24;
    if a == 255 {
        return own;
    }
    if own == 0 {
        return px;
    }
    // 255 - a of 255, as a share of 256.
    let rest = 255 - a;
    let rest = rest + (rest >> 7);
    let under = dimmed(px, rest);
    // Rounding may pass 255 by one in a channel: each is held.
    held(under, own)
}

#[inline]
fn held(a: u32, b: u32) -> u32 {
    let low = (a & EVEN).wrapping_add(b & EVEN);
    let high = ((a >> 8) & EVEN).wrapping_add((b >> 8) & EVEN);
    let cap = |v: u32| {
        let past = (v >> 8) & 0x0001_0001;
        (v | past.wrapping_mul(0xFF)) & EVEN
    };
    cap(low) | cap(high) << 8
}

/// The pixels of a row from `x0` to `x1` whose middles lie between two
/// points: from the first of them to the one after the last.
fn between_corners(left: f32, right: f32, x0: usize, x1: usize) -> (usize, usize) {
    let from = ((libm::floorf(left - 0.5) + 1.0).max(0.0) as usize).clamp(x0, x1);
    let to = (libm::ceilf(right - 0.5).max(0.0) as usize).clamp(from, x1);
    (from, to)
}

/// Opaque `ink` over pixels that lie beside each other, `a` of 256 strong.
#[inline]
pub(crate) fn spread(pixels: &mut [u32], ink: u32, a: u32) {
    if a >= 256 {
        return pixels.fill(ink);
    }
    if a > 0 {
        let (own, rest) = (dimmed(ink, a), 256 - a);
        for px in pixels {
            *px = held(dimmed(*px, rest), own);
        }
    }
}

/// Opaque `ink` over `px`, `a` of 256 strong.
#[inline]
pub(crate) fn laid(px: u32, ink: u32, a: u32) -> u32 {
    if a >= 256 {
        return ink;
    }
    held(dimmed(px, 256 - a), dimmed(ink, a))
}

//! The pictures of the window: what a file shows, the glass front of a
//! folder, and a picture that comes apart into dots at its end. Everything is
//! measured in pixels of the display; `unit` is how many the window's own
//! unit takes.

use super::kinds::{self, Kind};
use crate::ui::shell::{
    Image, Place, Round, Sign as Mark, between, dimmed, laid, mix, over, reduced, spread,
};
use crate::ui::text::vector::{self, VectorFace, VectorTextStyle};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

pub type Rgb = [u8; 3];

/// The colors of a picture seen from afar.
const ACROSS: usize = 30;
const DOWN: usize = 16;

/// An opaque picture, and what showing only a part of it needs.
#[derive(Debug, Default)]
pub struct Face {
    pub image: Image,
    tint: Vec<Rgb>,
    /// Where it is worth seeing when there is no room for its height, from 0
    /// at its top to 1.
    pub focus: f32,
}

impl Face {
    pub fn new(image: Image) -> Self {
        let small = reduced(&image.px, image.w, (image.w, image.h), (ACROSS, DOWN));
        let tint: Vec<Rgb> = small.px.iter().map(|&px| rgb(px)).collect();
        // The rows where most changes: a shore, and not the sky above it.
        let change =
            |a: Rgb, b: Rgb| -> u32 { (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum() };
        let row = |y: usize| -> u32 {
            let own = &tint[y * ACROSS..(y + 1) * ACROSS];
            let beside: u32 = own.windows(2).map(|two| change(two[0], two[1])).sum();
            let below: u32 = tint
                .get((y + 1) * ACROSS..(y + 2) * ACROSS)
                .map_or(0, |next| {
                    own.iter().zip(next).map(|(a, b)| change(*a, *b)).sum()
                });
            beside + below * 7 / 10
        };
        let rows: Vec<u32> = (0..DOWN).map(row).collect();
        let best = (0..=DOWN - 6)
            .max_by_key(|&y| (rows[y..y + 6].iter().sum::<u32>(), DOWN - y))
            .unwrap_or(0);
        Self {
            image,
            tint,
            focus: (best + 3) as f32 / DOWN as f32,
        }
    }

    /// The same, to be seen from its top.
    fn from_top(mut self) -> Self {
        self.focus = 0.0;
        self
    }

    /// The color around a point of it, light enough to be a light. Goes over
    /// from one color to the next without a step.
    pub fn glow(&self, across: f32, down: f32) -> Rgb {
        let place = |share: f32, many: usize| {
            let at = (share * many as f32 - 0.5).clamp(0.0, (many - 1) as f32);
            let from = (at as usize).min(many - 2);
            (from, at - from as f32)
        };
        let (x, right) = place(across, ACROSS);
        let (y, below) = place(down, DOWN);
        let row = |y: usize| {
            let own = |x: usize| self.tint.get(y * ACROSS + x).copied().unwrap_or_default();
            mix(own(x), own(x + 1), right)
        };
        lightened(mix(row(y), row(y + 1), below))
    }

    /// The part of it that fills `w` by `h`: its left and top, and how many
    /// of its pixels one takes.
    fn part(&self, w: f32, h: f32, focus: f32) -> (f32, f32, f32) {
        let (own_w, own_h) = (self.image.w as f32, self.image.h as f32);
        let scale = (own_w / w).min(own_h / h);
        let (sw, sh) = (w * scale, h * scale);
        let top = (own_h * focus - sh / 2.0).clamp(0.0, (own_h - sh).max(0.0));
        ((own_w - sw) / 2.0, top, scale)
    }
}

/// A color light enough to be a light.
fn lightened(color: Rgb) -> Rgb {
    let most = f32::from(color[0].max(color[1]).max(color[2]).max(1));
    if most >= 120.0 {
        return color;
    }
    let more = 120.0 / most * 0.6 + 0.4;
    color.map(|v| (f32::from(v) * more).min(255.0) as u8)
}

fn rgb(px: u32) -> Rgb {
    [(px >> 16) as u8, (px >> 8) as u8, px as u8]
}

fn packed(color: Rgb) -> u32 {
    0xFF00_0000 | u32::from(color[0]) << 16 | u32::from(color[1]) << 8 | u32::from(color[2])
}

/// A picture as the keeper sends it, on `ground` where it covers nothing.
pub fn opaque(w: usize, h: usize, rgba: &[u8], ground: Rgb) -> Image {
    let ground = packed(ground);
    Image {
        w,
        h,
        px: rgba
            .chunks_exact(4)
            .map(|c| {
                let own = packed([c[0], c[1], c[2]]);
                match c[3] {
                    255 => own,
                    a => between(ground, own, u32::from(a) + u32::from(a >> 7)),
                }
            })
            .collect(),
    }
}

/// Four pixels that lie around a point as one: `across` and `down` say, in
/// 1/256, how far it is from the first two and from the upper two.
#[inline]
fn four(above: [u32; 2], below: [u32; 2], across: u32, down: u32) -> u32 {
    const LANES: u64 = 0x00FF_00FF_00FF_00FF;
    let part = |px: u32, a: u32| {
        let px = u64::from(px);
        ((px | px << 24) & LANES) * u64::from(a)
    };
    let last = across * down >> 8;
    let sum = part(above[0], 256 + last - across - down)
        + part(above[1], across - last)
        + part(below[0], down - last)
        + part(below[1], last);
    let sum = sum >> 8 & LANES;
    (sum | sum >> 24) as u32
}

/// The pixel of `image` around a point, mixed from the four next to it. What
/// lies past an edge is as the edge.
#[inline]
fn sample(image: &Image, u: f32, v: f32) -> u32 {
    let (u, v) = (u.max(0.0), v.max(0.0));
    let (x, y) = (u as usize, v as usize);
    let (fx, fy) = (
        ((u - x as f32) * 256.0) as u32,
        ((v - y as f32) * 256.0) as u32,
    );
    let (x0, y0) = (x.min(image.w - 1), y.min(image.h - 1));
    let (x1, y1) = ((x + 1).min(image.w - 1), (y + 1).min(image.h - 1));
    let (above, below) = (y0 * image.w, y1 * image.w);
    four(
        [image.px[above + x0], image.px[above + x1]],
        [image.px[below + x0], image.px[below + x1]],
        fx.min(256),
        fy.min(256),
    )
}

#[inline]
fn lay(out: &mut u32, own: u32, lit: u32, strength: f32) {
    let a = (strength * 256.0) as u32;
    if a == 0 {
        return;
    }
    let own = if lit < 256 {
        dimmed(own, lit) | 0xFF00_0000
    } else {
        own
    };
    *out = if a >= 256 { own } else { between(*out, own, a) };
}

/// The pixels of `out` a place touches: `x0, y0, x1, y1`.
fn touched(out: &Image, at: Place) -> (usize, usize, usize, usize) {
    (
        first_at(at.x).min(out.w),
        first_at(at.y).min(out.h),
        past(at.x + at.w).min(out.w),
        past(at.y + at.h).min(out.h),
    )
}

/// The pixel a point lies in.
fn first_at(v: f32) -> usize {
    v.max(0.0) as usize
}

/// The first pixel that lies wholly past a point.
fn past(v: f32) -> usize {
    let at = first_at(v);
    at + usize::from((at as f32) < v)
}

/// A picture as the pixel rows of a place show it, larger or smaller than it
/// is.
struct Rows<'a> {
    image: &'a Image,
    /// Where the middle of the first pixel row lies in the picture, and how
    /// far it is to the next one's.
    top: f32,
    scale: f32,
    /// For each pixel of a row: the pixel of the picture whose middle lies
    /// before its own, and how far, in 1/256.
    columns: Vec<(usize, u32)>,
    /// Where a row begins in the picture, if it shows the picture's own
    /// pixels.
    own: Option<usize>,
    /// Two rows of the picture as the one between them, and that one as it
    /// is shown.
    between: Vec<u32>,
    row: Vec<u32>,
}

impl<'a> Rows<'a> {
    /// `part` is what `Face::part` gives for the place `at`; the rows go
    /// from `x0` to `x1`, the first of them is `y0`.
    fn new(
        image: &'a Image,
        part: (f32, f32, f32),
        at: Place,
        (x0, x1): (usize, usize),
        y0: usize,
    ) -> Self {
        let (left, top, mut scale) = part;
        let mut first = left + (x0 as f32 + 0.5 - at.x) * scale - 0.5;
        let mut top = top + (y0 as f32 + 0.5 - at.y) * scale - 0.5;
        // At its own size a picture keeps its pixels.
        let whole = |v: f32| (v - libm::roundf(v)).abs() < 0.3;
        let off = (scale - 1.0).abs() * image.w.max(image.h) as f32;
        let same = off < 0.6 && whole(first) && whole(top);
        if same {
            (first, top, scale) = (libm::roundf(first), libm::roundf(top), 1.0);
        }
        let last = image.w - 1;
        let columns: Vec<(usize, u32)> = (0..x1 - x0)
            .map(|more| {
                let u = (first + more as f32 * scale).max(0.0);
                let at = (u as usize).min(last);
                (at, ((u - at as f32) * 256.0).min(255.0) as u32)
            })
            .collect();
        let begins = first.max(0.0) as usize;
        Self {
            image,
            top,
            scale,
            own: (same && first >= 0.0 && begins + columns.len() <= image.w).then_some(begins),
            between: vec![0; image.w + 1],
            row: vec![0; columns.len()],
            columns,
        }
    }

    /// The row `more` below the first.
    fn row(&mut self, more: usize) -> &[u32] {
        let (wide, high) = (self.image.w, self.image.h);
        let v = (self.top + more as f32 * self.scale).clamp(0.0, high as f32 - 1.0);
        let at = v as usize;
        let down = ((v - at as f32) * 256.0) as u32;
        let above = &self.image.px[at * wide..][..wide];
        if let Some(from) = self.own
            && down == 0
        {
            return &above[from..from + self.columns.len()];
        }
        let below = &self.image.px[(at + 1).min(high - 1) * wide..][..wide];
        let (Some(&(from, _)), Some(&(to, _))) = (self.columns.first(), self.columns.last()) else {
            return &[];
        };
        let used = from..(to + 1).min(wide - 1) + 1;
        let both = above[used.clone()].iter().zip(&below[used.clone()]);
        for (px, (&above, &below)) in self.between[used.clone()].iter_mut().zip(both) {
            *px = blended(above, below, down);
        }
        // Past the last pixel it goes on as that.
        self.between[used.end] = self.between[used.end - 1];
        for (px, &(at, across)) in self.row.iter_mut().zip(&self.columns) {
            *px = blended(self.between[at], self.between[at + 1], across);
        }
        &self.row
    }
}

/// `between` for rows of pixels: looks at none of them by itself, so that a
/// row is worked on several pixels at a time. `t` is 256 at most, and nothing
/// here passes 32 bits: a check of that would be one for each pixel.
#[inline]
fn blended(a: u32, b: u32, t: u32) -> u32 {
    const EVEN: u32 = 0x00FF_00FF;
    let s = 256_u32.wrapping_sub(t);
    let both = |a: u32, b: u32| {
        let (a, b) = ((a & EVEN).wrapping_mul(s), (b & EVEN).wrapping_mul(t));
        a.wrapping_add(b)
    };
    both(a, b) >> 8 & EVEN | both(a >> 8, b >> 8) & 0xFF00_FF00
}

/// How a picture is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub radius: f32,
    /// See `Face::focus`.
    pub focus: f32,
    /// How much of its light it has.
    pub lit: f32,
    pub strength: f32,
}

impl Shown {
    pub const fn round(radius: f32) -> Self {
        Self {
            radius,
            focus: 0.5,
            lit: 1.0,
            strength: 1.0,
        }
    }
}

/// Fills `at` with a picture; what is too much of it is cut off.
pub fn cover(out: &mut Image, face: &Face, at: Place, shown: Shown) {
    let image = &face.image;
    if image.px.is_empty() || at.w < 1.0 || at.h < 1.0 || shown.strength <= 0.0 {
        return;
    }
    let round = Round::new(at, shown.radius);
    let lit = (shown.lit.clamp(0.0, 1.0) * 256.0) as u32;
    let (x0, y0, x1, y1) = touched(out, at);
    let part = face.part(at.w, at.h, shown.focus);
    let mut rows = Rows::new(image, part, at, (x0, x1), y0);
    // Between the corners a row is covered evenly from end to end.
    let corner = shown.radius.max(1.0);
    let from = past(at.x + corner).clamp(x0, x1);
    let to = first_at(at.x + at.w - corner).clamp(from, x1);
    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let row = &mut out.px[y * out.w..][..x1];
        let own = rows.row(y - y0);
        for x in (x0..from).chain(to..x1) {
            let covers = round.covers(x as f32 + 0.5, fy);
            lay(&mut row[x], own[x - x0], lit, covers * shown.strength);
        }
        let strength = round.covers(at.x + at.w / 2.0, fy) * shown.strength;
        let (row, own) = (&mut row[from..to], &own[from - x0..to - x0]);
        if strength >= 1.0 && lit >= 256 {
            row.copy_from_slice(own);
        } else {
            let a = (strength * 256.0) as u32;
            for (px, &own) in row.iter_mut().zip(own) {
                *px = blended(*px, blended(0xFF00_0000, own, lit), a);
            }
        }
    }
}

/// `cover`, turned by `turn` degrees about the middle of `at`.
pub fn tilted(out: &mut Image, face: &Face, at: Place, shown: Shown, turn: f32) {
    if turn == 0.0 {
        return cover(out, face, at, shown);
    }
    if face.image.px.is_empty() || at.w < 1.0 || at.h < 1.0 {
        return;
    }
    let (left, top, scale) = face.part(at.w, at.h, shown.focus);
    let round = Round::new(at, shown.radius);
    let lit = (shown.lit.clamp(0.0, 1.0) * 256.0) as u32;
    let angle = turn.to_radians();
    let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
    let (cx, cy) = (at.x + at.w / 2.0, at.y + at.h / 2.0);
    let (x0, y0, x1, y1) = touched(out, turned(at, turn));
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let (px, py) = (cx + dx * cos + dy * sin, cy - dx * sin + dy * cos);
            let covers = round.covers(px, py);
            if covers > 0.0 {
                let u = left + (px - at.x) * scale - 0.5;
                let v = top + (py - at.y) * scale - 0.5;
                let own = sample(&face.image, u, v);
                lay(
                    &mut out.px[y * out.w + x],
                    own,
                    lit,
                    covers * shown.strength,
                );
            }
        }
    }
}

/// What a place takes when it is turned about its middle.
pub fn turned(at: Place, turn: f32) -> Place {
    let angle = turn.to_radians();
    let (sin, cos) = (
        libm::fabsf(libm::sinf(angle)),
        libm::fabsf(libm::cosf(angle)),
    );
    let (w, h) = (at.w * cos + at.h * sin, at.w * sin + at.h * cos);
    Place::new(
        at.x + (at.w - w) / 2.0 - 1.0,
        at.y + (at.h - h) / 2.0 - 1.0,
        w + 2.0,
        h + 2.0,
    )
}

/// A picture that comes apart into dots at its right end, or at its lower
/// one. `at` is where it would lie whole; the dots go on for `spill`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Band {
    pub shown: Shown,
    /// How much of its length is whole, from 0 to 1.
    pub whole: f32,
    pub down: bool,
    pub spill: f32,
    /// From one dot to the next.
    pub dot: f32,
}

pub fn band(out: &mut Image, face: &Face, at: Place, band: Band) {
    let image = &face.image;
    let shown = band.shown;
    if image.px.is_empty() || at.w < 2.0 || at.h < 2.0 || shown.strength <= 0.0 {
        return;
    }
    let (left, top, scale) = face.part(at.w, at.h, shown.focus);
    let round = Round::new(at, shown.radius);
    let (x0, y0, x1, y1) = touched(out, at);
    // Its length runs to where the dots are, its breadth across that.
    let (begin, length, side, breadth) = if band.down {
        (at.y, at.h, at.x, at.w)
    } else {
        (at.x, at.w, at.y, at.h)
    };
    let fades = begin + length * band.whole;
    let fade = |along: f32| {
        let t = (along - fades) / (length * (1.0 - band.whole) * 0.85);
        if t <= 0.0 {
            1.0
        } else if t < 0.75 {
            1.0 - t / 0.75 * 0.93
        } else {
            (0.07 - (t - 0.75) * 0.28).max(0.0)
        }
    };
    // How strong it is is told by where a pixel lies along it and by where
    // it lies across it, but for the two corners it begins with.
    let along = |v: f32| (v - begin + 0.5).clamp(0.0, 1.0) * fade(v) * shown.strength;
    let across = |v: f32| {
        (v - side + 0.5)
            .min(side + breadth - v + 0.5)
            .clamp(0.0, 1.0)
    };
    let share = |v: f32| (v * 256.0) as u32;
    let columns: Vec<u32> = (x0..x1)
        .map(|x| x as f32 + 0.5)
        .map(|x| share(if band.down { across(x) } else { along(x) }))
        .collect();
    let corner = shown.radius.max(1.0);
    let from = past(at.x + corner).clamp(x0, x1) - x0;
    let to = if band.down {
        first_at(at.x + at.w - corner).clamp(x0 + from, x1) - x0
    } else {
        columns.len()
    };
    let mut rows = Rows::new(image, (left, top, scale), at, (x0, x1), y0);
    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let strong = share(if band.down { along(fy) } else { across(fy) });
        let bends = fy < at.y + corner || !band.down && fy > at.y + at.h - corner;
        let (from, to) = if bends {
            (from, to)
        } else {
            (0, columns.len())
        };
        let row = rows.row(y - y0);
        let pixels = &mut out.px[y * out.w + x0..y * out.w + x1];
        for more in (0..from).chain(to..columns.len()) {
            let covers = round.covers((x0 + more) as f32 + 0.5, fy);
            lay(&mut pixels[more], row[more], 256, covers * shown.strength);
        }
        let own = row[from..to].iter().zip(&columns[from..to]);
        for (px, (&own, column)) in pixels[from..to].iter_mut().zip(own) {
            *px = blended(*px, own, strong.wrapping_mul(*column) >> 8);
        }
    }
    // The dots, in rows set off against each other.
    let rows = libm::roundf((breadth - 2.0) / (band.dot * 0.866)).max(1.0) as usize;
    let long = length * (1.0 - band.whole) + band.spill;
    let (own_w, own_h) = (image.w as f32, image.h as f32);
    let edge = if band.down { out.w } else { out.h } as f32;
    let far = if band.down { out.h } else { out.w } as f32;
    // Where the dots of a row lie, how large they are and how strong.
    let line = |odd: f32| -> Vec<(f32, f32, f32)> {
        let mut line = Vec::new();
        let mut along = fades + odd * band.dot / 2.0;
        while along < begin + length + band.spill {
            let t = (along - fades) / long;
            // Over a long way they rise out of the picture unseen; over a
            // short one they grow.
            let (grows, rises) = if band.down {
                (1.0, (t / 0.45).min(1.0))
            } else {
                ((t / 0.12).min(1.0), 1.0)
            };
            let radius = band.dot * 0.64 * libm::powf(1.0 - t, 0.85) * grows;
            if radius > band.dot * 0.08 && along + radius > 0.0 && along - radius < far {
                line.push((along, radius, (1.25 - t * 0.7).min(1.0) * rises));
            }
            along += band.dot;
        }
        line
    };
    let lines = [line(0.0), line(1.0)];
    for j in 0..rows {
        let across = side + (j as f32 + 0.5) / rows as f32 * breadth;
        if across + band.dot < 0.0 || across - band.dot > edge {
            continue;
        }
        for &(along, radius, strength) in &lines[j % 2] {
            // Past the end of the picture it is mirrored.
            let share = (along - begin) / length;
            let share = if share > 1.0 { 2.0 - share } else { share };
            let (x, y) = if band.down {
                (across, at.y + share * at.h)
            } else {
                (at.x + share * at.w, across)
            };
            let (u, v) = (left + (x - at.x) * scale, top + (y - at.y) * scale);
            let color = if band.down {
                lightened(rgb(sample(image, u - 0.5, v - 0.5)))
            } else {
                face.glow(u / own_w, v / own_h)
            };
            let (cx, cy) = if band.down {
                (across, along)
            } else {
                (along, across)
            };
            dot(out, cx, cy, radius, color, strength * shown.strength);
        }
    }
}

/// A small filled circle.
fn dot(out: &mut Image, cx: f32, cy: f32, radius: f32, color: Rgb, strength: f32) {
    let reach = radius + 0.5;
    let (x0, y0, x1, y1) = touched(out, Place::new(cx, cy, 0.0, 0.0).grown(reach));
    let ink = packed(color);
    // At its edge the squares of the distances fall nearly as the distances
    // do, and a square needs no root.
    let fall = 256.0 * strength / (reach * 2.0 - 1.0).max(reach);
    let most = 256.0 * strength;
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let left = reach * reach - dy * dy;
        let row = &mut out.px[y * out.w + x0..y * out.w + x1];
        for (x, px) in row.iter_mut().enumerate() {
            let dx = (x0 + x) as f32 + 0.5 - cx;
            let a = ((left - dx * dx) * fall).clamp(0.0, most) as u32;
            *px = laid(*px, ink, a);
        }
    }
}

/// The colors of a folder and of the paper of the kinds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stuff {
    /// The folder's back and the ground of its front.
    pub back: Rgb,
    pub front: Rgb,
    /// How strong the light on the glass is, in percent.
    pub shine: u8,
    pub edge: u8,
    /// What a picture lies on while it is not there.
    pub ground: Rgb,
    pub ink: Rgb,
}

/// Where the parts of a folder lie in a card's picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Folder {
    pub at: Place,
    /// A hundredth of its width, or less when it is low.
    pub q: f32,
}

/// How a paper in a folder lies: moved by shares of its own size, scaled and
/// turned about a point below it.
#[derive(Clone, Copy)]
struct Lies {
    x: f32,
    y: f32,
    scale: f32,
    turn: f32,
    lit: f32,
}

const REST: [Lies; 3] = [
    Lies {
        x: 0.0,
        y: 0.0,
        scale: 1.0,
        turn: 0.0,
        lit: 1.0,
    },
    Lies {
        x: 0.0,
        y: -0.155,
        scale: 0.92,
        turn: 0.0,
        lit: 0.72,
    },
    Lies {
        x: 0.0,
        y: -0.31,
        scale: 0.84,
        turn: 0.0,
        lit: 0.5,
    },
];
const OPEN: [Lies; 3] = [
    Lies {
        x: 0.0,
        y: -0.13,
        scale: 1.0,
        turn: 0.0,
        lit: 1.0,
    },
    Lies {
        x: 0.07,
        y: -0.15,
        scale: 0.97,
        turn: 9.0,
        lit: 1.0,
    },
    Lies {
        x: -0.07,
        y: -0.16,
        scale: 0.94,
        turn: -10.0,
        lit: 1.0,
    },
];

impl Folder {
    pub fn new(at: Place) -> Self {
        Self {
            at,
            q: (at.w / 100.0).min(at.h * 1.5 / 100.0),
        }
    }

    pub fn back(&self) -> Place {
        let h = 66.667 * self.q;
        Place::new(self.at.x, self.at.y + self.at.h - h, self.at.w, h)
    }

    pub fn front(&self) -> Place {
        let h = 38.3 * self.q;
        Place::new(
            self.at.x + self.at.w * 0.055,
            self.at.y + self.at.h - 2.3 * self.q - h,
            self.at.w * 0.89,
            h,
        )
    }

    /// The papers from the front one to the last, `open` (0 to 1) far drawn
    /// out: where, turned by how much and how light.
    pub fn paper(&self, which: usize, open: f32) -> (Place, f32, f32) {
        let own = Place::new(
            self.at.x + self.at.w * 0.15,
            self.at.y + 10.7 * self.q,
            self.at.w * 0.7,
            self.at.h - 20.0 * self.q,
        );
        let (rest, drawn) = (REST[which.min(2)], OPEN[which.min(2)]);
        let way = |a: f32, b: f32| a + (b - a) * open;
        let turn = way(rest.turn, drawn.turn);
        let scale = way(rest.scale, drawn.scale);
        let angle = turn.to_radians();
        let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
        let (px, py) = (own.x + own.w / 2.0, own.y + own.h * 1.3);
        let dx = way(rest.x, drawn.x) * own.w;
        let dy = way(rest.y, drawn.y) * own.h - 0.8 * own.h * scale;
        let (cx, cy) = (px + dx * cos - dy * sin, py + dx * sin + dy * cos);
        let (w, h) = (own.w * scale, own.h * scale);
        (
            Place::new(cx - w / 2.0, cy - h / 2.0, w, h),
            turn,
            way(rest.lit, drawn.lit),
        )
    }
}

/// The back of a folder of this size, with the place for its name.
pub fn back(w: usize, h: usize, unit: f32, stuff: &Stuff) -> Image {
    let mut out = Image::new(w, h);
    let (sx, sy) = (w as f32 / 180.0, h as f32 / 120.0);
    let body = Round::new(
        Place::new(14.0 * sx, 11.0 * sy, 152.0 * sx, 102.0 * sy),
        8.0 * sx.min(sy),
    );
    let edge = f32::from(stuff.edge) / 100.0;
    // Its upper edge runs down from the place of the name to the rest.
    let top = |x: f32| {
        let t = ((x / sx - 58.5) / 17.5).clamp(0.0, 1.0);
        (11.0 + 9.0 * t * t * (3.0 - 2.0 * t)) * sy
    };
    let corner = Round::new(
        Place::new(14.0 * sx, 20.0 * sy, 152.0 * sx, 93.0 * sy),
        8.0 * sx.min(sy),
    );
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let covers = |by: f32| {
                let right = fx > 120.0 * sx;
                let sides = if right { &corner } else { &body };
                let (ix, iy) = (
                    if right { fx + by } else { fx - by },
                    if fy > 60.0 * sy { fy + by } else { fy },
                );
                sides
                    .covers(ix, iy)
                    .min((fy - top(fx) - by + 0.5).clamp(0.0, 1.0))
            };
            let own = covers(0.0);
            if own > 0.0 {
                let at = y * w + x;
                out.lay(at, stuff.back, own);
                out.lay(
                    at,
                    [255; 3],
                    (own - covers(unit * 0.8)).max(0.0) * edge * 0.45,
                );
            }
        }
    }
    out
}

/// How far the shadow of a folder's front reaches past it.
pub fn around(unit: f32) -> usize {
    libm::ceilf(9.0 * unit) as usize
}

/// The front of a folder: frosted glass, and the picture behind it as it
/// shines through. It lies `around` inside the image, in the middle of its
/// own shadow.
pub fn glass(folder: &Folder, unit: f32, behind: Option<&Face>, stuff: &Stuff) -> Image {
    let front = folder.front();
    let edge = around(unit) as f32;
    let (w, h) = (libm::roundf(front.w), libm::roundf(front.h));
    let mut out = Image::new((w + 2.0 * edge) as usize, (h + 2.0 * edge) as usize);
    let at = Place::new(edge, edge, w, h);
    let radius = 4.6 * folder.q;
    out.shadow(at, radius, (0.0, 1.5 * unit), 7.0 * unit, 0.34);
    let mut plate = Image::new(out.w, out.h);
    plate.round(at, radius, |_| (stuff.front, 1.0));
    if let Some(face) = behind.filter(|face| !face.image.px.is_empty()) {
        let (paper, _, _) = folder.paper(0, 0.0);
        let soft = (3.5 * unit).max(1.0);
        let shone = blurred(face, paper, soft);
        // It is seen where the paper lies.
        let spread = MARGIN as f32 * soft;
        let place = Place::new(
            paper.x - front.x + edge - spread,
            paper.y - front.y + edge - spread,
            shone.w as f32 * soft,
            shone.h as f32 * soft,
        );
        plate.image_at(&shone, place, 0.92);
        plate.keep_inside(at, radius);
    }
    let shine = f32::from(stuff.shine) / 100.0;
    plate.round(at, radius, |t| {
        let light = if t < 0.58 {
            0.29 + (0.11 - 0.29) * t / 0.58
        } else {
            0.11 + (0.07 - 0.11) * (t - 0.58) / 0.42
        };
        ([255; 3], light * shine)
    });
    let line = (0.8 * unit).max(1.0);
    let edge_light = f32::from(stuff.edge) / 100.0;
    plate.outline(at, radius, line, [255; 3], 0.24 * edge_light);
    plate.top_light(at, radius, line, edge_light);
    out.image(&plate, 0, 0, 1.0);
    out
}

/// Pixels of nothing around a blurred picture.
const MARGIN: usize = 6;

/// A picture as it fills `paper`, `soft` times smaller and blurred.
fn blurred(face: &Face, paper: Place, soft: f32) -> Image {
    let (left, top, scale) = face.part(paper.w, paper.h, 0.5);
    let (w, h) = (
        (libm::roundf(paper.w / soft) as usize).max(1),
        (libm::roundf(paper.h / soft) as usize).max(1),
    );
    let image = &face.image;
    let from = (top as usize * image.w + left as usize).min(image.px.len());
    let part = (
        ((paper.w * scale) as usize).clamp(1, image.w),
        ((paper.h * scale) as usize).clamp(1, image.h),
    );
    let small = reduced(&image.px[from..], image.w, part, (w, h));
    let mut out = Image::new(w + 2 * MARGIN, h + 2 * MARGIN);
    for (y, row) in small.px.chunks_exact(w).enumerate() {
        let to = (y + MARGIN) * out.w + MARGIN;
        for (px, &own) in out.px[to..to + w].iter_mut().zip(row) {
            *px = lively(own);
        }
    }
    let mut other = vec![0; out.px.len()];
    for _ in 0..8 {
        for (step, wrap) in [(1, out.w), (out.w, out.px.len())] {
            for (at, px) in other.iter_mut().enumerate() {
                let line = at / wrap * wrap;
                let before = if at >= line + step {
                    out.px[at - step]
                } else {
                    0
                };
                let after = if at + step < line + wrap {
                    out.px[at + step]
                } else {
                    0
                };
                *px = between(between(before, after, 128), out.px[at], 128);
            }
            core::mem::swap(&mut out.px, &mut other);
        }
    }
    out
}

/// A color a quarter stronger, as glass lets it through.
fn lively(px: u32) -> u32 {
    let own = rgb(px).map(f32::from);
    let grey = own[0] * 0.3 + own[1] * 0.59 + own[2] * 0.11;
    packed(own.map(|v| (grey + (v - grey) * 1.25).clamp(0.0, 255.0) as u8))
}

/// Lays the front of a folder over `out`; `open` tips it towards the person.
/// The plate may have been made for another size of the folder.
pub fn front(out: &mut Image, plate: &Image, folder: &Folder, unit: f32, open: f32, strength: f32) {
    let front = folder.front();
    let edge = around(unit) as f32;
    let own = (plate.w as f32 - 2.0 * edge, plate.h as f32 - 2.0 * edge);
    if own.0 < 1.0 || own.1 < 1.0 {
        return;
    }
    let (sx, sy) = (front.w / own.0, front.h / own.1);
    let same = libm::fabsf(front.w - own.0) < 1.0 && libm::fabsf(front.h - own.1) < 1.0;
    if open <= 0.001 {
        let at = if same {
            Place::new(
                libm::roundf(front.x - edge),
                libm::roundf(front.y - edge),
                plate.w as f32,
                plate.h as f32,
            )
        } else {
            Place::new(
                front.x - edge * sx,
                front.y - edge * sy,
                plate.w as f32 * sx,
                plate.h as f32 * sy,
            )
        };
        return out.image_at(plate, at, strength);
    }
    let angle = (30.0 * open).to_radians();
    let (sin, cos) = (libm::sinf(angle), libm::cosf(angle));
    // As seen from this far, in front of the middle of the card.
    let eye = 420.0 * unit;
    let (cx, cy) = (front.x + front.w / 2.0, folder.at.y + folder.at.h / 2.0);
    let foot = front.y + front.h - cy;
    let (x0, y0, x1, y1) = touched(out, tipped(folder, unit));
    let a = (strength.clamp(0.0, 1.0) * 256.0) as u32;
    for y in y0..y1 {
        let fy = y as f32 + 0.5 - cy;
        // How far up the plate this row looks.
        let up = eye * (foot - fy) / (cos * eye - fy * sin);
        let near = eye / (eye - up * sin);
        let v = plate.h as f32 - edge - up / sy - 0.5;
        if v < -1.0 || v > plate.h as f32 || near <= 0.0 {
            continue;
        }
        for x in x0..x1 {
            let u = (x as f32 + 0.5 - cx) / near / sx + plate.w as f32 / 2.0 - 0.5;
            if u <= -1.0 || u >= plate.w as f32 {
                continue;
            }
            let own = clear_sample(plate, u, v);
            if own != 0 {
                let px = &mut out.px[y * out.w + x];
                *px = over(*px, dimmed(own, a));
            }
        }
    }
}

/// What the front of a folder takes at most when it is tipped.
pub fn tipped(folder: &Folder, unit: f32) -> Place {
    let front = folder.front();
    front.grown(around(unit) as f32 + front.w * 0.07)
}

/// `sample`, with nothing past the edges.
fn clear_sample(image: &Image, u: f32, v: f32) -> u32 {
    let (x, y) = (libm::floorf(u), libm::floorf(v));
    let (fx, fy) = (((u - x) * 256.0) as u32, ((v - y) * 256.0) as u32);
    let at = |x: i32, y: i32| {
        if x < 0 || y < 0 || x >= image.w as i32 || y >= image.h as i32 {
            0
        } else {
            image.px[y as usize * image.w + x as usize]
        }
    };
    let (x, y) = (x as i32, y as i32);
    between(
        between(at(x, y), at(x + 1, y), fx),
        between(at(x, y + 1), at(x + 1, y + 1), fx),
        fy,
    )
}

/// Which side of a file is shown: on its card, or in the band of its row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Card,
    Row,
}

/// What a file shows that is no picture itself. `head` is how its text
/// begins.
pub fn of_kind(
    kind: Kind,
    name: &str,
    head: Option<&str>,
    (w, h): (usize, usize),
    unit: f32,
    side: Side,
    stuff: &Stuff,
) -> Face {
    let mut out = Image::new(w, h);
    if let Some(head) = head.filter(|_| kind.is_text()) {
        page(&mut out, kind, head, unit, side, stuff);
        return Face::new(out).from_top();
    }
    let text = match kind {
        Kind::Photo => include_str!("marks/photo.sign"),
        Kind::Film => include_str!("marks/film.sign"),
        Kind::Music => include_str!("marks/music.sign"),
        Kind::Pack => include_str!("marks/pack.sign"),
        Kind::Program => include_str!("marks/program.sign"),
        Kind::Link => include_str!("marks/link.sign"),
        Kind::Paper => include_str!("marks/paper.sign"),
        _ => include_str!("marks/other.sign"),
    };
    let Some(mark) = Mark::parse(text) else {
        return Face::new(out);
    };
    let whole = Place::new(0.0, 0.0, w as f32, h as f32);
    let high = mix(stuff.ground, mark.tone, 0.2);
    let low = mix(stuff.ground, mark.tone, 0.07);
    out.round(whole, 0.0, |t| (mix(high, low, t), 1.0));
    let (cx, tall) = match side {
        Side::Card => (w as f32 / 2.0, (h as f32 * 0.56).min(w as f32 * 0.42)),
        Side::Row => (34.0 * unit, (h as f32 * 0.8).min(40.0 * unit)),
    };
    out.glow(cx, h as f32 / 2.0, tall * 0.95, mark.tone, 0.16);
    let rest = vec![0.0; mark.parts()];
    mark.paint(
        &mut out,
        libm::roundf(cx - tall / 2.0),
        libm::roundf((h as f32 - tall) / 2.0),
        tall,
        &rest,
    );
    let end = kinds::ending(name);
    let roomy = side == Side::Row || w as f32 > 100.0 * unit;
    if roomy && !end.is_empty() && end.len() <= 5 {
        let ink = mix(high, stuff.ink, 0.72);
        let px = (15.0 * unit) as u16;
        let style = strong(VectorTextStyle::new(px, ink).face(VectorFace::Cantarell));
        let end = end.to_ascii_uppercase();
        let long = vector::measure(&end, style);
        let (x, middle) = match side {
            Side::Card => (
                w as i32 - long - (10.0 * unit) as i32,
                h as i32 - (13.0 * unit) as i32,
            ),
            Side::Row => ((cx + tall * 0.5 + 12.0 * unit) as i32, h as i32 / 2),
        };
        let top = middle - vector::cap_middle(style.face, px);
        vector::draw_text(&mut out.px, w, h, x, top, style, &end, long + 2);
    }
    let mut face = Face::new(out);
    face.focus = 0.5;
    face
}

const PAPER: Rgb = [0xEC, 0xEA, 0xE3];
const PAPER_INK: Rgb = [0x3A, 0x39, 0x33];
const NIGHT: Rgb = [0x1C, 0x1E, 0x26];
const NIGHT_INK: Rgb = [0xCF, 0xD3, 0xDF];

/// The beginning of a text as it stands: on a sheet that goes on below the
/// card, or over the whole band.
fn page(out: &mut Image, kind: Kind, head: &str, unit: f32, side: Side, stuff: &Stuff) {
    let (w, h) = (out.w as f32, out.h as f32);
    let (paper, ink) = if kind == Kind::Code {
        (NIGHT, NIGHT_INK)
    } else {
        (PAPER, PAPER_INK)
    };
    let whole = Place::new(0.0, 0.0, w, h);
    // On a large card the letters are larger too, most where it is wide.
    let unit = match side {
        Side::Card => {
            let most = 1.5 * (w / (300.0 * unit)).clamp(1.0, 1.2);
            unit * libm::sqrtf(h / (112.0 * unit)).clamp(1.0, most)
        }
        Side::Row => unit,
    };
    let (sheet, inside) = match side {
        Side::Card => {
            let ground = mix(stuff.ground, stuff.ink, 0.07);
            out.round(whole, 0.0, |_| (ground, 1.0));
            let wide = (w - 28.0 * unit).min(h * 1.5);
            let at = Place::new(
                libm::roundf((w - wide) / 2.0),
                libm::roundf(12.0 * unit),
                libm::roundf(wide),
                h,
            );
            out.shadow(at, 5.0 * unit, (0.0, 2.0 * unit), 9.0 * unit, 0.4);
            out.round(at, 5.0 * unit, |_| (paper, 1.0));
            (at, 11.0 * unit)
        }
        Side::Row => {
            out.round(whole, 0.0, |_| (paper, 1.0));
            (whole, 13.0 * unit)
        }
    };
    let px = (if side == Side::Card { 10.0 } else { 12.0 } * unit).max(8.0) as u16;
    let pitch = f32::from(px) * 1.16;
    let first = sheet.y + if side == Side::Card { 9.0 } else { 5.0 } * unit;
    let style = VectorTextStyle::new(px, ink).face(match kind {
        Kind::Text => VectorFace::Cantarell,
        _ => VectorFace::FiraMono,
    });
    if kind == Kind::Table {
        return table(out, head, sheet, first, pitch, style);
    }
    let room = (sheet.w - 2.0 * inside) as i32;
    let many = ((h - first) / pitch) as usize + 1;
    let head = head.trim_start_matches(['\n', '\r']);
    // Code stands as it is written. Other texts go on in the next line.
    let lines: Vec<Arc<str>> = if kind == Kind::Code {
        head.lines().take(many).map(Arc::from).collect()
    } else {
        broken(head, style, room, many)
    };
    for (at, line) in lines.iter().enumerate() {
        let y = (first + at as f32 * pitch) as i32;
        let x = (sheet.x + inside) as i32;
        if kind == Kind::Code {
            let mut pen = x;
            for (piece, color) in colored(line) {
                let style = VectorTextStyle { color, ..style };
                let left = x + room - pen;
                if left <= 0 {
                    break;
                }
                pen += vector::draw_text(&mut out.px, out.w, out.h, pen, y, style, &piece, left);
            }
        } else {
            let style = if at == 0 { strong(style) } else { style };
            vector::draw_text(&mut out.px, out.w, out.h, x, y, style, line, room);
        }
    }
}

/// A text that stands out, where its letters have the pixels for more ink.
fn strong(style: VectorTextStyle) -> VectorTextStyle {
    if style.px >= 17 {
        style.semibold()
    } else {
        style
    }
}

/// The first lines of a text, no wider than `room`. They break between words
/// where they can.
pub fn broken(text: &str, style: VectorTextStyle, room: i32, many: usize) -> Vec<Arc<str>> {
    let mut out = Vec::new();
    for line in text.lines() {
        if out.len() >= many {
            break;
        }
        let line = line.replace('\t', "    ");
        let (mut from, mut wide, mut word) = (0, 0, None);
        for (at, ch) in line.char_indices() {
            let step = vector::advance_q6(ch, style.face, style.px);
            if wide + step > room * 64 && at > from {
                let to = word.filter(|&word| word > from).unwrap_or(at);
                out.push(Arc::from(line[from..to].trim_end()));
                if out.len() >= many {
                    return out;
                }
                from = to;
                wide = line[from..at]
                    .chars()
                    .map(|ch| vector::advance_q6(ch, style.face, style.px))
                    .sum();
                word = None;
            }
            wide += step;
            if ch == ' ' {
                word = Some(at + 1);
            } else if !ch.is_ascii() {
                word = Some(at + ch.len_utf8());
            }
        }
        out.push(Arc::from(&line[from..]));
    }
    out
}

/// A line of code in pieces, each with its color.
pub fn colored(line: &str) -> Vec<(String, Rgb)> {
    const REMARK: Rgb = [0x7C, 0x82, 0x92];
    const WORDS: Rgb = [0xFF, 0xD0, 0x8A];
    const NUMBER: Rgb = [0xFF, 0x9A, 0xB8];
    const CALL: Rgb = [0x8F, 0xC0, 0xFF];
    let line = line.replace('\t', "    ");
    let bare = line.trim_start();
    if bare.starts_with('#') || bare.starts_with("//") {
        return vec![(line, REMARK)];
    }
    let mut out: Vec<(String, Rgb)> = Vec::new();
    let mut rest = line.as_str();
    while let Some(first) = rest.chars().next() {
        let run = |part: fn(char) -> bool| rest.find(|ch| !part(ch)).unwrap_or(rest.len());
        let (long, color) = if first == '"' || first == '\'' {
            let end = rest[1..].find(first).map_or(rest.len(), |end| end + 2);
            (end, WORDS)
        } else if first.is_ascii_digit() {
            (run(|ch| ch.is_ascii_alphanumeric() || ch == '.'), NUMBER)
        } else if first.is_alphanumeric() || first == '_' {
            let end = run(|ch| ch.is_alphanumeric() || ch == '_');
            let call = rest[end..].starts_with('(');
            (end, if call { CALL } else { NIGHT_INK })
        } else {
            (first.len_utf8(), mix(NIGHT, NIGHT_INK, 0.75))
        };
        out.push((rest[..long].into(), color));
        rest = &rest[long..];
    }
    out
}

/// The first rows of a table that is written as a text, in their cells. What
/// stands in quotes is one cell, whatever is in it.
pub fn rows(text: &str, many: usize) -> Vec<Vec<String>> {
    let by = if text.lines().next().is_some_and(|line| line.contains('\t')) {
        '\t'
    } else {
        ','
    };
    let row = |line: &str| {
        let (mut cells, mut cell, mut quoted) = (Vec::new(), String::new(), false);
        let mut rest = line.chars().peekable();
        while let Some(ch) = rest.next() {
            match ch {
                '"' if quoted && rest.peek() == Some(&'"') => cell.extend(rest.next()),
                '"' => quoted = !quoted,
                ch if ch == by && !quoted => {
                    cells.push(cell.trim().into());
                    cell.clear();
                }
                ch => cell.push(ch),
            }
        }
        cells.push(cell.trim().into());
        cells
    };
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    lines.take(many).map(row).collect()
}

/// How wide the columns of a table are: as wide as what stands in them, and
/// the widest less so when all together are wider than `room`.
pub fn columns(
    rows: &[Vec<String>],
    style: VectorTextStyle,
    pad: f32,
    least: f32,
    room: f32,
) -> Vec<f32> {
    let many = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut wide: Vec<f32> = (0..many)
        .map(|column| {
            let cells = rows.iter().filter_map(|row| row.get(column));
            let long = cells.map(|cell| vector::measure(cell, style)).max();
            (long.unwrap_or(0) as f32 + 2.0 * pad).max(least)
        })
        .collect();
    let mut left = room;
    let mut open: Vec<usize> = (0..many).collect();
    while !open.is_empty() {
        let share = (left / open.len() as f32).max(least);
        let before = open.len();
        open.retain(|&column| {
            let fits = wide[column] <= share;
            left -= if fits { wide[column] } else { 0.0 };
            !fits
        });
        if open.len() == before {
            for &column in &open {
                wide[column] = share;
            }
            break;
        }
    }
    wide
}

/// The first lines of a table, with its lines and its head.
fn table(out: &mut Image, head: &str, sheet: Place, top: f32, pitch: f32, style: VectorTextStyle) {
    let shown = ((out.h as f32 - top) / pitch) as usize + 1;
    let rows = rows(head, shown);
    let pad = pitch * 0.42;
    let columns = columns(&rows, style, pad, pitch * 2.2, f32::MAX);
    let high = Place::new(sheet.x, sheet.y, sheet.w, top + pitch - sheet.y);
    out.round(high, 0.0, |_| ([0x3F, 0x78, 0xD8], 0.16));
    let mut x = sheet.x;
    for (column, wide) in columns.into_iter().enumerate() {
        let wide = wide.min(sheet.w * 0.5);
        for (at, row) in rows.iter().enumerate() {
            let cell = row.get(column).map_or("", String::as_str);
            let style = if at == 0 { strong(style) } else { style };
            let y = (top + at as f32 * pitch) as i32;
            let room = (wide - 2.0 * pad).min(sheet.x + sheet.w - x - pad) as i32;
            let (w, h) = (out.w, out.h);
            vector::draw_text(&mut out.px, w, h, (x + pad) as i32, y, style, cell, room);
        }
        x += wide;
        if x >= sheet.x + sheet.w {
            break;
        }
        let line = Place::new(libm::roundf(x), sheet.y, 1.0, sheet.h);
        out.round(line, 0.0, |_| (PAPER_INK, 0.16));
    }
    for at in 1..=rows.len() {
        let y = libm::roundf(top + at as f32 * pitch - pitch * 0.04);
        let line = Place::new(sheet.x, y, sheet.w, 1.0);
        out.round(line, 0.0, |_| (PAPER_INK, 0.16));
    }
}

/// Plain paper, for what lies in a folder and has no picture.
pub fn sheet(stuff: &Stuff) -> Face {
    let mut out = Image::new(ACROSS * 4, DOWN * 4);
    out.px.fill(packed(mix(PAPER, stuff.ground, 0.12)));
    Face::new(out)
}

/// The band of a folder without a picture in it: its back and its glass,
/// and paper between them when it holds something.
pub fn empty_folder((w, h): (usize, usize), unit: f32, paper: bool, stuff: &Stuff) -> Face {
    let mut out = Image::new(w, h);
    let whole = Place::new(0.0, 0.0, w as f32, h as f32);
    let shade = mix(stuff.ground, stuff.back, 0.45);
    out.round(whole, 0.0, |t| (mix(shade, stuff.ground, t), 1.0));
    let tall = (h as f32 * 0.8).min(38.0 * unit);
    let size = (
        libm::roundf(tall * 1.32) as usize,
        libm::roundf(tall) as usize,
    );
    let at = Place::new(
        libm::roundf(12.0 * unit),
        libm::roundf((h as f32 - tall) / 2.0),
        size.0 as f32,
        size.1 as f32,
    );
    out.image(
        &back(size.0, size.1, unit, stuff),
        at.x as i32,
        at.y as i32,
        1.0,
    );
    let folder = Folder::new(at);
    let sheet = paper.then(|| sheet(stuff));
    if let Some(sheet) = &sheet {
        let (place, _, _) = folder.paper(0, 0.0);
        cover(&mut out, sheet, place, Shown::round(3.0 * folder.q));
    }
    let plate = glass(&folder, unit * 0.4, sheet.as_ref(), stuff);
    front(&mut out, &plate, &folder, unit * 0.4, 0.0, 1.0);
    let mut face = Face::new(out);
    face.focus = 0.5;
    face
}

/// An even line along the inside of a rounded rectangle's edge.
pub fn ring(out: &mut Image, at: Place, radius: f32, thick: f32, color: Rgb, strength: f32) {
    let outer = Round::new(at, radius);
    let inner = Round::new(at.grown(-thick), (radius - thick).max(0.0));
    let (x0, y0, x1, y1) = touched(out, at.grown(1.0));
    let ink = packed(color);
    let line =
        |x: f32, y: f32| ((outer.covers(x, y) - inner.covers(x, y)) * strength * 256.0) as u32;
    // Between the corners a row has one strength from end to end, and none
    // but for the first rows and the last.
    let deep = radius.max(thick) + 1.5;
    for y in y0..y1 {
        let fy = y as f32 + 0.5;
        let bends = fy < at.y + deep || fy > at.y + at.h - deep;
        let side = if bends { deep } else { thick + 1.5 };
        let from = past(at.x + side).clamp(x0, x1);
        let to = first_at(at.x + at.w - side).clamp(from, x1);
        let row = &mut out.px[y * out.w..][..x1];
        if bends {
            spread(&mut row[from..to], ink, line(at.x + at.w / 2.0, fy));
        }
        for x in (x0..from).chain(to..x1) {
            spread(&mut row[x..=x], ink, line(x as f32 + 0.5, fy));
        }
    }
}

/// Several pictures side by side with slanted ends: what lies in a folder,
/// in the band of its row.
pub fn several(faces: &[&Face], (w, h): (usize, usize), unit: f32, ground: Rgb) -> Face {
    let mut out = Image::new(w, h);
    out.px.fill(packed(ground));
    let share = w as f32 / faces.len().max(1) as f32;
    let lean = if faces.len() > 1 { 19.0 * unit } else { 0.0 };
    for (at, face) in faces.iter().enumerate() {
        if face.image.px.is_empty() {
            continue;
        }
        let place = Place::new(at as f32 * share - lean, 0.0, share + 2.0 * lean, h as f32);
        let (left, top, scale) = face.part(place.w, place.h, face.focus);
        for y in 0..h {
            let slant = lean * (1.0 - 2.0 * (y as f32 + 0.5) / h as f32);
            let from = if at == 0 {
                0.0
            } else {
                at as f32 * share + slant
            };
            let to = if at + 1 == faces.len() {
                w as f32
            } else {
                (at + 1) as f32 * share + slant - 3.0 * unit
            };
            for x in from.max(0.0) as usize..(libm::ceilf(to).max(0.0) as usize).min(w) {
                let fx = x as f32 + 0.5;
                let covers = (fx - from + 0.5).min(to - fx + 0.5).clamp(0.0, 1.0);
                let u = left + (fx - place.x) * scale - 0.5;
                let v = top + (y as f32 + 0.5) * scale - 0.5;
                lay(
                    &mut out.px[y * w + x],
                    sample(&face.image, u, v),
                    256,
                    covers,
                );
            }
        }
    }
    let mut face = Face::new(out);
    face.focus = 0.5;
    face
}

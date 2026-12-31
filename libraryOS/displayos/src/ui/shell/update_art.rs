//! The pictures of the shelf (`update_shelf.rs`), drawn in grains of light: a
//! grain for each place of the picture (`update_picture.rs`), the larger the
//! brighter it is there, so that one picture can turn into another, or light
//! up, grain by grain ([`Face`]).

use super::dots;
use super::layout::ShellRect;
use super::paint::{self, Rgb, Surface};
use super::update_picture::ShellPictureV1;

/// A picture as it shows: `light` 0 in the one color of what is not in use, 1
/// in its own colors.
#[derive(Clone, Copy)]
pub(super) struct Face<'a> {
    pub(super) picture: &'a ShellPictureV1,
    pub(super) light: f32,
}

/// How the grains go from one face to another.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Way {
    /// A front crosses from the left (positive) or from the right.
    Across(f32),
    /// Light rises from the foot.
    Rise,
}

pub(super) struct Show<'a> {
    pub(super) face: Face<'a>,
    /// The face before it, how the grains go over, and how far that has
    /// come, 0 to 1.
    pub(super) from: Option<(Face<'a>, Way, f32)>,
    /// Room of a grain.
    pub(super) pitch: f32,
    pub(super) strength: f32,
}

/// A grain: how large, 0 to 1, its color, and how much of it shows.
#[derive(Clone, Copy)]
struct Grain {
    size: f32,
    color: Rgb,
    show: f32,
}

impl Grain {
    const NONE: Self = Self {
        size: 0.0,
        color: [0; 3],
        show: 0.0,
    };

    fn of(surface: &Surface<'_>, face: Face<'_>, u: f32, v: f32, span: f32) -> Self {
        let [r, g, b, share] = face.picture.at(u, v, span);
        if share < 0.06 {
            return Self::NONE;
        }
        let high = r.max(g).max(b).max(1.0);
        let bright = (0.30 * r + 0.55 * g + 0.15 * b) / 255.0 * share;
        if bright < 0.018 {
            return Self::NONE;
        }
        let size = libm::powf(bright, 0.58).min(1.0);
        // The grain's size says how bright it is: its color can stay strong.
        let lift = (0.52 + 0.48 * size) * 255.0 / high;
        let own = [r, g, b].map(|part| (part * lift).min(255.0) as u8);
        let th = &surface.th;
        let tone = face.picture.tone();
        let (own, plain) = if th.dark() {
            let plain = paint::mix(th.ink_faint, tone, 0.30);
            (
                own,
                paint::mix(paint::mix(th.card, plain, 0.55), plain, size),
            )
        } else {
            // On paper what was light becomes ink: the whiter, the deeper.
            let low = r.min(g).min(b);
            let white = low / high;
            let deep = paint::mix(tone, th.ink, 0.80);
            let own = paint::mix(paint::mix(own, th.ink, 0.24), deep, white * white);
            let plain = paint::mix(th.ink_faint, tone, 0.22);
            let plain = paint::mix(th.card, plain, 0.45 + 0.4 * size + 0.15 * white);
            (own, plain)
        };
        Self {
            size: size * (0.86 + 0.14 * face.light),
            color: paint::mix(plain, own, face.light),
            show: 1.0,
        }
    }

    fn toward(self, next: Self, t: f32) -> Self {
        let color = match (self.show > 0.0, next.show > 0.0) {
            (true, true) => paint::mix(self.color, next.color, t),
            (true, false) => self.color,
            _ => next.color,
        };
        Self {
            size: dots::lerp(self.size, next.size, t),
            color,
            show: dots::lerp(self.show, next.show, t),
        }
    }
}

/// How wide the front of a change is, of the whole way.
const FRONT: f32 = 0.34;

/// Draws a picture as large as `r` holds. Gives the place it takes.
pub(super) fn draw(surface: &mut Surface<'_>, r: ShellRect, show: &Show<'_>) -> ShellRect {
    let whole = place(r, show.face.picture);
    let pitch = show.pitch.max(1.5);
    // Rows half a grain apart from their neighbours, as in a honeycomb.
    let down = pitch * 0.866;
    // Both pictures lie on the one field of grains, which has room for each.
    let before = show.from.map(|(face, ..)| place(r, face.picture));
    let field = before.map_or(whole, |other| around(whole, other));
    let (mid_x, mid_y) = (
        field.x as f32 + field.w as f32 / 2.0,
        field.y as f32 + field.h as f32 / 2.0,
    );
    let half_cols = libm::ceilf(field.w as f32 / 2.0 / pitch) as i32 + 1;
    let half_rows = libm::ceilf(field.h as f32 / 2.0 / down) as i32 + 1;
    let hot = surface.th.hot();
    let spot = |face: Face<'_>, over: ShellRect, x: f32, y: f32, surface: &Surface<'_>| {
        let u = (x - over.x as f32) / over.w.max(1) as f32;
        let v = (y - over.y as f32) / over.h.max(1) as f32;
        if (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v) {
            Grain::of(surface, face, u, v, pitch / over.w.max(1) as f32)
        } else {
            Grain::NONE
        }
    };
    for row in -half_rows..=half_rows {
        let y = mid_y + row as f32 * down;
        let shift = if row.rem_euclid(2) == 1 { 0.5 } else { 0.0 };
        for col in -half_cols..=half_cols {
            let x = mid_x + (col as f32 + shift) * pitch;
            let mut grain = spot(show.face, whole, x, y, surface);
            let (mut fly, mut spark) = (0.0, 0.0);
            if let (Some((face, way, t)), Some(before)) = (show.from, before) {
                let old = spot(face, before, x, y, surface);
                let chance = dots::hash(col, row);
                let far = match way {
                    Way::Across(side) => {
                        let u = (x - field.x as f32) / field.w.max(1) as f32;
                        (if side < 0.0 { 1.0 - u } else { u }) * 0.8 + chance * 0.2
                    }
                    Way::Rise => {
                        let v = (y - field.y as f32) / field.h.max(1) as f32;
                        (1.0 - v) * 0.86 + chance * 0.14
                    }
                };
                let own = dots::clamp01((t * (1.0 + FRONT) - far) / FRONT);
                grain = old.toward(grain, dots::in_out(own));
                // At the front a grain leaves its place for a moment.
                let front = 1.0 - (own * 2.0 - 1.0) * (own * 2.0 - 1.0);
                fly = front * (0.35 + chance);
                spark = front * if way == Way::Rise { 0.85 } else { 0.45 };
            }
            if grain.show <= 0.02 {
                continue;
            }
            let mut size = grain.size;
            let mut color = grain.color;
            if spark > 0.0 {
                color = paint::mix(color, hot, spark);
                size += spark * 0.16;
            }
            let lift = match show.from {
                Some((_, Way::Rise, _)) => -fly * pitch * 4.2,
                Some((_, Way::Across(_), _)) => -fly * pitch * 1.4,
                None => 0.0,
            };
            let radius = pitch * (0.10 + 0.40 * size.min(1.15));
            let alpha = (grain.show * show.strength).clamp(0.0, 1.0);
            paint::fill_circle(surface, x, y + lift, radius, color, (alpha * 255.0) as u8);
        }
    }
    whole
}

/// The largest place of a picture's shape in the middle of `r`.
pub(super) fn place(r: ShellRect, picture: &ShellPictureV1) -> ShellRect {
    let shape = picture.shape();
    let w = (r.w as f32).min(r.h as f32 / shape);
    let (w, h) = (w as i32, (w * shape) as i32);
    ShellRect {
        x: r.x + (r.w - w) / 2,
        y: r.y + (r.h - h) / 2,
        w,
        h,
    }
}

fn around(a: ShellRect, b: ShellRect) -> ShellRect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    ShellRect {
        x,
        y,
        w: a.right().max(b.right()) - x,
        h: a.bottom().max(b.bottom()) - y,
    }
}

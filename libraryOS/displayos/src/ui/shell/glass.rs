//! The sheet that what lies over the windows stands on: a menu, the search,
//! a card of the bar, the list of the windows. All of them share its ground,
//! its fine edge and the shadow around it.
//!
//! A `Glass` is drawn once, as small as its corners and its shadow allow, and
//! laid down at any size from there: the corners stay as they are and what
//! lies between them repeats. So a sheet may change its size at every step.

use super::carry::ShellCarryImageV1;
use super::layout::ShellRect;
use super::pixels::{Image, Place, Rgb, Round};
use super::theme::ShellThemeV1;

/// The ground of a sheet and what lies on it, in a look.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Look {
    pub ground: Rgb,
    pub edge: Rgb,
    pub edge_alpha: u8,
    /// How strong the wash behind a chosen entry is, in the edge's color.
    pub wash: u8,
    /// What cannot be taken back.
    pub grave: Rgb,
    /// How strong the shadow around it is.
    pub shadow: f32,
}

impl Look {
    pub fn of(th: &ShellThemeV1) -> Self {
        let dark = th.ground.iter().map(|part| u32::from(*part)).sum::<u32>() < 384;
        let (edge_alpha, wash) = if th.outlined() { (150, 60) } else { (24, 24) };
        if dark {
            Self {
                ground: if th.outlined() { th.card } else { [23, 23, 26] },
                edge: [255; 3],
                edge_alpha,
                wash,
                grave: [0xFF, 0x8A, 0x80],
                shadow: 0.62,
            }
        } else {
            Self {
                ground: th.card,
                edge: [20, 20, 28],
                edge_alpha,
                wash: wash * 2 / 3,
                grave: [0xBE, 0x2C, 0x22],
                shadow: 0.24,
            }
        }
    }
}

/// How a sheet stands over what is under it, in units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stand {
    pub radius: i32,
    /// How far down its shadow falls, and how soft it is.
    pub fall: i32,
    pub soft: i32,
}

impl Stand {
    /// The search and the list of windows.
    pub const HIGH: Self = Self {
        radius: 18,
        fall: 18,
        soft: 40,
    };
    /// A card at the bar.
    pub const NEAR: Self = Self {
        radius: 16,
        fall: 12,
        soft: 28,
    };

    /// The room its shadow takes beside, above and below it.
    pub const fn room(self) -> (i32, i32, i32) {
        (self.soft, self.soft - self.fall, self.soft + self.fall)
    }
}

/// See the module.
#[derive(Clone, Debug, PartialEq)]
pub struct Glass {
    look: Look,
    stand: Stand,
    /// Pixels to a unit, in hundredths: what it was drawn for.
    scale: i32,
    small: Image,
    /// From an end of `small` to where its middle begins.
    cap: usize,
    /// Pixels of the edge around the ground.
    edge: usize,
    /// Its margins in pixels: beside it, above it, below it.
    room: (usize, usize, usize),
}

impl Glass {
    pub(super) fn new(look: Look, stand: Stand) -> Self {
        let px = |units: i32| super::scale::to_px(units).max(0);
        let (side, above, below) = stand.room();
        let room = (px(side) as usize, px(above) as usize, px(below) as usize);
        let radius = px(stand.radius) as f32;
        // Past its corners, and those of the shadow below them, all is even.
        let run = px(stand.radius + stand.fall) as usize + 1;
        let own = run * 2 + 1;
        let mut small = Image::new(own + room.0 * 2, own + room.1 + room.2);
        let at = Place::new(room.0 as f32, room.1 as f32, own as f32, own as f32);
        small.shadow(
            at,
            radius,
            (0.0, px(stand.fall) as f32),
            px(stand.soft) as f32,
            look.shadow,
        );
        small.round(at, radius, |_| (look.ground, 1.0));
        let edge = px(1).max(1) as usize;
        small.outline(
            at,
            radius,
            edge as f32,
            look.edge,
            f32::from(look.edge_alpha) / 255.0,
        );
        Self {
            look,
            stand,
            scale: px(100),
            small,
            cap: run,
            edge,
            room,
        }
    }

    /// Whether it still is what a sheet of this look stands on.
    pub(super) fn suits(&self, look: Look, stand: Stand) -> bool {
        self.look == look && self.stand == stand && self.scale == super::scale::to_px(100)
    }

    /// Its margins in pixels: beside it, above it, below it.
    pub fn room(&self) -> (i32, i32, i32) {
        let (side, above, below) = self.room;
        (side as i32, above as i32, below as i32)
    }

    /// A sheet of `w` x `h` pixels with its shadow, and `content` on it:
    /// opaque rows of the same size, whose ground is the look's.
    pub fn sheet(&self, w: usize, h: usize, content: &Image, out: &mut Image) {
        let (side, above, below) = self.room;
        out.w = w + side * 2;
        out.h = h + above + below;
        out.px.clear();
        out.px.reserve(out.w * out.h);
        // As much of each end as there is room for; the middle between.
        let ends = |long: usize| (long.div_ceil(2).min(self.cap), (long / 2).min(self.cap));
        let (left, right) = ends(w);
        let (top, foot) = ends(h);
        let round = Round::new(
            Place::new(0.0, 0.0, w as f32, h as f32).grown(-(self.edge as f32)),
            (super::scale::to_px(self.stand.radius) - self.edge as i32).max(0) as f32,
        );
        // Rows of the content that a corner cuts into.
        let corner = super::scale::to_px(self.stand.radius).max(0) as usize + 1;
        for y in 0..out.h {
            let from = if y < above + top {
                y
            } else if y >= above + h - foot {
                self.small.h - (out.h - y)
            } else {
                above + self.cap
            };
            let row = &self.small.px[from * self.small.w..(from + 1) * self.small.w];
            let start = out.px.len();
            out.px.extend_from_slice(&row[..side + left]);
            out.px
                .resize(start + side + w - right, row[side + self.cap]);
            out.px.extend_from_slice(&row[row.len() - side - right..]);
            let Some(own) = y.checked_sub(above).filter(|own| *own < h) else {
                continue;
            };
            let Some(words) = content
                .px
                .get(own * content.w..own * content.w + w.min(content.w))
            else {
                continue;
            };
            let line = &mut out.px[start + side..start + side + w];
            if own >= corner && own + corner < h {
                let inside = self.edge..w - self.edge.min(w);
                if let Some(words) = words.get(inside.clone()) {
                    line[inside].copy_from_slice(words);
                }
                continue;
            }
            for (x, (px, word)) in line.iter_mut().zip(words).enumerate() {
                let covered = round.covers(x as f32 + 0.5, own as f32 + 0.5);
                *px = over(*px, *word, (covered * 256.0) as u32);
            }
        }
    }
}

/// One step of a sheet on its way.
pub struct Step<'a> {
    /// Its size, in pixels.
    pub w: usize,
    pub h: usize,
    /// What stands on it: each a content, how far beside the middle it is,
    /// in pixels, and how much of it is to be seen, of 256.
    pub shown: [Option<(&'a Image, i32, u32)>; 2],
}

/// Draws the sheet of `step` in `out`, by way of `stage`.
pub(super) fn laid(glass: &Glass, look: Look, stage: &mut Image, step: &Step<'_>, out: &mut Image) {
    staged(look, stage, step);
    glass.sheet(step.w, step.h, stage, out);
}

/// What stands on the sheet of `step`, on its ground.
pub(super) fn staged(look: Look, stage: &mut Image, step: &Step<'_>) {
    let [r, g, b] = look.ground;
    let ground = 0xFF00_0000 | u32::from(r) << 16 | u32::from(g) << 8 | u32::from(b);
    stage.w = step.w;
    stage.h = step.h;
    stage.px.clear();
    stage.px.resize(step.w * step.h, ground);
    for (content, beside, share) in step.shown.into_iter().flatten() {
        let share = share.min(256);
        if share == 0 {
            continue;
        }
        let from = (step.w as i32 - content.w as i32) / 2 + beside;
        let (left, skip) = (from.max(0) as usize, (-from).max(0) as usize);
        let wide = content
            .w
            .saturating_sub(skip)
            .min(step.w.saturating_sub(left));
        if wide == 0 {
            continue;
        }
        for y in 0..step.h.min(content.h) {
            let own = &content.px[y * content.w + skip..][..wide];
            let line = &mut stage.px[y * step.w + left..][..wide];
            if share == 256 {
                line.copy_from_slice(own);
                continue;
            }
            for (px, own) in line.iter_mut().zip(own) {
                // Both are opaque: what one gives up the other takes.
                *px = 0xFF00_0000 | (thinner(*own, share) + thinner(*px, 256 - share));
            }
        }
    }
}

/// Lays `top` over `on` with its corner at (`x`, `y`), `share` of 256
/// strong; what falls beside `on` is not there.
pub(super) fn lay(on: &mut Image, top: &Image, (x, y): (i32, i32), share: u32) {
    let (left, skip) = (x.max(0) as usize, (-x).max(0) as usize);
    let wide = top.w.saturating_sub(skip).min(on.w.saturating_sub(left));
    if wide == 0 {
        return;
    }
    for own in 0..top.h {
        let Some(row) = usize::try_from(y + own as i32)
            .ok()
            .filter(|row| *row < on.h)
        else {
            continue;
        };
        let from = &top.px[own * top.w + skip..][..wide];
        let line = &mut on.px[row * on.w + left..][..wide];
        for (px, top) in line.iter_mut().zip(from) {
            *px = over(*px, *top, share);
        }
    }
}

/// `top` over `under`, `share` of 256 strong. Both premultiplied.
#[inline]
fn over(under: u32, top: u32, share: u32) -> u32 {
    let share = share.min(256);
    if share == 0 {
        return under;
    }
    let top = thinner(top, share);
    let left = 256 - ((top >> 24) + (top >> 31));
    top + thinner(under, left)
}

/// `share` of 256 of a premultiplied pixel.
#[inline]
pub fn thinner(px: u32, share: u32) -> u32 {
    let two = |v: u32| ((v & 0x00FF_00FF) * share >> 8) & 0x00FF_00FF;
    two(px) | two(px >> 8) << 8
}

/// An image as the compositor takes it.
pub(super) fn piece(image: Image) -> ShellCarryImageV1 {
    let (w, h) = (image.w as i32, image.h as i32);
    ShellCarryImageV1 {
        w,
        h,
        pw: w,
        ph: h,
        border: 0,
        px: image.px,
    }
}

/// `r` with its corner at the origin.
pub(super) fn at_origin(r: ShellRect) -> ShellRect {
    ShellRect { x: 0, y: 0, ..r }
}

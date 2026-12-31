//! What is open, as a sheet of what each window shows: its picture, its sign
//! and its name. Alt+Tab passes over it, and a person can open it and stay.
//!
//! This is the part that knows no system: how large the pictures are and
//! where they stand, what lies under a point, and how it is drawn. The
//! running system's part is `ui::shell_overview`.

use super::alloc::{sync::Arc, vec};
use super::app_dock::{self, ShellDockFaceV1};
use super::format;
use super::glass::{Glass, Look, Stand};
use super::layout::ShellRect;
use super::paint::{self, Surface};
use super::pixels::{Image, Place};
use super::scale::to_px;
use super::theme::ShellThemeV1;
use super::widgets::{self, Icon};

/// Around everything on the sheet, between two of what it shows, and around
/// each picture; the line with a sign and a name under it.
const SHEET_PAD: i32 = 14;
const GAP: i32 = 4;
const PAD: i32 = 10;
const NAME_H: i32 = 38;
const SIGN: i32 = 22;
/// The line above and the one below, on a sheet that stays.
const HEAD_H: i32 = 50;
const FOOT_H: i32 = 40;
/// How round a picture is, and what lies behind it.
const PICTURE_R: i32 = 9;
const CELL_R: i32 = 15;
/// The mark that closes a window, at the corner of its picture.
const CLOSE: i32 = 22;
/// The width of an empty sheet.
const EMPTY_W: i32 = 420;

/// One of what is open.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellViewedV1 {
    /// The window; `None` for the page the work area shows.
    pub window: Option<u16>,
    pub title: &'static str,
    /// It was put away.
    pub away: bool,
    pub sign: Option<Arc<ShellDockFaceV1>>,
    /// What it shows, no larger than `ShellOverviewV1::picture`.
    pub picture: Option<Arc<Image>>,
}

/// What of the sheet lies under a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellOverviewHitV1 {
    /// One of what it shows, by its place.
    One(usize),
    /// The mark that closes that one.
    Close(usize),
    Sheet,
}

/// How the sheet is laid out for a number of windows; in units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellOverviewV1 {
    /// Where it lies on the screen.
    pub place: ShellRect,
    /// It stays until something is chosen, with a line above and below.
    pub stays: bool,
    count: usize,
    cols: usize,
    /// The room of one picture.
    picture: (i32, i32),
}

impl ShellOverviewV1 {
    /// For `count` windows in the middle of `area`: the part of the screen
    /// that no bar and no dock takes, in units.
    pub fn of(count: usize, area: ShellRect, stays: bool) -> Self {
        let frame = if stays {
            HEAD_H + FOOT_H
        } else {
            SHEET_PAD * 2
        };
        // As large as they can be with all of them in view, up to a size at
        // which each is easily read.
        let (room, most) = if stays {
            ((area.w * 19 / 20, area.h * 9 / 10), 300)
        } else {
            ((area.w * 19 / 20, area.h * 7 / 10), 210)
        };
        let tries = || 1..=count.clamp(1, 8);
        let fits = |cols: usize| {
            let rows = count.div_ceil(cols).max(1) as i32;
            let n = cols as i32;
            let w = (room.0 - SHEET_PAD * 2 - GAP * (n - 1)) / n - PAD * 2;
            let h = (room.1 - frame - GAP * (rows - 1)) / rows - PAD - NAME_H;
            w.min(h * 16 / 10).min(most)
        };
        let best = tries().map(fits).max().unwrap_or(0);
        // Of the ways that are nearly as good, the one with the fewest rows,
        // and the last of them as full as it can be.
        let cols = tries()
            .filter(|cols| fits(*cols) * 10 >= best * 9)
            .min_by_key(|cols| {
                let rows = count.div_ceil(*cols);
                (rows, rows * cols - count)
            })
            .unwrap_or(1);
        let width = fits(cols).max(64);
        let picture = (width, width * 10 / 16);
        let rows = count.div_ceil(cols).max(1) as i32;
        let cell = Self::cell_size(picture);
        let (w, h) = if count == 0 {
            (EMPTY_W, HEAD_H + FOOT_H + 96)
        } else {
            (
                SHEET_PAD * 2 + cell.0 * cols as i32 + GAP * (cols as i32 - 1),
                frame + cell.1 * rows + GAP * (rows - 1),
            )
        };
        Self {
            place: ShellRect {
                x: area.x + (area.w - w) / 2,
                y: area.y + (area.h - h) / 2,
                w,
                h,
            },
            stays,
            count,
            cols,
            picture,
        }
    }

    const fn cell_size(picture: (i32, i32)) -> (i32, i32) {
        (picture.0 + PAD * 2, picture.1 + PAD + NAME_H)
    }

    /// The most pixels a picture is shown with.
    pub fn picture(&self) -> (usize, usize) {
        let px = |units: i32| to_px(units).max(1) as usize;
        (px(self.picture.0), px(self.picture.1))
    }

    /// The place of one, on the sheet.
    fn cell(&self, at: usize) -> ShellRect {
        let (w, h) = Self::cell_size(self.picture);
        let (col, row) = (at % self.cols, at / self.cols);
        // A last row that is not full stands in the middle.
        let in_row = (self.count - row * self.cols).min(self.cols) as i32;
        let long = w * in_row + GAP * (in_row - 1);
        let top = if self.stays { HEAD_H } else { SHEET_PAD };
        ShellRect {
            x: (self.place.w - long) / 2 + col as i32 * (w + GAP),
            y: top + row as i32 * (h + GAP),
            w,
            h,
        }
    }

    /// The room of its picture.
    fn seat(&self, at: usize) -> ShellRect {
        let cell = self.cell(at);
        ShellRect {
            x: cell.x + PAD,
            y: cell.y + PAD,
            w: self.picture.0,
            h: self.picture.1,
        }
    }

    fn close_rect(&self, at: usize) -> ShellRect {
        let seat = self.seat(at);
        ShellRect {
            x: seat.right() - CLOSE - 6,
            y: seat.y + 6,
            w: CLOSE,
            h: CLOSE,
        }
    }

    /// What lies at a place of the screen, in units; `None` beside the sheet.
    pub fn hit(&self, x: i32, y: i32) -> Option<ShellOverviewHitV1> {
        if !self.place.contains(x, y) {
            return None;
        }
        let (x, y) = (x - self.place.x, y - self.place.y);
        let one = (0..self.count).find(|at| self.cell(*at).contains(x, y));
        Some(match one {
            Some(at) if self.stays && self.close_rect(at).contains(x, y) => {
                ShellOverviewHitV1::Close(at)
            }
            Some(at) => ShellOverviewHitV1::One(at),
            None => ShellOverviewHitV1::Sheet,
        })
    }

    /// The one that is chosen after `by` steps along and `down` rows down.
    pub fn stepped(&self, from: usize, by: i32, down: i32) -> usize {
        if self.count == 0 {
            return 0;
        }
        let last = self.count as i32 - 1;
        let from = from as i32;
        if down != 0 {
            let to = from + down * self.cols as i32;
            // Below a row that is not full lies its last one.
            let row = (self.count.div_ceil(self.cols) as i32 - 1) * self.cols as i32;
            return if (0..=last).contains(&to) {
                to as usize
            } else if to > last && from < row {
                last as usize
            } else {
                from as usize
            };
        }
        (from + by).rem_euclid(last + 1) as usize
    }
}

/// What the person is at, on the sheet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellOverviewAtV1 {
    pub chosen: usize,
    pub hover: Option<ShellOverviewHitV1>,
    /// The button is down on what it is over.
    pub held: bool,
}

/// The sheet with its shadow into `out`, and where that goes on the screen,
/// in pixels. `glass` keeps what it stands on for the next time.
pub fn shell_overview_image(
    th: ShellThemeV1,
    accent: super::pixels::Rgb,
    layout: &ShellOverviewV1,
    viewed: &[ShellViewedV1],
    at: ShellOverviewAtV1,
    glass: &mut Option<Glass>,
    out: &mut Image,
) -> Option<(i32, i32)> {
    let look = Look::of(&th);
    if !glass
        .as_ref()
        .is_some_and(|glass| glass.suits(look, Stand::HIGH))
    {
        *glass = Some(Glass::new(look, Stand::HIGH));
    }
    let glass = glass.as_ref()?;
    let place = layout.place;
    let (w, h) = (
        to_px(place.w).max(1) as usize,
        to_px(place.h).max(1) as usize,
    );
    let [r, g, b] = look.ground.map(u32::from);
    let mut own = Image {
        w,
        h,
        px: vec![0xFF00_0000 | r << 16 | g << 8 | b; w * h],
    };
    {
        let mut surface = Surface::sized(&mut own.px, (place.w, place.h), (w, h), th)?;
        words(&mut surface, layout, viewed, at, look);
    }
    for (slot, one) in viewed.iter().enumerate().take(layout.count) {
        picture(&mut own, layout, slot, one, at, look, accent, th.outlined());
    }
    glass.sheet(w, h, &own, out);
    let (side, above, _) = glass.room();
    Some((to_px(place.x) - side, to_px(place.y) - above))
}

/// All that is words, and what lies behind the pictures.
fn words(
    surface: &mut Surface<'_>,
    layout: &ShellOverviewV1,
    viewed: &[ShellViewedV1],
    at: ShellOverviewAtV1,
    look: Look,
) {
    let th = surface.th;
    let (w, h) = (layout.place.w, layout.place.h);
    if layout.stays {
        let cy = HEAD_H / 2 + 2;
        let _ = paint::text(
            surface,
            SHEET_PAD + PAD,
            th.text_top(cy, 15),
            th.text(15, th.ink).semibold(),
            "開いている窓",
            w / 2,
        );
        if layout.count > 0 {
            let _ = paint::text_right(
                surface,
                w - SHEET_PAD - PAD,
                th.text_top(cy, 12),
                th.text(12, th.ink_faint),
                format::text(format_args!("{} つ", layout.count)).as_str(),
                120,
            );
        }
        let cy = h - FOOT_H / 2 - 2;
        let mut x = SHEET_PAD + PAD;
        const BETWEEN: i32 = 18;
        let small = th.text(12, th.ink_faint);
        let mut hints: heapless::Vec<(&str, &str), 4> = heapless::Vec::new();
        if layout.count > 1 {
            let _ = hints.push(("←→", "選ぶ"));
        }
        if layout.count > 0 {
            let _ = hints.push(("Enter", "開く"));
            let _ = hints.push(("Delete", "閉じる"));
        }
        let _ = hints.push(("Esc", "もどる"));
        // A sheet of few windows is narrow: what a mark on the picture does
        // as well goes first, then how one is chosen.
        let wide = |surface: &Surface<'_>, (key, what): (&str, &str)| {
            widgets::key_cap_width(surface, key) + 7 + paint::measure(what, small)
        };
        for spare in ["Delete", "←→", "Enter"] {
            let all: i32 = hints.iter().map(|hint| wide(surface, *hint)).sum();
            if x + all + BETWEEN * (hints.len() as i32 - 1) <= w - SHEET_PAD - PAD {
                break;
            }
            hints.retain(|(key, _)| *key != spare);
        }
        for (key, what) in &hints {
            let cap = widgets::key_cap_width(surface, key);
            widgets::key_cap(surface, x + cap, cy, key);
            x += cap + 7;
            x += paint::text(surface, x, th.text_top(cy, 12), small, what, w - x) + BETWEEN;
        }
    }
    if layout.count == 0 {
        let _ = paint::text(
            surface,
            SHEET_PAD + PAD,
            th.text_top(HEAD_H + 34, 14),
            th.text(14, th.ink_soft),
            "いまは何も開いていません。",
            w - (SHEET_PAD + PAD) * 2,
        );
        let _ = paint::text(
            surface,
            SHEET_PAD + PAD,
            th.text_top(HEAD_H + 60, 13),
            th.text(13, th.ink_faint),
            "ドックか検索から開くと、ここに並びます。",
            w - (SHEET_PAD + PAD) * 2,
        );
        return;
    }
    for (slot, one) in viewed.iter().enumerate().take(layout.count) {
        let cell = layout.cell(slot);
        let chosen = slot == at.chosen;
        let over = matches!(
            at.hover,
            Some(ShellOverviewHitV1::One(on) | ShellOverviewHitV1::Close(on)) if on == slot
        );
        if chosen || over {
            let wash = if chosen { look.wash } else { look.wash / 2 };
            paint::fill_round_rect(surface, cell, CELL_R, look.edge, wash);
        }
        let cy = cell.bottom() - NAME_H / 2;
        let x = cell.x + PAD + if one.sign.is_some() { SIGN + 9 } else { 2 };
        let mut right = cell.right() - PAD - 2;
        if one.away {
            right -= paint::text_right(
                surface,
                right,
                th.text_top(cy, 11),
                th.text(11, th.ink_faint),
                "しまってある",
                80,
            ) + 8;
        }
        let ink = if chosen { th.ink } else { th.ink_soft };
        let _ = paint::text(
            surface,
            x,
            th.text_top(cy, 13),
            th.text(13, ink),
            one.title,
            right - x,
        );
        if one.picture.is_none() {
            // Nothing of it can be read: its sign stands for it.
            paint::fill_round_rect(
                surface,
                layout.seat(slot),
                PICTURE_R,
                look.edge,
                look.edge_alpha.min(40) / 3,
            );
            if one.sign.is_none() {
                let seat = layout.seat(slot);
                let (x, y) = (seat.x + seat.w / 2, seat.y + seat.h / 2);
                widgets::icon(surface, Icon::Windows, x, y, th.ink_soft);
            }
        }
    }
}

/// One picture, the signs of it, and the mark that closes it.
#[allow(clippy::too_many_arguments)]
fn picture(
    out: &mut Image,
    layout: &ShellOverviewV1,
    slot: usize,
    one: &ShellViewedV1,
    at: ShellOverviewAtV1,
    look: Look,
    accent: super::pixels::Rgb,
    contrast: bool,
) {
    let place = |r: ShellRect| {
        let px = |units: i32| to_px(units) as f32;
        Place::new(px(r.x), px(r.y), px(r.w), px(r.h))
    };
    let unit = to_px(100) as f32 / 100.0;
    let seat = place(layout.seat(slot));
    let radius = PICTURE_R as f32 * unit;
    let shown = match &one.picture {
        Some(picture) => {
            // As it is, or smaller by one share on both sides.
            let share = (seat.w / picture.w.max(1) as f32)
                .min(seat.h / picture.h.max(1) as f32)
                .min(1.0);
            let whole = |v: f32| libm::roundf(v);
            let (w, h) = (
                whole(picture.w as f32 * share),
                whole(picture.h as f32 * share),
            );
            let own = Place::new(
                whole(seat.x + (seat.w - w) / 2.0),
                whole(seat.y + (seat.h - h) / 2.0),
                w,
                h,
            );
            let radius = radius.min(w / 4.0).min(h / 4.0);
            out.shadow(
                own,
                radius,
                (0.0, 4.0 * unit),
                10.0 * unit,
                look.shadow * 0.7,
            );
            if one.away {
                let mut faint = Image::new(picture.w, picture.h);
                faint.image(picture, 0, 0, 0.5);
                out.image_round(&faint, own, radius);
            } else {
                out.image_round(picture, own, radius);
            }
            (own, radius)
        }
        None => {
            if let Some(sign) = &one.sign {
                let side = (52.0 * unit).min(seat.h * 0.6);
                let at = Place::new(
                    seat.x + (seat.w - side) / 2.0,
                    seat.y + (seat.h - side) / 2.0,
                    side,
                    side,
                );
                app_dock::paint_sign(out, sign, at, contrast);
            }
            (seat, radius)
        }
    };
    let (own, radius) = shown;
    let edge = f32::from(look.edge_alpha) / 255.0;
    out.outline(own, radius, unit.max(1.0), look.edge, edge.max(0.12));
    if slot == at.chosen {
        let ring = own.grown(3.0 * unit);
        out.outline(ring, radius + 3.0 * unit, 2.0 * unit, accent, 1.0);
    }
    if let Some(sign) = &one.sign {
        let cell = layout.cell(slot);
        let sign_at = place(ShellRect {
            x: cell.x + PAD,
            y: cell.bottom() - NAME_H / 2 - SIGN / 2,
            w: SIGN,
            h: SIGN,
        });
        app_dock::paint_sign(out, sign, sign_at, contrast);
    }
    let on_close = at.hover == Some(ShellOverviewHitV1::Close(slot));
    let over = on_close || at.hover == Some(ShellOverviewHitV1::One(slot));
    if layout.stays && over && one.window.is_some() {
        let r = place(layout.close_rect(slot));
        let (cx, cy, half) = (r.x + r.w / 2.0, r.y + r.h / 2.0, r.w / 2.0);
        let ground = if on_close { look.grave } else { look.ground };
        let ink = if on_close { [20, 12, 12] } else { look.edge };
        let strength = if at.held && on_close { 0.8 } else { 1.0 };
        out.shadow(r, half, (0.0, 2.0 * unit), 6.0 * unit, look.shadow * 0.6);
        out.disc(cx, cy, half, ground, strength);
        out.outline(r, half, unit.max(1.0), look.edge, edge.max(0.12));
        let arm = 3.6 * unit;
        for side in [-1.0f32, 1.0] {
            stroke(
                out,
                (cx - arm, cy - arm * side),
                (cx + arm, cy + arm * side),
                1.6 * unit,
                ink,
            );
        }
    }
}

/// A line with round ends.
fn stroke(out: &mut Image, from: (f32, f32), to: (f32, f32), thick: f32, ink: super::pixels::Rgb) {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let long = libm::sqrtf(dx * dx + dy * dy).max(0.001);
    let half = thick / 2.0;
    let lo = |a: f32, b: f32| libm::floorf(a.min(b) - half - 1.0).max(0.0) as usize;
    let hi = |a: f32, b: f32, most: usize| {
        (libm::ceilf(a.max(b) + half + 1.0).max(0.0) as usize).min(most)
    };
    for y in lo(from.1, to.1)..hi(from.1, to.1, out.h) {
        for x in lo(from.0, to.0)..hi(from.0, to.0, out.w) {
            let (px, py) = (x as f32 + 0.5 - from.0, y as f32 + 0.5 - from.1);
            let along = ((px * dx + py * dy) / long).clamp(0.0, long);
            let (qx, qy) = (px - dx / long * along, py - dy / long * along);
            let away = libm::sqrtf(qx * qx + qy * qy) - half;
            let covers = (0.5 - away).clamp(0.0, 1.0);
            if covers > 0.0 {
                out.lay(y * out.w + x, ink, covers);
            }
        }
    }
}

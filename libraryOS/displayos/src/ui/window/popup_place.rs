//! Where a client's popup goes (`xdg_positioner`): at an anchor on its
//! parent, toward a side, flipped, slid or cut where the screen ends. Pure,
//! so host tests include it by path.

use super::geometry::Rect;

const ADJUST_SLIDE_X: u32 = 1;
const ADJUST_SLIDE_Y: u32 = 2;
const ADJUST_FLIP_X: u32 = 4;
const ADJUST_FLIP_Y: u32 = 8;
const ADJUST_RESIZE_X: u32 = 16;
const ADJUST_RESIZE_Y: u32 = 32;

/// The rules a client gives for one popup. Coordinates count from the top
/// left of the parent's window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Positioner {
    pub size: (i32, i32),
    pub anchor_rect: Rect0,
    pub anchor: u32,
    pub gravity: u32,
    pub adjust: u32,
    pub offset: (i32, i32),
}

/// A rectangle that is empty until it is given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect0 {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The side of an edge or a corner of the protocol: left or up is -1, right
/// or down 1, the middle 0.
fn sides(edge: u32) -> (i32, i32) {
    match edge {
        1 => (0, -1),
        2 => (0, 1),
        3 => (-1, 0),
        4 => (1, 0),
        5 => (-1, -1),
        6 => (-1, 1),
        7 => (1, -1),
        8 => (1, 1),
        _ => (0, 0),
    }
}

struct Axis {
    start: i32,
    len: i32,
    anchor: i32,
    gravity: i32,
    offset: i32,
    size: i32,
    flip: bool,
    slide: bool,
    resize: bool,
    lo: i32,
    hi: i32,
}

impl Axis {
    fn at(&self, anchor: i32, gravity: i32, offset: i32) -> i32 {
        let point = match anchor {
            -1 => self.start,
            1 => self.start.saturating_add(self.len),
            _ => self.start.saturating_add(self.len / 2),
        };
        let place = match gravity {
            -1 => point.saturating_sub(self.size),
            1 => point,
            _ => point.saturating_sub(self.size / 2),
        };
        place.saturating_add(offset)
    }

    fn fits(&self, at: i32) -> bool {
        at >= self.lo && at.saturating_add(self.size) <= self.hi
    }

    /// The place and the size along this axis.
    fn place(&self) -> (i32, i32) {
        let at = self.at(self.anchor, self.gravity, self.offset);
        if self.fits(at) {
            return (at, self.size);
        }
        if self.flip {
            let other = self.at(-self.anchor, -self.gravity, self.offset.saturating_neg());
            if self.fits(other) {
                return (other, self.size);
            }
        }
        let mut at = at;
        if self.slide {
            at = at.min(self.hi.saturating_sub(self.size)).max(self.lo);
            if self.fits(at) {
                return (at, self.size);
            }
        }
        if self.resize {
            let x0 = at.clamp(self.lo, self.hi.saturating_sub(1).max(self.lo));
            let x1 = at.saturating_add(self.size).min(self.hi);
            return (x0, x1.saturating_sub(x0).max(1));
        }
        (at, self.size)
    }
}

impl Positioner {
    /// A positioner is complete once it has a size and an anchor rectangle.
    pub fn complete(&self) -> bool {
        self.size.0 > 0 && self.size.1 > 0 && self.anchor_rect.w >= 0 && self.anchor_rect.h >= 0
    }

    /// Where the popup goes within `bounds`, both counted from the top left
    /// of the parent's window.
    pub fn place(&self, bounds: Rect) -> Rect {
        let (ax, ay) = sides(self.anchor);
        let (gx, gy) = sides(self.gravity);
        let x = Axis {
            start: self.anchor_rect.x,
            len: self.anchor_rect.w,
            anchor: ax,
            gravity: gx,
            offset: self.offset.0,
            size: self.size.0,
            flip: self.adjust & ADJUST_FLIP_X != 0,
            slide: self.adjust & ADJUST_SLIDE_X != 0,
            resize: self.adjust & ADJUST_RESIZE_X != 0,
            lo: bounds.x,
            hi: bounds.x.saturating_add(bounds.w),
        }
        .place();
        let y = Axis {
            start: self.anchor_rect.y,
            len: self.anchor_rect.h,
            anchor: ay,
            gravity: gy,
            offset: self.offset.1,
            size: self.size.1,
            flip: self.adjust & ADJUST_FLIP_Y != 0,
            slide: self.adjust & ADJUST_SLIDE_Y != 0,
            resize: self.adjust & ADJUST_RESIZE_Y != 0,
            lo: bounds.y,
            hi: bounds.y.saturating_add(bounds.h),
        }
        .place();
        Rect {
            x: x.0,
            y: y.0,
            w: x.1,
            h: y.1,
        }
    }
}

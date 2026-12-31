//! Accumulated damage rectangles. Pure data so host tests can include it.

use crate::drivers::framebuffer::ClipRect;

pub struct Damage<const N: usize> {
    pub rects: [ClipRect; N],
    pub n: usize,
    /// The part of the damage where what is shown changed, not only where
    /// things stand: a window, a carried piece or the cursor that moved
    /// leaves no content damage (`add_arranged`). What keeps the pixels of
    /// a thing apart from where it stands (a window's atlas tile) needs
    /// drawing again only here.
    pub content: [ClipRect; N],
    pub content_n: usize,
    // Only a move of a separately staged client can be omitted when
    // repainting the desktop underneath. Keep cursor, overlay, and
    // content rectangles independent of a potentially much larger move.
    desktop: [ClipRect; N],
    desktop_n: usize,
    moved: bool,
}

impl<const N: usize> Damage<N> {
    pub const fn new() -> Self {
        const ZERO: ClipRect = ClipRect {
            x: 0,
            y: 0,
            w: 0,
            h: 0,
        };
        Self {
            rects: [ZERO; N],
            n: 0,
            content: [ZERO; N],
            content_n: 0,
            desktop: [ZERO; N],
            desktop_n: 0,
            moved: false,
        }
    }
    pub fn clear(&mut self) {
        self.n = 0;
        self.content_n = 0;
        self.desktop_n = 0;
        self.moved = false;
    }
    /// Damage where what is shown changed.
    pub fn add(&mut self, r: ClipRect) {
        self.add_arranged(r);
        fold(&mut self.content, &mut self.content_n, r);
    }
    /// Damage where only the place of something changed: drawn and
    /// presented like any damage, but no content in it changed.
    pub fn add_arranged(&mut self, r: ClipRect) {
        fold(&mut self.rects, &mut self.n, r);
        fold(&mut self.desktop, &mut self.desktop_n, r);
    }
    pub fn client_moved(&self) -> bool {
        self.moved
    }
    pub fn add_client_move(&mut self, r: ClipRect) {
        self.moved = true;
        fold(&mut self.rects, &mut self.n, r);
    }
    /// No independent desktop update means the caller would interpret
    /// an empty slice as a full redraw. Keep the ordinary damage then.
    pub fn for_desktop(&self, retained: bool) -> &[ClipRect] {
        if retained && self.client_moved() && self.desktop_n != 0 {
            &self.desktop[..self.desktop_n]
        } else {
            &self.rects[..self.n]
        }
    }
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }
}

/// Who shows each piece that lies over the windows: the scene, as a quad of
/// its own, or the framebuffer, which it is drawn into. A piece that goes
/// from one to the other leaves something to draw again. The framebuffer
/// shows through the scene where the terminal's text is: a piece still in it
/// would lie there twice, with twice its shadow. And a piece the scene shows
/// no more is nowhere until it is drawn into the framebuffer.
pub struct Holders<const N: usize> {
    /// Where the framebuffer holds a piece.
    drawn: [Option<ClipRect>; N],
    /// The pieces the scene showed in the last frame, a bit per slot.
    staged: u16,
}

impl<const N: usize> Holders<N> {
    pub const fn new() -> Self {
        Self {
            drawn: [None; N],
            staged: 0,
        }
    }
    /// This frame's scene shows the pieces of `staged`; every piece lies at
    /// its place in `at`. Returns what this frame draws again because of
    /// it, a place per slot.
    pub fn hand_over(&mut self, staged: u16, at: &[Option<ClipRect>; N]) -> [Option<ClipRect>; N] {
        let before = core::mem::replace(&mut self.staged, staged);
        core::array::from_fn(|slot| {
            let bit = 1u16 << slot;
            if staged & bit != 0 {
                self.drawn[slot].take()
            } else if before & bit != 0 {
                at[slot]
            } else {
                None
            }
        })
    }
    /// The framebuffer holds the piece of `slot` at `r` from this frame on,
    /// or not at all.
    pub fn drew(&mut self, slot: usize, r: Option<ClipRect>) {
        self.drawn[slot] = r;
    }
}

/// Adds `r` to the first `n` of `rects`: into one it overlaps or touches,
/// or as a new one while there is room.
pub fn fold<const N: usize>(rects: &mut [ClipRect; N], n: &mut usize, r: ClipRect) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    // try to merge with existing
    for i in 0..*n {
        if dmg_intersect_or_touch(rects[i], r) {
            rects[i] = dmg_union(rects[i], r);
            return;
        }
    }
    if *n < rects.len() {
        rects[*n] = r;
        *n += 1;
        return;
    }
    // Full: never drop damage. Fold it into the rectangle whose area grows
    // least, so the region is still composed and presented.
    let mut best = 0usize;
    let mut best_growth = u128::MAX;
    for i in 0..*n {
        let merged = dmg_union(rects[i], r);
        let growth = rect_area_u128(merged).saturating_sub(rect_area_u128(rects[i]));
        if growth < best_growth {
            best_growth = growth;
            best = i;
        }
    }
    if *n > 0 {
        rects[best] = dmg_union(rects[best], r);
    }
}

#[inline]
pub fn rect_area_u128(r: ClipRect) -> u128 {
    if r.w <= 0 || r.h <= 0 {
        return 0;
    }
    (r.w as u128).saturating_mul(r.h as u128)
}

#[inline]
pub fn dmg_intersect_or_touch(a: ClipRect, b: ClipRect) -> bool {
    let ax1 = a.x + a.w;
    let ay1 = a.y + a.h;
    let bx1 = b.x + b.w;
    let by1 = b.y + b.h;
    // allow touching edges (<= / >=)
    !(ax1 < b.x || bx1 < a.x || ay1 < b.y || by1 < a.y)
}

#[inline]
pub fn dmg_union(a: ClipRect, b: ClipRect) -> ClipRect {
    let x0 = core::cmp::min(a.x, b.x);
    let y0 = core::cmp::min(a.y, b.y);
    let x1 = core::cmp::max(a.x + a.w, b.x + b.w);
    let y1 = core::cmp::max(a.y + a.h, b.y + b.h);
    ClipRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

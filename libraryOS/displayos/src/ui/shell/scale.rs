//! The display's scale inside the shell.
//!
//! The shell is laid out and drawn in units: its sizes are the same numbers
//! at every scale, and a unit takes as many device pixels as the display's
//! scale says. Everything the shell hands to or takes from its callers (the
//! places of a layout, a point under the pointer, a rectangle to damage, the
//! pixels of a surface) is in device pixels; the conversion happens at that
//! boundary and in the drawing primitives (`paint`). At scale one a unit is a
//! pixel and nothing here changes a number.

use super::layout::ShellRect;
pub use libos_common::display_scale::DisplayScale;

/// The scale this image was built for (`run --scale`).
const BUILT: DisplayScale = libos_common::build_display_scale!();

// A host test draws the shell at other scales than its build has. The scale
// it asks for is its own thread's, so tests that run side by side do not see
// each other's.
#[cfg(test)]
std::thread_local! {
    static ASKED: core::cell::Cell<Option<DisplayScale>> = const { core::cell::Cell::new(None) };
}

/// The scale the shell draws at.
pub fn shell_scale() -> DisplayScale {
    #[cfg(test)]
    if let Some(scale) = ASKED.with(|asked| asked.get()) {
        return scale;
    }
    BUILT
}

/// Draws the shell at `scale` on this thread from now on; the built scale
/// comes back with `None`.
#[cfg(test)]
pub fn set_shell_scale_for_tests(scale: Option<DisplayScale>) {
    ASKED.with(|asked| asked.set(scale));
}

/// A length or a position in units, in device pixels at the shell's scale:
/// what a piece drawn by itself (a menu, a card) measures for its callers.
pub(super) fn to_px(units: i32) -> i32 {
    shell_scale().px(units)
}

/// The unit a device pixel lies in at the shell's scale.
pub(super) fn to_units(px: i32) -> i32 {
    shell_scale().units(px)
}

/// A surface of `px_w` x `px_h` device pixels as the shell measures it: the
/// whole units it holds.
pub(super) fn units_of(scale: DisplayScale, px_w: usize, px_h: usize) -> (usize, usize) {
    (
        scale.units_in(px_w.min(u32::MAX as usize) as u32) as usize,
        scale.units_in(px_h.min(u32::MAX as usize) as u32) as usize,
    )
}

/// Maps the shell's units onto the device pixels of one surface. The far
/// edges of the surface in units are its far edges in pixels, so what fills
/// the surface in units fills it in pixels, whatever the rounding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pixels {
    pub(super) scale: DisplayScale,
    /// The surface in units.
    pub(super) units: (i32, i32),
    /// The surface in device pixels.
    pub(super) px: (i32, i32),
}

impl Pixels {
    pub(super) fn of(scale: DisplayScale, px_w: usize, px_h: usize) -> Self {
        let (w, h) = units_of(scale, px_w, px_h);
        Self {
            scale,
            units: (w as i32, h as i32),
            px: (
                px_w.min(i32::MAX as usize) as i32,
                px_h.min(i32::MAX as usize) as i32,
            ),
        }
    }

    pub(super) const fn is_one(self) -> bool {
        self.scale.is_one()
    }

    pub(super) const fn x(self, units: i32) -> i32 {
        if units == self.units.0 {
            self.px.0
        } else {
            self.scale.px(units)
        }
    }

    pub(super) const fn y(self, units: i32) -> i32 {
        if units == self.units.1 {
            self.px.1
        } else {
            self.scale.px(units)
        }
    }

    /// A length that is not tied to a place: a radius, a thickness.
    pub(super) const fn len(self, units: i32) -> i32 {
        self.scale.px_len(units)
    }

    pub(super) fn real(self, units: f32) -> f32 {
        units * self.scale.quarters() as f32 / 4.0
    }

    /// The pixels something drawn at `r` takes: a long side ends where its
    /// far edge falls, a thin one (a line, a dot) keeps its thickness.
    pub(super) const fn draw(self, r: ShellRect) -> ShellRect {
        let (x, w) = run(
            self.x(r.x),
            self.x(r.x + r.w),
            r.w,
            self.len(r.w),
            r.x + r.w == self.units.0,
        );
        let (y, h) = run(
            self.y(r.y),
            self.y(r.y + r.h),
            r.h,
            self.len(r.h),
            r.y + r.h == self.units.1,
        );
        ShellRect { x, y, w, h }
    }

    /// The pixels a place of the layout takes: its edges, whatever its size,
    /// so that places that touch in units touch in pixels.
    pub(super) const fn place(self, r: ShellRect) -> ShellRect {
        if r.w <= 0 || r.h <= 0 {
            return ShellRect {
                x: self.x(r.x),
                y: self.y(r.y),
                w: 0,
                h: 0,
            };
        }
        let (x, y) = (self.x(r.x), self.y(r.y));
        ShellRect {
            x,
            y,
            w: self.x(r.x + r.w) - x,
            h: self.y(r.y + r.h) - y,
        }
    }

    /// The unit a device pixel of the surface lies in: where the pointer is,
    /// as the shell's hit tests see it.
    pub(super) const fn unit_x(self, px: i32) -> i32 {
        self.scale.units(px)
    }

    pub(super) const fn unit_y(self, px: i32) -> i32 {
        self.scale.units(px)
    }
}

/// One side of something drawn: from `start` to `end` when it is long, its
/// `thickness` when it is thin (three units or less), kept against the far
/// edge of the surface when it lies there.
const fn run(start: i32, end: i32, units: i32, thickness: i32, at_far_edge: bool) -> (i32, i32) {
    if units <= 0 {
        (start, 0)
    } else if units > 3 {
        (start, end - start)
    } else if at_far_edge {
        (end - thickness, thickness)
    } else {
        (start, thickness)
    }
}

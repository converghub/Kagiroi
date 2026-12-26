//! How a Wayland client counts on a display with a scale.
//!
//! The window manager, the compositor and every rectangle the Wayland server
//! keeps count in device pixels. A client counts in the units of its surface:
//! a surface that follows the display's scale (`wp_fractional_scale_v1`) has
//! that scale, any other the whole `buffer_scale` it set. Values are
//! converted where they cross the wire, with the arithmetic of
//! `libos_common::display_scale`, so nothing behind the wire knows of units.
//! At scale one a surface counts in pixels and every conversion is the
//! identity. Pure, so host tests include it by path.

use super::configure::ConfigureSize;
use super::geometry::Rect;
use super::popup_place::{Positioner, Rect0};
use libos_common::display_scale::{
    DisplayScale, px_at, px_cover_at, surface_fixed_at, units_nearest_at, units_within_at,
};

/// How a surface counts: the device pixels four of its units take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SurfaceUnits(i32);

impl SurfaceUnits {
    /// One unit is one device pixel.
    pub const PIXELS: Self = Self(4);

    /// The units of a surface on a display of `display` scale. `follows`
    /// says the client asked to hear the scale for it; `buffer_scale` is what
    /// it set with `wl_surface.set_buffer_scale` (zero while it never did).
    pub const fn of(display: DisplayScale, follows: bool, buffer_scale: i32) -> Self {
        if display.is_one() {
            Self::PIXELS
        } else if follows {
            Self(display.quarters() as i32)
        } else if buffer_scale < 1 {
            Self::PIXELS
        } else if buffer_scale > 4 {
            Self(16)
        } else {
            Self(4 * buffer_scale)
        }
    }

    pub const fn is_pixels(self) -> bool {
        self.0 == 4
    }

    /// The device pixel a position in units falls on.
    pub const fn px(self, units: i32) -> i32 {
        px_at(self.0, units)
    }

    pub const fn pair_px(self, pair: (i32, i32)) -> (i32, i32) {
        (self.px(pair.0), self.px(pair.1))
    }

    /// A rectangle a client gave in units, in device pixels: its edges fall
    /// where positions do, so the whole surface is the whole buffer.
    pub const fn rect_px(self, r: Rect) -> Rect {
        let (x, y) = (self.px(r.x), self.px(r.y));
        Rect {
            x,
            y,
            w: self.px(r.x.saturating_add(r.w)) - x,
            h: self.px(r.y.saturating_add(r.h)) - y,
        }
    }

    /// The device pixels that cover a rectangle given in units: what a
    /// client says changed is never cut short.
    pub const fn cover_px(self, r: Rect) -> Rect {
        let (x, w) = px_cover_at(self.0, r.x, r.w);
        let (y, h) = px_cover_at(self.0, r.y, r.h);
        Rect { x, y, w, h }
    }

    /// A device pixel offset on the surface as the 24.8 coordinate the
    /// client hears for it.
    pub const fn fixed(self, px: i32) -> i32 {
        surface_fixed_at(self.0, px)
    }

    /// The units nearest to a device extent.
    pub const fn nearest(self, px: i32) -> i32 {
        units_nearest_at(self.0, px)
    }

    /// The most units whose pixels fit a device extent.
    pub const fn within(self, px: i32) -> i32 {
        units_within_at(self.0, px)
    }

    /// The size a client is asked for when the window manager wants a window
    /// of `size` device pixels: the most units whose buffer does not exceed
    /// it, so a tile is never overfilled.
    pub fn configure(self, size: ConfigureSize) -> ConfigureSize {
        if self.is_pixels() {
            return size;
        }
        let (w, h) = size.extent();
        ConfigureSize::new(self.within(w).max(1), self.within(h).max(1)).unwrap_or(size)
    }

    /// A popup's rules in device pixels, for a parent that counts this way.
    pub fn positioner(self, p: Positioner) -> Positioner {
        if self.is_pixels() {
            return p;
        }
        let anchor = self.rect_px(Rect {
            x: p.anchor_rect.x,
            y: p.anchor_rect.y,
            w: p.anchor_rect.w,
            h: p.anchor_rect.h,
        });
        Positioner {
            size: self.pair_px(p.size),
            anchor_rect: Rect0 {
                x: anchor.x,
                y: anchor.y,
                w: anchor.w,
                h: anchor.h,
            },
            offset: self.pair_px(p.offset),
            ..p
        }
    }

    /// Where a popup was placed, as its configure tells the client.
    pub const fn place(self, place: Rect) -> [i32; 4] {
        [
            self.nearest(place.x),
            self.nearest(place.y),
            self.nearest(place.w),
            self.nearest(place.h),
        ]
    }
}

/// The payload of `wp_fractional_scale_v1.preferred_scale`: the display's
/// scale in 120ths.
pub fn preferred_scale_payload(display: DisplayScale) -> [u8; 4] {
    display.wayland_preferred_scale().to_le_bytes()
}

/// The size of the output in units (`zxdg_output_v1.logical_size`): as many
/// as the display holds at its scale.
pub fn logical_output_size(display: DisplayScale, px: (i32, i32)) -> (i32, i32) {
    (
        display.units_in(px.0.max(0) as u32) as i32,
        display.units_in(px.1.max(0) as u32) as i32,
    )
}

/// What `wp_viewport.set_source` names, from its four 24.8 values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ViewportSource {
    /// All of the buffer (`-1` four times, or a part that does not end on
    /// whole pixels: nothing here stretches a buffer).
    Whole,
    /// This part of the buffer, in its pixels.
    Part(Rect),
    /// Not a source: a protocol error.
    Invalid,
}

/// Reads a viewport's source. It is told in the buffer's pixels over its
/// `buffer_scale`.
pub fn viewport_source(fixed: Rect, buffer_scale: i32) -> ViewportSource {
    if (fixed.x, fixed.y, fixed.w, fixed.h) == (-256, -256, -256, -256) {
        return ViewportSource::Whole;
    }
    if fixed.x < 0 || fixed.y < 0 || fixed.w <= 0 || fixed.h <= 0 {
        return ViewportSource::Invalid;
    }
    if (fixed.x | fixed.y | fixed.w | fixed.h) & 0xff != 0 {
        return ViewportSource::Whole;
    }
    let n = if buffer_scale < 1 {
        1
    } else if buffer_scale > 4 {
        4
    } else {
        buffer_scale
    };
    ViewportSource::Part(Rect {
        x: (fixed.x >> 8).saturating_mul(n),
        y: (fixed.y >> 8).saturating_mul(n),
        w: (fixed.w >> 8).saturating_mul(n),
        h: (fixed.h >> 8).saturating_mul(n),
    })
}

/// The part of a `width`x`height` buffer a surface shows: `source` when it
/// lies inside the buffer, all of it otherwise.
pub fn shown_part(width: i32, height: i32, source: Option<Rect>) -> Rect {
    match source {
        Some(r)
            if r.x >= 0
                && r.y >= 0
                && r.w > 0
                && r.h > 0
                && r.x.saturating_add(r.w) <= width
                && r.y.saturating_add(r.h) <= height =>
        {
            r
        }
        _ => Rect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        },
    }
}

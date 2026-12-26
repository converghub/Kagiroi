//! How a client's buffer lies around the window it draws.
//!
//! A toolkit that decorates itself draws more than the window: around it the
//! buffer keeps a margin for the window's shadow. The client says which part
//! is the window (`xdg_surface.set_window_geometry`) and which part takes the
//! pointer (`wl_surface.set_input_region`). A window's rectangle on the
//! desktop is the window alone: it is placed, tiled, moved and hit by that,
//! and the margin is only drawn around it. Pure, so host tests include it by
//! path.

use super::geometry::Rect;

/// A client's buffer, in its own pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientFrame {
    width: i32,
    height: i32,
    /// The window within the buffer.
    left: i32,
    top: i32,
    visible_w: i32,
    visible_h: i32,
    /// The part that takes the pointer; `None` takes it all over the window.
    input: Option<Rect>,
}

fn within(r: Rect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x.saturating_add(r.w.max(0)) && y < r.y.saturating_add(r.h.max(0))
}

impl ClientFrame {
    /// No buffer yet: the window's rectangle is all there is.
    pub const NONE: Self = Self {
        width: 0,
        height: 0,
        left: 0,
        top: 0,
        visible_w: 0,
        visible_h: 0,
        input: None,
    };

    /// The frame of a `width` x `height` buffer. A window geometry that does
    /// not meet the buffer is no geometry: the whole buffer is the window.
    pub fn of(width: i32, height: i32, geometry: Option<Rect>, input: Option<Rect>) -> Self {
        let (width, height) = (width.max(0), height.max(0));
        let cut = geometry.and_then(|g| {
            let x0 = g.x.clamp(0, width);
            let y0 = g.y.clamp(0, height);
            let x1 = g.x.saturating_add(g.w.max(0)).clamp(0, width);
            let y1 = g.y.saturating_add(g.h.max(0)).clamp(0, height);
            (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
        });
        let (left, top, visible_w, visible_h) = cut.unwrap_or((0, 0, width, height));
        Self {
            width,
            height,
            left,
            top,
            visible_w,
            visible_h,
            input,
        }
    }

    /// The size of the window without its margin.
    pub fn visible_size(&self) -> (i32, i32) {
        (self.visible_w, self.visible_h)
    }

    /// Whether the buffer reaches past the window it draws.
    pub fn has_margin(&self) -> bool {
        (self.width, self.height) != (self.visible_w, self.visible_h)
    }

    /// Where the buffer lies for a window at `window`.
    pub fn buffer_rect(&self, window: Rect) -> Rect {
        if self.width == 0 || self.height == 0 {
            return window;
        }
        Rect {
            x: window.x.saturating_sub(self.left),
            y: window.y.saturating_sub(self.top),
            w: self.width,
            h: self.height,
        }
    }

    /// Whether a window at `window` takes the pointer at (x, y): where the
    /// client's input region says so, which may reach a little into the
    /// margin (the handles a toolkit resizes by), or on the window itself
    /// when the client did not say. The rest of the margin is not there.
    pub fn takes_pointer(&self, window: Rect, x: i32, y: i32) -> bool {
        if self.width == 0 || self.height == 0 {
            return within(window, x, y);
        }
        let buffer = self.buffer_rect(window);
        match self.input {
            Some(region) => {
                within(buffer, x, y)
                    && within(
                        region,
                        x.saturating_sub(buffer.x),
                        y.saturating_sub(buffer.y),
                    )
            }
            None => {
                let shown = Rect {
                    w: self.visible_w,
                    h: self.visible_h,
                    ..window
                };
                within(shown, x, y)
            }
        }
    }
}

/// How far from the corner of a window an edge of it is a corner.
const CORNER_REACH: i32 = 12;

impl ClientFrame {
    /// The edges of a window at `window` that (x, y) is at, outside of it but
    /// where its client takes the pointer: the handles a toolkit resizes by.
    pub fn handle_at(&self, window: Rect, x: i32, y: i32) -> super::geometry::FrameEdges {
        if within(window, x, y) || !self.takes_pointer(window, x, y) {
            return Default::default();
        }
        let (right, bottom) = (window.x + window.w, window.y + window.h);
        super::geometry::FrameEdges {
            left: x < window.x + CORNER_REACH,
            right: x >= right - CORNER_REACH,
            top: y < window.y + CORNER_REACH,
            bottom: y >= bottom - CORNER_REACH,
        }
    }
}

/// Where a window goes whose client committed a window of `size` while it
/// was resized from `start` by `edges` (left and top carried): the edges that
/// were not carried stay where they were.
pub fn anchored_origin(start: Rect, left: bool, top: bool, size: (i32, i32)) -> (i32, i32) {
    (
        if left {
            start.x.saturating_add(start.w).saturating_sub(size.0)
        } else {
            start.x
        },
        if top {
            start.y.saturating_add(start.h).saturating_sub(size.1)
        } else {
            start.y
        },
    )
}

/// Where a new window of `size` opens: in the middle of `area`, `step` places
/// further to the right and down for each window that already stands there,
/// and always with its top left inside the area.
pub fn opening_origin(area: Rect, size: (i32, i32), step: i32) -> (i32, i32) {
    let shift = step.max(0).saturating_mul(28);
    let spare_w = area.w.saturating_sub(size.0).max(0);
    let spare_h = area.h.saturating_sub(size.1).max(0);
    (
        area.x + (spare_w / 2 + shift).min(spare_w),
        area.y + (spare_h / 2 + shift).min(spare_h),
    )
}

/// A legacy toplevel may back a whole nested display with the monitor mode.
/// Before xdg-shell v4 it cannot hear configure_bounds. Keep its unframed
/// root inside the work area, with the same local origin and pixel pitch.
/// A smaller client, or a client with its own geometry, owns its layout.
#[derive(Clone, Copy, Default)]
pub struct LegacyOutputView {
    mode: (i32, i32),
    source: Option<Rect>,
}

impl LegacyOutputView {
    /// Its inner windows keep their original desktop until a new mode or
    /// mapping. Re-reading the panel layout on each frame would expose the
    /// root's unused pixels or cut off those windows' controls.
    pub fn crop(
        &mut self,
        version: u32,
        buffer: (i32, i32),
        output: (i32, i32),
        work_area: impl FnOnce() -> Rect,
    ) -> Option<Rect> {
        if !(1..4).contains(&version) || buffer != output {
            *self = Self::default();
            return None;
        }
        if self.mode != output {
            let area = work_area();
            if area.w <= 0 || area.h <= 0 {
                *self = Self::default();
                return None;
            }
            let (w, h) = (buffer.0.min(area.w), buffer.1.min(area.h));
            self.mode = output;
            self.source = ((w, h) != buffer).then_some(Rect { x: 0, y: 0, w, h });
        }
        self.source
    }
}

/// Where a tile at `tile` goes when it is carried by its title bar, pressed
/// at `at`, and floats with the rectangle `float`: the pointer stays at the
/// same part of its width, and at the same height below its top.
pub fn float_origin(tile: Rect, float: Rect, at: (i32, i32)) -> (i32, i32) {
    let across = at.0.saturating_sub(tile.x).clamp(0, tile.w.max(1));
    let part = i64::from(across) * i64::from(float.w) / i64::from(tile.w.max(1));
    (at.0.saturating_sub(part as i32), tile.y)
}

/// A size asked of a client, within what it accepts (`0` is no limit) and
/// within what fits `area`.
pub fn accepted_size(
    (w, h): (i32, i32),
    min: (i32, i32),
    max: (i32, i32),
    area: (i32, i32),
) -> (i32, i32) {
    let one = |want: i32, min: i32, max: i32, area: i32| {
        let top = if max > 0 { max.min(area) } else { area };
        want.min(top.max(1)).max(min.max(1))
    };
    (one(w, min.0, max.0, area.0), one(h, min.1, max.1, area.1))
}

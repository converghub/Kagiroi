//! Software drawing primitives for the shell. Everything blends into an
//! XRGB8888 buffer and clips to the surface.

extern crate alloc;

use super::layout::ShellRect;
use super::scale::Pixels;
use crate::ui::text::vector::{self as vtext, VectorTextStyle};

mod triangle;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use triangle::spans as projected_spans;
pub(super) use triangle::triangle;

pub(super) type Rgb = [u8; 3];

pub(super) struct Surface<'a> {
    pub(super) buf: &'a mut [u32],
    pub(super) w: usize,
    pub(super) h: usize,
    /// The look everything on this surface is drawn in.
    pub(super) th: super::theme::ShellThemeV1,
    /// Takes the dots that carry quantities instead of drawing them, for
    /// the scene that flies them into place (`dots::lit`).
    pub(super) scene: Option<&'a mut super::draw_list::ShellDrawList>,
    pub(super) dots: Option<&'a mut alloc::vec::Vec<super::dots::ShellDotV1>>,
    /// How the surface's units lie on the device pixels of `buf`. `None`
    /// while a unit is a pixel: `w` and `h` are then the rows of `buf`.
    pub(super) map: Option<Pixels>,
    /// The device pixels nothing is drawn outside of; `None` is all of them.
    pub(super) clip: Option<ShellRect>,
}

impl<'a> Surface<'a> {
    /// A surface over the `px_w` x `px_h` device pixels at the start of
    /// `buf`, measured in units of the shell's scale and drawn in the look
    /// `th`. `None` when `buf` does not hold them.
    pub(super) fn over(
        buf: &'a mut [u32],
        px_w: usize,
        px_h: usize,
        th: super::theme::ShellThemeV1,
    ) -> Option<Self> {
        let len = px_w.checked_mul(px_h)?;
        let buf = buf.get_mut(..len)?;
        let map = Pixels::of(super::scale::shell_scale(), px_w, px_h);
        Some(if map.is_one() {
            Self {
                buf,
                w: px_w,
                h: px_h,
                th,
                scene: None,
                dots: None,
                map: None,
                clip: None,
            }
        } else {
            Self {
                buf,
                w: map.units.0 as usize,
                h: map.units.1 as usize,
                th,
                scene: None,
                dots: None,
                map: Some(map),
                clip: None,
            }
        })
    }

    /// A surface of exactly `units` (width, height) over the `px` device
    /// pixels at the start of `buf`: a piece drawn by itself, whose size the
    /// shell chose in its own units.
    pub(super) fn sized(
        buf: &'a mut [u32],
        units: (i32, i32),
        px: (usize, usize),
        th: super::theme::ShellThemeV1,
    ) -> Option<Self> {
        let len = px.0.checked_mul(px.1)?;
        let buf = buf.get_mut(..len)?;
        let scale = super::scale::shell_scale();
        let map = (!scale.is_one()).then_some(Pixels {
            scale,
            units,
            px: (px.0 as i32, px.1 as i32),
        });
        let (w, h) = match map {
            Some(_) => (units.0.max(0) as usize, units.1.max(0) as usize),
            None => px,
        };
        Some(Self {
            buf,
            w,
            h,
            th,
            scene: None,
            dots: None,
            map,
            clip: None,
        })
    }

    /// The same pixels measured in device pixels, and how this surface's
    /// units lie on them; `None` when a unit already is a pixel. Every
    /// primitive draws through this, so what is drawn in units comes out at
    /// the display's scale.
    pub(super) fn dense(&mut self) -> Option<(Surface<'_>, Pixels)> {
        let map = self.map?;
        Some((
            Surface {
                buf: &mut *self.buf,
                w: map.px.0.max(0) as usize,
                h: map.px.1.max(0) as usize,
                th: self.th,
                scene: self.scene.as_deref_mut(),
                dots: None,
                map: None,
                clip: self.clip,
            },
            map,
        ))
    }

    /// Keeps what is drawn from now on inside the pixels of `place`, a place
    /// of the layout in units; `None` lifts it. At scale one nothing is
    /// kept in: a place there is exactly its pixels.
    pub(super) fn keep_inside(&mut self, place: Option<ShellRect>) {
        self.clip = match (self.map, place) {
            (Some(map), Some(place)) => Some(map.place(place)),
            _ => None,
        };
        if self.map.is_some()
            && let Some(scene) = self.scene.as_mut()
        {
            scene.set_clip(self.clip);
        }
    }

    /// A nested viewport. Constrain both software pixels and recorded
    /// brushes, including at 1x and inside another clipped drawing.
    pub(super) fn inside(&mut self, rect: ShellRect, draw: impl FnOnce(&mut Self)) {
        let clip = self.clip;
        let rect = self.place(rect);
        let Some((x0, y0, x1, y1)) = clipped(self, rect) else {
            return;
        };
        self.clip = Some(ShellRect {
            x: x0 as i32,
            y: y0 as i32,
            w: (x1 - x0) as i32,
            h: (y1 - y0) as i32,
        });
        let before = self.scene.as_mut().map(|list| {
            let [left, top, right, bottom] = list.bounds_of();
            let x = rect.x.max(left);
            let y = rect.y.max(top);
            list.set_clip(Some(ShellRect {
                x,
                y,
                w: (rect.right().min(right) - x).max(0),
                h: (rect.bottom().min(bottom) - y).max(0),
            }))
        });
        draw(self);
        if let (Some(list), Some(old)) = (self.scene.as_mut(), before) {
            list.set_clip(old);
        }
        self.clip = clip;
    }

    /// The device pixels of a place of the layout on this surface.
    pub(super) fn place(&self, r: ShellRect) -> ShellRect {
        self.map.map_or(r, |map| map.place(r))
    }

    /// The row length of `buf` and its rows.
    pub(super) fn pixels(&self) -> (usize, usize) {
        match self.map {
            Some(map) => (map.px.0.max(0) as usize, map.px.1.max(0) as usize),
            None => (self.w, self.h),
        }
    }
}

pub(super) fn scaled_style(style: VectorTextStyle, map: Pixels) -> VectorTextStyle {
    VectorTextStyle {
        px: map.scale.px(i32::from(style.px)).clamp(1, 512) as u16,
        tracking: map.scale.px(i32::from(style.tracking)) as _,
        ..style
    }
}

fn recorded(
    surface: &mut Surface<'_>,
    bounds: ShellRect,
    geometry: [f32; 4],
    kind: u8,
    params: [f32; 3],
    color: Rgb,
    alpha: f32,
) -> bool {
    if let Some(scene) = surface.scene.as_mut() {
        scene.push(bounds, geometry, kind, params, color, alpha);
        true
    } else {
        false
    }
}
fn rect_geometry(r: ShellRect) -> [f32; 4] {
    [r.x as f32, r.y as f32, r.w as f32, r.h as f32]
}
fn enclosing(x0: f32, y0: f32, x1: f32, y1: f32) -> ShellRect {
    let x = libm::floorf(x0) as i32;
    let y = libm::floorf(y0) as i32;
    ShellRect {
        x,
        y,
        w: libm::ceilf(x1) as i32 - x,
        h: libm::ceilf(y1) as i32 - y,
    }
}
#[inline]
pub(super) const fn pack(c: Rgb) -> u32 {
    0xFF00_0000 | ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | c[2] as u32
}

#[inline]
fn blended(dst: u32, color: Rgb, a: u32) -> u32 {
    let inv = 255 - a;
    let r = (((dst >> 16) & 0xFF) * inv + color[0] as u32 * a + 127) / 255;
    let g = (((dst >> 8) & 0xFF) * inv + color[1] as u32 * a + 127) / 255;
    let b = ((dst & 0xFF) * inv + color[2] as u32 * a + 127) / 255;
    0xFF00_0000 | (r << 16) | (g << 8) | b
}

#[inline]
pub(super) fn blend_px(surface: &mut Surface<'_>, x: i32, y: i32, color: Rgb, alpha: u32) {
    if let Some((mut dense, map)) = surface.dense() {
        // One unit of a picture drawn unit by unit: exactly the pixels that
        // unit takes, so that neighbours neither overlap nor leave a gap.
        let r = map.place(ShellRect { x, y, w: 1, h: 1 });
        return blend_rect(&mut dense, r, color, alpha.min(255) as u8);
    }
    if recorded(
        surface,
        ShellRect { x, y, w: 1, h: 1 },
        [0.; 4],
        super::draw_list::SOLID,
        [0.; 3],
        color,
        alpha.min(255) as f32,
    ) {
        return;
    }

    if alpha == 0 || x < 0 || y < 0 || x >= surface.w as i32 || y >= surface.h as i32 {
        return;
    }
    if surface.clip.is_some_and(|clip| !clip.contains(x, y)) {
        return;
    }
    let idx = y as usize * surface.w + x as usize;
    if let Some(px) = surface.buf.get_mut(idx) {
        *px = blended(*px, color, alpha.min(255));
    }
}

/// The part of the device rectangle inside the pixel buffer and clip as `(x0, y0, x1, y1)`.
pub(super) fn clipped(surface: &Surface<'_>, r: ShellRect) -> Option<(usize, usize, usize, usize)> {
    let mut x0 = r.x.max(0);
    let mut y0 = r.y.max(0);
    let (w, h) = surface.pixels();
    let mut x1 = r.right().min(w as i32);
    let mut y1 = r.bottom().min(h as i32);
    if let Some(clip) = surface.clip {
        x0 = x0.max(clip.x);
        y0 = y0.max(clip.y);
        x1 = x1.min(clip.right());
        y1 = y1.min(clip.bottom());
    }
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    Some((x0 as usize, y0 as usize, x1 as usize, y1 as usize))
}

pub(super) fn fill_rect(surface: &mut Surface<'_>, r: ShellRect, color: Rgb) {
    if let Some((mut dense, map)) = surface.dense() {
        return fill_rect(&mut dense, map.draw(r), color);
    }
    if recorded(
        surface,
        r,
        [0.; 4],
        super::draw_list::SOLID,
        [0.; 3],
        color,
        255.,
    ) {
        return;
    }

    let Some((x0, y0, x1, y1)) = clipped(surface, r) else {
        return;
    };
    let px = pack(color);
    for y in y0..y1 {
        let row = y * surface.w;
        if let Some(span) = surface.buf.get_mut(row + x0..row + x1) {
            span.fill(px);
        }
    }
}

pub(super) fn blend_rect(surface: &mut Surface<'_>, r: ShellRect, color: Rgb, alpha: u8) {
    if let Some((mut dense, map)) = surface.dense() {
        return blend_rect(&mut dense, map.draw(r), color, alpha);
    }
    if recorded(
        surface,
        r,
        [0.; 4],
        super::draw_list::SOLID,
        [0.; 3],
        color,
        alpha as f32,
    ) {
        return;
    }

    let Some((x0, y0, x1, y1)) = clipped(surface, r) else {
        return;
    };
    for y in y0..y1 {
        let row = y * surface.w;
        if let Some(span) = surface.buf.get_mut(row + x0..row + x1) {
            for px in span {
                *px = blended(*px, color, u32::from(alpha));
            }
        }
    }
}

/// Coverage (0..=255) of pixel (x, y) by a rounded rectangle.
fn round_rect_coverage(x: i32, y: i32, r: ShellRect, radius: i32) -> u32 {
    if x < r.x || y < r.y || x >= r.right() || y >= r.bottom() {
        return 0;
    }
    let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
    let cx = if x < r.x + radius {
        r.x + radius
    } else if x >= r.right() - radius {
        r.right() - radius
    } else {
        return 255;
    };
    let cy = if y < r.y + radius {
        r.y + radius
    } else if y >= r.bottom() - radius {
        r.bottom() - radius
    } else {
        return 255;
    };
    let dx = (x as f32 + 0.5) - cx as f32;
    let dy = (y as f32 + 0.5) - cy as f32;
    let d = libm::sqrtf(dx * dx + dy * dy);
    ((radius as f32 - d + 0.5).clamp(0.0, 1.0) * 255.0) as u32
}

pub(super) fn fill_round_rect(
    surface: &mut Surface<'_>,
    r: ShellRect,
    radius: i32,
    color: Rgb,
    alpha: u8,
) {
    if let Some((mut dense, map)) = surface.dense() {
        return fill_round_rect(&mut dense, map.draw(r), map.len(radius), color, alpha);
    }
    if recorded(
        surface,
        r,
        rect_geometry(r),
        super::draw_list::ROUND,
        [radius as f32, 0., 0.],
        color,
        alpha as f32,
    ) {
        return;
    }

    if alpha == 0 {
        return;
    }
    let Some((x0, y0, x1, y1)) = clipped(surface, r) else {
        return;
    };
    let (x0, x1) = (x0 as i32, x1 as i32);
    let radius = radius.min(r.w / 2).min(r.h / 2).max(0);
    for y in y0 as i32..y1 as i32 {
        // Only the corner spans need per-pixel coverage; the rest of the row
        // has constant alpha.
        let inset = if y < r.y + radius || y >= r.bottom() - radius {
            radius
        } else {
            0
        };
        let left = (r.x + inset).clamp(x0, x1);
        let right = (r.right() - inset).clamp(x0, x1);
        let row = y as usize * surface.w;
        if let Some(span) = surface
            .buf
            .get_mut(row + left as usize..row + right as usize)
        {
            if alpha == 255 {
                span.fill(pack(color));
            } else {
                for px in span {
                    *px = blended(*px, color, u32::from(alpha));
                }
            }
        }
        for x in (x0..left).chain(right..x1) {
            let cov = round_rect_coverage(x, y, r, radius);
            blend_px(surface, x, y, color, cov * u32::from(alpha) / 255);
        }
    }
}

/// `fill_round_rect` with square bottom corners: the top of a rounded
/// rectangle that goes on below `r`.
pub(super) fn fill_round_top(surface: &mut Surface<'_>, r: ShellRect, radius: i32, color: Rgb) {
    if let Some((mut dense, map)) = surface.dense() {
        return fill_round_top(&mut dense, map.draw(r), map.len(radius), color);
    }
    if recorded(
        surface,
        r,
        rect_geometry(r),
        super::draw_list::ROUND,
        [radius as f32, 1., 0.],
        color,
        255.,
    ) {
        return;
    }

    let Some((x0, y0, x1, y1)) = clipped(surface, r) else {
        return;
    };
    let radius = radius.min(r.w / 2).max(0);
    let whole = ShellRect {
        h: r.h + radius * 2,
        ..r
    };
    let straight = ShellRect {
        y: r.y + radius,
        h: r.h - radius,
        ..r
    };
    fill_rect(surface, straight, color);
    for y in y0 as i32..(y1 as i32).min(straight.y) {
        for x in x0 as i32..x1 as i32 {
            blend_px(
                surface,
                x,
                y,
                color,
                round_rect_coverage(x, y, whole, radius),
            );
        }
    }
}

/// One pixel wide outline just inside `r`.
pub(super) fn stroke_round_rect(
    surface: &mut Surface<'_>,
    r: ShellRect,
    radius: i32,
    color: Rgb,
    alpha: u8,
) {
    if let Some((mut dense, map)) = surface.dense() {
        // One unit wide: as many pixels as a hairline takes at this scale.
        let (r, radius) = (map.draw(r), map.len(radius));
        for inset in 0..map.len(1) {
            let ring = ShellRect {
                x: r.x + inset,
                y: r.y + inset,
                w: r.w - inset * 2,
                h: r.h - inset * 2,
            };
            stroke_round_rect(&mut dense, ring, (radius - inset).max(0), color, alpha);
        }
        return;
    }
    if recorded(
        surface,
        r,
        rect_geometry(r),
        super::draw_list::ROUND,
        [radius as f32, 2., 0.],
        color,
        alpha as f32,
    ) {
        return;
    }

    if r.w < 2 || r.h < 2 {
        return;
    }
    let inner = ShellRect {
        x: r.x + 1,
        y: r.y + 1,
        w: r.w - 2,
        h: r.h - 2,
    };
    let stroke = |surface: &mut Surface<'_>, x: i32, y: i32| {
        let outer = round_rect_coverage(x, y, r, radius);
        let inner_cov = round_rect_coverage(x, y, inner, (radius - 1).max(0));
        let cov = outer.saturating_sub(inner_cov);
        if cov != 0 {
            blend_px(surface, x, y, color, cov * u32::from(alpha) / 255);
        }
    };
    for y in r.y.max(0)..r.bottom().min(surface.h as i32) {
        if y < r.y + radius + 1 || y >= r.bottom() - radius - 1 {
            for x in r.x..r.right() {
                stroke(surface, x, y);
            }
        } else {
            stroke(surface, r.x, y);
            stroke(surface, r.right() - 1, y);
        }
    }
}

pub(super) fn fill_circle(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Rgb,
    alpha: u8,
) {
    if let Some((mut dense, map)) = surface.dense() {
        let (cx, cy, radius) = (map.real(cx), map.real(cy), map.real(radius));
        return fill_circle(&mut dense, cx, cy, radius, color, alpha);
    }
    if recorded(
        surface,
        enclosing(
            cx - radius - 1.,
            cy - radius - 1.,
            cx + radius + 1.,
            cy + radius + 1.,
        ),
        [cx, cy, radius, 0.],
        super::draw_list::CIRCLE,
        [0.; 3],
        color,
        alpha as f32,
    ) {
        return;
    }

    let Some((x0, y0, x1, y1)) = clipped(
        surface,
        enclosing(
            cx - radius - 1.,
            cy - radius - 1.,
            cx + radius + 1.,
            cy + radius + 1.,
        ),
    ) else {
        return;
    };
    let opacity = Coverage::new(radius, alpha);
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let a = opacity.at(dx * dx + dy * dy);
            if a != 0 {
                let px = &mut surface.buf[y * surface.w + x];
                *px = blended(*px, color, a);
            }
        }
    }
}

/// Discs and strokes need a square root only on the antialiased rim.
/// Keep a small guard on both sides so rounding at the ends of the
/// ramp is identical to sampling the full distance field.
struct Coverage {
    inner: f32,
    outer: f32,
    radius: f32,
    alpha: u32,
}

impl Coverage {
    fn new(radius: f32, alpha: u8) -> Self {
        let inner = (radius - 0.501).max(0.);
        let outer = radius + 0.501;
        Self {
            inner: inner * inner,
            outer: outer * outer,
            radius,
            alpha: u32::from(alpha),
        }
    }

    #[inline]
    fn at(&self, distance2: f32) -> u32 {
        if distance2 > self.outer {
            return 0;
        }
        if distance2 < self.inner {
            return self.alpha;
        }
        let coverage = (self.radius - libm::sqrtf(distance2) + 0.5).clamp(0., 1.);
        (coverage * self.alpha as f32) as u32
    }
}

/// Soft light inside `clip`: `alpha` at the center fading smoothly to
/// nothing at `radius`. Rows are walked as slices over the span the circle
/// covers, which keeps this cheap in unoptimized builds. `wobble` is
/// `(amplitude px, phase)`: each row is shifted sideways along a sine, the
/// shimmer of hot air; `(0.0, 0.0)` draws a plain glow.
pub(super) fn radial_glow(
    surface: &mut Surface<'_>,
    clip: ShellRect,
    cx: f32,
    cy: f32,
    radius: f32,
    color: Rgb,
    alpha: u8,
    wobble: (f32, f32),
) {
    if let Some((mut dense, map)) = surface.dense() {
        return radial_glow(
            &mut dense,
            map.place(clip),
            map.real(cx),
            map.real(cy),
            map.real(radius),
            color,
            alpha,
            (map.real(wobble.0), wobble.1),
        );
    }
    if recorded(
        surface,
        clip,
        [cx, cy, radius, 0.],
        super::draw_list::GLOW,
        [wobble.0, wobble.1, 0.],
        color,
        alpha as f32,
    ) {
        return;
    }

    if radius <= 0.0 {
        return;
    }
    let Some((x0, y0, x1, y1)) = clipped(surface, clip) else {
        return;
    };
    let r2 = radius * radius;
    let scale = alpha as f32 / (r2 * r2);
    for y in y0..y1 {
        let dy = y as f32 + 0.5 - cy;
        let rest = r2 - dy * dy;
        if rest <= 0.0 {
            continue;
        }
        let half = libm::sqrtf(rest);
        let cx = if wobble.0 == 0.0 {
            cx
        } else {
            cx + wobble.0 * libm::sinf(y as f32 * 0.11 + wobble.1)
        };
        let xs = (libm::floorf(cx - half) as i64).clamp(x0 as i64, x1 as i64) as usize;
        let xe = (libm::ceilf(cx + half) as i64).clamp(x0 as i64, x1 as i64) as usize;
        let row = y * surface.w;
        let Some(span) = surface.buf.get_mut(row + xs..row + xe) else {
            continue;
        };
        let mut dx = xs as f32 + 0.5 - cx;
        for px in span {
            let t = rest - dx * dx;
            dx += 1.0;
            if t > 0.0 {
                let a = (t * t * scale) as u32;
                if a != 0 {
                    *px = blended(*px, color, a.min(255));
                }
            }
        }
    }
}

/// A straight stroke from (x0, y0) to (x1, y1) with round ends.
pub(super) fn line(
    surface: &mut Surface<'_>,
    (x0, y0): (f32, f32),
    (x1, y1): (f32, f32),
    thickness: f32,
    color: Rgb,
    alpha: u8,
) {
    if let Some((mut dense, map)) = surface.dense() {
        return line(
            &mut dense,
            (map.real(x0), map.real(y0)),
            (map.real(x1), map.real(y1)),
            map.real(thickness),
            color,
            alpha,
        );
    }
    let rad = thickness * 0.5 + 1.;
    if recorded(
        surface,
        enclosing(
            x0.min(x1) - rad,
            y0.min(y1) - rad,
            x0.max(x1) + rad,
            y0.max(y1) + rad,
        ),
        [x0, y0, x1, y1],
        super::draw_list::LINE,
        [thickness, 0., 0.],
        color,
        alpha as f32,
    ) {
        return;
    }

    let opacity = Coverage::new(thickness / 2.0, alpha);
    let (dx, dy) = (x1 - x0, y1 - y0);
    let len2 = dx * dx + dy * dy;
    let Some((bx0, by0, bx1, by1)) = clipped(
        surface,
        enclosing(
            x0.min(x1) - rad,
            y0.min(y1) - rad,
            x0.max(x1) + rad,
            y0.max(y1) + rad,
        ),
    ) else {
        return;
    };
    // A long diagonal occupies a narrow span of each row. A point covered
    // by the stroke must be within rad on BOTH axes of the segment. This
    // also bounds work for lines crossing the eye plane of a camera.
    let spans = dy.abs() > rad * 2. && bx1 - bx0 > 8;
    let slope = if spans { dx / dy } else { 0. };
    let reach = rad * (1. + slope.abs());
    for y in by0..by1 {
        let (start, end) = if spans {
            let centre = x0 + (y as f32 + 0.5 - y0) * slope;
            (
                bx0.max((centre - reach) as usize),
                bx1.min(libm::ceilf(centre + reach) as usize),
            )
        } else {
            (bx0, bx1)
        };
        for x in start..end {
            let (px, py) = (x as f32 + 0.5 - x0, y as f32 + 0.5 - y0);
            let along = if len2 > 0.0 {
                ((px * dx + py * dy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (ex, ey) = (px - dx * along, py - dy * along);
            let a = opacity.at(ex * ex + ey * ey);
            if a != 0 {
                let pixel = &mut surface.buf[y * surface.w + x];
                *pixel = blended(*pixel, color, a);
            }
        }
    }
}

/// A full ring centered on (cx, cy).
pub(super) fn ring(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    color: Rgb,
    alpha: u8,
) {
    if let Some((mut dense, map)) = surface.dense() {
        return ring(
            &mut dense,
            map.real(cx),
            map.real(cy),
            map.real(radius),
            map.real(thickness),
            color,
            alpha,
        );
    }
    let rad = radius + thickness * 0.5 + 1.;
    if recorded(
        surface,
        enclosing(cx - rad, cy - rad, cx + rad, cy + rad),
        [cx, cy, radius, thickness],
        super::draw_list::RING,
        [0.; 3],
        color,
        alpha as f32,
    ) {
        return;
    }

    let outer = radius + thickness / 2.0;
    let inner = radius - thickness / 2.0;
    let x0 = libm::floorf(cx - outer - 1.0) as i32;
    let x1 = libm::ceilf(cx + outer + 1.0) as i32;
    let y0 = libm::floorf(cy - outer - 1.0) as i32;
    let y1 = libm::ceilf(cy + outer + 1.0) as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = libm::sqrtf(dx * dx + dy * dy);
            let cov = (outer - d + 0.5).clamp(0.0, 1.0) * (d - inner + 0.5).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(surface, x, y, color, (cov * alpha as f32) as u32);
            }
        }
    }
}

/// Upper half of a ring centered on (cx, cy): the rising-sun arc of the
/// brand mark.
pub(super) fn stroke_upper_arc(
    surface: &mut Surface<'_>,
    cx: f32,
    cy: f32,
    radius: f32,
    thickness: f32,
    color: Rgb,
) {
    if let Some((mut dense, map)) = surface.dense() {
        return stroke_upper_arc(
            &mut dense,
            map.real(cx),
            map.real(cy),
            map.real(radius),
            map.real(thickness),
            color,
        );
    }
    let rad = radius + thickness * 0.5 + 1.;
    if recorded(
        surface,
        enclosing(cx - rad, cy - rad, cx + rad, cy),
        [cx, cy, radius, thickness],
        super::draw_list::RING,
        [1., 0., 0.],
        color,
        255.,
    ) {
        return;
    }

    let outer = radius + thickness / 2.0;
    let inner = radius - thickness / 2.0;
    let x0 = libm::floorf(cx - outer - 1.0) as i32;
    let x1 = libm::ceilf(cx + outer + 1.0) as i32;
    let y0 = libm::floorf(cy - outer - 1.0) as i32;
    let y1 = libm::ceilf(cy) as i32;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = x as f32 + 0.5 - cx;
            let dy = y as f32 + 0.5 - cy;
            let d = libm::sqrtf(dx * dx + dy * dy);
            let cov = (outer - d + 0.5).clamp(0.0, 1.0) * (d - inner + 0.5).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(surface, x, y, color, (cov * 255.0) as u32);
            }
        }
    }
}

/// The width of `s` in units: what it takes at the shell's scale, rounded
/// up, so that what is laid out by it has room for it.
pub(super) fn measure(s: &str, style: VectorTextStyle) -> i32 {
    let scale = super::scale::shell_scale();
    if scale.is_one() {
        return vtext::measure(s, style);
    }
    let map = Pixels::of(scale, 0, 0);
    let quarters = scale.quarters() as i32;
    (vtext::measure(s, scaled_style(style, map)) * 4 + quarters - 1) / quarters
}

/// Draws `s` with its line box top at `y`, clipped to `[x, x + max_w)`.
pub(super) fn text(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    max_w: i32,
) -> i32 {
    if let Some((mut dense, map)) = surface.dense() {
        let quarters = map.scale.quarters() as i32;
        let (x, y, max_w) = (map.x(x), map.y(y), map.scale.px(max_w.max(0)));
        let w = text(&mut dense, x, y, scaled_style(style, map), s, max_w);
        return (w * 4 + quarters - 1) / quarters;
    }
    if let Some(scene) = surface.scene.as_mut() {
        return scene.text(x, y, style, s, max_w, 0, surface.h as i32);
    }
    if let Some(clip) = surface.clip {
        // Preserve the full pen advance even when the first glyph is clipped.
        let max_w = max_w.min(clip.right() - x);
        text_in_rows(surface, x, y, style, s, max_w, clip.y, clip.bottom());
        return vtext::measure(s, style).min(max_w.max(0));
    }

    vtext::draw_text(surface.buf, surface.w, surface.h, x, y, style, s, max_w)
}

/// Draws `s` ending at `right`; text wider than `max_w` keeps its start.
pub(super) fn text_right(
    surface: &mut Surface<'_>,
    right: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    max_w: i32,
) -> i32 {
    let w = measure(s, style).min(max_w.max(0));
    let _ = text(surface, right - w, y, style, s, w + 1);
    w
}

pub(super) fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let t = t.clamp(0.0, 1.0);
    core::array::from_fn(|i| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8)
}

/// Draws `s` like `text`, but only inside rows `[clip_y0, clip_y1)`.
fn text_in_rows(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    s: &str,
    max_w: i32,
    clip_y0: i32,
    clip_y1: i32,
) {
    if let Some((mut dense, map)) = surface.dense() {
        return text_in_rows(
            &mut dense,
            map.x(x),
            map.y(y),
            scaled_style(style, map),
            s,
            map.scale.px(max_w.max(0)),
            map.y(clip_y0),
            map.y(clip_y1),
        );
    }
    if let Some(scene) = surface.scene.as_mut() {
        scene.text(x, y, style, s, max_w, clip_y0, clip_y1);
        return;
    }

    let (clip_y0, clip_y1, max_w) = match surface.clip {
        Some(clip) => (
            clip_y0.max(clip.y),
            clip_y1.min(clip.bottom()),
            max_w.min(clip.right() - x),
        ),
        None => (clip_y0, clip_y1, max_w),
    };
    let y0 = clip_y0.clamp(0, surface.h as i32) as usize;
    let y1 = clip_y1.clamp(0, surface.h as i32) as usize;
    if y0 >= y1 {
        return;
    }
    let w = surface.w;
    // Keep the full stride, but make the left edge the rasterizer's
    // origin. Advancing the pen as usual crops a partial first glyph.
    let left = surface.clip.map_or(0, |clip| clip.x.clamp(0, w as i32));
    let max_w = max_w.min((w as i32).saturating_sub(x));
    if let Some(rows) = surface.buf.get_mut(y0 * w + left as usize..y1 * w) {
        let _ = vtext::draw_text(
            rows,
            w,
            y1 - y0,
            x.saturating_sub(left),
            y - y0 as i32,
            style,
            s,
            max_w,
        );
    }
}

/// A value changing from `old` to `new`; `t` runs 0 to 1. Characters that
/// differ roll: the old one leaves upward and fades into `bg`, the new one
/// arrives from below. Characters that stay keep still. At `t >= 1` this is
/// exactly `text(new)`.
pub(super) fn text_roll(
    surface: &mut Surface<'_>,
    x: i32,
    y: i32,
    style: VectorTextStyle,
    old: &str,
    new: &str,
    t: f32,
    max_w: i32,
    bg: Rgb,
) -> i32 {
    if t >= 1.0 || old == new {
        return text(surface, x, y, style, new, max_w);
    }
    let (ascent, descent) = vtext::line_metrics_of(style.face, style.px);
    let line_h = ascent - descent + 1;
    let travel = line_h as f32;
    let mut buf = [0u8; 4];
    let count = old.chars().count().max(new.chars().count());
    let (mut old_chars, mut new_chars) = (old.chars(), new.chars());
    for i in 0..count {
        let (was, now) = (old_chars.next(), new_chars.next());
        let was_x = vtext::pen_offset(old, style, i);
        let now_x = vtext::pen_offset(new, style, i);
        let mut glyph = |ch: char, gx: i32, dy: f32, strength: f32| {
            if gx >= max_w {
                return;
            }
            let faded = VectorTextStyle {
                color: mix(bg, style.color, strength),
                ..style
            };
            text_in_rows(
                surface,
                x + gx,
                y + dy as i32,
                faded,
                ch.encode_utf8(&mut buf),
                max_w - gx,
                y,
                y + line_h,
            );
        };
        if was == now && was_x == now_x {
            if let Some(ch) = now {
                glyph(ch, now_x, 0.0, 1.0);
            }
            continue;
        }
        if let Some(ch) = was {
            glyph(ch, was_x, -travel * t, 1.0 - t);
        }
        if let Some(ch) = now {
            glyph(ch, now_x, travel * (1.0 - t), t);
        }
    }
    // The width follows the change, so that what stands after the value
    // moves with it instead of jumping.
    // (Advances as `text` reports them, so both ends match a plain draw.)
    let advance = |s: &str| vtext::pen_offset(s, style, s.chars().count()) as f32;
    let (from, to) = (advance(old), advance(new));
    ((from + (to - from) * t) as i32).min(max_w.max(0))
}

/// A right-aligned label changing from `old` to `new`: the old one fades
/// into `bg`, then the new one fades in. At `t >= 1` this is `text_right(new)`.
pub(super) fn text_right_fade(
    surface: &mut Surface<'_>,
    right: i32,
    y: i32,
    style: VectorTextStyle,
    old: &str,
    new: &str,
    t: f32,
    max_w: i32,
    bg: Rgb,
) -> i32 {
    if t >= 1.0 || old == new {
        return text_right(surface, right, y, style, new, max_w);
    }
    let (shown, strength) = if t < 0.5 {
        (old, 1.0 - t * 2.0)
    } else {
        (new, t * 2.0 - 1.0)
    };
    let faded = VectorTextStyle {
        color: mix(bg, style.color, strength),
        ..style
    };
    let _ = text_right(surface, right, y, faded, shown, max_w);
    measure(new, style).min(max_w.max(0))
}

/// Line box top that centers text of size `px` on `center_y`.
pub(super) const fn text_top(center_y: i32, px: u16) -> i32 {
    center_y - (px as i32 * 39 + 50) / 100 - 2
}

/// History line with a soft area fill and an end marker. `scale_max` is the
/// value drawn at the top of `r`; `guide` draws a dashed level across it.
pub(super) fn sparkline(
    surface: &mut Surface<'_>,
    r: ShellRect,
    values: &[u16],
    scale_max: u32,
    color: Rgb,
    guide: Option<(u32, Rgb, &str)>,
    enter: Option<(u16, f32)>,
) {
    if r.w < 8 || r.h < 6 {
        return;
    }
    let max = scale_max.max(1) as f32;
    let span = (r.h - 3) as f32;
    let y_of = |v: u32| r.y as f32 + 1.5 + span - (v as f32).min(max) * span / max;
    if let Some((level, guide_color, label)) = guide {
        let gy = libm::roundf(y_of(level)) as i32;
        // The caption sits just above the level; the caller leaves a line of
        // room above `r` for a level near the top.
        let label_style = surface.th.text(11, guide_color);
        let label_y = gy - 15;
        let _ = text(surface, r.x, label_y, label_style, label, r.w / 2);
        let mut x = r.x;
        while x < r.right() {
            blend_rect(
                surface,
                ShellRect {
                    x,
                    y: gy,
                    w: 3.min(r.right() - x),
                    h: 1,
                },
                guide_color,
                190,
            );
            x += 7;
        }
    }
    let n = values.len();
    if n < 2 {
        return;
    }
    let step = (r.w - 1) as f32 / (n - 1) as f32;
    let bottom = r.bottom();
    // While a new sample enters, the curve sits `shift` steps to the right
    // of its place and the sample it pushed out is still its first point.
    let (left_out, shift) = match enter {
        Some((dropped, remaining)) => (dropped as u32, remaining.clamp(0.0, 1.0)),
        None => (values[0] as u32, 0.0),
    };
    let value_at = |i: i32| -> u32 {
        if i < 0 {
            left_out
        } else {
            values[(i as usize).min(n - 1)] as u32
        }
    };
    let lowest = if shift > 0.0 { -1 } else { 0 };
    for x in r.x..r.right() {
        let t = (x - r.x) as f32 / step - shift;
        let i = (libm::floorf(t) as i32).clamp(lowest, n as i32 - 2);
        let f = t - i as f32;
        if f > 1.0 {
            // To the right of the newest point while it is still entering.
            continue;
        }
        let (ya, yb) = (y_of(value_at(i)), y_of(value_at(i + 1)));
        let y = ya * (1.0 - f) + yb * f;
        // Area under the curve fades toward the baseline.
        let top = libm::floorf(y) as i32;
        for py in top..bottom {
            let depth = (py - top) as u32 * 255 / (bottom - top).max(1) as u32;
            blend_px(surface, x, py, color, (40u32 * (255 - depth)) / 255);
        }
        // 1.6 px anti-aliased stroke.
        let slope = libm::fabsf(yb - ya) / step;
        let half = 0.8 * libm::sqrtf(1.0 + slope * slope);
        let y0 = (libm::floorf(y - half - 1.0) as i32).max(r.y);
        let y1 = (libm::ceilf(y + half + 1.0) as i32).min(bottom);
        for py in y0..y1 {
            let d = libm::fabsf(py as f32 + 0.5 - y);
            let cov = (half - d + 0.5).clamp(0.0, 1.0);
            if cov > 0.0 {
                blend_px(surface, x, py, color, (cov * 255.0) as u32);
            }
        }
    }
    let lx = (r.right() - 3) as f32;
    let newest = y_of(values[n - 1] as u32);
    let before = y_of(values[n - 2] as u32);
    let ly = (before * shift + newest * (1.0 - shift)).clamp(r.y as f32 + 3.0, bottom as f32 - 3.0);
    fill_circle(surface, lx, ly, 2.5, [0xF2, 0xF5, 0xFF], 255);
}

//! Four geometry samples per display pixel for the software fallback.
//! Process a strip at a time. In particular, never allocate a 7680 by
//! 4320 color buffer in the guest or filter letters and window edges.
use super::{Brush, CIRCLE, LINE, ShellDrawList, ShellRect, TRIANGLE, Vec, paint};
use paint::Surface;

impl ShellDrawList {
    pub(in super::super) fn project(
        surface: &mut Surface<'_>,
        area: ShellRect,
        draw: impl Fn(&mut Surface<'_>) -> Option<()>,
    ) -> Option<()> {
        if let Some(scene) = surface.scene.as_ref() {
            let start = scene.brushes.len();
            draw(surface)?;
            let scene = surface.scene.as_mut()?;
            scene.projected = Some((start, scene.brushes.len(), scene.bounds_of()));
            return Some(());
        }
        if surface.buf.is_empty() {
            return Some(());
        }
        let mut list = Self::new(surface.w, surface.h);
        list.set_clip(Some(area));
        let mut recorder = Surface {
            buf: &mut [],
            w: surface.w,
            h: surface.h,
            th: surface.th,
            scene: Some(&mut list),
            dots: None,
            clip: Some(area),
            map: None,
        };
        draw(&mut recorder)?;
        let (w, h) = surface.pixels();
        let view = ShellRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        };
        let clip = surface.clip.unwrap_or_else(|| surface.place(area));
        #[cfg(not(feature = "dawn-virgl"))]
        list.paint_sky(surface, view, clip);
        if !list.valid || !resolve(surface, &list.brushes, view, clip) {
            // No geometry was written. Preserve the background, then use
            // the original single-sample pass under memory pressure.
            drop(list);
            draw(surface)?;
        }
        Some(())
    }
}

fn average(a: u32, b: u32, c: u32, d: u32) -> u32 {
    // Add red and blue together with enough space between the lanes.
    let rb = |x| x & 0x00ff00ff;
    let g = |x| x & 0x0000ff00;
    0xff000000
        | rb((rb(a) + rb(b) + rb(c) + rb(d) + 0x00020002) >> 2)
        | g((g(a) + g(b) + g(c) + g(d) + 0x200) >> 2)
}

pub(super) fn resolve(
    s: &mut Surface<'_>,
    brushes: &[Brush],
    view: ShellRect,
    clip: ShellRect,
) -> bool {
    const BAND: usize = 32;
    let x = clip.x.max(view.x);
    let y = clip.y.max(view.y);
    let right = clip.right().min(view.right());
    let bottom = clip.bottom().min(view.bottom());
    if x >= right || y >= bottom || brushes.is_empty() {
        return true;
    }
    if brushes
        .iter()
        .any(|b| !matches!(b.params[0] as u8, TRIANGLE | LINE | CIRCLE))
    {
        return false;
    }
    let width = (right - x) as usize;
    let rows = (bottom - y) as usize;
    let (stride, height) = s.pixels();
    if stride.checked_mul(height).is_none_or(|n| n > s.buf.len()) {
        return false;
    }
    let capacity = 4 * width * BAND.min(rows);
    let mut buf = Vec::new();
    if buf.try_reserve_exact(capacity).is_err() {
        return false;
    }
    buf.resize(capacity, 0);
    let scale = s.map.map_or(1., |m| m.real(1.));
    let left = (x - view.x) as usize;
    for offset in (0..rows).step_by(BAND) {
        let n = BAND.min(rows - offset);
        let top = (y - view.y) as usize + offset;
        let origin = (y + offset as i32) as f32;
        let mut band = Surface {
            buf: &mut buf[..width * n * 4],
            w: width * 2,
            h: n * 2,
            th: s.th,
            scene: None,
            dots: None,
            clip: None,
            map: None,
        };
        for row in 0..n {
            let src = (top + row) * stride + left;
            let dst = row * 4 * width;
            let (a, b) = band.buf[dst..dst + 4 * width].split_at_mut(2 * width);
            for (&px, pair) in s.buf[src..src + width].iter().zip(a.chunks_exact_mut(2)) {
                pair.fill(px);
            }
            b.copy_from_slice(a);
        }
        for b in brushes {
            let [bx, by, bw, bh] = b.bounds;
            if (by + bh) * scale <= origin
                || by * scale >= origin + n as f32
                || (bx + bw) * scale <= x as f32
                || bx * scale >= right as f32
            {
                continue;
            }
            let [r, g, blue, alpha] = b.color;
            let rgb = [r as u8, g as u8, blue as u8];
            let [u, v, z, t] = b.geometry;
            let sx = |u: f32| (u * scale - x as f32) * 2.;
            let sy = |v: f32| (v * scale - origin) * 2.;
            // A stroke or disc can have its own clip inside the viewport.
            // Binning alone only tests whether that clip meets the strip.
            // Triangles were already clipped at their exact intersections.
            band.clip = if b.params[0] as u8 == TRIANGLE {
                None
            } else {
                let [l, t, w, h] = b.bounds.map(|v| v as i32);
                let bounds = s.place(ShellRect { x: l, y: t, w, h });
                Some(ShellRect {
                    x: (bounds.x - x) * 2,
                    y: (bounds.y - y - offset as i32) * 2,
                    w: bounds.w * 2,
                    h: bounds.h * 2,
                })
            };
            match b.params[0] as u8 {
                TRIANGLE => paint::projected_spans(
                    &mut band,
                    [
                        [sx(u), sy(v)],
                        [sx(z), sy(t)],
                        [sx(b.params[1]), sy(b.params[2])],
                    ],
                    rgb,
                    alpha as u8,
                ),
                LINE => paint::line(
                    &mut band,
                    (sx(u), sy(v)),
                    (sx(z), sy(t)),
                    b.params[1] * scale * 2.,
                    rgb,
                    alpha as u8,
                ),
                _ => paint::fill_circle(&mut band, sx(u), sy(v), z * scale * 2., rgb, alpha as u8),
            }
        }
        for row in 0..n {
            let dst = (top + row) * stride + left;
            let src = row * 4 * width;
            let (a, b) = band.buf[src..src + 4 * width].split_at(2 * width);
            for ((px, u), v) in s.buf[dst..dst + width]
                .iter_mut()
                .zip(a.chunks_exact(2))
                .zip(b.chunks_exact(2))
            {
                *px = average(u[0], u[1], v[0], v[1]);
            }
        }
    }
    true
}

fn outside(
    [x, y, w, h]: [f32; 4],
    [l, t, r, b]: [f32; 4],
) -> impl DoubleEndedIterator<Item = [f32; 4]> {
    [
        [x, y, w, t - y],
        [x, b, w, y + h - b],
        [x, t, l - x, b - t],
        [r, t, x + w - r, b - t],
    ]
    .into_iter()
    .filter(|q| q[2] > 0. && q[3] > 0.)
}

impl ShellDrawList {
    /// Trim the last full-viewport underpainting only when serializing
    /// an already resident world. Its depth-tested sky or an opaque face
    /// covers each sample. Keep the underpainting for all software, cold
    /// and reference frames, where the projection can still be translucent.
    pub(crate) fn occlude_sky(&mut self, range: [u32; 2]) -> [u32; 2] {
        let [begin, end] = range;
        if !self.resident_world || begin == 0 || begin != end {
            return range;
        }
        let Some(world) = self.world else {
            return range;
        };
        let at = begin as usize - 1;
        let Some(resolve) = self.brushes.get(at) else {
            return range;
        };
        let [left, top, w, h] = world.area.map(|v| v as f32);
        if resolve.params != [9., 1., 0., 0.] || resolve.bounds != [left, top, w, h] {
            return range;
        }
        let count = self.brushes[..at]
            .iter()
            .rev()
            .take_while(|b| {
                let [x, y, width, height] = b.bounds;
                matches!(b.params[0] as u8, super::SOLID | super::GLOW)
                    && x >= left
                    && y >= top
                    && x + width <= left + w
                    && y + height <= top + h
            })
            .count();
        self.brushes.drain(at - count..at);
        [begin - count as u32; 2]
    }

    /// The surface is about to be drawn OVER the frame. Only elide the
    /// underlying desktop when the actual list has an opaque ground across
    /// the shell. In the split case the resident scene fills the middle.
    pub(crate) fn covers_shell(&self, range: [u32; 2]) -> bool {
        let [begin, end] = range;
        if !self.resident_world || self.density != 1 || begin == 0 || begin != end {
            return false;
        }
        let Some(world) = self.world else {
            return false;
        };
        let [x, y, w, h] = world.area.map(|v| v as f32);
        let Some(prefix) = self.brushes.get(..begin as usize) else {
            return false;
        };
        let Some((quad, ground)) = prefix.split_last() else {
            return false;
        };
        if quad.params != [9., 1., 0., 0.] || quad.bounds != [x, y, w, h] {
            return false;
        }
        let full = [0., 0., self.width as f32, self.height as f32];
        let solid = |b: &Brush| b.params[0] == super::SOLID as f32 && b.color[3] == 255.;
        if let Some(b) = ground.first().filter(|b| b.bounds == full) {
            if solid(b) {
                return true;
            }
            if b.params[0] == super::IMAGE as f32 && b.color[3] == 255. {
                // The backdrop, if any, occupies the first atlas tile.
                let side = b.geometry[2] as usize;
                let stride = self.atlas_width();
                return (1..=stride).contains(&side)
                    && b.geometry == [0., 0., side as f32, side as f32]
                    && self.atlas.len() >= side * stride
                    && self
                        .atlas
                        .chunks_exact(stride)
                        .take(side)
                        .all(|row| row[..side].iter().all(|v| v >> 24 == 255));
            }
        }
        if self.strip_backdrop && ground.len() >= 8 {
            let h = self.height / 8;
            let stride = self.atlas_width();
            // No shortcut unless all eight strips exactly cover the
            // surface and every sampled texel is opaque.
            if self.height == h * 8
                && h != 0
                && stride >= 1024
                && self.atlas.len() >= stride * 16
                && ground[..8].iter().enumerate().all(|(i, b)| {
                    b.bounds == [0., (i * h) as f32, self.width as f32, h as f32]
                        && b.geometry == [(128 * i) as f32, 0., 128., 16.]
                        && b.params[0] == super::IMAGE as f32
                        && b.color[3] == 255.
                })
                && self
                    .atlas
                    .chunks_exact(stride)
                    .take(16)
                    .all(|row| row[..1024].iter().all(|v| v >> 24 == 255))
            {
                return true;
            }
        }
        // cover_background inserts each piece at the same index.
        let mut brushes = ground.iter();
        outside(full, [x, y, x + w, y + h])
            .rev()
            .all(|rect| brushes.next().is_some_and(|b| solid(b) && b.bounds == rect))
    }

    /// Remove overdraw where an opaque rectangular scene is about to
    /// replace the ground and panels. These kinds address their shape
    /// in geometry coordinates. Atlas UVs depend on the original bounds
    /// and must remain untouched.
    pub(in super::super) fn cover_background(&mut self) {
        if self.opacity != 255 || self.density != 1 || self.brushes.len() > 1024 {
            return;
        }
        let [left, top, right, bottom] = self.bounds_of().map(|v| v as f32);
        for index in (0..self.brushes.len()).rev() {
            let original = self.brushes[index];
            if !matches!(
                original.params[0] as u8,
                super::SOLID | super::ROUND | super::GLOW
            ) {
                continue;
            }
            let [x, y, w, h] = original.bounds;
            let (l, t, r, b) = (
                x.max(left),
                y.max(top),
                (x + w).min(right),
                (y + h).min(bottom),
            );
            if (r - l) <= 0. || (b - t) <= 0. || (r - l) * (b - t) < 4096. {
                continue;
            }
            if self.brushes.try_reserve(3).is_err() {
                break;
            }
            self.brushes.remove(index);
            for bounds in outside(original.bounds, [l, t, r, b]) {
                self.brushes.insert(index, Brush { bounds, ..original });
            }
        }
    }
}

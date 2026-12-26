//! Software sky behind the projected geometry. Geometry and UI keep their
//! original sample rates. Reconstruct the rays from the same camera as the
//! resident renderer. The environment is in ordinary top-down RGB order.
//! Only the camera-dependent quantities are interpolated across a tile.
//! The plate itself gets a bilinear texture lookup at every pixel.

use super::super::spatial::{World, WorldView};
use super::{ShellDrawList, ShellRect, paint};
use paint::Surface;

type Color = [f32; 3];
const W: usize = 960;
const H: usize = 384;
const PLATE: usize = 3 * W * H;
const LAYERS: usize = 8;
const N: usize = 112;
const SIDE: usize = N + 1;
const STRIDE: usize = 2 * SIDE * LAYERS;
const SKY: &[u8; PLATE + STRIDE * SIDE] = include_bytes!("../../../../assets/spatial/cumulus.kgc");
const HORIZON: Color = [0.622, 0.756, 0.792];

#[inline]
fn mix(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smooth(low: f32, high: f32, value: f32) -> f32 {
    let t = ((value - low) / (high - low)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

#[inline]
fn rgb(u: f32, v: f32) -> Color {
    let x = (u * W as f32 - 0.5).clamp(0., (W - 1) as f32);
    let y = (v * H as f32 - 0.5).clamp(0., (H - 1) as f32);
    let i = (x as usize).min(W - 2);
    let j = (y as usize).min(H - 2);
    let (f, g) = (x - i as f32, y - j as f32);
    let at = 3 * (j * W + i);
    let block = &SKY[at..at + 3 * (W + 2)];
    let row = |k: usize| mix(f32::from(block[k]), f32::from(block[k + 3]), f);
    core::array::from_fn(|k| mix(row(k), row(k + 3 * W), g))
}

// The last row and column exactly repeat the first. Wrap independently
// for each density and light plane, including below the origin.
fn sample(layer: usize, x: f32, z: f32) -> [f32; 2] {
    let axis = |p: f32| {
        let p = p / 24.;
        let t = (p - libm::floorf(p)) * N as f32;
        let i = (t as usize).min(N - 1);
        (i, t - i as f32)
    };
    let (i, f) = axis(x);
    let (j, g) = axis(z);
    let offset = PLATE + j * STRIDE + 2 * layer * SIDE + i;
    let block = &SKY[offset..offset + STRIDE + SIDE + 2];
    let row = |k: usize| mix(f32::from(block[k]), f32::from(block[k + 1]), f);
    let at = |k: usize| mix(row(k), row(k + STRIDE), g) / 255.;
    [at(0), at(SIDE)]
}

// Intersect the same moving cloud deck as sky.frag.tgsi. Light is
// accumulated front-to-back. The horizon never divides by a tangent ray.
fn below(eye: Color, d: Color, time: f32) -> (Color, f32) {
    let down = -d[1];
    let fog = 0.95 * smooth(0.14, 0.65, down);
    if fog == 0. || eye[1] <= -7.3 {
        return (HORIZON, 0.);
    }
    let (dx, dz) = (d[0] / down, d[2] / down);
    let x = eye[0] + (eye[1] + 7.3) * dx + time * 0.042;
    let z = eye[2] + (eye[1] + 7.3) * dz + time * 0.016;
    let px = x + 1.67 * libm::sinf(z * 0.083);
    let pz = z + 1.67 * libm::cosf(x * 0.147);
    let mut cloud = [0.; 3];
    let mut room = 1.;
    for layer in 0..LAYERS {
        let j = layer as f32;
        let [density, light] = sample(layer, px + j * dx, pz + j * dz);
        let cover = (density * (1.67 - 0.67 * down)).clamp(0., 1.) * room;
        for k in 0..3 {
            let top = [0.739, 0.824, 0.865][k] - j * [0.078, 0.067, 0.049][k];
            cloud[k] += cover * mix(top, [1.18, 0.916, 0.777][k], 0.913 * light);
        }
        room -= cover;
        if room <= 0. {
            break;
        }
    }
    (core::array::from_fn(|k| cloud[k] + room * HORIZON[k]), fog)
}

#[derive(Clone, Copy)]
struct Light {
    // Two overlapping azimuth charts avoid a hard seam at the back.
    uv: [f32; 4],
    primary: f32,
    gain: Color,
    bias: Color,
}

impl Light {
    fn ray(d: Color, eye: Color, time: f32, daylight: f32) -> Self {
        let horizontal = libm::sqrtf(d[0] * d[0] + d[2] * d[2]);
        let angle = libm::atan2f(d[0], -d[2]);
        let latitude = libm::atan2f(d[1], horizontal);
        let x = angle - 0.12 + 0.1358 * 2.248;
        let y = 0.5455 - latitude / 0.901;
        let uv = [
            0.58 + 0.405 * libm::sinf(angle + 0.90),
            y + 0.084 * libm::sinf(4. * angle) * (y - 0.5455),
            x / 2.248,
            y,
        ];
        let primary = smooth(-0.003, 0.166, x) * (1. - smooth(2.08, 2.248, x));
        let [u, v, w] = [d[0] - 0.11797, d[1] - 0.1708, d[2] + 0.97822];
        let distance = libm::sqrtf(u * u + v * v + w * w);
        let halo = libm::expf(-6. * distance);
        let disk = libm::expf(-172. * distance);
        let high = smooth(0.36, 1.22, latitude);
        let painted = smooth(-0.008, 0.128, y);
        let low = smooth(0.91, 1.066, y);
        let (cloud, fog) = below(eye, d, time);
        let mut gain = [0.; 3];
        let mut bias = [0.; 3];
        for k in 0..3 {
            let top = mix([0.017, 0.321, 0.456][k], [0.012, 0.135, 0.287][k], high);
            let sky = mix(mix(top * (1. - painted), HORIZON[k], low), cloud[k], fog);
            let sun = [0.87, 0.445, 0.219][k] * halo * 0.146 + [1.3, 1.1, 0.74][k] * disk;
            let shade = [0.015, 0.097, 0.204][k] + [0.11, 0.06, 0.067][k] * halo;
            let level = mix([0.41, 0.543, 0.678][k], 1., daylight);
            gain[k] = level * painted * (1. - low) * (1. - fog);
            bias[k] = ((sky + sun) * level + shade * (1. - daylight)) * 255. + 0.5;
        }
        Self {
            uv,
            primary,
            gain,
            bias,
        }
    }

    #[inline]
    fn towards(self, next: Self, f: f32) -> Self {
        Self {
            uv: core::array::from_fn(|k| mix(self.uv[k], next.uv[k], f)),
            primary: mix(self.primary, next.primary, f),
            gain: core::array::from_fn(|k| mix(self.gain[k], next.gain[k], f)),
            bias: core::array::from_fn(|k| mix(self.bias[k], next.bias[k], f)),
        }
    }

    #[inline]
    fn pixel(self) -> u32 {
        let [a, b, c, d] = self.uv;
        let sky = if self.gain[0] == 0. {
            [0.; 3]
        } else if self.primary == 1. {
            rgb(c, d)
        } else if self.primary == 0. {
            rgb(a, b)
        } else {
            let left = rgb(a, b);
            let right = rgb(c, d);
            core::array::from_fn(|k| mix(left[k], right[k], self.primary))
        };
        paint::pack(core::array::from_fn(|k| {
            (sky[k] * self.gain[k] + self.bias[k]) as u8
        }))
    }
}

struct Sky {
    right: Color,
    up: Color,
    forward: Color,
    eye: Color,
    principal: [f32; 2],
    focal: f32,
    time: f32,
    daylight: f32,
}

impl Sky {
    fn new(world: &WorldView) -> Option<Self> {
        let [_, _, w, h] = world.area;
        let v = world.camera.map(f32::from_bits);
        if world.layer != World::Daybreak as u8
            || w == 0
            || h == 0
            || v[17] != -1.
            || v[15] <= 0.
            || v[..20].iter().any(|x| !x.is_finite())
        {
            return None;
        }
        let axis = |i: usize| [v[i] * 128., v[i + 1] * 128., v[i + 2] * 128.];
        let (right, up, forward) = (axis(0), axis(4), axis(8));
        Some(Self {
            right,
            up,
            forward,
            eye: core::array::from_fn(|k| -(v[3] * right[k] + v[7] * up[k] + v[11] * forward[k])),
            principal: [w as f32 * (0.5 + 0.5 * v[18]), h as f32 * 0.5],
            focal: v[15],
            time: v[16],
            daylight: v[19].clamp(0., 1.),
        })
    }

    fn point(&self, x: i32, y: i32) -> Light {
        let dx = (x as f32 + 0.5 - self.principal[0]) / self.focal;
        let dy = (self.principal[1] - y as f32 - 0.5) / self.focal;
        let v: Color =
            core::array::from_fn(|k| self.forward[k] + dx * self.right[k] + dy * self.up[k]);
        let length = libm::sqrtf(v[0] * v[0] + v[1] * v[1] + v[2] * v[2]);
        Light::ray(
            v.map(|a| a / length.max(1e-8)),
            self.eye,
            self.time,
            self.daylight,
        )
    }
}

impl ShellDrawList {
    /// A recorded range may be empty if the visible region contains sky
    /// alone. Keep the sky in the painter's order even at end-of-stream.
    pub(super) fn replay_sky(&self, index: usize, surface: &mut Surface<'_>, view: ShellRect) {
        if let Some((start, end, [left, top, right, bottom])) = self.projected
            && index == start
            && start <= end
            && end <= self.brushes.len()
        {
            self.paint_sky(
                surface,
                view,
                ShellRect {
                    x: left,
                    y: top,
                    w: right - left,
                    h: bottom - top,
                },
            );
        }
    }

    pub(super) fn paint_sky(&self, s: &mut Surface<'_>, view: ShellRect, clip: ShellRect) {
        let Some(ref world) = self.world else {
            return;
        };
        if self.resident_world || world.layer != World::Daybreak as u8 {
            return;
        }
        let Some(sky) = Sky::new(world) else {
            return;
        };
        let [x, y, w, h] = world.area.map(|a| a as i32);
        if x < 0 || y < 0 || w <= 0 || h <= 0 {
            return;
        }
        let left = view.x.max(clip.x).max(x);
        let top = view.y.max(clip.y).max(y);
        let right = view.right().min(clip.right()).min(x.saturating_add(w));
        let bottom = view.bottom().min(clip.bottom()).min(y.saturating_add(h));
        let (stride, height) = s.pixels();
        if left >= right
            || top >= bottom
            || stride != view.w as usize
            || height != view.h as usize
            || stride.checked_mul(height).is_none_or(|n| n > s.buf.len())
        {
            return;
        }
        // Keep tile origins in the viewport, not the damage rectangle.
        // Every pixel has exactly the same neighbours on a partial redraw.
        const STEP: i32 = 8;
        let first_x = left - (left - x) % STEP;
        let first_y = top - (top - y) % STEP;
        let fraction = |i: i32| i as f32 / STEP as f32;
        for row in (first_y..bottom).step_by(STEP as usize) {
            let row_end = row.saturating_add(STEP);
            let edge = |col| [sky.point(col - x, row - y), sky.point(col - x, row_end - y)];
            let mut a = edge(first_x);
            for col in (first_x..right).step_by(STEP as usize) {
                let col_end = col.saturating_add(STEP);
                let b = edge(col_end);
                let begin = left.max(col);
                let count = (right.min(col_end) - begin) as usize;
                for iy in top.max(row)..bottom.min(row_end) {
                    let v = fraction(iy - row);
                    let l = a[0].towards(a[1], v);
                    let r = b[0].towards(b[1], v);
                    let start = (iy - view.y) as usize * stride + (begin - view.x) as usize;
                    let out = &mut s.buf[start..start + count];
                    for (i, px) in out.iter_mut().enumerate() {
                        *px = l.towards(r, fraction(begin - col + i as i32)).pixel();
                    }
                }
                a = b;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::ShellThemeV1;
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn both_static_planes_are_the_original_low_tier_and_the_periodic_gpu_field() {
        let sha = |data: &[u8]| super::super::alloc::format!("{:x}", Sha256::digest(data));
        assert_eq!(
            sha(&SKY[..PLATE]),
            "79ddb30f22cda64e1fe422c778ce894b23cfdab4b76ab447eb39cbae1ac8f7e5"
        );
        assert_eq!(
            sha(&SKY[PLATE..]),
            "49c6ba790cba161a9d2cfb83d815925557f1b32ca2c8d55da493daafa8f3dc77"
        );
        assert_eq!(rgb(-2., -1.), [2., 94., 134.]);
        assert_eq!(rgb(4., 3.), [43., 123., 150.]);
        for j in 0..LAYERS {
            assert_eq!(sample(j, 0., 0.), sample(j, -24., 24.));
            assert_eq!(sample(j, 6., -18.), sample(j, -18., 6.));
        }
        let ray = |d| Light::ray(d, [0., 4., 0.], 7., 1.).pixel();
        assert_ne!(ray([0., 1., 0.]), ray([0., -1., 0.]));
        let a = ray([1e-7, 0., 1.]).to_le_bytes();
        let b = ray([-1e-7, 0., 1.]).to_le_bytes();
        assert!(a.iter().zip(b).all(|(x, y)| x.abs_diff(y) <= 1));
    }

    #[test]
    fn no_geometry_is_needed_to_clip_or_replay_the_same_absolute_sky_tiles() {
        let theme = ShellThemeV1::MIDNIGHT;
        let mut list = ShellDrawList::new(83, 43);
        let mut v = [0f32; 36];
        v[0] = 1. / 128.;
        v[5] = 1. / 128.;
        v[10] = -1. / 128.;
        v[15] = 37.;
        v[16] = 7.;
        v[17] = -1.;
        v[18] = 0.21;
        v[19] = 0.75;
        list.world = Some(WorldView {
            area: [3, 5, 73, 35],
            layer: World::Daybreak as u8,
            camera: v.map(f32::to_bits),
        });
        list.projected = Some((0, 0, [6, 3, 79, 38]));
        let mut all = [0; 83 * 43];
        assert!(list.render_cpu(&mut all, theme));
        for (i, &px) in all.iter().enumerate() {
            let inside = (6..76).contains(&(i % 83)) && (5..38).contains(&(i / 83));
            assert_eq!(inside, px != 0);
        }
        let mut region = [0; 21 * 17];
        for x in [0, 5, 10, 11, 17, 56, 62] {
            for y in [0, 4, 11, 26] {
                region.fill(0);
                let r = ShellRect { x, y, w: 21, h: 17 };
                assert!(list.render_region(&mut region, theme, r));
                for (n, &px) in region.iter().enumerate() {
                    let expected = all[(y as usize + n / 21) * 83 + x as usize + n % 21];
                    assert_eq!(expected, px);
                }
            }
        }
        for layer in [World::Nexus, World::Internet, World::Corridor, World::Ink] {
            list.world.as_mut().unwrap().layer = layer as u8;
            all.fill(0);
            assert!(list.render_cpu(&mut all, theme));
            assert_eq!(all, [0; 83 * 43]);
        }
    }
}

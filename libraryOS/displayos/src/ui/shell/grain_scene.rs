//! Immutable instance attributes for Dawn grain shaders. Positions are shell-local pixels.
use super::alloc::{sync::Arc, vec::Vec};

#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum GrainMotion {
    Enter,
    Leave,
    Boot,
}

/// Four float4 attributes. Each instance draws the ordered sprites of one grain.
/// All attributes are initialized floats, so the buffer has no padding to upload.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Grain {
    pub path: [f32; 4],  // departure.xy, arrival.xy
    pub curve: [f32; 4], // bend.xy, launch time, normalized row
    pub style: [f32; 4], // hash, auxiliary hash, rim, radius
    pub color: [f32; 4], // settled RGB and opacity, normalized
}
const _: () = assert!(core::mem::size_of::<Grain>() == 64);
pub struct GrainScene {
    pub motion: GrainMotion,
    pub data: Arc<Vec<u8>>,
    pub palette: [[f32; 4]; 3],
}
pub(super) fn instance_quad(data: &mut Vec<u8>) {
    for sprite in 0..3 {
        for (x, y) in [
            (-1., -1.),
            (1., -1.),
            (-1., 1.),
            (-1., 1.),
            (1., -1.),
            (1., 1.),
        ] {
            for f in [x, y, sprite as f32, 1.] {
                data.extend_from_slice(&f.to_le_bytes());
            }
        }
    }
}
impl GrainScene {
    pub fn from_records(
        motion: GrainMotion,
        grains: Vec<Grain>,
        palette: [[u8; 3]; 3],
    ) -> Option<Arc<Self>> {
        if grains.is_empty() {
            return None;
        }
        let count = grains.len();
        #[cfg(feature = "dawn-virgl-motion")]
        let count = if motion == GrainMotion::Enter {
            use core::sync::atomic::{AtomicU32, Ordering};
            static ENTER_NUMBER: AtomicU32 = AtomicU32::new(0);
            match ENTER_NUMBER.fetch_add(1, Ordering::Relaxed) {
                1 => 6600,
                2 => 50000,
                _ => count,
            }
        } else {
            count
        };
        // Three triangles pairs per instance preserve per-grain tail/head/glow order.
        let len = count
            .checked_mul(core::mem::size_of::<Grain>())?
            .checked_add(18 * 16)?;
        let mut data = Vec::new();
        data.try_reserve_exact(len).ok()?;
        instance_quad(&mut data);
        for i in 0..count {
            let grain = &grains[i % grains.len()];
            for word in grain
                .path
                .into_iter()
                .chain(grain.curve)
                .chain(grain.style)
                .chain(grain.color)
            {
                data.extend_from_slice(&word.to_le_bytes());
            }
        }
        Some(Arc::new(Self {
            motion,
            data: Arc::new(data),
            palette: palette
                .map(|[r, g, b]| [r as f32 / 255., g as f32 / 255., b as f32 / 255., 1.]),
        }))
    }
}

/// Reference for a sampled GPU layer. The lower layers have already been read
/// back. Reuse Dawn's pixel kernels and clip in shell-local coordinates.
pub fn paint_grain_reference(
    base: &mut [u32],
    width: usize,
    height: usize,
    shell: [i32; 4],
    motion: u8,
    time: f32,
    palette: [[f32; 4]; 3],
    records: &[u8],
) -> bool {
    use super::{dots, paint, theme::ShellThemeV1};
    let Some(area) = width.checked_mul(height) else {
        return false;
    };
    if base.len() != area || records.len() < 288 || (records.len() - 288) % 64 != 0 {
        return false;
    }
    let rgb = |c: [f32; 4]| [c[0], c[1], c[2]].map(|v| (v * 255. + 0.5).clamp(0., 255.) as u8);
    let [hot, warm, cool] = palette.map(rgb);
    let mut surface = paint::Surface {
        buf: base,
        w: width,
        h: height,
        th: ShellThemeV1::MIDNIGHT,
        dots: None,
        scene: None,
        map: None,
        clip: None,
    };
    let clip = super::ShellRect {
        x: shell[0],
        y: shell[1],
        w: shell[2],
        h: shell[3],
    };
    let sx = shell[0] as f32;
    let sy = shell[1] as f32;
    for record in records[288..].chunks_exact(64) {
        let v: [f32; 16] = core::array::from_fn(|i| {
            f32::from_le_bytes(record[i * 4..i * 4 + 4].try_into().unwrap())
        });
        let from = (v[0], v[1]);
        let to = (v[2], v[3]);
        let bend = (v[4], v[5]);
        let q = time;
        let depart = v[6];
        let yf = v[7];
        let h1 = v[8];
        let h2 = v[9];
        let rim = v[10] != 0.;
        let mut spot = |x: f32, y: f32, r: f32, col: [u8; 3], a: f32, glow: bool| {
            let (x, y) = (x + sx, y + sy);
            if glow {
                dots::glow(&mut surface, clip, x, y, r, col, a);
            } else if x - r >= sx
                && y - r >= sy
                && x + r < (shell[0] + shell[2]) as f32
                && y + r < (shell[1] + shell[3]) as f32
            {
                dots::dot(&mut surface, x, y, r, col, a);
            } else {
                // At the clip boundary preserve exactly the pixels outside the layer.
                let l = (libm::floorf(x - r - 1.) as i32).max(0);
                let t = (libm::floorf(y - r - 1.) as i32).max(0);
                let right = (libm::ceilf(x + r + 1.) as i32).min(width as i32);
                let bottom = (libm::ceilf(y + r + 1.) as i32).min(height as i32);
                let mut edges = heapless::Vec::<(usize, u32), 100>::new();
                for py in t..bottom {
                    for px in l..right {
                        if px < shell[0]
                            || py < shell[1]
                            || px >= shell[0] + shell[2]
                            || py >= shell[1] + shell[3]
                        {
                            let i = py as usize * width + px as usize;
                            let _ = edges.push((i, surface.buf[i]));
                        }
                    }
                }
                dots::dot(&mut surface, x, y, r, col, a);
                for (i, c) in edges {
                    surface.buf[i] = c;
                }
            }
        };
        match motion {
            0 => {
                let front = dots::clamp01((q - 0.56) / 0.36);
                if front >= 1. || yf < front - 0.015 {
                    continue;
                }
                let k = dots::seg(q, depart, depart + 0.34);
                if k <= 0. {
                    continue;
                }
                if k >= 1. {
                    let flash = dots::clamp01(1. - (q - depart - 0.34) / 0.1);
                    let (col, alpha) = if rim {
                        (warm, 0.5 + 0.5 * flash)
                    } else {
                        (cool, 0.28 + 0.62 * flash)
                    };
                    spot(
                        to.0,
                        to.1,
                        if rim { 1.05 } else { 0.9 },
                        if flash > 0.3 { hot } else { col },
                        alpha,
                        false,
                    );
                    if flash > 0.6 && h1 < 0.1 {
                        spot(to.0, to.1, 5., warm, (flash - 0.6) * 0.55, true);
                    }
                } else {
                    let e = 1. - libm::powf(1. - k, 5.);
                    let (x, y) = dots::flight(from, to, bend, (e - 0.07).max(0.));
                    spot(x, y, 0.7, warm, 0.22 * k, false);
                    let (x, y) = dots::flight(from, to, bend, e);
                    spot(
                        x,
                        y,
                        0.9 + 0.35 * (1. - e),
                        if k < 0.3 { hot } else { warm },
                        0.4 + 0.5 * k,
                        false,
                    );
                }
            }
            1 => {
                let stay = 1. - dots::clamp01((q - depart) / 0.42);
                if stay >= 1. {
                    if q >= 0.36 {
                        spot(to.0, to.1, 0.9, cool, 0.45, false);
                    }
                } else if stay > 0. {
                    let gone = 1. - stay;
                    spot(
                        to.0 + gone * gone * (34. + h1 * 60.)
                            + libm::sinf(gone * 4. + h1 * 6.) * 3.,
                        to.1 - gone * (10. + h2 * 34.),
                        0.5 + 0.6 * stay,
                        if gone < 0.15 {
                            hot
                        } else if gone < 0.5 {
                            warm
                        } else {
                            cool
                        },
                        stay * 0.85,
                        false,
                    );
                }
            }
            2 => {
                let col = rgb([v[12], v[13], v[14], v[15]]);
                let end = depart + 0.62;
                if q >= end {
                    let flash = 1. - dots::seg(q - end, 0., 0.26);
                    spot(
                        to.0,
                        to.1,
                        v[11] + 0.4 * flash,
                        paint::mix(col, hot, flash * 0.8),
                        v[15].max(flash * 0.9),
                        false,
                    );
                    if flash > 0.4 && h1 < 0.12 {
                        spot(to.0, to.1, 9., warm, (flash - 0.4) * 0.7, true);
                    }
                } else {
                    let k = dots::out_expo(dots::seg(q, depart, end));
                    if k > 0. {
                        for tail in (0..3).rev() {
                            let (x, y) =
                                dots::flight(from, to, bend, (k - tail as f32 * 0.035).max(0.));
                            spot(
                                x,
                                y,
                                1.5 - tail as f32 * 0.35,
                                if tail == 0 { hot } else { warm },
                                (if tail == 0 { 0.95 } else { 0.3 }) * (0.4 + 0.6 * k),
                                false,
                            );
                        }
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

//! The unused A channel below the glyphs holds eight horizontal slices of
//! density and sunlight. They are generated only on the first upload of a
//! new sky. Material reuse, time and camera motion do not rebuild the volume.

const N: usize = 112;
const SIDE: usize = N + 1;
const LAYERS: usize = 8;
const W: usize = SIDE * 2 * LAYERS;

fn cell(x: usize, z: usize, seed: usize) -> i32 {
    let mut v = ((seed << 16) | (z << 8) | x) as u32;
    v = (v ^ (v >> 16)).wrapping_mul(0x7feb_352d);
    v = (v ^ (v >> 15)).wrapping_mul(0x846c_a68b);
    ((v ^ (v >> 16)) >> 24) as i32
}

fn wave(x: usize, z: usize, count: usize, seed: usize) -> i32 {
    let axis = |p| {
        let phase: usize = p * count;
        let i = phase / N;
        let r = phase % N;
        let f = r * r * (3 * N - 2 * r) * 256 / (N * N * N);
        (i, (i + 1) % count, f as i32)
    };
    let mix = |a: i32, b: i32, t: i32| (a * (256 - t) + b * t + 128) >> 8;
    let (x0, x1, t) = axis(x);
    let (z0, z1, u) = axis(z);
    let at = |z| mix(cell(x0, z, seed), cell(x1, z, seed), t);
    mix(at(z0), at(z1), u) - 128
}

fn store(pixel: &mut u32, alpha: u32) {
    *pixel = (*pixel & 0x00ff_ffff) | (alpha << 24);
}

pub(super) fn fill(pixels: &mut [u32], stride: usize) -> Option<()> {
    // Two rows remain reserved for the RGB panel boundary on the right.
    if stride < W || pixels.len() < stride.checked_mul(SIDE + 2)? {
        return None;
    }
    let tile = &mut pixels[2 * stride..(SIDE + 2) * stride];
    for z in 0..N {
        for x in 0..N {
            let n = |count, seed| wave(x, z, count, seed);
            let bank = 4 * n(4, 1) + 2 * n(8, 2) + n(16, 3) + (n(32, 4) >> 1) + (n(64, 5) >> 2);
            for k in 0..LAYERS {
                let edge = (n(12, 6 + k) >> 1) + (n(26, 14 + k) >> 2) + (n(63, 22 + k) >> 2);
                let density = -166 + k as i32 * 66 + ((bank * 5) >> 3) + edge;
                let i = z * stride + 2 * k * SIDE + x;
                store(&mut tile[i], density.clamp(0, 255) as u32);
                store(&mut tile[i + SIDE], 255);
            }
        }
    }
    // Trace the oblique key light through the preceding slice. One unit
    // of height advances about (1, -7) texels over the 24-unit period.
    for k in 1..LAYERS {
        for z in 0..N {
            for x in 0..N {
                let trans = |x: usize, z: usize| {
                    let i = (z % N) * stride + 2 * (k - 1) * SIDE + x % N;
                    let lost = tile[i] >> 24;
                    let light = tile[i + SIDE] >> 24;
                    ((255 - lost) * light + 127) / 255
                };
                let up = z + N - 7;
                let amount =
                    trans(x, up) + trans(x + 2, up) + trans(x + 1, up - 1) + trans(x + 1, up + 1);
                let light = 14 + ((amount * 15 + 32) >> 6);
                store(
                    &mut tile[z * stride + (2 * k + 1) * SIDE + x],
                    light.min(255),
                );
            }
        }
    }
    // Duplicate only the wrapping alpha samples. The original RGB texels
    // are still the environment map, including when the two panels meet.
    for z in 0..N {
        for plane in 0..2 * LAYERS {
            let base = z * stride + plane * SIDE;
            let a = tile[base] >> 24;
            store(&mut tile[base + N], a);
        }
    }
    for x in 0..W {
        let a = tile[x] >> 24;
        store(&mut tile[N * stride + x], a);
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn periodic_light_and_density_preserve_rgb_ink_and_margins() {
        let w = 1920;
        let mut pixels = super::super::alloc::vec![0xffe1_49cd; w * 193];
        assert!(fill(&mut pixels[..(SIDE + 1) * w], w).is_none());
        assert!(fill(&mut pixels, W - 1).is_none());
        fill(&mut pixels, w).unwrap();
        let mut sha = Sha256::new();
        for (y, row) in pixels.chunks_exact(w).enumerate() {
            for (x, &p) in row.iter().enumerate() {
                assert_eq!(p & 0x00ff_ffff, 0xe1_49cd);
                if (2..SIDE + 2).contains(&y) && x < W {
                    if x % SIDE == N {
                        assert_eq!(p, row[x - N]);
                    }
                    if y == N + 2 {
                        assert_eq!(p, pixels[2 * w + x]);
                    }
                    sha.update([(p >> 24) as u8]);
                } else {
                    assert_eq!(p >> 24, 255);
                }
            }
        }
        assert_eq!(
            super::super::alloc::format!("{:x}", sha.finalize()),
            "49c6ba790cba161a9d2cfb83d815925557f1b32ca2c8d55da493daafa8f3dc77"
        );
    }
}

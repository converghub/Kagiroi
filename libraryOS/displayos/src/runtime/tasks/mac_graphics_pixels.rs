//! Independent byte oracle for the fixed two-source premultiplied composition.
//! It computes expected pixels, never a renderer completion or GPU verdict.
extern crate alloc;
use alloc::vec::Vec;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Geometry {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PixelHashes {
    pub rgb: [u8; 32],
    pub bgra: [u8; 32],
}

fn pixel_count(geometry: Geometry) -> Option<usize> {
    let count = (geometry.width as usize).checked_mul(geometry.height as usize)?;
    // The oracle belongs to the fixed GTK workloads: nothing it composes is
    // larger than their reference display.
    let limit = libos_common::mac_graphics_gtk_surface::REFERENCE_DISPLAY.pixels();
    (geometry.width != 0 && geometry.height != 0 && count as u64 <= limit).then_some(count)
}

// Keep the canonical little-endian BGRA/RGB byte streams independent of the
// target endian. Fixed stack chunks avoid a Sha256::update call per pixel;
// every owned byte still participates, with no padding or cached digest.
const HASH_PIXELS_PER_CHUNK: usize = 256;

pub(crate) fn bgra_digest(pixels: &[u32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    let mut encoded = [0u8; HASH_PIXELS_PER_CHUNK * 4];
    for chunk in pixels.chunks(HASH_PIXELS_PER_CHUNK) {
        for (pixel, bytes) in chunk.iter().zip(encoded.chunks_exact_mut(4)) {
            bytes.copy_from_slice(&pixel.to_le_bytes());
        }
        hash.update(&encoded[..chunk.len() * 4]);
    }
    hash.finalize().into()
}

pub(crate) fn hashes(pixels: &[u32], geometry: Geometry) -> Option<PixelHashes> {
    let count = pixel_count(geometry)?;
    if pixels.len() != count {
        return None;
    }
    let mut rgb = Sha256::new();
    let mut bgra = Sha256::new();
    let mut bgra_bytes = [0u8; HASH_PIXELS_PER_CHUNK * 4];
    let mut rgb_bytes = [0u8; HASH_PIXELS_PER_CHUNK * 3];
    for chunk in pixels.chunks(HASH_PIXELS_PER_CHUNK) {
        for (index, pixel) in chunk.iter().enumerate() {
            let bytes = pixel.to_le_bytes();
            bgra_bytes[index * 4..index * 4 + 4].copy_from_slice(&bytes);
            rgb_bytes[index * 3..index * 3 + 3].copy_from_slice(&[bytes[2], bytes[1], bytes[0]]);
        }
        bgra.update(&bgra_bytes[..chunk.len() * 4]);
        rgb.update(&rgb_bytes[..chunk.len() * 3]);
    }
    Some(PixelHashes {
        rgb: rgb.finalize().into(),
        bgra: bgra.finalize().into(),
    })
}
pub(crate) fn hashes_bytes(pixels: &[u8], geometry: Geometry) -> Option<PixelHashes> {
    if pixel_count(geometry)?.checked_mul(4)? != pixels.len() {
        return None;
    }
    let mut rgb = Sha256::new();
    let mut encoded = [0u8; HASH_PIXELS_PER_CHUNK * 3];
    for chunk in pixels.chunks(HASH_PIXELS_PER_CHUNK * 4) {
        for (index, b) in chunk.chunks_exact(4).enumerate() {
            encoded[index * 3..index * 3 + 3].copy_from_slice(&[b[2], b[1], b[0]]);
        }
        rgb.update(&encoded[..chunk.len() / 4 * 3]);
    }
    Some(PixelHashes {
        rgb: rgb.finalize().into(),
        bgra: Sha256::digest(pixels).into(),
    })
}
pub(crate) fn expected(
    background: &[u32],
    output: Geometry,
    gtk: &[u32],
    source: Geometry,
    x: u32,
    y: u32,
) -> Option<PixelHashes> {
    let pixels = compose(background, output, gtk, source, x, y)?;
    hashes(&pixels, output)
}
fn compose(
    background: &[u32],
    output: Geometry,
    gtk: &[u32],
    source: Geometry,
    x: u32,
    y: u32,
) -> Option<Vec<u32>> {
    if pixel_count(output)? != background.len() || pixel_count(source)? != gtk.len() {
        return None;
    }
    if x.checked_add(source.width)? > output.width
        || y.checked_add(source.height)? > output.height
        || background.iter().any(|p| *p >> 24 != 255)
    {
        return None;
    }
    let mut canvas = background.to_vec();
    for sy in 0..source.height as usize {
        for sx in 0..source.width as usize {
            let s = gtk[sy * source.width as usize + sx].to_le_bytes();
            let alpha = u32::from(s[3]);
            if s[..3].iter().any(|v| u32::from(*v) > alpha) {
                return None;
            }
            let index = (y as usize + sy) * output.width as usize + x as usize + sx;
            let d = canvas[index].to_le_bytes();
            let mut out = [0u8; 4];
            // UNORM8 premultiplied source-over, round nearest. The denominator
            // 255 is odd, so integer inputs never have a half-way tie.
            for c in 0..3 {
                out[c] =
                    u8::try_from(u32::from(s[c]) + (u32::from(d[c]) * (255 - alpha) + 127) / 255)
                        .ok()?;
            }
            out[3] = 255;
            canvas[index] = u32::from_le_bytes(out);
        }
    }
    Some(canvas)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn scalar_hashes(pixels: &[u32]) -> PixelHashes {
        let mut rgb = Sha256::new();
        let mut bgra = Sha256::new();
        for pixel in pixels {
            let bytes = pixel.to_le_bytes();
            bgra.update(bytes);
            rgb.update([bytes[2], bytes[1], bytes[0]]);
        }
        PixelHashes {
            rgb: rgb.finalize().into(),
            bgra: bgra.finalize().into(),
        }
    }
    #[test]
    fn chunk_boundaries_tails_and_complete_fixed_rasters_keep_scalar_digests() {
        for count in [1, 255, 256, 257, 511, 512, 513, 448 * 309, 1280 * 720] {
            let pixels: Vec<u32> = (0..count)
                .map(|i| {
                    (i as u32)
                        .wrapping_mul(0x09070503)
                        .rotate_left((i % 31) as u32)
                })
                .collect();
            let geometry = if count == 1280 * 720 {
                Geometry {
                    width: 1280,
                    height: 720,
                }
            } else if count == 448 * 309 {
                Geometry {
                    width: 448,
                    height: 309,
                }
            } else {
                Geometry {
                    width: count as u32,
                    height: 1,
                }
            };
            let expected = scalar_hashes(&pixels);
            assert_eq!(bgra_digest(&pixels), expected.bgra);
            assert_eq!(hashes(&pixels, geometry), Some(expected));
            let bytes: Vec<u8> = pixels.iter().flat_map(|p| p.to_le_bytes()).collect();
            assert_eq!(hashes_bytes(&bytes, geometry), Some(expected));
        }
        assert_eq!(bgra_digest(&[]), <[u8; 32]>::from(Sha256::digest([])));
    }
    #[test]
    fn alpha_zero_half_full_and_asymmetric_placement_have_independent_expected_bytes() {
        let bg = [
            0xff1e140a, 0xff3c3228, 0xff5a5046, 0xff786e64, 0xff968c82, 0xffb4aaa0,
        ];
        let source = [0, 0x80403020, 0xff030201];
        let output = Geometry {
            width: 3,
            height: 2,
        };
        let pixels = compose(
            &bg,
            output,
            &source,
            Geometry {
                width: 3,
                height: 1,
            },
            0,
            1,
        )
        .unwrap();
        assert_eq!(pixels[..3], bg[..3]);
        assert_eq!(pixels[3], bg[3]);
        assert_eq!(pixels[4], 0xff8b7661);
        assert_eq!(pixels[5], 0xff030201);
        assert_eq!(
            expected(
                &bg,
                output,
                &source,
                Geometry {
                    width: 3,
                    height: 1
                },
                0,
                1
            ),
            hashes(&pixels, output)
        );
    }
    #[test]
    fn malformed_premultiplied_opaque_extent_and_length_are_rejected() {
        let g = Geometry {
            width: 1,
            height: 1,
        };
        assert!(expected(&[0], g, &[0], g, 0, 0).is_none());
        assert!(expected(&[0xff123456], g, &[0x80123490], g, 0, 0).is_none());
        assert!(expected(&[0xff123456], g, &[0], g, 1, 0).is_none());
        assert!(hashes(&[], g).is_none());
        assert!(
            hashes(
                &[0],
                Geometry {
                    width: u32::MAX,
                    height: u32::MAX
                }
            )
            .is_none()
        );
    }
}

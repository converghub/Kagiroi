//! The day environment uses the lower rows of the ink texture, not the
//! window atlas. No new GPU object, mapping, or ownership transition. The
//! same Arc identifies all texels between the last flush and the next upload.
extern crate alloc;

#[cfg(any(test, feature = "dawn-virgl"))]
#[path = "weather.rs"]
mod weather;

use self::alloc::{sync::Arc, vec::Vec};

#[cfg(any(test, feature = "dawn-virgl"))]
const SOURCE: &[u8] = include_bytes!("../../../../../assets/spatial/cumulus.kgs");
#[cfg(not(any(test, feature = "dawn-virgl")))]
const SOURCE: &[u8] = &[];

const LEVELS: [[usize; 2]; 2] = [[1920, 768], [960, 384]];
#[cfg(any(test, feature = "dawn-virgl"))]
const BLOCK: usize = 32;
const MAX_ROWS: usize = 400;
type Pixels = Arc<Vec<u32>>;

/// Immutable layout of one material. A glyph brush keeps its absolute texel
/// coordinates. On the rows below, the two halves of the sky are adjacent
/// with one extra row on either edge of the cut for linear filtering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CloudBand {
    level: usize,
    narrow: bool,
    ink_width: usize,
    ink_rows: usize,
}

impl CloudBand {
    pub(crate) fn width(self) -> usize {
        self.ink_width.max(if self.narrow {
            3 * 384
        } else {
            2 * LEVELS[self.level][0]
        })
    }

    pub(crate) fn rows(self) -> usize {
        self.ink_rows
            + if self.narrow {
                320 + 2
            } else {
                LEVELS[self.level][1] / 2 + 1
            }
    }

    /// GrainDraw[16..20] is free in ink frames. The shell consumes the first
    /// four vectors. Only the day pass forwards this fifth one to its sky.
    pub(crate) fn sampler(self, w: u32, h: u32) -> [u32; 4] {
        let h = h.min(MAX_ROWS as u32);
        if self.width() > w as usize || self.rows() > h as usize {
            return [0; 4];
        }
        [
            1. / w as f32,
            1. / h as f32,
            // Negative denotes the same low tier in three rotated strips.
            if self.narrow {
                -960.
            } else {
                LEVELS[self.level][0] as f32
            },
            self.ink_rows as f32,
        ]
        .map(f32::to_bits)
    }

    pub(crate) fn prepare(
        ink: &[u32],
        ink_width: usize,
        previous: Option<(Self, &Pixels)>,
        fits: impl Fn(usize, usize) -> bool,
    ) -> Option<(Self, Pixels)> {
        if SOURCE.is_empty()
            || ink_width == 0
            || ink_width > 4096
            || !ink.len().is_multiple_of(ink_width)
        {
            return None;
        }
        let ink_rows = ink.len() / ink_width;
        if ink_rows > MAX_ROWS {
            return None;
        }
        for (level, narrow) in [(0, false), (1, false), (1, true)] {
            let band = Self {
                level,
                ink_width,
                ink_rows,
                narrow,
            };
            if band.rows() <= MAX_ROWS
                && fits(band.width(), band.rows())
                && let Some(pixels) = band.compose(ink, previous)
            {
                return Some((band, pixels));
            }
        }
        None
    }

    fn compose(self, ink: &[u32], previous: Option<(Self, &Pixels)>) -> Option<Pixels> {
        let w = self.width();
        let prefix = w * self.ink_rows;
        let compatible = previous.filter(|(old, pixels)| {
            old.level == self.level
                && old.narrow == self.narrow
                && old.width() == w
                && pixels.len() == old.rows() * w
        });
        // A moving camera usually changes only the vertex list. Compare the
        // short ink rows, avoiding another comparison of an immutable 6 MB sky.
        if let Some((old, pixels)) = compatible
            && old == self
            && pixels[..prefix]
                .chunks_exact(w)
                .zip(ink.chunks_exact(self.ink_width))
                .all(|(a, b)| &a[..self.ink_width] == b)
        {
            return Some(pixels.clone());
        }
        let mut result = Vec::new();
        let size = self.rows() * w;
        result.try_reserve_exact(size).ok()?;
        result.resize(prefix, 0);
        for (to, from) in result
            .chunks_exact_mut(w)
            .zip(ink.chunks_exact(self.ink_width))
        {
            to[..self.ink_width].copy_from_slice(from);
        }
        if let Some((old, pixels)) = compatible {
            result.extend_from_slice(&pixels[old.ink_rows * w..]);
        } else {
            result.resize(size, 0);
            if self.narrow {
                self.strips(&mut result[prefix..])?;
            } else {
                self.decode(SOURCE, &mut result[prefix..])?;
            }
        }
        Some(Arc::new(result))
    }

    /// At 1280x720 the 960x384 tier leaves room for 78 glyph rows if
    /// packed as three rotated 320x384 strips. Each strip has two overlap
    /// columns. Only this layout needs a temporary 1920x193 decode.
    fn strips(self, out: &mut [u32]) -> Option<()> {
        let standard = Self {
            level: 1,
            narrow: false,
            ink_width: 0,
            ink_rows: 0,
        };
        let mut source = Vec::new();
        let n = standard.width() * standard.rows();
        source.try_reserve_exact(n).ok()?;
        source.resize(n, 0);
        standard.decode(SOURCE, &mut source)?;
        let stride = self.width();
        for row in 0..322 {
            for panel in 0usize..3 {
                let x = (panel * 320 + row).saturating_sub(1).min(959);
                let start = row * stride + panel * 384;
                for (y, dst) in out[start..start + 384].iter_mut().enumerate() {
                    let at = if y < 192 {
                        y * 1920
                    } else {
                        (y - 191) * 1920 + 960
                    };
                    *dst = source[at + x] | 0xff00_0000;
                }
            }
        }
        // Fold the 16 alpha tiles at the boundary after four full slices.
        for row in 0..113 {
            for x in 0..1808 {
                let alpha = source[(row + 2) * 1920 + x] & 0xff00_0000;
                let at = (row + 2 + 113 * (x / 904)) * stride + x % 904;
                out[at] = (out[at] & 0x00ff_ffff) | alpha;
            }
        }
        Some(())
    }

    #[cfg(not(any(test, feature = "dawn-virgl")))]
    fn decode(self, _: &[u8], _: &mut [u32]) -> Option<()> {
        None
    }

    #[cfg(any(test, feature = "dawn-virgl"))]
    fn decode(self, mut src: &[u8], out: &mut [u32]) -> Option<()> {
        use miniz_oxide::inflate::{
            TINFLStatus,
            core::{DecompressorOxide, decompress, inflate_flags},
        };
        fn length(bytes: &mut &[u8]) -> Option<usize> {
            let (word, rest) = bytes.split_at_checked(4)?;
            *bytes = rest;
            Some(u32::from_le_bytes(word.try_into().ok()?) as usize)
        }
        if !src.starts_with(b"KGS2") {
            return None;
        }
        src = &src[4..];
        let large = length(&mut src)?;
        let small = length(&mut src)?;
        if large.checked_add(small)? != src.len() {
            return None;
        }
        let (hi, lo) = src.split_at_checked(large)?;
        src = [hi, lo][self.level];
        let [width, height] = LEVELS[self.level];
        let stride = self.width();
        let split = height / 2;
        if out.len() != stride * (split + 1) {
            return None;
        }
        // Fixed 32-row RGB blocks. Neither dimensions nor allocation sizes
        // come from compressed data. Check zlib, bytes consumed and produced.
        let mut block = Vec::new();
        block.try_reserve_exact(3 * width * BLOCK).ok()?;
        block.resize(3 * width * BLOCK, 0);
        let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
            | inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
        for y in (0..height).step_by(BLOCK) {
            let size = length(&mut src)?;
            let (packed, rest) = src.split_at_checked(size)?;
            src = rest;
            let result = decompress(&mut DecompressorOxide::new(), packed, &mut block, 0, flags);
            if result != (TINFLStatus::Done, packed.len(), block.len()) {
                return None;
            }
            for (n, row) in block.chunks_exact(3 * width).enumerate() {
                let y = y + n;
                let start = if y < split {
                    y * stride
                } else {
                    (y + 1 - split) * stride + width
                };
                let (mut r, mut g, mut b) = (0u8, 0u8, 0u8);
                for (dst, delta) in out[start..start + width]
                    .iter_mut()
                    .zip(row.chunks_exact(3))
                {
                    g = g.wrapping_add(delta[0]);
                    r = r.wrapping_add(delta[0]).wrapping_add(delta[1]);
                    b = b.wrapping_add(delta[0]).wrapping_add(delta[2]);
                    *dst = u32::from_le_bytes([b, g, r, 255]);
                }
            }
        }
        if !src.is_empty() {
            return None;
        }
        let last = (split - 1) * stride;
        out.copy_within(last..last + width, width);
        out.copy_within(stride + width..stride + 2 * width, split * stride);
        weather::fill(out, stride)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[test]
    fn both_tiers_reproduce_rgb_and_overlap_at_the_filter_seam() {
        for (level, expected) in [
            "cfbccf66d4e3435d98ae1232725e54d294464f686357cb0005436fb650d98ac1",
            "79ddb30f22cda64e1fe422c778ce894b23cfdab4b76ab447eb39cbae1ac8f7e5",
        ]
        .into_iter()
        .enumerate()
        {
            let [w, h] = LEVELS[level];
            let ink = [0x1234u32; 512];
            let (band, pixels) =
                CloudBand::prepare(&ink, 512, None, |x, y| x <= 2 * w && y <= 400).unwrap();
            assert_eq!(band.level, level);
            assert_eq!(&pixels[..512], &ink);
            let stride = band.width();
            assert_eq!(stride, 2 * w);
            let sky = &pixels[stride..];
            let mut digest = Sha256::new();
            let mut density = Sha256::new();
            let mut row = Vec::with_capacity(w * 3);
            for y in 0..h {
                row.clear();
                let start = if y < h / 2 {
                    stride * y
                } else {
                    stride * (y - h / 2 + 1) + w
                };
                let scanline = &sky[start..start + w];
                if y == h / 2 - 1 {
                    assert_eq!(scanline, &sky[w..stride]);
                }
                if y == h / 2 {
                    let edge = (h / 2) * stride;
                    assert_eq!(scanline, &sky[edge..edge + w]);
                }
                for &bgra in scanline {
                    let [b, g, r, a] = bgra.to_le_bytes();
                    density.update([a]);
                    row.extend_from_slice(&[r, g, b]);
                }
                digest.update(&row);
            }
            assert_eq!(alloc::format!("{:x}", digest.finalize()), expected);
            let sky_alpha = [
                "53746bca94eda5ad8b6dc425646184aa1d65b43f6a4bc51908f58e953a369c71",
                "87a3f86a470c7e38aa95438f32ee09879c47f7b7f79d70833f0a7447b564d63a",
            ];
            assert_eq!(alloc::format!("{:x}", density.finalize()), sky_alpha[level]);
        }
    }

    #[test]
    fn capacity_can_drop_a_tier_or_drop_the_sky_without_touching_the_ink() {
        let ink = alloc::vec![0x0617; 2048*208];
        let fit = |w, h| w <= 3840 && h <= 400;
        let (large, _) = CloudBand::prepare(&ink[..2048 * 15], 2048, None, fit).unwrap();
        assert_eq!((large.width(), large.rows()), (3840, 400));
        let (small, _) = CloudBand::prepare(&ink[..2048 * 16], 2048, None, fit).unwrap();
        assert_eq!((small.width(), small.rows()), (2048, 209));
        assert_eq!(
            small.sampler(2048, 4096).map(f32::from_bits),
            [1. / 2048., 1. / 400., 960., 16.]
        );
        assert_eq!(small.sampler(1920, 1080), [0; 4]);
        assert_eq!(small.sampler(2048, 208), [0; 4]);
        assert!(CloudBand::prepare(&ink, 2048, None, fit).is_none());
        assert!(CloudBand::prepare(&ink[..2048], 2048, None, |w, _| w <= 1919).is_none());
        assert!(CloudBand::prepare(&ink[..511], 512, None, fit).is_none());
        assert!(CloudBand::prepare(&ink, 0, None, fit).is_none());
        assert!(ink.iter().all(|&p| p == 0x0617));
    }

    #[test]
    fn a_moving_camera_shares_the_material_but_an_ink_edit_does_not() {
        let fit = |w, h| w <= 1920 && h <= 400;
        let mut ink = [37; 1024];
        let (band, old) = CloudBand::prepare(&ink, 512, None, fit).unwrap();
        let (_, same) = CloudBand::prepare(&ink, 512, Some((band, &old)), fit).unwrap();
        assert!(Arc::ptr_eq(&old, &same));
        ink[513] += 1;
        let (_, edited) = CloudBand::prepare(&ink, 512, Some((band, &old)), fit).unwrap();
        assert!(!Arc::ptr_eq(&old, &edited));
        let stride = band.width();
        assert_eq!(old[stride + 1], 37);
        assert_eq!(edited[stride + 1], 38);
        let (other, wider) = CloudBand::prepare(&ink, 1024, Some((band, &old)), fit).unwrap();
        assert_eq!(other.ink_rows, 1);
        assert_eq!(&old[2 * stride..], &wider[stride..]);
        assert_eq!(wider[513], 38);
    }

    #[test]
    fn three_strips_cover_a_720p_display_without_losing_texels_or_light() {
        let ink = alloc::vec![0x1023; 512 * 79];
        let fits = |w, h| w <= 1280 && h <= 400;
        assert!(CloudBand::prepare(&ink, 512, None, fits).is_none());
        let (narrow, packed) = CloudBand::prepare(&ink[..512 * 78], 512, None, fits).unwrap();
        assert_eq!((narrow.width(), narrow.rows()), (1152, 400));
        assert_eq!(
            narrow.sampler(1280, 720).map(f32::from_bits),
            [1. / 1280., 1. / 400., -960., 78.]
        );
        let sky = &packed[78 * 1152..];
        let (_, standard) =
            CloudBand::prepare(&[], 512, None, |w, h| w <= 1920 && h <= 400).unwrap();
        for y in 0..384 {
            let offset = if y < 192 {
                y * 1920
            } else {
                960 + (y - 191) * 1920
            };
            for x in 0..960 {
                let at = (1 + x % 320) * 1152 + x / 320 * 384 + y;
                let pixel = standard[offset + x] & 0x00ff_ffff;
                assert_eq!(sky[at] & 0x00ff_ffff, pixel);
                if x % 320 == 0 && x != 0 {
                    assert_eq!(
                        sky[321 * 1152 + (x / 320 - 1) * 384 + y] & 0x00ff_ffff,
                        pixel
                    );
                    assert_eq!(
                        sky[x / 320 * 384 + y] & 0x00ff_ffff,
                        standard[offset + x - 1] & 0x00ff_ffff
                    );
                }
            }
        }
        for z in 0..113 {
            for x in 0..1808 {
                let i = (2 + z + 113 * (x / 904)) * 1152 + x % 904;
                assert_eq!(sky[i] >> 24, standard[(2 + z) * 1920 + x] >> 24);
            }
        }
    }

    #[test]
    fn malformed_blocks_are_never_published() {
        let band = CloudBand {
            level: 0,
            narrow: false,
            ink_width: 512,
            ink_rows: 0,
        };
        let mut pixels = alloc::vec![0; band.width() * band.rows()];
        let mut data = SOURCE.to_vec();
        for i in [0, 4, 8, 12, 18, 71] {
            data[i] ^= 0x80;
            assert!(band.decode(&data, &mut pixels).is_none());
            data[i] ^= 0x80;
        }
        assert!(band.decode(&data[..data.len() - 1], &mut pixels).is_none());
        assert!(band.decode(&data, &mut pixels[1..]).is_none());
    }
}

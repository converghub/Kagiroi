//! The pictures of what lies on the shelf, as fields of colors.
//!
//! A package brings its picture as the PNG file its manifest names (`icon`),
//! which is read once ([`shell_picture`]); a package without one gets a sign
//! of its own, made from its name ([`shell_emblem`]). `update_art.rs` draws
//! both.

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

type Rgb = [u8; 3];

/// The most places a picture keeps along its longer side.
const SIDE: usize = 208;
/// The largest file, and the largest side of the image in it, that is read.
const FILE_MAX: usize = 1 << 20;
const IMAGE_MAX: usize = 512;

/// A picture as a field of colors (red, green, blue, how much of it), row by
/// row, without the empty margin the file had.
#[derive(Clone, PartialEq, Eq)]
pub struct ShellPictureV1 {
    w: u8,
    h: u8,
    /// The color it is remembered by.
    tone: Rgb,
    cells: Arc<[[u8; 4]]>,
}

impl core::fmt::Debug for ShellPictureV1 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "ShellPictureV1({}x{}, {:?})", self.w, self.h, self.tone)
    }
}

impl ShellPictureV1 {
    pub(super) const fn tone(&self) -> Rgb {
        self.tone
    }

    /// Height over width.
    pub(super) fn shape(&self) -> f32 {
        f32::from(self.h) / f32::from(self.w)
    }

    /// The color at (`u`, `v`), each 0 to 1 across the picture, over an area
    /// `span` wide: a coarse grain takes the mean of what it stands for.
    pub(super) fn at(&self, u: f32, v: f32, span: f32) -> [f32; 4] {
        let (w, h) = (i32::from(self.w), i32::from(self.h));
        let (x, y) = (u * w as f32 - 0.5, v * h as f32 - 0.5);
        let reach = (span * w as f32 * 0.5).max(0.5);
        let from = |c: f32| libm::ceilf(c - reach) as i32;
        let to = |c: f32| libm::floorf(c + reach) as i32;
        let (mut sum, mut count) = ([0.0_f32; 4], 0);
        for row in from(y)..=to(y) {
            for col in from(x)..=to(x) {
                count += 1;
                if (0..w).contains(&col) && (0..h).contains(&row) {
                    let cell = self.cells[(row * w + col) as usize];
                    let share = f32::from(cell[3]) / 255.0;
                    for part in 0..3 {
                        sum[part] += f32::from(cell[part]) * share;
                    }
                    sum[3] += share;
                }
            }
        }
        if sum[3] <= 0.001 {
            return [0.0; 4];
        }
        let share = sum[3];
        [
            sum[0] / share,
            sum[1] / share,
            sum[2] / share,
            share / count.max(1) as f32,
        ]
    }

    /// A picture from `w` x `h` places of color, its margin cut off and no
    /// larger than [`SIDE`]. `None` when there is nothing to see in it.
    fn new(w: usize, h: usize, pixels: &[[u8; 4]]) -> Option<Self> {
        let seen = |x: usize, y: usize| {
            let [r, g, b, a] = pixels[y * w + x];
            // A shadow belongs to the ground the file was drawn for.
            a > 24 && r.max(g).max(b) > 20
        };
        let cols = |x: &usize| (0..h).any(|y| seen(*x, y));
        let rows = |y: &usize| (0..w).any(|x| seen(x, *y));
        let (left, right) = ((0..w).find(cols)?, (0..w).rev().find(cols)?);
        let (top, foot) = ((0..h).find(rows)?, (0..h).rev().find(rows)?);
        let (cut_w, cut_h) = (right - left + 1, foot - top + 1);
        let long = cut_w.max(cut_h);
        let fit = |side: usize| (side * SIDE.min(long)).div_ceil(long).max(1);
        let (out_w, out_h) = (fit(cut_w), fit(cut_h));
        let mut cells = Vec::with_capacity(out_w * out_h);
        for row in 0..out_h {
            let (y0, y1) = (top + row * cut_h / out_h, top + (row + 1) * cut_h / out_h);
            for col in 0..out_w {
                let x0 = left + col * cut_w / out_w;
                let x1 = left + (col + 1) * cut_w / out_w;
                let (mut sum, mut share, mut count) = ([0_u32; 3], 0_u32, 0_u32);
                for y in y0..y1.max(y0 + 1) {
                    for x in x0..x1.max(x0 + 1) {
                        let cell = pixels[y * w + x];
                        let a = u32::from(cell[3]);
                        for part in 0..3 {
                            sum[part] += u32::from(cell[part]) * a;
                        }
                        share += a;
                        count += 1;
                    }
                }
                let of = |part: u32| (part / share.max(1)) as u8;
                cells.push([of(sum[0]), of(sum[1]), of(sum[2]), (share / count) as u8]);
            }
        }
        Some(Self {
            w: out_w as u8,
            h: out_h as u8,
            tone: tone_of(&cells),
            cells: cells.into(),
        })
    }
}

/// The mean of a picture's colors, the strong ones first, bright enough to
/// be a light.
fn tone_of(cells: &[[u8; 4]]) -> Rgb {
    let (mut sum, mut whole) = ([0_u64; 3], 0_u64);
    for &[r, g, b, a] in cells {
        let (high, low) = (r.max(g).max(b), r.min(g).min(b));
        let weight = u64::from(high - low) * u64::from(a) * u64::from(high) / 64;
        for (part, value) in sum.iter_mut().zip([r, g, b]) {
            *part += u64::from(value) * weight;
        }
        whole += weight;
    }
    if whole == 0 {
        return [0xC8, 0xD2, 0xE6];
    }
    let mean = sum.map(|part| part / whole);
    let high = mean.iter().copied().max().unwrap_or(1).max(1);
    mean.map(|part| (part * 232 / high) as u8)
}

// ---- a picture from a file ---------------------------------------------------

/// The picture in a PNG file: eight bits a channel, in color with or without
/// transparency, not interlaced, at most 512 x 512. `None` for any other and
/// for a broken one; the package has its sign then.
pub fn shell_picture(png: &[u8]) -> Option<ShellPictureV1> {
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n")?;
    if png.len() > FILE_MAX {
        return None;
    }
    let mut head = None;
    let mut packed = Vec::new();
    loop {
        let (length, after) = rest.split_first_chunk::<4>()?;
        let (kind, after) = after.split_first_chunk::<4>()?;
        let length = u32::from_be_bytes(*length) as usize;
        let body = after.get(..length)?;
        // The store has checked the file's digest: the checksums of its
        // pieces say nothing more.
        rest = after.get(length.checked_add(4)?..)?;
        match kind {
            b"IHDR" => head = Some(<[u8; 13]>::try_from(body).ok()?),
            b"IDAT" => packed.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
    }
    let head = head?;
    let side = |at: usize| {
        let side = u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
        (1..=IMAGE_MAX)
            .contains(&(side as usize))
            .then_some(side as usize)
    };
    let (w, h) = (side(0)?, side(4)?);
    let channels = match head[8..] {
        [8, 2, 0, 0, 0] => 3,
        [8, 6, 0, 0, 0] => 4,
        _ => return None,
    };
    let line = w * channels;
    let mut raw = vec![0_u8; (line + 1) * h];
    inflate(&packed, &mut raw)?;
    let mut above = vec![0_u8; line];
    let mut pixels = Vec::with_capacity(w * h);
    for row in raw.chunks_exact_mut(line + 1) {
        let (filter, row) = row.split_first_mut()?;
        for at in 0..line {
            let left = if at < channels { 0 } else { row[at - channels] };
            let corner = if at < channels {
                0
            } else {
                above[at - channels]
            };
            let guess = match *filter {
                0 => 0,
                1 => left,
                2 => above[at],
                3 => ((u16::from(left) + u16::from(above[at])) / 2) as u8,
                4 => nearest(left, above[at], corner),
                _ => return None,
            };
            row[at] = row[at].wrapping_add(guess);
        }
        above.copy_from_slice(row);
        pixels.extend(row.chunks_exact(channels).map(|cell| {
            [
                cell[0],
                cell[1],
                cell[2],
                cell.get(3).copied().unwrap_or(255),
            ]
        }));
    }
    ShellPictureV1::new(w, h, &pixels)
}

/// The one of the three neighbours a PNG row of the fourth kind counts from.
fn nearest(left: u8, above: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(above), i16::from(corner));
    let (to_a, to_b, to_c) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if to_a <= to_b && to_a <= to_c {
        left
    } else if to_b <= to_c {
        above
    } else {
        corner
    }
}

/// Fills `out` from `packed`, which holds exactly that much.
fn inflate(packed: &[u8], out: &mut [u8]) -> Option<()> {
    use miniz_oxide::inflate::{
        TINFLStatus,
        core::{DecompressorOxide, decompress, inflate_flags},
    };
    let flags = inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF
        | inflate_flags::TINFL_FLAG_PARSE_ZLIB_HEADER;
    let mut state = alloc::boxed::Box::new(DecompressorOxide::new());
    let (status, _, written) = decompress(&mut state, packed, out, 0, flags);
    (status == TINFLStatus::Done && written == out.len()).then_some(())
}

// ---- a sign from a name -------------------------------------------------------

/// A program of the package store that can be opened: what it is called, the
/// line that opens it, and what stands for it on the dock and in lists.
#[derive(Clone, Debug, PartialEq)]
pub struct ShellInstalledV1 {
    pub title: String,
    pub line: String,
    /// The sign its package brought beside its picture (`sign.rs`), as text.
    pub sign: Option<String>,
    pub picture: ShellPictureV1,
}

/// The colors of the signs.
const TONES: [Rgb; 8] = [
    [0x6E, 0x9C, 0xFF],
    [0x3F, 0xD0, 0xA8],
    [0xFF, 0x93, 0x55],
    [0xDD, 0x7A, 0xF0],
    [0xF2, 0xBE, 0x45],
    [0xFF, 0x74, 0x92],
    [0x52, 0xC8, 0xEA],
    [0x9E, 0x8F, 0xFF],
];

/// The sign of a package without a picture: a crystal whose sides, turns and
/// color come from its name, the same every time.
pub fn shell_emblem(name: &str) -> ShellPictureV1 {
    const N: usize = 96;
    let sum = name.bytes().fold(2_166_136_261_u32, |sum, byte| {
        (sum ^ u32::from(byte)).wrapping_mul(16_777_619)
    });
    let sum = (sum ^ sum >> 15).wrapping_mul(0x2C1B_3C6D);
    let sum = sum ^ sum >> 13;
    let tone = TONES[(sum >> 5) as usize % TONES.len()];
    let sides = 3 + (sum >> 9) % 6;
    let slice = core::f32::consts::TAU / sides as f32;
    let twist = ((sum >> 12) % 5) as f32 * 0.22 - 0.44;
    let waist = 0.30 + ((sum >> 15) % 4) as f32 * 0.07;
    let rings = 2 + (sum >> 18) % 3;
    let mut pixels = Vec::with_capacity(N * N);
    for row in 0..N {
        for col in 0..N {
            let place = |at: usize| (at as f32 + 0.5) / N as f32 * 2.0 - 1.0;
            let (x, y) = (place(col), place(row));
            let far = libm::sqrtf(x * x + y * y);
            // The angle inside one of the sides, 0 at its middle.
            let turn = libm::atan2f(x, -y) + twist * (1.0 - far) + slice * 64.5;
            let side = turn / slice - libm::floorf(turn / slice) - 0.5;
            let off = libm::fabsf(side) * 2.0;
            // The edge runs from a tip in the middle of a side to its waist.
            let edge = 0.96 - (0.96 - waist) * libm::powf(off, 0.72);
            let depth = (edge - far) / edge.max(0.05);
            if depth <= 0.0 {
                pixels.push([0; 4]);
                continue;
            }
            // Every side has a lit face and one in the shade.
            let face = if side < 0.0 { 1.0 } else { 0.52 };
            let step = depth * rings as f32;
            let cut = step - libm::floorf(step);
            let line = if cut < 0.11 && step > 0.5 { 0.24 } else { 1.0 };
            let rim = (1.0 - depth * 7.0).clamp(0.0, 1.0);
            let core = (1.0 - far * 3.2).clamp(0.0, 1.0);
            let light = ((0.34 + 0.5 * far) * face * line + rim * 0.55 + core).min(1.0);
            let white = (rim * 0.45 + core * 0.9).min(1.0);
            let color = tone.map(|part| part + (f32::from(255 - part) * white) as u8);
            pixels.push([
                (f32::from(color[0]) * light) as u8,
                (f32::from(color[1]) * light) as u8,
                (f32::from(color[2]) * light) as u8,
                255,
            ]);
        }
    }
    let drawn = ShellPictureV1::new(N, N, &pixels);
    let drawn = drawn.unwrap_or_else(|| ShellPictureV1 {
        w: 1,
        h: 1,
        tone,
        cells: Arc::from([[tone[0], tone[1], tone[2], 255]]),
    });
    ShellPictureV1 { tone, ..drawn }
}

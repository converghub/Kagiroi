//! Bitmap fallback shared by panel labels and the terminal grid.
const FONT: &[u8] = include_bytes!("../../../assets/fonts/dawn-jp-16.bin");

pub(super) struct Glyph(&'static [u8]);

impl Glyph {
    pub fn get(ch: char) -> Option<Self> {
        let code = u16::try_from(u32::from(ch)).ok()?;
        if code < 0x3000 {
            return None;
        }
        let records = FONT.as_chunks::<35>().0;
        let index = records
            .binary_search_by_key(&code, |r| u16::from_be_bytes([r[0], r[1]]))
            .ok()?;
        Some(Self(&records[index]))
    }

    pub fn width(&self) -> usize {
        usize::from(self.0[2])
    }

    /// How much of the pixel at `x`, `y` the glyph covers when it is drawn
    /// `w` by `h`. Drawn smaller than it is stored, every dot keeps its
    /// share: picking one dot for each pixel would drop whole strokes.
    pub fn alpha(&self, x: usize, y: usize, w: usize, h: usize) -> u8 {
        if w < self.width() || h < 16 {
            let covered: usize = overlaps(y, h, 16)
                .flat_map(|(row, tall)| {
                    overlaps(x, w, self.width())
                        .filter(move |&(bit, _)| self.dot(bit, row))
                        .map(move |(_, wide)| wide * tall)
                })
                .sum();
            return (covered * 255 / (self.width() * 16)) as u8;
        }
        if self.dot(x * self.width() / w, y * 16 / h) {
            255
        } else {
            0
        }
    }

    fn dot(&self, bit: usize, row: usize) -> bool {
        self.0[3 + row * 2 + bit / 8] & (0x80 >> (bit % 8)) != 0
    }
}

/// The dots of a side of `dots` that pixel `at` of `pixels` touches, each
/// with the length of its share. The shares of one pixel add up to `dots`.
fn overlaps(at: usize, pixels: usize, dots: usize) -> impl Iterator<Item = (usize, usize)> {
    let (from, to) = (at * dots, (at + 1) * dots);
    (from / pixels..to.div_ceil(pixels)).map(move |dot| {
        let share = to.min((dot + 1) * pixels) - from.max(dot * pixels);
        (dot, share)
    })
}

#[cfg(all(test, not(any(target_os = "none", target_arch = "wasm32"))))]
pub(super) fn check_stroke_weights() {
    for ch in ['知', '端', 'し', '準'] {
        let glyph = Glyph::get(ch).unwrap();
        let wide = glyph.width();
        let sum = |w: usize, h: usize| -> usize {
            (0..h)
                .flat_map(|y| (0..w).map(move |x| (x, y)))
                .map(|(x, y)| usize::from(glyph.alpha(x, y, w, h)))
                .sum()
        };
        let stored = sum(wide, 16);
        for h in 9..16 {
            let w = wide * h / 16;
            // The same share of the box is inked at every size.
            let expected = stored * w * h / (wide * 16);
            assert!(sum(w, h).abs_diff(expected) <= w * h, "{ch} at {h}");
        }
        // No row or column of ink disappears.
        for row in 0..16 {
            if (0..wide).any(|bit| glyph.dot(bit, row)) {
                let y = row * 13 / 16;
                assert!((0..wide * 13 / 16).any(|x| glyph.alpha(x, y, wide * 13 / 16, 13) > 0));
            }
        }
    }
}

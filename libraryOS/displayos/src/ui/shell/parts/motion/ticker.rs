//! A number whose digits roll to their new value, each column on its own
//! strip of glyphs. A column goes past the digits between the old one and
//! the new one, so a larger change rolls farther; the rightmost column
//! starts first, as the ones place of a counter would.

/// The glyphs on a column's strip, top to bottom: a blank, the ten digits
/// and the marks numbers are written with.
pub const GLYPHS: [char; 13] = [
    ' ', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9', ',', '.',
];

/// The place of `ch` on a strip; a character not on it is a blank.
pub fn glyph(ch: char) -> usize {
    GLYPHS.iter().position(|g| *g == ch).unwrap_or(0)
}

/// Most columns a number has here.
pub const COLUMNS: usize = 16;

/// The glyphs of `text` right-aligned in `cols` columns, blanks before it.
/// A text longer than `cols` keeps its right end.
pub fn columns(text: &str, cols: usize) -> [usize; COLUMNS] {
    let cols = cols.min(COLUMNS);
    let mut out = [0usize; COLUMNS];
    let count = text.chars().count();
    for (i, ch) in text.chars().enumerate() {
        let at = (i + cols) as isize - count as isize;
        if at >= 0 && (at as usize) < cols {
            out[at as usize] = glyph(ch);
        }
    }
    out
}

/// When column `col` (from the left, of `cols`) starts to roll: the
/// rightmost at once, each one to its left `delay_ms` later.
pub fn column_start(col: usize, cols: usize, delay_ms: u64) -> u64 {
    delay_ms.saturating_mul(cols.saturating_sub(col + 1) as u64)
}

/// Where the strip of column `col` stands, in glyphs from its top,
/// `elapsed_ms` into a change from glyph `from` to glyph `to`: it starts at
/// `column_start` and takes `length_ms` along `ease`.
pub fn column(
    from: usize,
    to: usize,
    col: usize,
    cols: usize,
    elapsed_ms: u64,
    length_ms: u64,
    delay_ms: u64,
    ease: fn(f32) -> f32,
) -> f32 {
    let start = column_start(col, cols, delay_ms);
    let t = if elapsed_ms < start {
        0.0
    } else {
        ease(super::progress(elapsed_ms - start, length_ms))
    };
    from as f32 + (to as f32 - from as f32) * t
}

/// How long a change of `cols` columns takes, from the first column's start
/// to the last one's end.
pub fn total_ms(cols: usize, length_ms: u64, delay_ms: u64) -> u64 {
    column_start(0, cols, delay_ms) + length_ms
}

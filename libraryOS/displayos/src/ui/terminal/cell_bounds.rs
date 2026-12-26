//! Glyph cell bounds for terminal painting. Pure so host tests can include it.

/// True when a `glyph_w` x `glyph_h` cell at pixel (`x0`, `y0`) fits in a
/// buffer of `buf_len` pixels with row pitch `stride`.
///
/// The buffer may begin mid-row (the Dawn console pane slice skips the left
/// padding), so this bounds the last pixel the cell writes. Counting whole
/// rows as `buf_len / stride` would floor away the pane's bottom row.
pub fn cell_fits(
    buf_len: usize,
    stride: usize,
    x0: usize,
    y0: usize,
    glyph_w: usize,
    glyph_h: usize,
) -> bool {
    if stride == 0 || glyph_w == 0 || glyph_h == 0 || x0.saturating_add(glyph_w) > stride {
        return false;
    }
    let last_px = y0
        .saturating_add(glyph_h - 1)
        .saturating_mul(stride)
        .saturating_add(x0 + glyph_w - 1);
    last_px < buf_len
}

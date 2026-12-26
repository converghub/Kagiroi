//! Dawn terminal glyph rasterization for native and browser presentation.
use font8x8::{BASIC_FONTS, UnicodeFonts};
use noto_sans_mono_bitmap::{FontWeight, RasterHeight, RasterizedChar, get_raster};
#[path = "blend.rs"]
mod blend_impl;
use blend_impl::blend;
#[cfg(any(target_os = "none", test))]
#[path = "raster.rs"]
mod raster;
// Only an explicitly requested foreground comparison selects this arm.
#[cfg(any(target_os = "none", test))]
pub(crate) const COVERAGE_TRIAL: usize = 6;
#[cfg(target_os = "none")]
pub(crate) use blend_impl::{call_witness, loaded_blend_id, session_leaf};

#[inline]
fn glyph_raster(ch: char) -> Option<RasterizedChar> {
    get_raster(ch, FontWeight::Regular, RasterHeight::Size16)
}

/// Device pixels to four of the terminal's own for a cell `height` tall
/// drawn at `scale`: the whole scale a caller names, or what the cell's
/// height says when it is taller (a display scale of quarters; the
/// terminal's cell is 16 of its own pixels tall).
#[inline]
const fn cell_quarters(scale: usize, height: usize) -> usize {
    let named = if scale < 1 { 4 } else { scale * 4 };
    let tall = height / 4;
    if tall > named { tall } else { named }
}

#[inline]
fn glyph_alpha(
    raster: &RasterizedChar,
    row: usize,
    col: usize,
    width: usize,
    quarters: usize,
) -> u8 {
    let rows = raster.raster();
    if rows.is_empty() {
        return 0;
    }
    let src_row = (row * 4 / quarters.max(4)).min(raster.height().saturating_sub(1));
    let src_cols = rows[src_row];
    if src_cols.is_empty() {
        return 0;
    }
    let src_w = raster.width().max(1);
    let src_col = (col.saturating_mul(src_w)).saturating_div(width.max(1));
    src_cols[src_col.min(src_w.saturating_sub(1))]
}

#[inline]
pub(super) fn draw_at(
    buf: &mut [u32],
    stride: usize,
    origin: (usize, usize),
    size: (usize, usize),
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    #[cfg(target_os = "none")]
    {
        let start = crate::ui::terminal::tuning::glyph_start();
        match crate::ui::terminal::tuning::active() {
            1 => draw_at_dense::<1>(buf, stride, origin, size, 1, fg, bg, ch),
            2 => draw_at_dense::<2>(buf, stride, origin, size, 1, fg, bg, ch),
            3 => draw_at_dense::<3>(buf, stride, origin, size, 1, fg, bg, ch),
            5 | COVERAGE_TRIAL => draw_at_dense::<5>(buf, stride, origin, size, 1, fg, bg, ch),
            4 => draw_at_dense::<4>(buf, stride, origin, size, 1, fg, bg, ch),
            _ => draw_at_dense::<0>(buf, stride, origin, size, 1, fg, bg, ch),
        }
        crate::ui::terminal::tuning::foreground_hit(start, ch, origin, size, 1, 1, stride, fg, bg);
    }
    #[cfg(not(target_os = "none"))]
    draw_at_dense::<0>(buf, stride, origin, size, 1, fg, bg, ch)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn blend_control(style: usize) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut pixels = [0u32; 8 * 16];
    let fg = [231, 29, 127];
    let bg = [7, 53, 169];
    if style == 1 {
        draw_at_dense::<1>(&mut pixels, 8, (0, 0), (8, 16), 1, fg, bg, 'A');
    } else if style == 5 {
        draw_at_dense::<5>(&mut pixels, 8, (0, 0), (8, 16), 1, fg, bg, 'A');
    } else {
        draw_at_dense::<0>(&mut pixels, 8, (0, 0), (8, 16), 1, fg, bg, 'A');
    }
    if pixels.iter().all(|&px| px == pixels[0]) {
        return None;
    }
    let mut h = Sha256::new();
    for px in pixels {
        h.update(px.to_le_bytes());
    }
    Some(h.finalize().into())
}
#[cfg(all(not(target_arch = "aarch64"), target_os = "none"))]
pub(crate) fn blend_control(_style: usize) -> Option<[u8; 32]> {
    None
}

/// `draw_at` for a cell of `scale` device pixels to each of the terminal's.
#[inline]
fn draw_at_dense<const STYLE: usize>(
    buf: &mut [u32],
    stride: usize,
    origin: (usize, usize),
    size: (usize, usize),
    scale: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    if stride == 0 {
        return;
    }
    let (x0, y0) = origin;
    let (width, height) = size;
    if !super::cell_bounds::cell_fits(buf.len(), stride, x0, y0, width, height) {
        return;
    }
    #[cfg(target_os = "none")]
    crate::ui::terminal::tuning::bench::route(0, width * height);
    let scale = cell_quarters(scale, height);
    let raster = glyph_raster(ch);
    let fallback = BASIC_FONTS.get(ch);
    for ry in 0..height {
        let py = y0 + ry;
        for rx in 0..width {
            let px = x0 + rx;
            let alpha = if let Some(r) = raster.as_ref() {
                glyph_alpha(r, ry, rx, width, scale)
            } else if let Some(glyph) = fallback {
                let gx = (rx.saturating_mul(8)).saturating_div(width.max(1));
                let gy = (ry.saturating_mul(8)).saturating_div(height.max(1));
                let row_bits = glyph[gy.min(7)];
                if ((row_bits >> gx.min(7)) & 1) != 0 {
                    255
                } else {
                    0
                }
            } else {
                0
            };
            buf[py * stride + px] = blend::<STYLE>(bg, fg, alpha);
        }
    }
}

#[path = "../text/japanese.rs"]
mod japanese;

/// Draw one logical terminal cell at an arbitrary surface origin. Both
/// the native grid and the browser glyph atlas use this rasterizer.
pub(super) fn draw_glyph(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    columns: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    draw_glyph_dense(buf, stride, at, cell, columns, 1, fg, bg, ch)
}

/// `draw_glyph` for a `cell` given in device pixels, `scale` of them to
/// each pixel the terminal measures in: outlines are set at their device
/// size and bitmaps are enlarged.
pub(super) fn draw_glyph_dense(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    columns: usize,
    scale: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    #[cfg(target_os = "none")]
    let choice = crate::ui::terminal::tuning::active();
    #[cfg(not(target_os = "none"))]
    let choice = 0;
    #[cfg(target_os = "none")]
    let start = crate::ui::terminal::tuning::glyph_start();
    let _reached = paint_variant(choice, buf, stride, at, cell, columns, scale, fg, bg, ch);
    #[cfg(target_os = "none")]
    if _reached {
        crate::ui::terminal::tuning::foreground_hit(
            start, ch, at, cell, columns, scale, stride, fg, bg,
        );
    }
}

pub(crate) fn paint_variant(
    choice: usize,
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    columns: usize,
    scale: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    match choice {
        #[cfg(any(target_os = "none", test))]
        COVERAGE_TRIAL => raster::paint(buf, stride, at, cell, columns, scale, fg, bg, ch)
            .unwrap_or_else(|| glyph_proposed(buf, stride, at, cell, columns, scale, fg, bg, ch)),
        1 => glyph_shift(buf, stride, at, cell, columns, scale, fg, bg, ch),
        2 => glyph_endpoints(buf, stride, at, cell, columns, scale, fg, bg, ch),
        3 => glyph_combined(buf, stride, at, cell, columns, scale, fg, bg, ch),
        5 => glyph_proposed(buf, stride, at, cell, columns, scale, fg, bg, ch),
        4 => glyph_scheduled(buf, stride, at, cell, columns, scale, fg, bg, ch),
        _ => glyph_baseline(buf, stride, at, cell, columns, scale, fg, bg, ch),
    }
}

macro_rules! image_kernel {
    ($name:ident,$symbol:literal,$style:literal) => {
        #[inline(never)]
        #[cfg_attr(all(target_os="none",target_arch="aarch64"),unsafe(export_name=$symbol))]
        fn $name(
            buf: &mut [u32],
            stride: usize,
            at: (usize, usize),
            cell: (usize, usize),
            columns: usize,
            scale: usize,
            fg: [u8; 3],
            bg: [u8; 3],
            ch: char,
        ) -> bool {
            glyph::<$style>(buf, stride, at, cell, columns, scale, fg, bg, ch)
        }
    };
}
image_kernel!(glyph_baseline, "dawn_tune_glyph_baseline", 0);
image_kernel!(glyph_shift, "dawn_tune_glyph_shift", 1);
image_kernel!(glyph_endpoints, "dawn_tune_glyph_endpoints", 2);
image_kernel!(glyph_combined, "dawn_tune_glyph_combined", 3);
image_kernel!(glyph_proposed, "dawn_tune_glyph_proposed", 5);
image_kernel!(glyph_scheduled, "dawn_tune_glyph_scheduled", 4);

#[inline(always)]
fn glyph<const STYLE: usize>(
    buf: &mut [u32],
    stride: usize,
    at: (usize, usize),
    cell: (usize, usize),
    columns: usize,
    scale: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> bool {
    let (x, y) = at;
    let (cw, h) = cell;
    let Some(w) = cw.checked_mul(columns) else {
        return false;
    };
    if !super::cell_bounds::cell_fits(buf.len(), stride, x, y, w, h) {
        return false;
    }
    // On a dense display the terminal's Japanese bitmap would show its
    // pixels; the outlines are used when the display has them.
    let px = crate::ui::text::vector::terminal_px(cell_quarters(scale, h));
    if cell_quarters(scale, h) > 4
        && japanese::Glyph::get(ch).is_some()
        && crate::ui::text::vector::draw_terminal_wide_cell_px(
            buf,
            stride,
            at,
            (w, h),
            px,
            fg,
            bg,
            ch,
        )
    {
        #[cfg(target_os = "none")]
        crate::ui::terminal::tuning::bench::route(3, w * h);
        return false;
    }
    let mut reached = false;
    if let Some(glyph) = japanese::Glyph::get(ch) {
        #[cfg(target_os = "none")]
        crate::ui::terminal::tuning::bench::route(2, w * h);
        for dy in 0..h {
            for dx in 0..w {
                let c = if glyph.alpha(dx, dy, w, h) == 0 {
                    bg
                } else {
                    fg
                };
                buf[(y + dy) * stride + x + dx] = u32::from_be_bytes([255, c[0], c[1], c[2]]);
            }
        }
    } else {
        for i in 0..columns {
            let origin = (x + i * cw, y);
            let c = if i == 0 { ch } else { ' ' };
            if crate::ui::text::vector::draw_terminal_cell_px(
                buf, stride, origin, cell, px, fg, bg, c,
            ) {
                #[cfg(target_os = "none")]
                crate::ui::terminal::tuning::bench::route(3, cw * h);
                continue;
            }
            reached = true;
            if super::marks::draws(c) {
                draw_mark::<STYLE>(buf, stride, origin, cell, fg, bg, c);
            } else {
                draw_at_dense::<STYLE>(buf, stride, origin, cell, scale, fg, bg, c);
            }
        }
    }
    reached
}

/// Draws `ch`, a mark the faces do not have, as its stroke (`marks`) over
/// the cell at `origin` filled with `bg`.
fn draw_mark<const STYLE: usize>(
    buf: &mut [u32],
    stride: usize,
    (x0, y0): (usize, usize),
    (w, h): (usize, usize),
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    if !super::cell_bounds::cell_fits(buf.len(), stride, x0, y0, w, h) {
        return;
    }
    #[cfg(target_os = "none")]
    crate::ui::terminal::tuning::bench::route(1, w * h);
    for y in 0..h {
        for x in 0..w {
            let alpha = super::marks::cover(ch, (w, h), (x, y));
            buf[(y0 + y) * stride + x0 + x] = blend::<STYLE>(bg, fg, alpha);
        }
    }
}

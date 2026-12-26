//! A bounded coverage-only candidate for the native 9x16 terminal. No terminal
//! text, palette, surface references or final colors are kept between calls.
use super::{blend, japanese};
use crate::ui::text::vector;
use spin::Once;

const W: usize = 9;
const H: usize = 16;
const ASCII: usize = 95;
struct Mask {
    alpha: [u8; W * H],
    mark: bool,
}

fn mask(ch: char) -> Option<(&'static Mask, bool)> {
    let index = match ch {
        ' '..='~' => ch as usize - 32,
        '✓' => ASCII,
        _ => return None,
    };
    // At most one immutable byte per pixel for each member of a fixed alphabet.
    static MASKS: [Once<Option<Mask>>; ASCII + 1] = [const { Once::new() }; ASCII + 1];
    let slot = &MASKS[index];
    let reused = slot.get().is_some();
    let value = slot.call_once(|| {
        let mut pixels = [0; W * H];
        // With white on black the reference channel is (255*a+127)/255 = a.
        // This includes Fira Mono's actual baseline, clipping and side bearings.
        if vector::draw_terminal_cell_px(
            &mut pixels,
            W,
            (0, 0),
            (W, H),
            vector::terminal_px(4),
            [255; 3],
            [0; 3],
            ch,
        ) {
            Some(Mask {
                alpha: pixels.map(|px| px as u8),
                mark: false,
            })
        } else if super::super::marks::draws(ch) {
            Some(Mask {
                alpha: core::array::from_fn(|i| {
                    super::super::marks::cover(ch, (W, H), (i % W, i / W))
                }),
                mark: true,
            })
        } else {
            None
        }
    });
    Some((value.as_ref()?, reused))
}

/// None leaves the surface untouched and selects the ordinary rasterizer.
/// Some reports whether the color kernel was reached, just like glyph().
pub(super) fn paint(
    buf: &mut [u32],
    stride: usize,
    (x, y): (usize, usize),
    cell: (usize, usize),
    columns: usize,
    scale: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) -> Option<bool> {
    // Preserve vector::draw_terminal_cell_px's full-row requirement even
    // for slices beginning inside the first scanline of a padded pane.
    if cell != (W, H)
        || scale != 1
        || !(1..=2).contains(&columns)
        || x.checked_add(columns * W)? > stride
        || y.checked_add(H)?.checked_mul(stride)? > buf.len()
    {
        return None;
    }
    if columns == 2 {
        let glyph = japanese::Glyph::get(ch)?;
        #[cfg(target_os = "none")]
        crate::ui::terminal::tuning::bench::route(2, 2 * W * H);
        let colors = [bg, fg].map(|[r, g, b]| u32::from_be_bytes([255, r, g, b]));
        for dy in 0..H {
            let dst = &mut buf[(y + dy) * stride + x..][..2 * W];
            for (dx, pixel) in dst.iter_mut().enumerate() {
                *pixel = colors[usize::from(glyph.alpha(dx, dy, 2 * W, H) != 0)];
            }
        }
        return Some(false);
    }
    let (mask, _reused) = mask(ch)?;
    #[cfg(target_os = "none")]
    crate::ui::terminal::tuning::bench::count_route(if mask.mark { 1 } else { 3 }, W * H, _reused);
    if mask.mark {
        stamp::<5>(buf, stride, x, y, fg, bg, &mask.alpha);
    } else {
        // Vector glyphs already use the integer source-over formula. Keep
        // opaque and transparent endpoints out of the arithmetic.
        stamp::<2>(buf, stride, x, y, fg, bg, &mask.alpha);
    }
    Some(mask.mark)
}

#[inline]
fn stamp<const STYLE: usize>(
    buf: &mut [u32],
    stride: usize,
    x: usize,
    y: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    alpha: &[u8; W * H],
) {
    for (dy, src) in alpha.chunks_exact(W).enumerate() {
        let dst = &mut buf[(y + dy) * stride + x..][..W];
        for (pixel, &a) in dst.iter_mut().zip(src) {
            *pixel = blend::<STYLE>(bg, fg, a);
        }
    }
}

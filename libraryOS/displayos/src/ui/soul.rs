#![allow(dead_code)]

use super::renderer::Renderer;
use crate::drivers::framebuffer as fb;
use crate::drivers::framebuffer::ClipRect;
use crate::ui::theme::live_colors;

/// Very lightweight background: static visual field with bounded bands and grid.
/// Draws over the whole screen; console text will be redrawn after.
pub fn draw_background(rnd: &mut dyn Renderer) {
    // In the look the desktop is in now: a change of the look reaches it.
    let c = live_colors();
    let (w, h) = fb::fb_size().unwrap_or((0, 0));
    if w == 0 || h == 0 {
        return;
    }
    // Static bands keep damage repaint deterministic while avoiding the old debug-color look.
    let bands = 48.max(h / 14);
    let band_h = (h as i32 / bands as i32).max(1);
    for i in 0..bands {
        let y = i as i32 * band_h;
        let t = ((i * 255) / bands.max(1)) as u8;
        let mut color = mix_rgb(c.ground, c.tile, t);
        if i % 7 == 0 {
            color = mix_rgb(color, c.accent, 18);
        }
        rnd.fill_rect_rgb(0, y, w as i32, band_h, color);
    }

    let grid = mix_rgb(c.tile, c.accent, 24);
    let major = mix_rgb(c.tile, c.line, 80);
    for y in (0..h as i32).step_by(64) {
        rnd.fill_rect_rgb(0, y, w as i32, 1, major);
    }
    for x in (0..w as i32).step_by(96) {
        rnd.fill_rect_rgb(x, 0, 1, h as i32, grid);
    }

    let side_w = (w as i32 / 5).clamp(80, 220);
    for x in 0..side_w {
        let t = ((x * 255) / side_w.max(1)) as u8;
        let color = mix_rgb(mix_rgb(c.ground, [0, 0, 0], 88), c.ground, t);
        rnd.fill_rect_rgb(x, 0, 1, h as i32, color);
    }
}

/// Damage-bounded version of the static Soul background.
pub fn draw_background_damage(rnd: &mut dyn Renderer, rects: &[ClipRect]) {
    let (w, h) = fb::fb_size().unwrap_or((0, 0));
    if w == 0 || h == 0 {
        return;
    }
    let bands = 48.max(h / 14);
    let band_h = (h as i32 / bands as i32).max(1);
    for &rect in rects {
        let Some(r) = clamp_clip(rect, w as i32, h as i32) else {
            continue;
        };
        draw_bands_damage(rnd, r, bands, band_h);
        draw_grid_damage(rnd, r);
        draw_side_gradient_damage(rnd, r, w as i32);
    }
}

fn draw_bands_damage(rnd: &mut dyn Renderer, r: ClipRect, bands: usize, band_h: i32) {
    let c = live_colors();
    let start = (r.y / band_h).max(0) as usize;
    let end = ((r.y + r.h + band_h - 1) / band_h).max(0) as usize;
    for i in start..end.min(bands) {
        let y = i as i32 * band_h;
        let y0 = y.max(r.y);
        let y1 = (y + band_h).min(r.y + r.h);
        if y1 <= y0 {
            continue;
        }
        let t = ((i * 255) / bands.max(1)) as u8;
        let mut color = mix_rgb(c.ground, c.tile, t);
        if i % 7 == 0 {
            color = mix_rgb(color, c.accent, 18);
        }
        rnd.fill_rect_rgb(r.x, y0, r.w, y1 - y0, color);
    }
}

fn draw_grid_damage(rnd: &mut dyn Renderer, r: ClipRect) {
    let c = live_colors();
    let grid = mix_rgb(c.tile, c.accent, 24);
    let major = mix_rgb(c.tile, c.line, 80);
    let y_start = align_step(r.y, 64);
    let y_end = r.y + r.h;
    let mut y = y_start;
    while y < y_end {
        rnd.fill_rect_rgb(r.x, y, r.w, 1, major);
        y += 64;
    }
    let x_start = align_step(r.x, 96);
    let x_end = r.x + r.w;
    let mut x = x_start;
    while x < x_end {
        rnd.fill_rect_rgb(x, r.y, 1, r.h, grid);
        x += 96;
    }
}

fn draw_side_gradient_damage(rnd: &mut dyn Renderer, r: ClipRect, fbw: i32) {
    let c = live_colors();
    let side_w = (fbw / 5).clamp(80, 220);
    let x0 = r.x.max(0);
    let x1 = (r.x + r.w).min(side_w);
    if x1 <= x0 {
        return;
    }
    for x in x0..x1 {
        let t = ((x * 255) / side_w.max(1)) as u8;
        let color = mix_rgb(mix_rgb(c.ground, [0, 0, 0], 88), c.ground, t);
        rnd.fill_rect_rgb(x, r.y, 1, r.h, color);
    }
}

fn clamp_clip(rect: ClipRect, fbw: i32, fbh: i32) -> Option<ClipRect> {
    if rect.w <= 0 || rect.h <= 0 || fbw <= 0 || fbh <= 0 {
        return None;
    }
    let x0 = rect.x.max(0).min(fbw);
    let y0 = rect.y.max(0).min(fbh);
    let x1 = rect.x.saturating_add(rect.w).max(0).min(fbw);
    let y1 = rect.y.saturating_add(rect.h).max(0).min(fbh);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(ClipRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    })
}

fn align_step(value: i32, step: i32) -> i32 {
    if value <= 0 {
        0
    } else {
        ((value + step - 1) / step) * step
    }
}

fn mix_rgb(a: [u8; 3], b: [u8; 3], t: u8) -> [u8; 3] {
    [
        mix_u8(a[0], b[0], t),
        mix_u8(a[1], b[1], t),
        mix_u8(a[2], b[2], t),
    ]
}

fn mix_u8(a: u8, b: u8, t: u8) -> u8 {
    let inv = 255u16.saturating_sub(t as u16);
    let value = (a as u16)
        .saturating_mul(inv)
        .saturating_add((b as u16).saturating_mul(t as u16))
        / 255;
    value.min(255) as u8
}

// Cursor overlay
// =====================
use alloc::string::String;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
#[cfg(target_arch = "aarch64")]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::{fence, AtomicU32, Ordering};
use libos_common::bootinfo::BootInfo;
use libos_common::resid::ResId;
use libos_common::STDOUT_FD;
use noto_sans_mono_bitmap::{get_raster, FontWeight, RasterHeight, RasterizedChar};

use crate::syscall;

use super::cursor::*;
use super::scrollback::*;
use super::state;
use super::text::*;

const RASTER_WEIGHT: FontWeight = FontWeight::Regular;
const RASTER_HEIGHT: RasterHeight = RasterHeight::Size16;

#[inline(always)]
fn glyph_raster(ch: char) -> Option<RasterizedChar> {
    get_raster(ch, RASTER_WEIGHT, RASTER_HEIGHT)
        .or_else(|| get_raster('?', RASTER_WEIGHT, RASTER_HEIGHT))
        .or_else(|| get_raster(' ', RASTER_WEIGHT, RASTER_HEIGHT))
}

#[inline(always)]
fn blend_channel(bg: u8, fg: u8, alpha: u8) -> u8 {
    let a = alpha as u16;
    let inv = 255u16.saturating_sub(a);
    ((bg as u16 * inv + fg as u16 * a + 127) / 255) as u8
}

#[inline(always)]
fn raster_alpha(raster: &RasterizedChar, row: usize, col: usize) -> u8 {
    let rows = raster.raster();
    if rows.is_empty() {
        return 0;
    }
    // A cell taller than the bitmap (a display scale) repeats its rows.
    let src_row = (row.saturating_mul(raster.height()) / GLYPH_H.max(1))
        .min(raster.height().saturating_sub(1));
    let src_cols = rows[src_row];
    if src_cols.is_empty() {
        return 0;
    }
    let src_w = raster.width().max(1);
    let src_col = (col.saturating_mul(src_w)).saturating_div(GLYPH_W.max(1));
    src_cols[src_col.min(src_w.saturating_sub(1))]
}

#[inline(always)]
fn utf8_seq_len(b0: u8) -> usize {
    if b0 < 0x80 {
        1
    } else if (b0 & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (b0 & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (b0 & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        0
    }
}

#[inline(always)]
fn sb_push_char(ch: char) {
    if ch == '\n' {
        sb_push_byte(b'\n');
        return;
    }
    if ch == '\r' {
        sb_push_byte(b'\r');
        return;
    }
    if ch == '\x08' {
        sb_push_byte(0x08);
        return;
    }
    let mut enc = [0u8; 4];
    let s = ch.encode_utf8(&mut enc);
    for &b in s.as_bytes() {
        sb_push_byte(b);
    }
}

// The pointer is drawn as an image over the pixels it covers, which are
// saved first and put back when it moves or hides (`cursor_save_under`).

#[inline]
unsafe fn fb_dims() -> Option<(usize, usize, usize)> { unsafe {
    if (*state::state_ptr()).fb_buffer.is_null() {
        return None;
    }
    if let Some(info) = (*state::state_ptr()).fb_info {
        return Some((
            info.width as usize,
            info.height as usize,
            info.pitch as usize,
        ));
    }
    None
}}

/// What the pointer shows (`ui/cursor_art.rs`).
pub type CursorShape = cursor_art::CursorArt;

/// Preserve the 48px minimum for clients and fit the normal 24-unit
/// pointer at the scale of this guest. Only large builds reserve more.
pub(crate) const CURSOR_SAVE_MAX: usize = {
    let normal = UI_SCALE.px(cursor_art::UNITS as i32) as usize;
    if normal > 48 { normal } else { 48 }
};

unsafe fn cursor_save_under(x: usize, y: usize, w: usize, h: usize, pitch: usize, bpp: usize) { unsafe {
    let w = w.min(CURSOR_SAVE_MAX);
    let h = h.min(CURSOR_SAVE_MAX);
    for row in 0..h {
        let dst = (*state::state_ptr())
            .cursor_save
            .as_mut_ptr()
            .add(row * CURSOR_SAVE_MAX);
        if bpp == 4 {
            let src = (*state::state_ptr())
                .fb_buffer
                .add((y + row) * pitch + x * 4) as *const u32;
            core::ptr::copy_nonoverlapping(src, dst, w);
        } else if bpp == 3 {
            let src = (*state::state_ptr())
                .fb_buffer
                .add((y + row) * pitch + x * 3);
            for col in 0..w {
                let p = src.add(col * 3);
                let b = core::ptr::read_volatile(p) as u32;
                let g = core::ptr::read_volatile(p.add(1)) as u32;
                let r = core::ptr::read_volatile(p.add(2)) as u32;
                core::ptr::write_volatile(dst.add(col), b | (g << 8) | (r << 16));
            }
        }
    }
    (*state::state_ptr()).cursor_save_x = x;
    (*state::state_ptr()).cursor_save_y = y;
    (*state::state_ptr()).cursor_save_w = w;
    (*state::state_ptr()).cursor_save_h = h;
}}

unsafe fn cursor_restore_under(pitch: usize, bpp: usize) { unsafe {
    if (*state::state_ptr()).cursor_save_w == 0 || (*state::state_ptr()).cursor_save_h == 0 {
        return;
    }
    let x = (*state::state_ptr()).cursor_save_x;
    let y = (*state::state_ptr()).cursor_save_y;
    let w = (*state::state_ptr()).cursor_save_w;
    let h = (*state::state_ptr()).cursor_save_h;
    for row in 0..h {
        let src = (*state::state_ptr())
            .cursor_save
            .as_ptr()
            .add(row * CURSOR_SAVE_MAX);
        if bpp == 4 {
            let dst = (*state::state_ptr())
                .fb_buffer
                .add((y + row) * pitch + x * 4) as *mut u32;
            core::ptr::copy_nonoverlapping(src, dst, w);
        } else if bpp == 3 {
            let dst = (*state::state_ptr())
                .fb_buffer
                .add((y + row) * pitch + x * 3);
            for col in 0..w {
                let v = core::ptr::read_volatile(src.add(col));
                let b = (v & 0xFF) as u8;
                let g = ((v >> 8) & 0xFF) as u8;
                let r = ((v >> 16) & 0xFF) as u8;
                let p = dst.add(col * 3);
                core::ptr::write_volatile(p, b);
                core::ptr::write_volatile(p.add(1), g);
                core::ptr::write_volatile(p.add(2), r);
            }
        }
    }
    (*state::state_ptr()).cursor_save_w = 0;
    (*state::state_ptr()).cursor_save_h = 0;
}}

static DAWN_CURSOR_PLANE: core::sync::atomic::AtomicBool=core::sync::atomic::AtomicBool::new(false);
pub(crate) fn dawn_cursor_plane() -> bool { DAWN_CURSOR_PLANE.load(Ordering::Acquire) }
pub(crate) fn use_dawn_cursor_plane(active: bool) {
    if DAWN_CURSOR_PLANE.swap(active,Ordering::AcqRel)==active {return;}
    unsafe {
        if !(*state::state_ptr()).cursor_init_done {return;}
        if active {cursor_hide_if_visible();} else {cursor_show_if_hidden();}
    }
}
/// The look the pointer is drawn in; the shell sets it from its theme.
static CURSOR_LOOK: crate::util::sync::Mutex<cursor_art::CursorLook> =
    crate::util::sync::Mutex::new(cursor_art::CursorLook::DARK);
/// Each shape as drawn for a size and a look, newest last.
static CURSOR_IMAGES: crate::util::sync::Mutex<
    Vec<(CursorShape, usize, cursor_art::CursorLook, alloc::sync::Arc<cursor_art::CursorImage>)>,
> = crate::util::sync::Mutex::new(Vec::new());

/// The image of `shape` at `scale` pixels a unit in the look in use, drawn
/// once and kept.
fn cursor_image_for(shape: CursorShape, scale: usize) -> alloc::sync::Arc<cursor_art::CursorImage> {
    let look = *CURSOR_LOOK.lock();
    let mut cache = CURSOR_IMAGES.lock();
    if let Some((_, _, _, image)) =
        cache.iter().find(|e| e.0 == shape && e.1 == scale && e.2 == look)
    {
        return image.clone();
    }
    let image = alloc::sync::Arc::new(cursor_art::render(shape, cursor_pixels_per_unit(scale), look));
    if cache.len() >= 16 {
        cache.remove(0);
    }
    cache.push((shape, scale, look, image.clone()));
    image
}

/// The image a client's window shows the pointer as, while it is on it.
static CLIENT_CURSOR: crate::util::sync::Mutex<
    Option<alloc::sync::Arc<cursor_art::CursorImage>>,
> = crate::util::sync::Mutex::new(None);

/// The pointer is drawn as `image` from now on, or as the desktop's shape
/// again.
pub(crate) fn cursor_set_client(image: Option<alloc::sync::Arc<cursor_art::CursorImage>>) {
    if image.is_none() && CLIENT_CURSOR.lock().is_none() {
        return;
    }
    unsafe { cursor_hide_if_visible() };
    *CLIENT_CURSOR.lock() = image;
    unsafe { cursor_show_if_hidden() };
}

/// The image the pointer shows now.
fn cursor_image() -> alloc::sync::Arc<cursor_art::CursorImage> {
    if let Some(image) = CLIENT_CURSOR.lock().as_ref() {
        return image.clone();
    }
    let (shape, scale) = unsafe {
        let s = &*state::state_ptr();
        (s.cursor_shape, s.cursor_scale.clamp(1, 2))
    };
    cursor_image_for(shape, scale)
}

/// Where the pointer's image lies on the screen: its top left (the pointer
/// less the pixel that points, which may lie off the screen) and the image.
pub(crate) fn cursor_sprite() -> Option<(i32, i32, alloc::sync::Arc<cursor_art::CursorImage>)> {
    let (x, y) = unsafe {
        let s = &*state::state_ptr();
        if !s.cursor_init_done {
            return None;
        }
        (s.cursor_x.max(0), s.cursor_y.max(0))
    };
    let image = cursor_image();
    Some((x - image.hot.0 as i32, y - image.hot.1 as i32, image))
}

/// The pointer is drawn in `look` from now on.
pub fn cursor_set_look(look: cursor_art::CursorLook) {
    if *CURSOR_LOOK.lock() == look {
        return;
    }
    unsafe { cursor_hide_if_visible() };
    *CURSOR_LOOK.lock() = look;
    unsafe { cursor_show_if_hidden() };
}

/// Blends the pointer's image over the framebuffer, whose pixels under it
/// were saved by `cursor_save_under`. False for a pixel format it does not
/// draw on.
unsafe fn cursor_draw_image() -> bool { unsafe {
    let Some(info) = (*state::state_ptr()).fb_info else {
        return false;
    };
    let bpp = (info.bpp / 8) as usize;
    let Some((w, h, pitch)) = fb_dims() else {
        return false;
    };
    if bpp != 4 && bpp != 3 {
        return false;
    }
    let Some((ox, oy, image)) = cursor_sprite() else {
        return false;
    };
    let fb = (*state::state_ptr()).fb_buffer;
    for iy in 0..image.h {
        let yy = oy + iy as i32;
        if yy < 0 || yy as usize >= h {
            continue;
        }
        for ix in 0..image.w {
            let xx = ox + ix as i32;
            if xx < 0 || xx as usize >= w {
                continue;
            }
            let pixel = image.pixel(ix, iy);
            if pixel >> 24 == 0 {
                continue;
            }
            let p = fb.add(yy as usize * pitch + xx as usize * bpp);
            let b = core::ptr::read_volatile(p);
            let g = core::ptr::read_volatile(p.add(1));
            let r = core::ptr::read_volatile(p.add(2));
            let [r, g, b] = cursor_art::over([r, g, b], pixel);
            core::ptr::write_volatile(p, b);
            core::ptr::write_volatile(p.add(1), g);
            core::ptr::write_volatile(p.add(2), r);
            if bpp > 3 {
                core::ptr::write_volatile(p.add(3), 0xFF);
            }
        }
    }
    true
}}

unsafe fn cursor_show_at(x: usize, y: usize, bw: usize, bh: usize) { unsafe {
    (*state::state_ptr()).cursor_solid_active = false;
    if let Some(info) = (*state::state_ptr()).fb_info {
        let bpp = (info.bpp / 8) as usize;
        if bpp == 4 || bpp == 3 {
            cursor_save_under(x, y, bw, bh, info.pitch as usize, bpp);
            (*state::state_ptr()).cursor_solid_active = cursor_draw_image();
        }
    }
}}

pub fn cursor_set_shape(shape: CursorShape) {
    unsafe {
        if shape == (*state::state_ptr()).cursor_shape {
            return;
        }
        cursor_hide_if_visible();
        (*state::state_ptr()).cursor_shape = shape;
        cursor_show_if_hidden();
    }
}

/// Device pixels to a unit of the pointer's art at the size `scale` the
/// person chose (1 or 2): that size at the display's scale, and never more
/// than the place kept for what lies under the pointer holds.
fn cursor_pixels_per_unit(scale: usize) -> f32 {
    let wanted = scale.clamp(1, 2) as f32 * UI_SCALE.quarters() as f32 / 4.0;
    wanted.min(CURSOR_SAVE_MAX as f32 / cursor_art::UNITS)
}

/// The side of the square the pointer's images are drawn on, in pixels.
fn cursor_size_px() -> usize {
    let scale = unsafe { (*state::state_ptr()).cursor_scale.clamp(1, 2) };
    libm::ceilf(cursor_art::UNITS * cursor_pixels_per_unit(scale)) as usize
}

pub fn cursor_toggle_size() -> usize {
    unsafe {
        // hide current
        cursor_hide_if_visible();
        (*state::state_ptr()).cursor_scale = if (*state::state_ptr()).cursor_scale == 1 {
            2
        } else {
            1
        };
        // show with new size
        cursor_show_if_hidden();
        cursor_size_px()
    }
}

/// Draw anti-aliased monospace text at pixel position (no occlusion tests).
pub fn draw_text_px(mut x: i32, y: i32, text: &str, fg: [u8; 3]) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return;
        };
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return;
        }
        for ch in text.chars() {
            let raster = glyph_raster(ch);
            for row in 0..GLYPH_H {
                let py = y + row as i32;
                if py < 0 || py as u32 >= info.height {
                    continue;
                }
                for col in 0..GLYPH_W {
                    let px = x + col as i32;
                    if px < 0 || px as u32 >= info.width {
                        continue;
                    }
                    let Some(raster) = raster.as_ref() else {
                        continue;
                    };
                    let alpha = raster_alpha(raster, row, col);
                    if alpha == 0 {
                        continue;
                    }
                    let p = (*state::state_ptr())
                        .fb_buffer
                        .add((py as usize) * (info.pitch as usize) + (px as usize) * bpp);
                    let bg_b = read_volatile(p);
                    let bg_g = if bpp > 1 {
                        read_volatile(p.add(1))
                    } else {
                        bg_b
                    };
                    let bg_r = if bpp > 2 {
                        read_volatile(p.add(2))
                    } else {
                        bg_b
                    };
                    let out_b = blend_channel(bg_b, fg[2], alpha);
                    let out_g = blend_channel(bg_g, fg[1], alpha);
                    let out_r = blend_channel(bg_r, fg[0], alpha);
                    write_volatile(p.add(0), out_b);
                    if bpp > 1 {
                        write_volatile(p.add(1), out_g);
                    }
                    if bpp > 2 {
                        write_volatile(p.add(2), out_r);
                    }
                    if bpp > 3 {
                        write_volatile(p.add(3), 0xFF);
                    }
                }
            }
            x += GLYPH_W as i32; // advance
        }
    }
}

// =====================
// Cursor guard (page-permission based)
// =====================
use core::sync::atomic::{AtomicBool as AtomicB, Ordering as AO};
static GUARD_ENABLED: AtomicB = AtomicB::new(false); // 既定OFF: 性能重視。必要時にON。

#[inline]
unsafe fn fb_range() -> Option<(usize, usize)> { unsafe {
    if (*state::state_ptr()).fb_buffer.is_null() {
        return None;
    }
    if let Some(info) = (*state::state_ptr()).fb_info {
        let base = FB_VADDR_BASE;
        let size = (info.pitch as usize) * (info.height as usize);
        return Some((base, size));
    }
    None
}}

#[inline]
unsafe fn page_base_of(vaddr: usize) -> usize {
    vaddr & !0xFFF
}

unsafe fn guard_release_all() { unsafe {
    if !GUARD_ENABLED.load(AO::Relaxed) {
        return;
    }
    if !(*state::state_ptr()).guard_active || (*state::state_ptr()).guarded_count == 0 {
        return;
    }
    let caps = match unsafe { fb_caps_slice() } {
        Some(slice) => slice,
        None => {
            (*state::state_ptr()).guard_active = false;
            (*state::state_ptr()).guarded_count = 0;
            return;
        }
    };
    for i in 0..(*state::state_ptr()).guarded_count {
        let pva = (*state::state_ptr()).guarded_pages[i];
        let idx = (pva - FB_VADDR_BASE) >> 12;
        if let Some(cap) = caps.get(idx) {
            let _ = ioos::cap::page_map(
                cap,
                pva as *mut u8,
                ioos::mem::PagePerm::R | ioos::mem::PagePerm::W,
            );
        }
    }
    (*state::state_ptr()).guarded_count = 0;
    (*state::state_ptr()).guard_active = false;
}}

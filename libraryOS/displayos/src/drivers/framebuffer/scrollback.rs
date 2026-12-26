// =====================
// Scrollback (configurable)
// =====================
use core::ptr::write_volatile;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::{
    ClipRect, GLYPH_H, GLYPH_W, HEIGHT, SB_SUPPRESS, SHADOW_ENABLED, TEXTDBG, cell_occluded_px,
    clear_fb, clear_status_line, ensure_glyph_cache_current, fast_copy_qwords,
    fast_fill_32bpp_rows, hud_orch_label, repaint_begin, repaint_end, state, textdbg_ln,
};
use libos_common::bootinfo::BootFbInfo;
use libos_common::cap::Capability;
use libos_common::telemetry_ring as ring;
pub(crate) const SB_MAX_LINES: usize = 8192;
// 1行の最大列（超過は折り返し）。8 画素幅の文字で 3840 画素の画面は 480 列になる。
pub(crate) const SB_MAX_COLS: usize = 512;
const _: () = assert!(3840 / GLYPH_W <= SB_MAX_COLS);

#[inline]
fn sb_line_mut(i: usize) -> &'static mut [u8] {
    unsafe { &mut (&mut (*state::state_ptr()).sb_data[i % SB_MAX_LINES])[..] }
}

fn sb_newline() {
    unsafe {
        (*state::state_ptr()).sb_head = ((*state::state_ptr()).sb_head + 1) % SB_MAX_LINES;
        (*state::state_ptr()).sb_len[(*state::state_ptr()).sb_head] = 0;
        if (*state::state_ptr()).sb_count < SB_MAX_LINES {
            (*state::state_ptr()).sb_count += 1;
        }
    }
}

pub(super) fn sb_push_byte(b: u8) {
    if SB_SUPPRESS.load(Ordering::Relaxed) {
        return;
    }
    unsafe {
        let i = (*state::state_ptr()).sb_head % SB_MAX_LINES;
        let len = (*state::state_ptr()).sb_len[i] as usize;
        if b == b'\n' {
            sb_newline();
            return;
        }
        if b == b'\r' {
            // CR→行頭
            (*state::state_ptr()).sb_len[i] = 0;
            return;
        }
        if b == 0x08 {
            // BS
            if len > 0 {
                (*state::state_ptr()).sb_len[i] = (len - 1) as u16;
            }
            return;
        }
        // 普通の文字
        if len >= SB_MAX_COLS {
            // 折り返し
            sb_newline();
            sb_line_mut((*state::state_ptr()).sb_head)[0] = b;
            (*state::state_ptr()).sb_len[(*state::state_ptr()).sb_head] = 1;
            return;
        }
        sb_line_mut(i)[len] = b;
        (*state::state_ptr()).sb_len[i] = (len + 1) as u16;
    }
}

pub(super) fn sb_compute_cols() -> usize {
    unsafe {
        if let Some(info) = (*state::state_ptr()).fb_info {
            let cols = (info.width as usize) / GLYPH_W;
            (*state::state_ptr()).sb_cols_hint = cols.clamp(1, SB_MAX_COLS);
            (*state::state_ptr()).sb_cols_hint
        } else {
            80
        }
    }
}

pub(super) fn sb_visible_rows() -> usize {
    unsafe {
        if let Some(info) = (*state::state_ptr()).fb_info {
            ((info.height as usize) / GLYPH_H).saturating_sub(1)
        } else {
            HEIGHT - 1
        }
    }
}

/// 公開: 端末の可視行数（ステータス行含む）
pub fn term_rows() -> usize {
    sb_visible_rows()
}

/// 1テキスト行のピクセル高さ（予約行の高さ計算に使用）
pub fn text_cell_px_h() -> i32 {
    GLYPH_H as i32
}

/// XOR invert one pixel at (x,y) in the framebuffer (BGR channels, keep A).
pub fn xor_pixel(x: usize, y: usize) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        if let Some(info) = (*state::state_ptr()).fb_info {
            if x as u32 >= info.width || y as u32 >= info.height {
                return;
            }
            let bpp = (info.bpp / 8) as usize;
            if bpp == 0 {
                return;
            }
            let pitch = info.pitch as usize;
            let p = (*state::state_ptr()).fb_buffer.add(y * pitch + x * bpp);
            if bpp == 4 {
                let v = core::ptr::read_volatile(p as *const u32);
                core::ptr::write_volatile(p as *mut u32, (v ^ 0x00FF_FFFF) | (v & 0xFF00_0000));
            } else {
                let b = core::ptr::read_volatile(p.add(0));
                let g = core::ptr::read_volatile(p.add(1));
                let r = core::ptr::read_volatile(p.add(2));
                core::ptr::write_volatile(p.add(0), b ^ 0xFF);
                core::ptr::write_volatile(p.add(1), g ^ 0xFF);
                core::ptr::write_volatile(p.add(2), r ^ 0xFF);
            }
        }
    }
}

/// Get framebuffer size (width,height) in pixels
pub fn fb_size() -> Option<(usize, usize)> {
    unsafe {
        (*state::state_ptr())
            .fb_info
            .map(|i| (i.width as usize, i.height as usize))
    }
}

/// Get raw framebuffer info from BootInfo (if initialized).
pub fn fb_info() -> Option<BootFbInfo> {
    unsafe { (*state::state_ptr()).fb_info }
}

/// Get the contiguous framebuffer page capabilities slice (if initialized).
pub fn fb_caps() -> Option<&'static [Capability]> {
    unsafe { (*state::state_ptr()).fb_page_caps }
}

/// Get the base virtual address where the framebuffer is mapped (if initialized).
pub fn fb_base_uva() -> Option<usize> {
    unsafe {
        if !(*state::state_ptr()).scanout_buffer.is_null() {
            Some((*state::state_ptr()).scanout_buffer as usize)
        } else if (*state::state_ptr()).fb_buffer.is_null() {
            None
        } else {
            Some((*state::state_ptr()).fb_buffer as usize)
        }
    }
}

/// Returns true when a shadow draw buffer is enabled.
pub fn shadow_enabled() -> bool {
    SHADOW_ENABLED.load(Ordering::Acquire)
}

/// Returns true when a shadow buffer is available to enable.
pub fn shadow_available() -> bool {
    unsafe {
        !(*state::state_ptr()).shadow_buffer.is_null() && (*state::state_ptr()).shadow_len > 0
    }
}

/// Addresses only for the explicit offline Cpu2d recovery experiment.
/// Both mappings remain owned by the compositor. This grants no right
/// to write a framebuffer in use by a renderer or a device.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn inactive_repaint_buffers() -> Option<(*mut u32, *mut u32)> {
    if shadow_enabled() {
        return None;
    }
    // SAFETY: Called on the compositor thread during the local command
    // or synchronous presentation. No mode change can run concurrently.
    let state = unsafe { &*state::state_ptr() };
    let info = state.fb_info?;
    if (info.width, info.height, info.pitch, info.bpp) != (1280, 720, 5120, 32)
        || state.shadow_len != 720 * 5120
        || state.shadow_buffer.is_null()
        || state.scanout_buffer.is_null()
        || state.fb_buffer != state.scanout_buffer
    {
        return None;
    }
    Some((state.scanout_buffer.cast(), state.shadow_buffer.cast()))
}

/// Enable or disable shadow-buffered drawing.
pub fn shadow_set_enabled(on: bool) {
    unsafe {
        if on {
            if SHADOW_ENABLED.load(Ordering::Acquire) {
                return;
            }
            if (*state::state_ptr()).shadow_buffer.is_null()
                || (*state::state_ptr()).shadow_len == 0
                || (*state::state_ptr()).scanout_buffer.is_null()
            {
                return;
            }
            if !(*state::state_ptr()).scanout_buffer.is_null() {
                core::ptr::copy_nonoverlapping(
                    (*state::state_ptr()).scanout_buffer,
                    (*state::state_ptr()).shadow_buffer,
                    (*state::state_ptr()).shadow_len,
                );
            }
            (*state::state_ptr()).fb_buffer = (*state::state_ptr()).shadow_buffer;
            SHADOW_ENABLED.store(true, Ordering::Release);
            crate::serial_println!(
                "[GUI][FB] shadow on bytes=0x{:x}",
                (*state::state_ptr()).shadow_len as u64
            );
        } else {
            if !SHADOW_ENABLED.load(Ordering::Acquire) {
                return;
            }
            if !(*state::state_ptr()).scanout_buffer.is_null()
                && !(*state::state_ptr()).fb_buffer.is_null()
            {
                let copy_len = (*state::state_ptr()).shadow_len;
                core::ptr::copy_nonoverlapping(
                    (*state::state_ptr()).fb_buffer,
                    (*state::state_ptr()).scanout_buffer,
                    copy_len,
                );
            }
            (*state::state_ptr()).fb_buffer = (*state::state_ptr()).scanout_buffer;
            SHADOW_ENABLED.store(false, Ordering::Release);
            crate::serial_println!("[GUI][FB] shadow off");
        }
    }
}

fn blit_rect_to_scanout(r: ClipRect) -> bool {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null()
            || (*state::state_ptr()).scanout_buffer.is_null()
        {
            return false;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return false;
        };
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return false;
        }
        let pitch = info.pitch as usize;
        let x0 = r.x.max(0) as usize;
        let y0 = r.y.max(0) as usize;
        let mut x1 = (r.x + r.w).max(0) as usize;
        let mut y1 = (r.y + r.h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return false;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        let copy_w = x1.saturating_sub(x0);
        let copy_h = y1.saturating_sub(y0);
        if copy_w == 0 || copy_h == 0 {
            return true;
        }
        for row in 0..copy_h {
            let src = (*state::state_ptr())
                .fb_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            let dst = (*state::state_ptr())
                .scanout_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            core::ptr::copy_nonoverlapping(src, dst, copy_w * bpp);
        }
        true
    }
}

const FB_STAGE_STALL_MS: u64 = 4;
static FB_STAGE_LOGS: AtomicU32 = AtomicU32::new(0);

#[inline(always)]
fn tsc_delta_ms(delta: u64, tsc_hz: u64) -> u64 {
    if tsc_hz == 0 {
        0
    } else {
        ((delta as u128)
            .saturating_mul(1000u128)
            .saturating_div(tsc_hz as u128)) as u64
    }
}

fn log_fb_stage(stage: &'static str, ms: u64, rects: u32) {
    if ms < FB_STAGE_STALL_MS {
        return;
    }
    let n = FB_STAGE_LOGS.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        crate::serial_println!("[GUI][FB] stall stage={} ms={} rects={}", stage, ms, rects);
    }
}

/// Copy full draw buffer into scanout (no-op when shadow is disabled).
pub fn blit_full_to_scanout() -> bool {
    if !shadow_enabled() {
        return true;
    }
    let Some((w, h)) = fb_size() else {
        return false;
    };
    let t0 = crate::ui::runtime::rdtsc();
    let ok = blit_rect_to_scanout(ClipRect {
        x: 0,
        y: 0,
        w: w as i32,
        h: h as i32,
    });
    let ms = tsc_delta_ms(crate::ui::runtime::rdtsc().wrapping_sub(t0), hud_tsc_hz());
    log_fb_stage("blit_full", ms, 1);
    ok
}

/// Copy damaged regions from draw buffer into scanout (no-op when shadow is disabled).
pub fn blit_damage_to_scanout(rects: &[ClipRect]) -> bool {
    if !shadow_enabled() {
        return true;
    }
    if rects.is_empty() {
        return true;
    }
    let t0 = crate::ui::runtime::rdtsc();
    let mut rects_ok: u32 = 0;
    for r in rects {
        if !blit_rect_to_scanout(*r) {
            let ms = tsc_delta_ms(crate::ui::runtime::rdtsc().wrapping_sub(t0), hud_tsc_hz());
            log_fb_stage("blit_damage_fail", ms, rects_ok);
            return false;
        }
        rects_ok = rects_ok.saturating_add(1);
    }
    let ms = tsc_delta_ms(crate::ui::runtime::rdtsc().wrapping_sub(t0), hud_tsc_hz());
    log_fb_stage("blit_damage", ms, rects_ok);
    true
}

/// Fast fill rectangle with explicit RGB color.
pub fn fill_rect_rgb(x: i32, y: i32, w: i32, h: i32, rgb: [u8; 3]) {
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
        let pitch = info.pitch as usize;
        let [r, g, b] = rgb;
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let mut x1 = (x + w).max(0) as usize;
        let mut y1 = (y + h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        if bpp == 4 {
            let px: u32 = (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
            for yy in y0..y1 {
                let row = (*state::state_ptr()).fb_buffer.add(yy * pitch + x0 * 4) as *mut u32;
                for xx in 0..(x1 - x0) {
                    core::ptr::write_volatile(row.add(xx), px);
                }
            }
        } else {
            for yy in y0..y1 {
                let row = (*state::state_ptr()).fb_buffer.add(yy * pitch + x0 * bpp);
                for xx in 0..(x1 - x0) {
                    let p = row.add(xx * bpp);
                    write_volatile(p, b);
                    if bpp > 1 {
                        write_volatile(p.add(1), g);
                    }
                    if bpp > 2 {
                        write_volatile(p.add(2), r);
                    }
                    if bpp > 3 {
                        write_volatile(p.add(3), 0xFF);
                    }
                }
            }
        }
    }
}

/// Copy a rectangle from a caller-provided buffer back into framebuffer.
/// - src_stride: bytes per source row (must be >= w * bpp)
/// - Buffer format is raw framebuffer pixel bytes (BGR/BGRA depending on current mode)
/// - Returns false if parameters are invalid or framebuffer is unavailable
pub fn rect_copy_buf_to_fb(x: i32, y: i32, w: i32, h: i32, src: &[u8], src_stride: usize) -> bool {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return false;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return false;
        };
        if w <= 0 || h <= 0 {
            return false;
        }
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return false;
        }
        let pitch = info.pitch as usize;
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let mut x1 = (x + w).max(0) as usize;
        let mut y1 = (y + h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return false;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        let copy_w = x1.saturating_sub(x0);
        let copy_h = y1.saturating_sub(y0);
        if copy_w == 0 || copy_h == 0 {
            return false;
        }
        if src_stride < copy_w * bpp {
            return false;
        }
        let need = (copy_h - 1).saturating_mul(src_stride) + copy_w * bpp;
        if src.len() < need {
            return false;
        }
        for row in 0..copy_h {
            let dst = (*state::state_ptr())
                .fb_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            let src_row = src.as_ptr().add(row * src_stride);
            core::ptr::copy_nonoverlapping(src_row, dst, copy_w * bpp);
        }
        true
    }
}

/// Bytes per pixel of current framebuffer (returns 0 if unknown)
pub fn fb_bpp_bytes() -> usize {
    unsafe {
        (*state::state_ptr())
            .fb_info
            .map(|i| (i.bpp / 8) as usize)
            .unwrap_or(0)
    }
}

/// A rectangle of the framebuffer, for `rect_copy_buf_to_fb_sub_px`.
#[derive(Clone, Copy)]
pub struct FbCopyRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy)]
pub struct BufferPixelOffset {
    pub x_px: usize,
    pub y_rows: usize,
}

/// Copy sub-rectangle from src buffer (with pixel-aligned offset) back to framebuffer.
/// xoff_px: pixel offset within src rows, yoff_rows: row offset within src.
pub fn rect_copy_buf_to_fb_sub_px(
    rect: FbCopyRect,
    src: &[u8],
    src_stride: usize,
    offset: BufferPixelOffset,
) -> bool {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return false;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return false;
        };
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 {
            return false;
        }
        let pitch = info.pitch as usize;
        if rect.w <= 0 || rect.h <= 0 {
            return false;
        }
        let x0 = rect.x.max(0) as usize;
        let y0 = rect.y.max(0) as usize;
        let mut x1 = (rect.x + rect.w).max(0) as usize;
        let mut y1 = (rect.y + rect.h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return false;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        let copy_w = x1.saturating_sub(x0);
        let copy_h = y1.saturating_sub(y0);
        if copy_w == 0 || copy_h == 0 {
            return false;
        }
        if src_stride < copy_w * bpp {
            return false;
        }
        let src_off_bytes =
            offset.y_rows.saturating_mul(src_stride) + offset.x_px.saturating_mul(bpp);
        let need = src_off_bytes + (copy_h - 1).saturating_mul(src_stride) + copy_w * bpp;
        if src.len() < need {
            return false;
        }
        for row in 0..copy_h {
            let dst = (*state::state_ptr())
                .fb_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            let src_row = src.as_ptr().add(src_off_bytes + row * src_stride);
            core::ptr::copy_nonoverlapping(src_row, dst, copy_w * bpp);
        }
        true
    }
}

/// Blit ARGB8888 surface at (x,y). A is ignored; converted to FB format (BGR or BGRA).
pub fn blit_argb8888_opaque(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    pixels: &[u32],
    src_stride: usize,
) -> bool {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return false;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return false;
        };
        let bpp = (info.bpp / 8) as usize;
        if bpp == 0 || w <= 0 || h <= 0 {
            return false;
        }
        let pitch = info.pitch as usize;
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let mut x1 = (x + w).max(0) as usize;
        let mut y1 = (y + h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return false;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        let copy_w = x1.saturating_sub(x0);
        let copy_h = y1.saturating_sub(y0);
        if copy_w == 0 || copy_h == 0 || src_stride < copy_w {
            return false;
        }
        let need = (copy_h - 1)
            .saturating_mul(src_stride)
            .saturating_add(copy_w);
        if pixels.len() < need {
            return false;
        }
        for row in 0..copy_h {
            let dst_row = (*state::state_ptr())
                .fb_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            let src_row = pixels.as_ptr().add(row * src_stride);
            if bpp == 4 {
                // ARGB8888 == BGRA byte-order in LE memory; opaque path can copy rows directly.
                core::ptr::copy_nonoverlapping(src_row as *const u8, dst_row, copy_w * 4);
            } else {
                for col in 0..copy_w {
                    let argb = core::ptr::read(src_row.add(col));
                    let r = ((argb >> 16) & 0xFF) as u8;
                    let g = ((argb >> 8) & 0xFF) as u8;
                    let b = (argb & 0xFF) as u8;
                    let p = dst_row.add(col * bpp);
                    core::ptr::write_volatile(p, b);
                    if bpp > 1 {
                        core::ptr::write_volatile(p.add(1), g);
                    }
                    if bpp > 2 {
                        core::ptr::write_volatile(p.add(2), r);
                    }
                }
            }
        }
        true
    }
}

/// Blit an ARGB8888 or XRGB8888 surface. XRGB's high byte is padding, so it
/// must take the opaque path; alpha blending would treat 0x00 padding as fully
/// transparent and drop the whole surface.
pub fn blit_surface_8888(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    pixels: &[u32],
    src_stride: usize,
    opaque: bool,
) {
    if opaque && blit_argb8888_opaque(x, y, w, h, pixels, src_stride) {
        return;
    }
    if opaque {
        // Partial off-screen rects make the fast path decline; force A=0xFF per row.
        blit_xrgb8888_forced_alpha(x, y, w, h, pixels, src_stride);
        return;
    }
    blit_rgba8888(x, y, w, h, pixels, src_stride);
}

/// Blit a buffer a client drew. Its ARGB8888 is premultiplied (`wl_shm`), so
/// a translucent pixel must not be multiplied by its alpha again.
pub fn blit_client_8888(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    pixels: &[u32],
    src_stride: usize,
    opaque: bool,
) {
    if opaque {
        blit_surface_8888(x, y, w, h, pixels, src_stride, true);
    } else {
        blit_premultiplied_argb8888(x, y, w, h, pixels, src_stride);
    }
}

fn blit_xrgb8888_forced_alpha(x: i32, y: i32, w: i32, h: i32, pixels: &[u32], src_stride: usize) {
    const ROW_CAP: usize = 2048;
    let mut row_buf = [0u32; ROW_CAP];
    let cols = (w.max(0) as usize).min(ROW_CAP).min(src_stride);
    if cols == 0 {
        return;
    }
    for row in 0..h.max(0) as usize {
        let start = row.saturating_mul(src_stride);
        let Some(src) = pixels.get(start..start.saturating_add(cols)) else {
            return;
        };
        for (dst, px) in row_buf.iter_mut().zip(src.iter()) {
            *dst = *px | 0xFF00_0000;
        }
        blit_rgba8888(x, y + row as i32, cols as i32, 1, &row_buf[..cols], cols);
    }
}

/// Blit ARGB8888 surface at (x,y), alpha-blending over the destination
/// (A=0 keeps dst, A=0xFF overwrites). Converted to FB format (BGR or BGRA).
pub fn blit_rgba8888(x: i32, y: i32, w: i32, h: i32, pixels: &[u32], src_stride: usize) {
    blit_argb8888_alpha_mode(x, y, w, h, pixels, src_stride, false);
}

/// Reads what the screen shows in the rectangle (x, y, w, h) into `out`,
/// `out_stride` pixels per row, as ARGB with A=0xFF. False, and nothing
/// read, when the rectangle is not wholly on the screen, `out` is too short
/// or the screen is not 32 bits per pixel.
pub fn read_rect_argb8888(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    out: &mut [u32],
    out_stride: usize,
) -> bool {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return false;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return false;
        };
        if info.bpp != 32 || x < 0 || y < 0 || w <= 0 || h <= 0 {
            return false;
        }
        let (w, h) = (w as usize, h as usize);
        if x as usize + w > info.width as usize
            || y as usize + h > info.height as usize
            || out_stride < w
            || out.len() < (h - 1) * out_stride + w
        {
            return false;
        }
        let pitch = info.pitch as usize;
        for row in 0..h {
            let src = (*state::state_ptr())
                .fb_buffer
                .add((y as usize + row) * pitch + x as usize * 4)
                as *const u32;
            for col in 0..w {
                out[row * out_stride + col] = core::ptr::read_volatile(src.add(col)) | 0xFF00_0000;
            }
        }
        true
    }
}

pub(crate) fn blit_premultiplied_argb8888(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    pixels: &[u32],
    src_stride: usize,
) {
    blit_argb8888_alpha_mode(x, y, w, h, pixels, src_stride, true);
}

fn blit_argb8888_alpha_mode(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    pixels: &[u32],
    src_stride: usize,
    premultiplied: bool,
) {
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
        let pitch = info.pitch as usize;
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let mut x1 = (x + w).max(0) as usize;
        let mut y1 = (y + h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        let copy_w = x1.saturating_sub(x0);
        let copy_h = y1.saturating_sub(y0);
        if copy_w == 0 || copy_h == 0 {
            return;
        }
        static mut BLIT_LOGGED: bool = false;
        for row in 0..copy_h {
            let dst_row = (*state::state_ptr())
                .fb_buffer
                .add((y0 + row) * pitch + x0 * bpp);
            let src_row = pixels.as_ptr().add(row * src_stride);
            if bpp == 4 {
                // ARGB source. Respect A: blend over destination, output BGRA with A=0xFF.
                let dst32 = dst_row as *mut u32;
                for col in 0..copy_w {
                    let argb = core::ptr::read_volatile(src_row.add(col));
                    let a = ((argb >> 24) & 0xFF) as u32;
                    let r = ((argb >> 16) & 0xFF) as u32;
                    let g = ((argb >> 8) & 0xFF) as u32;
                    let b = (argb & 0xFF) as u32;
                    if a >= 255 {
                        let px = b | (g << 8) | (r << 16) | (0xFF << 24);
                        core::ptr::write_volatile(dst32.add(col), px);
                    } else if a == 0 {
                        // keep dst
                        continue;
                    } else {
                        let dst_px = core::ptr::read_volatile(dst32.add(col));
                        let db = (dst_px & 0xFF) as u32;
                        let dg = ((dst_px >> 8) & 0xFF) as u32;
                        let dr = ((dst_px >> 16) & 0xFF) as u32;
                        let ia = 255 - a;
                        let ob = if premultiplied {
                            (b + (db * ia + 127) / 255).min(255)
                        } else {
                            (b * a + db * ia + 127) / 255
                        };
                        let og = if premultiplied {
                            (g + (dg * ia + 127) / 255).min(255)
                        } else {
                            (g * a + dg * ia + 127) / 255
                        };
                        let or_ = if premultiplied {
                            (r + (dr * ia + 127) / 255).min(255)
                        } else {
                            (r * a + dr * ia + 127) / 255
                        };
                        let out = (0xFF << 24) | (or_ << 16) | (og << 8) | ob;
                        core::ptr::write_volatile(dst32.add(col), out);
                    }
                }
            } else {
                for col in 0..copy_w {
                    let argb = core::ptr::read_volatile(src_row.add(col));
                    let a = ((argb >> 24) & 0xFF) as u32;
                    let r = ((argb >> 16) & 0xFF) as u8;
                    let g = ((argb >> 8) & 0xFF) as u8;
                    let b = (argb & 0xFF) as u8;
                    let p = dst_row.add(col * bpp);
                    if a >= 255 {
                        core::ptr::write_volatile(p, b);
                        if bpp > 1 {
                            core::ptr::write_volatile(p.add(1), g);
                        }
                        if bpp > 2 {
                            core::ptr::write_volatile(p.add(2), r);
                        }
                    } else if a == 0 {
                        continue;
                    } else {
                        // read dst then blend per channel
                        let db = core::ptr::read_volatile(p) as u32;
                        let dg = if bpp > 1 {
                            core::ptr::read_volatile(p.add(1)) as u32
                        } else {
                            0
                        };
                        let dr = if bpp > 2 {
                            core::ptr::read_volatile(p.add(2)) as u32
                        } else {
                            0
                        };
                        let ia = 255 - a;
                        let ob = if premultiplied {
                            ((b as u32) + (db * ia + 127) / 255).min(255)
                        } else {
                            ((b as u32) * a + db * ia + 127) / 255
                        };
                        let og = if premultiplied {
                            ((g as u32) + (dg * ia + 127) / 255).min(255)
                        } else {
                            ((g as u32) * a + dg * ia + 127) / 255
                        };
                        let or_ = if premultiplied {
                            ((r as u32) + (dr * ia + 127) / 255).min(255)
                        } else {
                            ((r as u32) * a + dr * ia + 127) / 255
                        };
                        core::ptr::write_volatile(p, ob as u8);
                        if bpp > 1 {
                            core::ptr::write_volatile(p.add(1), og as u8);
                        }
                        if bpp > 2 {
                            core::ptr::write_volatile(p.add(2), or_ as u8);
                        }
                    }
                }
            }
            if !BLIT_LOGGED {
                let samp = core::ptr::read_volatile(pixels.as_ptr());
                crate::serial_println!(
                    "[FBDBG] blit_rgba first w={} h={} stride={} dst_pitch={} samp=0x{:08x}",
                    w,
                    h,
                    src_stride,
                    pitch,
                    samp
                );
                BLIT_LOGGED = true;
            }
        }
    }
}

/// Fill rectangle with current background color (theme)
pub fn fill_rect_bg(x: i32, y: i32, w: i32, h: i32) {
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
        let pitch = info.pitch as usize;
        let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
        let x0 = x.max(0) as usize;
        let y0 = y.max(0) as usize;
        let mut x1 = (x + w).max(0) as usize;
        let mut y1 = (y + h).max(0) as usize;
        if x0 as u32 >= info.width || y0 as u32 >= info.height {
            return;
        }
        x1 = x1.min(info.width as usize);
        y1 = y1.min(info.height as usize);
        // Fast whole-screen path
        if x0 == 0 && y0 == 0 && x1 == info.width as usize && y1 == info.height as usize {
            static mut WHOLE_FILL_COUNT: u32 = 0;
            unsafe {
                WHOLE_FILL_COUNT = WHOLE_FILL_COUNT.saturating_add(1);
                if WHOLE_FILL_COUNT <= 6 {
                    crate::serial_println!(
                        "[FBDBG] fill_rect_bg whole count={} bg=({}, {}, {}) size={}x{} pitch={}",
                        WHOLE_FILL_COUNT,
                        (*state::state_ptr()).cur_bg_rgb[0],
                        (*state::state_ptr()).cur_bg_rgb[1],
                        (*state::state_ptr()).cur_bg_rgb[2],
                        info.width,
                        info.height,
                        info.pitch
                    );
                }
            }
            clear_fb();
            return;
        }
        if bpp == 4 {
            let px: u32 = (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
            for yy in y0..y1 {
                let row = (*state::state_ptr()).fb_buffer.add(yy * pitch + x0 * 4) as *mut u32;
                for xx in 0..(x1 - x0) {
                    core::ptr::write_volatile(row.add(xx), px);
                }
            }
        } else {
            for yy in y0..y1 {
                let row = (*state::state_ptr()).fb_buffer.add(yy * pitch + x0 * bpp);
                for xx in 0..(x1 - x0) {
                    let p = row.add(xx * bpp);
                    write_volatile(p, b);
                    if bpp > 1 {
                        write_volatile(p.add(1), g);
                    }
                    if bpp > 2 {
                        write_volatile(p.add(2), r);
                    }
                    if bpp > 3 {
                        write_volatile(p.add(3), 0xFF);
                    }
                }
            }
        }
    }
}

// 前回のスクロールバック表示状態（インクリメンタル再描画用）

// Text dirty flag: request one-shot redraw of text region in main loop
static TEXT_DIRTY: AtomicBool = AtomicBool::new(false);

fn sb_redraw_view() {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let rows_all = sb_visible_rows();
        // rows_all: 画面全体の行数から「最下段の入力行」を引いたもの
        // rows: さらにステータス行（最上段）を除いた、SB表示に使う純テキスト領域の行数
        let rows = rows_all.saturating_sub(1);
        let cols = sb_compute_cols();
        // 既存の論理カーソル位置を保存（再描画で壊さない）
        let saved_col = (*state::state_ptr()).cursor_col;
        let saved_row = (*state::state_ptr()).cursor_row;
        // 表示開始行を決定（最新＝末尾からrows行、オフセットがあれば過去へ）
        let total = (*state::state_ptr()).sb_count;
        // 末尾から純テキスト行数(rows)だけ表示
        let base = if total > rows + (*state::state_ptr()).sb_offset {
            total - rows - (*state::state_ptr()).sb_offset
        } else {
            0
        };
        if TEXTDBG {
            crate::serial_println!(
                "[TEXTDBG] sb_redraw begin rows_all={} rows={} off={} total={} base={} cur=({},{}), top={}",
                rows_all,
                rows,
                (*state::state_ptr()).sb_offset,
                total,
                base,
                (*state::state_ptr()).cursor_col,
                (*state::state_ptr()).cursor_row,
                (*state::state_ptr()).scroll_top_row
            );
        }

        // 端境界（先頭/末尾）が絡む場合は常にフル再描画（ズレ防止）
        let total = (*state::state_ptr()).sb_count;
        let at_edge_full = base == 0 || (base + rows >= total);

        // --- インクリメンタル再描画（前回表示からの相対スクロールのみ画面をずらす） ---
        if !at_edge_full
            && (*state::state_ptr()).sb_last_valid
            && (*state::state_ptr()).sb_last_rows == rows
            && (*state::state_ptr()).sb_last_cols == cols
        {
            let delta = base as isize - (*state::state_ptr()).sb_last_base as isize; // >0: 下へ（新しい方へ） / <0: 上へ（過去へ）
            if delta == 0 {
                // 位置不変なら何もしない
                (*state::state_ptr()).cursor_col = saved_col;
                (*state::state_ptr()).cursor_row = saved_row;
                textdbg_ln("sb_redraw delta=0 (no-op)");
                return;
            }
            let ad = delta.unsigned_abs() as usize;
            if ad < rows {
                // 端境界（先頭/末尾）では安全側に全体再描画へフォールバック
                let at_top = base == 0 && delta < 0;
                let at_bottom = (base + rows >= total) && delta > 0;
                if at_top || at_bottom {
                    // fall through to full redraw
                } else {
                    if TEXTDBG {
                        crate::serial_println!("[TEXTDBG] incr delta={} ad={} up", delta, ad);
                    }
                    repaint_begin();
                    if let Some(info) = (*state::state_ptr()).fb_info {
                        let pitch = info.pitch as usize;
                        let bpp = (info.bpp / 8) as usize;
                        let top_px = (*state::state_ptr()).scroll_top_row * GLYPH_H;
                        let height_px = rows * GLYPH_H;
                        let shift_px = ad * GLYPH_H;
                        if delta > 0 {
                            // base が増えた → 画面内容を上へ ad 行分スクロール
                            // テキスト領域の横幅だけを行単位で安全にmemmove（pitch依存の右側は触らない）
                            let text_bytes = (cols * GLYPH_W) * bpp;
                            for r in 0..(height_px - shift_px) {
                                let src = (*state::state_ptr())
                                    .fb_buffer
                                    .add((top_px + shift_px + r) * pitch);
                                let dst = (*state::state_ptr()).fb_buffer.add((top_px + r) * pitch);
                                core::ptr::copy(src, dst, text_bytes);
                            }
                            // 下側 ad 行を新規描画
                            ensure_glyph_cache_current();
                            const MAX_COLS_SCRATCH: usize = 512;
                            static mut SCRATCH_ROW32: [u32; 8 * MAX_COLS_SCRATCH] =
                                [0; 8 * MAX_COLS_SCRATCH];
                            static mut SCRATCH_ROW24: [u8; 8 * MAX_COLS_SCRATCH * 3] =
                                [0; 8 * MAX_COLS_SCRATCH * 3];
                            for i in 0..ad {
                                let screen_row = (rows - ad) + i; // 画面の下側（最下段は予約済み）
                                let line_idx = base + screen_row; // 新しい末尾側の行
                                if line_idx >= total {
                                    break;
                                }
                                let li =
                                    ((*state::state_ptr()).sb_head + SB_MAX_LINES + 1 + line_idx
                                        - total)
                                        % SB_MAX_LINES;
                                let line = &(&*state::state_ptr()).sb_data[li];
                                let len = ((*state::state_ptr()).sb_len[li] as usize).min(cols);
                                // 行背景のクリア（行単位高速塗り; 横幅はテキスト列範囲のみ）
                                if bpp == 4 {
                                    let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                                    let color_px: u32 = (b as u32)
                                        | ((g as u32) << 8)
                                        | ((r as u32) << 16)
                                        | (0xFFu32 << 24);
                                    let base_ptr = (*state::state_ptr())
                                        .fb_buffer
                                        .add((top_px + screen_row * GLYPH_H) * pitch);
                                    fast_fill_32bpp_rows(
                                        base_ptr,
                                        pitch,
                                        cols * GLYPH_W,
                                        GLYPH_H,
                                        color_px,
                                    );
                                } else {
                                    for dy in 0..GLYPH_H {
                                        let y = top_px + screen_row * GLYPH_H + dy;
                                        let rowp = (*state::state_ptr()).fb_buffer.add(y * pitch);
                                        for x in 0..(cols * GLYPH_W) {
                                            let p = rowp.add(x * bpp);
                                            write_volatile(p, (*state::state_ptr()).cur_bg_rgb[2]);
                                            if bpp > 1 {
                                                write_volatile(
                                                    p.add(1),
                                                    (*state::state_ptr()).cur_bg_rgb[1],
                                                );
                                            }
                                            if bpp > 2 {
                                                write_volatile(
                                                    p.add(2),
                                                    (*state::state_ptr()).cur_bg_rgb[0],
                                                );
                                            }
                                            if bpp > 3 {
                                                write_volatile(p.add(3), 0xFF);
                                            }
                                        }
                                    }
                                }
                                // 行内容をチャンク blit
                                let mut remaining = len;
                                let mut col = 0usize;
                                while remaining > 0 {
                                    let chunk_cols = core::cmp::min(remaining, MAX_COLS_SCRATCH);
                                    for row in 0..GLYPH_H {
                                        if bpp == 4 {
                                            let scratch = &mut SCRATCH_ROW32[..(8 * chunk_cols)];
                                            let mut off = 0usize;
                                            for c in 0..chunk_cols {
                                                let mut ch = line[col + c] as char;
                                                if !(' '..='~').contains(&ch) {
                                                    ch = ' ';
                                                }
                                                let g = &(&*state::state_ptr()).glyph_cache
                                                    [(ch as u8) as usize];
                                                let src = &g[row * 8..row * 8 + 8];
                                                scratch[off..off + 8].copy_from_slice(src);
                                                off += 8;
                                            }
                                            let gx = col * GLYPH_W;
                                            let gy = (top_px + screen_row * GLYPH_H + row) as usize;
                                            let dst = (*state::state_ptr())
                                                .fb_buffer
                                                .add(gy * pitch + gx * 4);
                                            fast_copy_qwords(
                                                dst,
                                                scratch.as_ptr() as *const u8,
                                                (8 * chunk_cols) * 4,
                                            );
                                        } else {
                                            let scratch =
                                                &mut SCRATCH_ROW24[..(8 * chunk_cols * 3)];
                                            let mut off = 0usize;
                                            for c in 0..chunk_cols {
                                                let mut ch = line[col + c] as char;
                                                if !(' '..='~').contains(&ch) {
                                                    ch = ' ';
                                                }
                                                let row_src = &(&*state::state_ptr())
                                                    .glyph_cache_24
                                                    [(ch as u8) as usize]
                                                    [row * 8 * 3..(row + 1) * 8 * 3];
                                                scratch[off..off + 8 * 3].copy_from_slice(row_src);
                                                off += 8 * 3;
                                            }
                                            let gx = col * GLYPH_W;
                                            let gy = (top_px + screen_row * GLYPH_H + row) as usize;
                                            let dst = (*state::state_ptr())
                                                .fb_buffer
                                                .add(gy * pitch + gx * bpp);
                                            core::ptr::copy_nonoverlapping(
                                                scratch.as_ptr(),
                                                dst,
                                                8 * chunk_cols * 3,
                                            );
                                        }
                                    }
                                    col += chunk_cols;
                                    remaining -= chunk_cols;
                                }
                            }
                        } else {
                            // delta < 0: base が減った → 画面内容を下へ |ad| 行分スクロール
                            if TEXTDBG {
                                crate::serial_println!(
                                    "[TEXTDBG] incr delta={} ad={} down",
                                    delta,
                                    ad
                                );
                            }
                            let text_bytes = (cols * GLYPH_W) * bpp;
                            for r in (0..(height_px - shift_px)).rev() {
                                let src = (*state::state_ptr()).fb_buffer.add((top_px + r) * pitch);
                                let dst = (*state::state_ptr())
                                    .fb_buffer
                                    .add((top_px + shift_px + r) * pitch);
                                core::ptr::copy(src, dst, text_bytes);
                            }
                            // 上側 |ad| 行を新規描画
                            ensure_glyph_cache_current();
                            const MAX_COLS_SCRATCH: usize = 512;
                            static mut SCRATCH_ROW32: [u32; 8 * MAX_COLS_SCRATCH] =
                                [0; 8 * MAX_COLS_SCRATCH];
                            static mut SCRATCH_ROW24: [u8; 8 * MAX_COLS_SCRATCH * 3] =
                                [0; 8 * MAX_COLS_SCRATCH * 3];
                            for i in 0..ad {
                                let screen_row = i; // 画面の上側
                                let line_idx = base + i; // 新しい先頭側の行
                                if line_idx >= total {
                                    break;
                                }
                                let li =
                                    ((*state::state_ptr()).sb_head + SB_MAX_LINES + 1 + line_idx
                                        - total)
                                        % SB_MAX_LINES;
                                let line = &(&*state::state_ptr()).sb_data[li];
                                let len = ((*state::state_ptr()).sb_len[li] as usize).min(cols);
                                // 行背景のクリア
                                if let Some(info) = (*state::state_ptr()).fb_info {
                                    let bpp = (info.bpp / 8) as usize;
                                    if bpp == 4 {
                                        let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
                                        let color_px: u32 = (b as u32)
                                            | ((g as u32) << 8)
                                            | ((r as u32) << 16)
                                            | (0xFFu32 << 24);
                                        let base_ptr = (*state::state_ptr())
                                            .fb_buffer
                                            .add((top_px + screen_row * GLYPH_H) * pitch);
                                        fast_fill_32bpp_rows(
                                            base_ptr,
                                            pitch,
                                            cols * GLYPH_W,
                                            GLYPH_H,
                                            color_px,
                                        );
                                    } else {
                                        for dy in 0..GLYPH_H {
                                            let y = top_px + screen_row * GLYPH_H + dy;
                                            let rowp =
                                                (*state::state_ptr()).fb_buffer.add(y * pitch);
                                            for x in 0..(cols * GLYPH_W) {
                                                let p = rowp.add(x * bpp);
                                                write_volatile(
                                                    p,
                                                    (*state::state_ptr()).cur_bg_rgb[2],
                                                );
                                                if bpp > 1 {
                                                    write_volatile(
                                                        p.add(1),
                                                        (*state::state_ptr()).cur_bg_rgb[1],
                                                    );
                                                }
                                                if bpp > 2 {
                                                    write_volatile(
                                                        p.add(2),
                                                        (*state::state_ptr()).cur_bg_rgb[0],
                                                    );
                                                }
                                                if bpp > 3 {
                                                    write_volatile(p.add(3), 0xFF);
                                                }
                                            }
                                        }
                                    }
                                }
                                // 行内容をチャンク blit
                                let mut remaining = len;
                                let mut col = 0usize;
                                while remaining > 0 {
                                    let chunk_cols = core::cmp::min(remaining, MAX_COLS_SCRATCH);
                                    for row in 0..GLYPH_H {
                                        if bpp == 4 {
                                            let scratch = &mut SCRATCH_ROW32[..(8 * chunk_cols)];
                                            let mut off = 0usize;
                                            for c in 0..chunk_cols {
                                                let mut ch = line[col + c] as char;
                                                if !(' '..='~').contains(&ch) {
                                                    ch = ' ';
                                                }
                                                let g = &(&*state::state_ptr()).glyph_cache
                                                    [(ch as u8) as usize];
                                                let src = &g[row * 8..row * 8 + 8];
                                                scratch[off..off + 8].copy_from_slice(src);
                                                off += 8;
                                            }
                                            let gx = col * GLYPH_W;
                                            let gy = (top_px + screen_row * GLYPH_H + row) as usize;
                                            let dst = (*state::state_ptr())
                                                .fb_buffer
                                                .add(gy * pitch + gx * 4);
                                            fast_copy_qwords(
                                                dst,
                                                scratch.as_ptr() as *const u8,
                                                (8 * chunk_cols) * 4,
                                            );
                                        } else {
                                            let scratch =
                                                &mut SCRATCH_ROW24[..(8 * chunk_cols * 3)];
                                            let mut off = 0usize;
                                            for c in 0..chunk_cols {
                                                let mut ch = line[col + c] as char;
                                                if !(' '..='~').contains(&ch) {
                                                    ch = ' ';
                                                }
                                                let row_src = &(&*state::state_ptr())
                                                    .glyph_cache_24
                                                    [(ch as u8) as usize]
                                                    [row * 8 * 3..(row + 1) * 8 * 3];
                                                scratch[off..off + 8 * 3].copy_from_slice(row_src);
                                                off += 8 * 3;
                                            }
                                            let gx = col * GLYPH_W;
                                            let gy = (top_px + screen_row * GLYPH_H + row) as usize;
                                            let dst = (*state::state_ptr())
                                                .fb_buffer
                                                .add(gy * pitch + gx * bpp);
                                            core::ptr::copy_nonoverlapping(
                                                scratch.as_ptr(),
                                                dst,
                                                8 * chunk_cols * 3,
                                            );
                                        }
                                    }
                                    col += chunk_cols;
                                    remaining -= chunk_cols;
                                }
                            }
                        }
                    }
                    repaint_end();
                    (*state::state_ptr()).sb_last_base = base;
                    (*state::state_ptr()).sb_last_valid = true;
                    (*state::state_ptr()).sb_last_rows = rows;
                    (*state::state_ptr()).sb_last_cols = cols;
                    (*state::state_ptr()).cursor_col = saved_col;
                    (*state::state_ptr()).cursor_row = saved_row;
                    return;
                }
            }
        }

        // --- フル再描画（初回/大きなジャンプ時） ---
        repaint_begin();
        // テキスト領域を一括クリア（行ごと高速塗り）
        if let Some(info) = (*state::state_ptr()).fb_info {
            let bpp = (info.bpp / 8) as usize;
            let pitch = info.pitch as usize;
            let [r, g, b] = (*state::state_ptr()).cur_bg_rgb;
            let start_row = (*state::state_ptr()).scroll_top_row;
            let end_row = start_row + rows;
            if bpp == 4 {
                let color_px: u32 =
                    (b as u32) | ((g as u32) << 8) | ((r as u32) << 16) | (0xFFu32 << 24);
                for rr in start_row..end_row {
                    let base_ptr = (*state::state_ptr()).fb_buffer.add(rr * GLYPH_H * pitch);
                    fast_fill_32bpp_rows(base_ptr, pitch, info.width as usize, GLYPH_H, color_px);
                }
            } else {
                for rr in start_row..end_row {
                    for dy in 0..GLYPH_H {
                        let y = rr * GLYPH_H + dy;
                        let rowp = (*state::state_ptr()).fb_buffer.add(y * pitch);
                        for x in 0..(info.width as usize) {
                            let p = rowp.add(x * bpp);
                            write_volatile(p, b);
                            if bpp > 1 {
                                write_volatile(p.add(1), g);
                            }
                            if bpp > 2 {
                                write_volatile(p.add(2), r);
                            }
                            if bpp > 3 {
                                write_volatile(p.add(3), 0xFF);
                            }
                        }
                    }
                }
            }
        }
        // 表示開始行は上で計算済み: base
        // 高速描画: 1行ごとに8ピクセル×GLYPH_H を塊でblit
        ensure_glyph_cache_current();
        if let Some(info) = (*state::state_ptr()).fb_info {
            let pitch = info.pitch as usize;
            let bpp = (info.bpp / 8) as usize;
            const MAX_COLS_SCRATCH: usize = 512;
            static mut SCRATCH_ROW32: [u32; 8 * MAX_COLS_SCRATCH] = [0; 8 * MAX_COLS_SCRATCH];
            static mut SCRATCH_ROW24: [u8; 8 * MAX_COLS_SCRATCH * 3] =
                [0; 8 * MAX_COLS_SCRATCH * 3];
            let start_row = (*state::state_ptr()).scroll_top_row;
            for k in 0..rows {
                let idx = base + k;
                if idx >= total {
                    break;
                }
                let li =
                    ((*state::state_ptr()).sb_head + SB_MAX_LINES + 1 + idx - total) % SB_MAX_LINES;
                let line = &(&*state::state_ptr()).sb_data[li];
                let mut remaining = ((*state::state_ptr()).sb_len[li] as usize).min(cols);
                let mut col = 0usize;
                while remaining > 0 {
                    let chunk_cols = core::cmp::min(remaining, MAX_COLS_SCRATCH);
                    for row in 0..GLYPH_H {
                        if bpp == 4 {
                            let scratch = &mut SCRATCH_ROW32[..(8 * chunk_cols)];
                            let mut off = 0usize;
                            for c in 0..chunk_cols {
                                let ch = line[col + c] as char;
                                let g = &(&*state::state_ptr()).glyph_cache[(ch as u8) as usize];
                                let src = &g[row * 8..row * 8 + 8];
                                scratch[off..off + 8].copy_from_slice(src);
                                off += 8;
                            }
                            let gx = col * GLYPH_W;
                            let gy = ((start_row + k) * GLYPH_H + row) as usize;
                            let dst = (*state::state_ptr()).fb_buffer.add(gy * pitch + gx * 4);
                            fast_copy_qwords(
                                dst,
                                scratch.as_ptr() as *const u8,
                                (8 * chunk_cols) * 4,
                            );
                        } else {
                            let scratch = &mut SCRATCH_ROW24[..(8 * chunk_cols * 3)];
                            let mut off = 0usize;
                            for c in 0..chunk_cols {
                                let ch = line[col + c] as char;
                                let row_src = &(&*state::state_ptr()).glyph_cache_24
                                    [(ch as u8) as usize]
                                    [row * 8 * 3..(row + 1) * 8 * 3];
                                scratch[off..off + 8 * 3].copy_from_slice(row_src);
                                off += 8 * 3;
                            }
                            let gx = col * GLYPH_W;
                            let gy = ((start_row + k) * GLYPH_H + row) as usize;
                            let dst = (*state::state_ptr()).fb_buffer.add(gy * pitch + gx * bpp);
                            core::ptr::copy_nonoverlapping(
                                scratch.as_ptr(),
                                dst,
                                8 * chunk_cols * 3,
                            );
                        }
                    }
                    col += chunk_cols;
                    remaining -= chunk_cols;
                }
            }
        }
        repaint_end();
        (*state::state_ptr()).sb_last_base = base;
        (*state::state_ptr()).sb_last_valid = true;
        (*state::state_ptr()).sb_last_rows = rows;
        (*state::state_ptr()).sb_last_cols = cols;
        // 再描画前の論理カーソルを復元（行編集や次の描画位置を乱さない）
        (*state::state_ptr()).cursor_col = saved_col;
        (*state::state_ptr()).cursor_row = saved_row;
        if TEXTDBG {
            crate::serial_println!(
                "[TEXTDBG] sb_redraw end base={} last_base={} rows={}",
                base,
                (*state::state_ptr()).sb_last_base,
                rows
            );
        }
    }
}

/// 外部からテキスト領域を再描画（スクロールバックの現在ビューを全体描画）
pub fn redraw_text_region() {
    // オクルージョンを尊重しつつ、テキスト領域全体を再描画する
    // 具体的には redraw_text_region_rect をテキスト領域全体に対して呼ぶ
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return;
        };
        // テキスト領域: ステータス行直下から画面下端まで
        let top_px = ((*state::state_ptr()).scroll_top_row as i32) * (GLYPH_H as i32);
        let h_px = info.height as i32 - top_px;
        if TEXTDBG {
            crate::serial_println!(
                "[TEXTDBG] redraw_text_region top_px={} h_px={} rows_all={}",
                top_px,
                h_px,
                sb_visible_rows()
            );
        }
        redraw_text_region_rect(0, top_px, info.width as i32, h_px);
    }
}

pub fn mark_text_dirty() {
    TEXT_DIRTY.store(true, Ordering::SeqCst);
}
pub fn take_text_dirty() -> bool {
    TEXT_DIRTY.swap(false, Ordering::SeqCst)
}

/// 部分再描画: 画面座標の矩形 (x,y,w,h) に重なるテキストセルのみをSBから復元
pub fn redraw_text_region_rect(x: i32, y: i32, w: i32, h: i32) {
    unsafe {
        if (*state::state_ptr()).fb_buffer.is_null() {
            return;
        }
        let Some(info) = (*state::state_ptr()).fb_info else {
            return;
        };
        // テキスト行・列の範囲へ丸め
        let cols = sb_compute_cols();
        let rows_vis_all = sb_visible_rows();
        // 最下段は常にシェルの入力行に予約
        let rows_vis = rows_vis_all.saturating_sub(1);
        let top_row = (*state::state_ptr()).scroll_top_row;
        let cell_w = GLYPH_W as i32;
        let cell_h = GLYPH_H as i32;
        let x0 = (x / cell_w).max(0) as usize;
        let y0 = (y / cell_h).max(top_row as i32) as usize;
        let x1 = ((x + w + cell_w - 1) / cell_w).max(0) as usize;
        let y1 = ((y + h + cell_h - 1) / cell_h).max(0) as usize;
        let scr_row_start = y0.min(top_row + rows_vis.saturating_sub(1));
        let scr_row_end = y1.min(top_row + rows_vis.saturating_sub(1));
        let col_start = x0.min(cols.saturating_sub(1));
        let col_end = x1.min(cols);

        // ステータス行を除き、該当セル領域の背景を消去（オクルージョン考慮）し、
        // SBから該当範囲の文字を描画
        // SB ベースラインの算出（sb_redraw_viewと同じ）
        let total = (*state::state_ptr()).sb_count;
        let base = if total > rows_vis + (*state::state_ptr()).sb_offset {
            total - rows_vis - (*state::state_ptr()).sb_offset
        } else {
            0
        };
        if TEXTDBG {
            let cur_col = (*state::state_ptr()).cursor_col;
            let cur_row = (*state::state_ptr()).cursor_row;
            crate::serial_println!(
                "[TEXTDBG] redraw_rect x={} y={} w={} h={} base={} total={} rows_vis={} off={} sr=({}->{}) cr=({},{});",
                x,
                y,
                w,
                h,
                base,
                total,
                rows_vis,
                (*state::state_ptr()).sb_offset,
                scr_row_start,
                scr_row_end,
                cur_col,
                cur_row
            );
        }

        ensure_glyph_cache_current();
        let bpp = (info.bpp / 8) as usize;
        for scr_row in scr_row_start..=scr_row_end {
            if scr_row == (*state::state_ptr()).status_row {
                continue;
            }
            let line_idx = base + (scr_row - top_row);
            if line_idx >= total {
                continue;
            }
            let li = ((*state::state_ptr()).sb_head + SB_MAX_LINES + 1 + line_idx - total)
                % SB_MAX_LINES;
            // 背景クリア（オクルージョン考慮）: 非オクルードな連続セルをまとめて塗る
            let gy = scr_row * GLYPH_H;
            let mut c = col_start;
            while c < col_end {
                // このセルがウィンドウに隠れていればスキップ
                let occl = cell_occluded_px(
                    (c * GLYPH_W) as i32,
                    gy as i32,
                    GLYPH_W as i32,
                    GLYPH_H as i32,
                );
                if occl {
                    c += 1;
                    continue;
                }
                // 非オクルード連続区間の終端を探す
                let mut c1 = c + 1;
                while c1 < col_end {
                    if cell_occluded_px(
                        (c1 * GLYPH_W) as i32,
                        gy as i32,
                        GLYPH_W as i32,
                        GLYPH_H as i32,
                    ) {
                        break;
                    }
                    c1 += 1;
                }
                let run_px_x = (c * GLYPH_W) as i32;
                let run_px_w = ((c1 - c) * GLYPH_W) as i32;
                fill_rect_bg(run_px_x, gy as i32, run_px_w, GLYPH_H as i32);
                c = c1;
            }

            // 行の該当列だけを描画
            let mut remaining = ((*state::state_ptr()).sb_len[li] as usize).min(cols);
            if remaining == 0 {
                continue;
            }
            let line = &(&*state::state_ptr()).sb_data[li];
            // 32bpp最適化 or 24bpp（グリフは各セルでオクルード判定あり）
            if bpp == 4 {
                const MAX_COLS_SCRATCH: usize = 512;
                static mut SCRATCH_ROW32: [u32; 8 * MAX_COLS_SCRATCH] = [0; 8 * MAX_COLS_SCRATCH];
                let mut c0 = col_start;
                while c0 < col_end {
                    let chunk = core::cmp::min(col_end - c0, MAX_COLS_SCRATCH);
                    for rowr in 0..GLYPH_H {
                        let scratch = &mut SCRATCH_ROW32[..(8 * chunk)];
                        let mut off = 0usize;
                        for cc in 0..chunk {
                            let b = *line.get(c0 + cc).unwrap_or(&b' ');
                            let mut ch = b as char;
                            if !(' '..='~').contains(&ch) {
                                ch = ' ';
                            }
                            let g = &(&*state::state_ptr()).glyph_cache[(ch as u8) as usize];
                            let src = &g[rowr * 8..rowr * 8 + 8];
                            scratch[off..off + 8].copy_from_slice(src);
                            off += 8;
                        }
                        let dst = (*state::state_ptr())
                            .fb_buffer
                            .add((gy + rowr) * (info.pitch as usize) + (c0 * GLYPH_W) * 4);
                        fast_copy_qwords(dst, scratch.as_ptr() as *const u8, (8 * chunk) * 4);
                    }
                    c0 += chunk;
                }
            } else {
                const MAX_COLS_SCRATCH: usize = 512;
                static mut SCRATCH_ROW24: [u8; 8 * MAX_COLS_SCRATCH * 3] =
                    [0; 8 * MAX_COLS_SCRATCH * 3];
                let mut c0 = col_start;
                while c0 < col_end {
                    let chunk = core::cmp::min(col_end - c0, MAX_COLS_SCRATCH);
                    for rowr in 0..GLYPH_H {
                        let scratch = &mut SCRATCH_ROW24[..(8 * chunk * 3)];
                        let mut off = 0usize;
                        for cc in 0..chunk {
                            let b = *line.get(c0 + cc).unwrap_or(&b' ');
                            let mut ch = b as char;
                            if !(' '..='~').contains(&ch) {
                                ch = ' ';
                            }
                            let row_src = &(&*state::state_ptr()).glyph_cache_24
                                [(ch as u8) as usize][rowr * 8 * 3..(rowr + 1) * 8 * 3];
                            scratch[off..off + 8 * 3].copy_from_slice(row_src);
                            off += 8 * 3;
                        }
                        let dst = (*state::state_ptr())
                            .fb_buffer
                            .add((gy + rowr) * (info.pitch as usize) + (c0 * GLYPH_W) * bpp);
                        core::ptr::copy_nonoverlapping(scratch.as_ptr(), dst, 8 * chunk * 3);
                    }
                    c0 += chunk;
                }
            }
        }
    }
}

/// ホイール入力でスクロールバック閲覧（lines>0で上へ）
pub fn scrollback_wheel(lines: i32) {
    unsafe {
        let rows = sb_visible_rows();
        // スクロール可能な余地がない場合（全行が画面内に収まっている）
        // は何もしない（無駄な再描画での乱れ/負荷を避ける）
        if (*state::state_ptr()).sb_count <= rows {
            return;
        }
        if lines > 0 {
            // 上へ（過去へ）
            let inc = (lines as usize).saturating_mul(3); // ノッチあたり数行
            let max_off = (*state::state_ptr()).sb_count.saturating_sub(rows);
            (*state::state_ptr()).sb_offset = ((*state::state_ptr()).sb_offset + inc).min(max_off);
        } else if lines < 0 {
            let dec = ((-lines) as usize).saturating_mul(3);
            (*state::state_ptr()).sb_offset = (*state::state_ptr()).sb_offset.saturating_sub(dec);
        }
    }
    sb_redraw_view();
}

/// Scrollback の末尾 `lines` 行（画面に出ているログ）を ASCII として `out` にコピーする。
/// - 出力は `0x20..=0x7E` と `\\n` のみ（非ASCIIは space へ正規化）
/// - バッファが尽きた場合は途中で打ち切る
/// - 返り値は書き込んだバイト数
pub fn scrollback_tail_ascii(lines: usize, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    unsafe {
        let total = (*state::state_ptr()).sb_count;
        if total == 0 {
            return 0;
        }
        let cols = sb_compute_cols();
        let take = core::cmp::min(lines, total);
        let start = total - take;
        let mut n = 0usize;
        for line_idx in start..total {
            let phys = ((*state::state_ptr()).sb_head + SB_MAX_LINES + 1 + line_idx - total)
                % SB_MAX_LINES;
            let len = ((*state::state_ptr()).sb_len[phys] as usize).min(cols);
            let line = &(&*state::state_ptr()).sb_data[phys][..len];
            for &b in line {
                if n >= out.len() {
                    return n;
                }
                let ch = if (0x20..=0x7E).contains(&b) { b } else { b' ' };
                out[n] = ch;
                n += 1;
            }
            if line_idx + 1 != total {
                if n >= out.len() {
                    return n;
                }
                out[n] = b'\n';
                n += 1;
            }
        }
        n
    }
}

pub fn hud_inc_pf() {
    unsafe {
        (*state::state_ptr()).hud_pf_count = (*state::state_ptr()).hud_pf_count.saturating_add(1);
    }
}

pub fn hud_toggle_enabled() {
    let mut clear = false;
    unsafe {
        let next = !(*state::state_ptr()).hud_enabled;
        clear = !next;
        (*state::state_ptr()).hud_enabled = next;
    }
    if clear {
        clear_status_line();
    }
}

pub fn hud_set_enabled(on: bool) {
    let mut clear = false;
    unsafe {
        let was = (*state::state_ptr()).hud_enabled;
        (*state::state_ptr()).hud_enabled = on;
        clear = was && !on;
    }
    if clear {
        clear_status_line();
    }
}

pub fn hud_is_enabled() -> bool {
    unsafe { (*state::state_ptr()).hud_enabled }
}

pub fn hud_set_route_ring(on: bool) {
    unsafe {
        (*state::state_ptr()).hud_route_ring = on;
    }
}

/// Return current stdout route preference reflected in HUD.
/// false = Serial, true = StdoutRing.
#[inline]
pub fn hud_route_is_ring() -> bool {
    unsafe { (*state::state_ptr()).hud_route_ring }
}

/// Update on-screen HUD with latest GUI/compositor metrics.
pub fn hud_set_gui_metrics(frames: u32, draw_cyc_avg: u128) {
    unsafe {
        (*state::state_ptr()).hud_gui_frames = frames;
        (*state::state_ptr()).hud_gui_cyc_avg = draw_cyc_avg as u64;
    }
}

/// Update runtime queue stats (input/render) for HUD display.
pub fn hud_set_runtime_stats(
    in_enq: u64,
    in_drop: u64,
    ren_enq: u64,
    ren_drop: u64,
    last_input_age_ms: u64,
) {
    unsafe {
        (*state::state_ptr()).hud_rt_in_enq = in_enq;
        (*state::state_ptr()).hud_rt_in_drop = in_drop;
        (*state::state_ptr()).hud_rt_ren_enq = ren_enq;
        (*state::state_ptr()).hud_rt_ren_drop = ren_drop;
        (*state::state_ptr()).hud_rt_last_input_age_ms = last_input_age_ms;
    }
}

/// Update runtime debug details (queue depth, pointer state) for HUD display.
pub fn hud_set_runtime_debug(
    input_len: u32,
    render_len: u32,
    render_pending: bool,
    ptr_x: i32,
    ptr_y: i32,
    ptr_buttons: u8,
    ptr_seen: bool,
) {
    unsafe {
        (*state::state_ptr()).hud_rt_in_len = input_len;
        (*state::state_ptr()).hud_rt_ren_len = render_len;
        (*state::state_ptr()).hud_rt_ren_pending = render_pending as u8;
        (*state::state_ptr()).hud_rt_ptr_x = ptr_x;
        (*state::state_ptr()).hud_rt_ptr_y = ptr_y;
        (*state::state_ptr()).hud_rt_ptr_btn = ptr_buttons;
        (*state::state_ptr()).hud_rt_ptr_seen = ptr_seen as u8;
    }
}

pub fn hud_set_ops_status(ops: &ring::OpsStatusV1) {
    unsafe {
        (*state::state_ptr()).hud_ops_seen = 1;
        (*state::state_ptr()).hud_ops_ready = ops.ready;
        (*state::state_ptr()).hud_ops_timebase = ops.timebase;
        (*state::state_ptr()).hud_ops_port = ops.port;
        (*state::state_ptr()).hud_ops_last_rx_ms = ops.last_rx_ms;
        (*state::state_ptr()).hud_ops_last_tx_ms = ops.last_tx_ms;
        (*state::state_ptr()).hud_ops_rx_total = ops.rx_total;
        (*state::state_ptr()).hud_ops_tx_total = ops.tx_total;
        (*state::state_ptr()).hud_ops_inflight = ops.inflight;
        (*state::state_ptr()).hud_ops_sendq_len = ops.sendq_len;
        (*state::state_ptr()).hud_ops_rate_limited_total = ops.rate_limited_total;
        (*state::state_ptr()).hud_ops_dedupe_hit_total = ops.dedupe_hit_total;
        (*state::state_ptr()).hud_ops_last_err_code = ops.last_err_code;
        (*state::state_ptr()).hud_ops_last_err_ms = ops.last_err_ms;
    }
}

pub fn hud_clear_ops_status() {
    unsafe {
        (*state::state_ptr()).hud_ops_seen = 0;
        (*state::state_ptr()).hud_ops_ready = 0;
        (*state::state_ptr()).hud_ops_timebase = 0;
        (*state::state_ptr()).hud_ops_port = 0;
        (*state::state_ptr()).hud_ops_last_rx_ms = 0;
        (*state::state_ptr()).hud_ops_last_tx_ms = 0;
        (*state::state_ptr()).hud_ops_rx_total = 0;
        (*state::state_ptr()).hud_ops_tx_total = 0;
        (*state::state_ptr()).hud_ops_inflight = 0;
        (*state::state_ptr()).hud_ops_sendq_len = 0;
        (*state::state_ptr()).hud_ops_rate_limited_total = 0;
        (*state::state_ptr()).hud_ops_dedupe_hit_total = 0;
        (*state::state_ptr()).hud_ops_last_err_code = 0;
        (*state::state_ptr()).hud_ops_last_err_ms = 0;
        (*state::state_ptr()).hud_diag_mono_ms = 0;
    }
}

pub fn hud_set_diag_mono_ms(ms: u64) {
    unsafe {
        (*state::state_ptr()).hud_diag_mono_ms = ms;
    }
}

/// dev HUD 用の軽量スナップショット（読み取り専用）。
#[derive(Clone, Copy, Debug)]
pub struct DevHudSnapshot {
    pub pf_count: u64,
    pub spawn_count: u64,
    pub route_ring: bool,
    pub rt_in_enq: u64,
    pub rt_in_drop: u64,
    pub rt_ren_enq: u64,
    pub rt_ren_drop: u64,
    pub caps_total: u32,
    pub lease_known: bool,
    pub lease_active: u32,
    pub lease_revoking: u32,
    pub lease_revoked: u32,
    pub doorbell_active: u32,
    pub doorbell_total: u64,
    pub doorbell_suppressed: u64,
    pub doorbell_coalesced: u64,
    pub ops_seen: bool,
    pub ops_ready: u8,
    pub ops_timebase: u8,
    pub ops_port: u16,
    pub ops_last_rx_ms: u64,
    pub ops_last_tx_ms: u64,
    pub ops_rx_total: u64,
    pub ops_tx_total: u64,
    pub ops_inflight: u32,
    pub ops_sendq_len: u32,
    pub ops_rate_limited_total: u64,
    pub ops_dedupe_hit_total: u64,
    pub ops_last_err_code: u32,
    pub ops_last_err_ms: u64,
    pub diag_mono_ms: u64,
    pub orch_state: u8,
    pub orch_label: &'static str,
    pub spec_hash_prefix: u32,
    pub spec_hash_valid: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct HudRuntimeDebugSnapshot {
    pub input_len: u32,
    pub render_len: u32,
    pub render_pending: bool,
    pub ptr_x: i32,
    pub ptr_y: i32,
    pub ptr_buttons: u8,
    pub ptr_seen: bool,
    pub last_input_age_ms: u64,
}

pub fn hud_dev_snapshot() -> DevHudSnapshot {
    unsafe {
        let orch_state = (*state::state_ptr()).hud_orch_state;
        DevHudSnapshot {
            pf_count: (*state::state_ptr()).hud_pf_count,
            spawn_count: (*state::state_ptr()).hud_spawn_count,
            route_ring: (*state::state_ptr()).hud_route_ring,
            rt_in_enq: (*state::state_ptr()).hud_rt_in_enq,
            rt_in_drop: (*state::state_ptr()).hud_rt_in_drop,
            rt_ren_enq: (*state::state_ptr()).hud_rt_ren_enq,
            rt_ren_drop: (*state::state_ptr()).hud_rt_ren_drop,
            caps_total: (*state::state_ptr()).hud_caps_total,
            lease_known: (*state::state_ptr()).hud_lease_known,
            lease_active: (*state::state_ptr()).hud_lease_active,
            lease_revoking: (*state::state_ptr()).hud_lease_revoking,
            lease_revoked: (*state::state_ptr()).hud_lease_revoked,
            doorbell_active: (*state::state_ptr()).hud_db_active,
            doorbell_total: (*state::state_ptr()).hud_db_total,
            doorbell_suppressed: (*state::state_ptr()).hud_db_suppressed,
            doorbell_coalesced: (*state::state_ptr()).hud_db_coalesced,
            ops_seen: (*state::state_ptr()).hud_ops_seen != 0,
            ops_ready: (*state::state_ptr()).hud_ops_ready,
            ops_timebase: (*state::state_ptr()).hud_ops_timebase,
            ops_port: (*state::state_ptr()).hud_ops_port,
            ops_last_rx_ms: (*state::state_ptr()).hud_ops_last_rx_ms,
            ops_last_tx_ms: (*state::state_ptr()).hud_ops_last_tx_ms,
            ops_rx_total: (*state::state_ptr()).hud_ops_rx_total,
            ops_tx_total: (*state::state_ptr()).hud_ops_tx_total,
            ops_inflight: (*state::state_ptr()).hud_ops_inflight,
            ops_sendq_len: (*state::state_ptr()).hud_ops_sendq_len,
            ops_rate_limited_total: (*state::state_ptr()).hud_ops_rate_limited_total,
            ops_dedupe_hit_total: (*state::state_ptr()).hud_ops_dedupe_hit_total,
            ops_last_err_code: (*state::state_ptr()).hud_ops_last_err_code,
            ops_last_err_ms: (*state::state_ptr()).hud_ops_last_err_ms,
            diag_mono_ms: (*state::state_ptr()).hud_diag_mono_ms,
            orch_state,
            orch_label: hud_orch_label(orch_state),
            spec_hash_prefix: (*state::state_ptr()).hud_spec_hash_prefix,
            spec_hash_valid: (*state::state_ptr()).hud_spec_hash_valid != 0,
        }
    }
}

pub fn hud_runtime_debug_snapshot() -> HudRuntimeDebugSnapshot {
    unsafe {
        HudRuntimeDebugSnapshot {
            input_len: (*state::state_ptr()).hud_rt_in_len,
            render_len: (*state::state_ptr()).hud_rt_ren_len,
            render_pending: (*state::state_ptr()).hud_rt_ren_pending != 0,
            ptr_x: (*state::state_ptr()).hud_rt_ptr_x,
            ptr_y: (*state::state_ptr()).hud_rt_ptr_y,
            ptr_buttons: (*state::state_ptr()).hud_rt_ptr_btn,
            ptr_seen: (*state::state_ptr()).hud_rt_ptr_seen != 0,
            last_input_age_ms: (*state::state_ptr()).hud_rt_last_input_age_ms,
        }
    }
}

/// TSC周波数(MHz)を設定（HUDのfps/ft変換に使用）
pub fn hud_set_tsc_mhz(mhz: u32) {
    unsafe {
        (*state::state_ptr()).hud_tsc_hz = (mhz as u64).saturating_mul(1_000_000);
    }
}

#[inline]
fn tsc_hz() -> u64 {
    unsafe { (*state::state_ptr()).hud_tsc_hz }
}

/// 現在設定されている TSC 周波数(Hz)を返す（フレームペーシング等に使用）
pub fn hud_tsc_hz() -> u64 {
    tsc_hz()
}

#![allow(dead_code)]

use crate::drivers::framebuffer::{self, ClipRect};
use abi::gsp::GspAlphaMode;

pub const MAX_COMPOSITE_LAYERS: usize = 16;
const MAX_TARGET_RECTS: usize = 16;
const MAX_OCCLUSION_RECTS: usize = MAX_COMPOSITE_LAYERS;
const MAX_VISIBLE_RECTS: usize = 24;

const ZERO_RECT: ClipRect = ClipRect {
    x: 0,
    y: 0,
    w: 0,
    h: 0,
};

/// Screen-space bounds of a client whose four corners reveal the layers below.
#[derive(Clone, Copy)]
pub struct RoundedClip {
    pub bounds: ClipRect,
    pub radius: i32,
}

impl RoundedClip {
    fn solid_band(self) -> ClipRect {
        ClipRect {
            y: self.bounds.y + self.radius,
            h: self.bounds.h - 2 * self.radius,
            ..self.bounds
        }
    }

    /// First visible column and its coverage at the left edge; the right is symmetric.
    fn edge(self, y: i32) -> (i32, u8) {
        let row = (y - self.bounds.y).min(self.bounds.y + self.bounds.h - 1 - y);
        let r = self.radius as f32;
        let dy = (r - row as f32 - 0.5).max(0.0);
        let cut = (r - libm::sqrtf((r * r - dy * dy).max(0.0))).max(0.0);
        let inset = cut as i32;
        (inset, ((1.0 - (cut - inset as f32)) * 255.0 + 0.5) as u8)
    }
}

#[derive(Clone, Copy)]
pub struct CompositeLayer {
    pub win_id: u16,
    pub ptr: *const u32,
    pub stride_px: usize,
    pub src_w: usize,
    pub src_h: usize,
    pub dst_x: i32,
    pub dst_y: i32,
    pub dst_w: i32,
    pub dst_h: i32,
    pub z: u32,
    pub alpha_mode: u32,
    pub opacity_u8: u8,
    pub rounding: Option<RoundedClip>,
}

impl CompositeLayer {
    pub fn opaque_bounds(&self, rect: ClipRect) -> Option<ClipRect> {
        match self.rounding {
            Some(mask) => intersect_rect(rect, mask.solid_band()),
            None => Some(rect),
        }
    }
}

impl Default for CompositeLayer {
    fn default() -> Self {
        Self {
            win_id: 0,
            ptr: core::ptr::null(),
            stride_px: 0,
            src_w: 0,
            src_h: 0,
            dst_x: 0,
            dst_y: 0,
            dst_w: 0,
            dst_h: 0,
            z: 0,
            alpha_mode: 0,
            opacity_u8: 255,
            rounding: None,
        }
    }
}

#[derive(Clone, Copy, Default)]
pub struct CompositeStats {
    pub layers: usize,
    pub blits: usize,
    pub pixels: u64,
    pub opaque_blits: usize,
    pub culled_pixels: u64,
}

#[inline]
fn intersect_rect(a: ClipRect, b: ClipRect) -> Option<ClipRect> {
    let x0 = a.x.max(b.x);
    let y0 = a.y.max(b.y);
    let x1 = a.x.saturating_add(a.w).min(b.x.saturating_add(b.w));
    let y1 = a.y.saturating_add(a.h).min(b.y.saturating_add(b.h));
    if x0 < x1 && y0 < y1 {
        Some(ClipRect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    } else {
        None
    }
}

#[inline]
fn bounded_dst_rect(layer: &CompositeLayer, fbw: i32, max_y: i32) -> Option<ClipRect> {
    if layer.ptr.is_null() || layer.stride_px == 0 || layer.src_w == 0 || layer.src_h == 0 {
        return None;
    }
    let draw_w = layer.dst_w.max(0).min(layer.src_w as i32);
    let draw_h = layer.dst_h.max(0).min(layer.src_h as i32);
    if draw_w <= 0 || draw_h <= 0 {
        return None;
    }
    let raw = ClipRect {
        x: layer.dst_x,
        y: layer.dst_y,
        w: draw_w,
        h: draw_h,
    };
    let screen = ClipRect {
        x: 0,
        y: 0,
        w: fbw.max(0),
        h: max_y.max(0),
    };
    intersect_rect(raw, screen)
}

#[inline]
fn subtract_rect(src: ClipRect, cut: ClipRect, out: &mut [ClipRect; 4]) -> usize {
    let mut n = 0usize;
    let src_x1 = src.x.saturating_add(src.w);
    let src_y1 = src.y.saturating_add(src.h);
    let cut_x1 = cut.x.saturating_add(cut.w);
    let cut_y1 = cut.y.saturating_add(cut.h);
    if cut.y > src.y {
        out[n] = ClipRect {
            x: src.x,
            y: src.y,
            w: src.w,
            h: cut.y - src.y,
        };
        n += 1;
    }
    if cut_y1 < src_y1 {
        out[n] = ClipRect {
            x: src.x,
            y: cut_y1,
            w: src.w,
            h: src_y1 - cut_y1,
        };
        n += 1;
    }
    let iy0 = src.y.max(cut.y);
    let iy1 = src_y1.min(cut_y1);
    if iy0 < iy1 {
        if cut.x > src.x {
            out[n] = ClipRect {
                x: src.x,
                y: iy0,
                w: cut.x - src.x,
                h: iy1 - iy0,
            };
            n += 1;
        }
        if cut_x1 < src_x1 {
            out[n] = ClipRect {
                x: cut_x1,
                y: iy0,
                w: src_x1 - cut_x1,
                h: iy1 - iy0,
            };
            n += 1;
        }
    }
    n
}

#[inline]
fn clear_damage_regions(damage: &[ClipRect], max_y: i32) {
    for rect in damage {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let y0 = rect.y.max(0);
        let y1 = (rect.y + rect.h).min(max_y);
        if y0 >= y1 {
            continue;
        }
        framebuffer::fill_rect_bg(rect.x, y0, rect.w, y1 - y0);
    }
}

#[inline]
fn layer_row_span_ok(layer: &CompositeLayer, rect: ClipRect) -> bool {
    if rect.w <= 0 || rect.h <= 0 {
        return false;
    }
    let sx = (rect.x - layer.dst_x).max(0) as usize;
    let sy = (rect.y - layer.dst_y).max(0) as usize;
    let rw = rect.w as usize;
    let rh = rect.h as usize;
    if sx >= layer.src_w || sy >= layer.src_h {
        return false;
    }
    if sx.saturating_add(rw) > layer.src_w {
        return false;
    }
    if sy.saturating_add(rh) > layer.src_h {
        return false;
    }
    if layer.stride_px < layer.src_w {
        return false;
    }
    true
}

#[inline]
fn blit_layer_rect(layer: &CompositeLayer, rect: ClipRect) -> (bool, bool) {
    let Some(mask) = layer.rounding else {
        return blit_rect(layer, rect);
    };
    let band = mask.solid_band();
    if rect.y >= band.y && rect.y + rect.h <= band.y + band.h {
        return blit_rect(layer, rect);
    }
    if !layer_row_span_ok(layer, rect) {
        return (false, false);
    }
    if let Some(middle) = intersect_rect(rect, band) {
        blit_rect(layer, middle);
    }
    for (start, end) in [
        (rect.y, (rect.y + rect.h).min(band.y)),
        (rect.y.max(band.y + band.h), rect.y + rect.h),
    ] {
        for y in start..end {
            let (inset, coverage) = mask.edge(y);
            let left = mask.bounds.x + inset;
            let right = mask.bounds.x + mask.bounds.w - 1 - inset;
            let trim = i32::from(coverage != 255);
            let x0 = rect.x.max(left + trim);
            let x1 = (rect.x + rect.w).min(right + 1 - trim);
            if x1 > x0 {
                blit_rect(
                    layer,
                    ClipRect {
                        x: x0,
                        y,
                        w: x1 - x0,
                        h: 1,
                    },
                );
            }
            if coverage == 255 {
                continue;
            }
            for x in [left, right] {
                if x < rect.x || x >= rect.x + rect.w {
                    continue;
                }
                let offset =
                    (y - layer.dst_y) as usize * layer.stride_px + (x - layer.dst_x) as usize;
                // The source rectangle was checked above; only its covered edge is sampled.
                let pixel = unsafe { *layer.ptr.add(offset) };
                let alpha = if layer.alpha_mode == GspAlphaMode::None as u32 {
                    255
                } else {
                    pixel >> 24
                };
                if layer.alpha_mode == GspAlphaMode::Premult as u32 {
                    let scale =
                        |shift: u32| (((pixel >> shift) & 255) * u32::from(coverage) + 127) / 255;
                    let edge = (scale(24) << 24) | (scale(16) << 16) | (scale(8) << 8) | scale(0);
                    framebuffer::blit_premultiplied_argb8888(x, y, 1, 1, &[edge], 1);
                    continue;
                }
                let edge =
                    (pixel & 0x00ff_ffff) | (((alpha * u32::from(coverage) + 127) / 255) << 24);
                framebuffer::blit_rgba8888(x, y, 1, 1, &[edge], 1);
            }
        }
    }
    (true, false)
}

fn blit_rect(layer: &CompositeLayer, rect: ClipRect) -> (bool, bool) {
    if !layer_row_span_ok(layer, rect) {
        return (false, false);
    }
    let sx = (rect.x - layer.dst_x).max(0) as usize;
    let sy = (rect.y - layer.dst_y).max(0) as usize;
    let src_len = layer.src_h.saturating_mul(layer.stride_px);
    if src_len == 0 {
        return (false, false);
    }
    let src = unsafe { core::slice::from_raw_parts(layer.ptr, src_len) };
    let src_off = sy.saturating_mul(layer.stride_px).saturating_add(sx);
    if src_off >= src.len() {
        return (false, false);
    }
    let src_slice = &src[src_off..];
    if layer.opacity_u8 == 255
        && layer.alpha_mode == GspAlphaMode::None as u32
        && framebuffer::blit_argb8888_opaque(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            src_slice,
            layer.stride_px,
        )
    {
        return (true, true);
    }
    if layer.alpha_mode == GspAlphaMode::Premult as u32 {
        framebuffer::blit_premultiplied_argb8888(
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            src_slice,
            layer.stride_px,
        );
    } else {
        framebuffer::blit_rgba8888(rect.x, rect.y, rect.w, rect.h, src_slice, layer.stride_px);
    }
    (true, false)
}

#[inline]
fn layer_is_opaque(layer: &CompositeLayer) -> bool {
    layer.opacity_u8 == 255 && layer.alpha_mode == GspAlphaMode::None as u32
}

#[inline]
fn collect_target_rects(
    dst: ClipRect,
    damage: &[ClipRect],
    force_full: bool,
    out: &mut [ClipRect; MAX_TARGET_RECTS],
) -> usize {
    if force_full || damage.is_empty() {
        out[0] = dst;
        return 1;
    }
    let mut len = 0usize;
    for dmg in damage {
        let Some(sub) = intersect_rect(dst, *dmg) else {
            continue;
        };
        if len < out.len() {
            out[len] = sub;
            len += 1;
        } else {
            // Fragment explosion guard: fallback to full layer rect.
            out[0] = dst;
            return 1;
        }
    }
    len
}

#[inline]
fn clip_rect_by_occluders(
    rect: ClipRect,
    occluders: &[ClipRect],
    out: &mut [ClipRect; MAX_VISIBLE_RECTS],
) -> usize {
    if occluders.is_empty() {
        out[0] = rect;
        return 1;
    }
    let mut cur = [ZERO_RECT; MAX_VISIBLE_RECTS];
    let mut next = [ZERO_RECT; MAX_VISIBLE_RECTS];
    let mut cur_len = 1usize;
    cur[0] = rect;
    for occ in occluders {
        if occ.w <= 0 || occ.h <= 0 || cur_len == 0 {
            continue;
        }
        let mut next_len = 0usize;
        let mut overflow = false;
        for &frag in cur.iter().take(cur_len) {
            let Some(inter) = intersect_rect(frag, *occ) else {
                if next_len < next.len() {
                    next[next_len] = frag;
                    next_len += 1;
                } else {
                    overflow = true;
                    break;
                }
                continue;
            };
            let mut parts = [ZERO_RECT; 4];
            let parts_len = subtract_rect(frag, inter, &mut parts);
            for part in parts.iter().take(parts_len) {
                if part.w <= 0 || part.h <= 0 {
                    continue;
                }
                if next_len < next.len() {
                    next[next_len] = *part;
                    next_len += 1;
                } else {
                    overflow = true;
                    break;
                }
            }
            if overflow {
                break;
            }
        }
        if overflow {
            // Safety fallback: disable culling for this rect if region bookkeeping overflows.
            out[0] = rect;
            return 1;
        }
        cur[..next_len].copy_from_slice(&next[..next_len]);
        cur_len = next_len;
    }
    out[..cur_len].copy_from_slice(&cur[..cur_len]);
    cur_len
}

pub fn compose_layers(
    layers: &[CompositeLayer],
    damage: &[ClipRect],
    force_full: bool,
    reserved_y: i32,
) -> CompositeStats {
    compose_layer_band(layers, damage, force_full, reserved_y, 0, None)
}

/// Where the windows of a desktop, lowest first, are cut into bands that
/// are drawn one after another: each band its clients and then its frames.
///
/// The compositor draws a window's frame (`server_frame`) after the clients,
/// and cuts it where a framed window lies above. A client that draws its own
/// frame cannot cut it: its buffer may be clear in places, around the window
/// it draws or at its rounded corners. So such a window, when a framed one
/// lies beneath it, begins a band of its own, and is drawn only after the
/// frames beneath it. `windows` gives each window's layer and whether the
/// compositor draws its frame. Writes the index a band begins at, the first
/// (0) left out, and returns how many. Windows that share a layer are never
/// cut apart, and a cut `out` has no room for is left out.
pub fn window_bands(windows: &[(u32, bool)], out: &mut [usize]) -> usize {
    let mut len = 0usize;
    let mut framed_in_band = false;
    for (at, &(z, server_frame)) in windows.iter().enumerate() {
        if !server_frame && framed_in_band && windows[at - 1].0 < z && len < out.len() {
            out[len] = at;
            len += 1;
            framed_in_band = false;
        }
        framed_in_band |= server_frame;
    }
    len
}

/// `compose_layers` for the layers from `z_from` up to, not including,
/// `z_until` (`None`: all above). Only the lowest band (`z_from` 0) clears
/// the damage first; a higher one is drawn over what is there, which is the
/// bands beneath it with their frames. Layers above the band still hide
/// what they cover of it.
pub fn compose_layer_band(
    layers: &[CompositeLayer],
    damage: &[ClipRect],
    force_full: bool,
    reserved_y: i32,
    z_from: u32,
    z_until: Option<u32>,
) -> CompositeStats {
    let Some((fbw_u, fbh_u)) = framebuffer::fb_size() else {
        return CompositeStats::default();
    };
    let fbw = fbw_u as i32;
    let fbh = fbh_u as i32;
    let max_y = reserved_y.min(fbh).max(0);
    if fbw <= 0 || max_y <= 0 {
        return CompositeStats::default();
    }

    if z_from > 0 {
        // Over the bands beneath.
    } else if force_full || damage.is_empty() {
        framebuffer::fill_rect_bg(0, 0, fbw, max_y);
    } else {
        clear_damage_regions(damage, max_y);
    }

    let layer_count = layers.len().min(MAX_COMPOSITE_LAYERS);
    if layer_count == 0 {
        return CompositeStats::default();
    }

    let mut order = [0usize; MAX_COMPOSITE_LAYERS];
    for (i, slot) in order.iter_mut().enumerate().take(layer_count) {
        *slot = i;
    }
    // Stable insertion-sort: low z first, high z last.
    for i in 1..layer_count {
        let key = order[i];
        let mut j = i;
        while j > 0 {
            let prev = order[j - 1];
            let z_prev = layers[prev].z;
            let z_key = layers[key].z;
            if z_prev <= z_key {
                break;
            }
            order[j] = order[j - 1];
            j -= 1;
        }
        order[j] = key;
    }

    let mut sorted_layers = [CompositeLayer::default(); MAX_COMPOSITE_LAYERS];
    let mut sorted_rects = [ZERO_RECT; MAX_COMPOSITE_LAYERS];
    let mut sorted_len = 0usize;
    for idx in order.iter().copied().take(layer_count) {
        let layer = layers[idx];
        let Some(dst) = bounded_dst_rect(&layer, fbw, max_y) else {
            continue;
        };
        sorted_layers[sorted_len] = layer;
        sorted_rects[sorted_len] = dst;
        sorted_len += 1;
    }
    if sorted_len == 0 {
        return CompositeStats::default();
    }

    let mut stats = CompositeStats {
        layers: sorted_len,
        blits: 0,
        pixels: 0,
        opaque_blits: 0,
        culled_pixels: 0,
    };

    for pos in 0..sorted_len {
        let layer = sorted_layers[pos];
        if layer.opacity_u8 == 0 || layer.z < z_from || z_until.is_some_and(|z| layer.z >= z) {
            continue;
        }
        let dst = sorted_rects[pos];
        let mut targets = [ZERO_RECT; MAX_TARGET_RECTS];
        let target_len = collect_target_rects(dst, damage, force_full, &mut targets);
        if target_len == 0 {
            continue;
        }
        let mut occluders = [ZERO_RECT; MAX_OCCLUSION_RECTS];
        let mut occ_len = 0usize;
        for up in (pos + 1)..sorted_len {
            if !layer_is_opaque(&sorted_layers[up]) {
                continue;
            }
            // A rounded layer cannot cull the pixels showing through its caps.
            let Some(occ) = sorted_layers[up].opaque_bounds(sorted_rects[up]) else {
                continue;
            };
            if occ_len < occluders.len() {
                occluders[occ_len] = occ;
                occ_len += 1;
            }
        }
        for target in targets.iter().take(target_len) {
            if target.w <= 0 || target.h <= 0 {
                continue;
            }
            let target_pixels = (target.w as u64).saturating_mul(target.h as u64);
            if occ_len == 0 {
                let (ok, opaque_fast) = blit_layer_rect(&layer, *target);
                if ok {
                    stats.blits = stats.blits.saturating_add(1);
                    stats.pixels = stats.pixels.saturating_add(target_pixels);
                    if opaque_fast {
                        stats.opaque_blits = stats.opaque_blits.saturating_add(1);
                    }
                }
                continue;
            }
            let mut visible = [ZERO_RECT; MAX_VISIBLE_RECTS];
            let visible_len = clip_rect_by_occluders(*target, &occluders[..occ_len], &mut visible);
            let mut visible_pixels = 0u64;
            for sub in visible.iter().take(visible_len) {
                if sub.w <= 0 || sub.h <= 0 {
                    continue;
                }
                let sub_pixels = (sub.w as u64).saturating_mul(sub.h as u64);
                let (ok, opaque_fast) = blit_layer_rect(&layer, *sub);
                if ok {
                    stats.blits = stats.blits.saturating_add(1);
                    stats.pixels = stats.pixels.saturating_add(sub_pixels);
                    visible_pixels = visible_pixels.saturating_add(sub_pixels);
                    if opaque_fast {
                        stats.opaque_blits = stats.opaque_blits.saturating_add(1);
                    }
                }
            }
            if visible_pixels < target_pixels {
                stats.culled_pixels = stats
                    .culled_pixels
                    .saturating_add(target_pixels - visible_pixels);
            }
        }
    }

    stats
}

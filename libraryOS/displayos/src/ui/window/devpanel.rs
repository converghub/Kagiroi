use core::sync::atomic::{AtomicU64, Ordering};

use crate::drivers::framebuffer;
use crate::orchestrator;
use crate::storage_bootstrap;
use crate::ui::compositor;
use crate::ui::runtime;
use crate::ui::theme::{THEME, tint};
use alloc::format;
use alloc::string::String;
use font8x8::{BASIC_FONTS, UnicodeFonts};

const UPDATE_INTERVAL_MS: u64 = 100;
static LAST_UPDATE_MS: AtomicU64 = AtomicU64::new(0);
const SPARK_LEN: usize = 64;
const TRACE_LEN: usize = 48;
const CARD_PAD_X: i32 = 10;
const CARD_PAD_Y: i32 = 6;
const LINE_H: i32 = 16;
static mut PULSE_FPS: [u8; SPARK_LEN] = [0; SPARK_LEN];
static mut PULSE_RQ: [u8; SPARK_LEN] = [0; SPARK_LEN];
static mut TRACE_RQ: [u8; TRACE_LEN] = [0; TRACE_LEN];
static mut TRACE_IN: [u8; TRACE_LEN] = [0; TRACE_LEN];
static mut PULSE_HEAD: usize = 0;
static mut TRACE_HEAD: usize = 0;

#[inline]
fn pack_rgb(rgb: [u8; 3]) -> u32 {
    (0xFFu32 << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

struct RgbaSurface<'a> {
    buf: &'a mut [u32],
    stride: usize,
    w: usize,
    h: usize,
}

#[derive(Clone, Copy)]
struct PanelPoint {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct PanelRect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

#[derive(Clone, Copy)]
struct TextStyle {
    fg: [u8; 3],
    bg: [u8; 3],
}

#[derive(Clone, Copy)]
struct SparklineStyle {
    color: [u8; 3],
    bg: [u8; 3],
    clear_bg: bool,
    scan_x: Option<i32>,
}

#[derive(Clone, Copy)]
struct GridStyle {
    minor: [u8; 3],
    major: [u8; 3],
    cell: i32,
    major_every: i32,
}

#[derive(Clone, Copy)]
struct CardStyle {
    title_fg: [u8; 3],
    text_fg: [u8; 3],
}

fn fill_rect_rgba(surface: &mut RgbaSurface<'_>, rect: PanelRect, color: u32) {
    if surface.w == 0 || surface.h == 0 || rect.w <= 0 || rect.h <= 0 {
        return;
    }
    let x0 = rect.x.max(0) as usize;
    let y0 = rect.y.max(0) as usize;
    let x1 = (rect.x + rect.w).min(surface.w as i32).max(0) as usize;
    let y1 = (rect.y + rect.h).min(surface.h as i32).max(0) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for yy in y0..y1 {
        let row = yy * surface.stride;
        for xx in x0..x1 {
            surface.buf[row + xx] = color;
        }
    }
}

fn draw_char_rgba(surface: &mut RgbaSurface<'_>, pos: PanelPoint, style: TextStyle, ch: u8) {
    if surface.w == 0 || surface.h == 0 {
        return;
    }
    let x0 = pos.x.max(0) as usize;
    let y0 = pos.y.max(0) as usize;
    if x0 + 8 > surface.w || y0 + 16 > surface.h {
        return;
    }
    let fgpx = pack_rgb(style.fg);
    let bgpx = pack_rgb(style.bg);
    let glyph = BASIC_FONTS
        .get(ch as char)
        .unwrap_or_else(|| BASIC_FONTS.get('?').unwrap());
    for (ry, rowbits) in glyph.iter().enumerate() {
        for sy in 0..2 {
            let py = y0 + ry * 2 + sy;
            let mut mask = 0x01u8;
            for rx in 0..8 {
                let px = x0 + rx;
                let on = (rowbits & mask) != 0;
                surface.buf[py * surface.stride + px] = if on { fgpx } else { bgpx };
                mask <<= 1;
            }
        }
    }
}

fn draw_text_rgba(surface: &mut RgbaSurface<'_>, pos: PanelPoint, style: TextStyle, text: &str) {
    let mut cx = pos.x;
    for b in text.bytes() {
        draw_char_rgba(surface, PanelPoint { x: cx, y: pos.y }, style, b);
        cx += 8;
        if (cx as usize) + 8 > surface.w {
            break;
        }
    }
}

fn draw_line_rgba(surface: &mut RgbaSurface<'_>, from: PanelPoint, to: PanelPoint, color: u32) {
    if surface.w == 0 || surface.h == 0 {
        return;
    }
    let mut x0 = from.x;
    let mut y0 = from.y;
    let dx = (to.x - x0).abs();
    let sx = if x0 < to.x { 1 } else { -1 };
    let dy = -(to.y - y0).abs();
    let sy = if y0 < to.y { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        if x0 >= 0 && y0 >= 0 && (x0 as usize) < surface.w && (y0 as usize) < surface.h {
            surface.buf[(y0 as usize) * surface.stride + (x0 as usize)] = color;
        }
        if x0 == to.x && y0 == to.y {
            break;
        }
        let e2 = err * 2;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

fn draw_sparkline(
    surface: &mut RgbaSurface<'_>,
    rect: PanelRect,
    samples: &[u8],
    head: usize,
    style: SparklineStyle,
) {
    if rect.w <= 2 || rect.h <= 2 {
        return;
    }
    let wpx = rect.w.min(surface.w as i32);
    let hpx = rect.h.min(surface.h as i32);
    if style.clear_bg {
        fill_rect_rgba(
            surface,
            PanelRect {
                x: rect.x,
                y: rect.y,
                w: wpx,
                h: hpx,
            },
            pack_rgb(style.bg),
        );
    }
    let n = samples.len().max(2);
    let mut prev_x = rect.x;
    let mut prev_y = rect.y + hpx - 1;
    for i in 0..n {
        let idx = (head + i) % n;
        let v = samples[idx] as i32;
        let px = rect.x + (i as i32 * (wpx - 1)) / (n as i32 - 1);
        let py = rect.y + hpx - 1 - (v * (hpx - 2) / 100);
        if i > 0 {
            draw_line_rgba(
                surface,
                PanelPoint {
                    x: prev_x,
                    y: prev_y,
                },
                PanelPoint { x: px, y: py },
                pack_rgb(style.color),
            );
        }
        prev_x = px;
        prev_y = py;
    }
    if let Some(scan) = style.scan_x {
        let sx = rect.x + scan.clamp(0, wpx - 1);
        fill_rect_rgba(
            surface,
            PanelRect {
                x: sx,
                y: rect.y,
                w: 1,
                h: hpx,
            },
            pack_rgb(tint(style.color, 24)),
        );
    }
}

fn draw_grid(surface: &mut RgbaSurface<'_>, rect: PanelRect, style: GridStyle) {
    if rect.w <= 2 || rect.h <= 2 {
        return;
    }
    let wpx = rect.w.min(surface.w as i32);
    let hpx = rect.h.min(surface.h as i32);
    let cell = style.cell.max(4);
    let major_every = style.major_every.max(1);
    let gx_end = rect.x + wpx;
    let gy_end = rect.y + hpx;
    let mut gx = rect.x;
    let mut idx = 0;
    while gx <= gx_end {
        let color = if idx % major_every == 0 {
            style.major
        } else {
            style.minor
        };
        fill_rect_rgba(
            surface,
            PanelRect {
                x: gx,
                y: rect.y,
                w: 1,
                h: hpx,
            },
            pack_rgb(color),
        );
        gx += cell;
        idx += 1;
    }
    let mut gy = rect.y;
    let mut idy = 0;
    while gy <= gy_end {
        let color = if idy % major_every == 0 {
            style.major
        } else {
            style.minor
        };
        fill_rect_rgba(
            surface,
            PanelRect {
                x: rect.x,
                y: gy,
                w: wpx,
                h: 1,
            },
            pack_rgb(color),
        );
        gy += cell;
        idy += 1;
    }
}

fn draw_card(
    surface: &mut RgbaSurface<'_>,
    pos: PanelPoint,
    max_w: i32,
    title: &str,
    lines: &[&str],
    style: CardStyle,
) {
    let mut max_len = title.len();
    for l in lines {
        max_len = max_len.max(l.len());
    }
    let text_lines = (if title.is_empty() { 0 } else { 1 }) + lines.len() as i32;
    let mut card_w = (max_len as i32) * 8 + CARD_PAD_X * 2;
    if max_w > 0 {
        card_w = card_w.min(max_w);
    }
    card_w = card_w.min(surface.w as i32).max(72);
    let card_h = (text_lines * LINE_H + CARD_PAD_Y * 2).max(LINE_H + CARD_PAD_Y * 2);
    let card_bg = tint(THEME.window_bg, 6);
    let card_bg2 = tint(THEME.window_bg, 10);
    let card_border = tint(THEME.window_bg, 20);
    let card_shadow = tint(THEME.window_bg, -10);
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x + 1,
            y: pos.y + 1,
            w: card_w,
            h: card_h,
        },
        pack_rgb(card_shadow),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x,
            y: pos.y,
            w: card_w,
            h: card_h,
        },
        pack_rgb(card_bg),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x,
            y: pos.y,
            w: card_w,
            h: 6,
        },
        pack_rgb(card_bg2),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x,
            y: pos.y,
            w: card_w,
            h: 1,
        },
        pack_rgb(card_border),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x,
            y: pos.y + card_h - 1,
            w: card_w,
            h: 1,
        },
        pack_rgb(card_border),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x,
            y: pos.y,
            w: 1,
            h: card_h,
        },
        pack_rgb(card_border),
    );
    fill_rect_rgba(
        surface,
        PanelRect {
            x: pos.x + card_w - 1,
            y: pos.y,
            w: 1,
            h: card_h,
        },
        pack_rgb(card_border),
    );
    let stripe = tint(card_bg, 4);
    let mut sy = pos.y + 2;
    while sy < pos.y + card_h - 2 {
        fill_rect_rgba(
            surface,
            PanelRect {
                x: pos.x + 2,
                y: sy,
                w: card_w - 4,
                h: 1,
            },
            pack_rgb(stripe),
        );
        sy += 4;
    }
    let mut ty = pos.y + CARD_PAD_Y;
    let bg = card_bg;
    if !title.is_empty() {
        draw_text_rgba(
            surface,
            PanelPoint {
                x: pos.x + CARD_PAD_X,
                y: ty,
            },
            TextStyle {
                fg: style.title_fg,
                bg,
            },
            title,
        );
        ty += LINE_H;
    }
    for line in lines {
        draw_text_rgba(
            surface,
            PanelPoint {
                x: pos.x + CARD_PAD_X,
                y: ty,
            },
            TextStyle {
                fg: style.text_fg,
                bg,
            },
            line,
        );
        ty += LINE_H;
    }
}

fn update_pulse(now_ms: u64) -> bool {
    compositor::with_window_mut(2, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        if !w.visible {
            return false;
        }
        let Some(buf) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) else {
            return false;
        };
        let sw = w.surf_w as usize;
        let sh = w.surf_h as usize;
        let mut surface = RgbaSurface {
            buf,
            stride: sw,
            w: sw,
            h: sh,
        };
        let (total_us, upload_us, present_us) = runtime::last_frame_us();
        let fps = if total_us > 0 {
            1_000_000u64 / total_us.max(1)
        } else {
            0
        };
        let snap = runtime::snapshot();
        let vin = framebuffer::hud_runtime_debug_snapshot();
        let line1 = if fps > 0 {
            format!("FPS {} ({}us)", fps, total_us)
        } else {
            String::from("FPS --")
        };
        let line2 = format!("RQ {} IN {}", snap.render_len, vin.input_len);
        let bg = tint(THEME.window_bg, -6);
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: 0,
                y: 0,
                w: w.surf_w,
                h: w.surf_h,
            },
            pack_rgb(bg),
        );
        let grid_minor = tint(THEME.window_bg, 4);
        let grid_major = tint(THEME.window_bg, 10);
        let pad = 10;
        let gx = pad;
        let gy = pad;
        let gw = (w.surf_w - pad * 2).max(8);
        let gh = (w.surf_h - pad * 2).max(8);
        draw_grid(
            &mut surface,
            PanelRect {
                x: gx,
                y: gy,
                w: gw,
                h: gh,
            },
            GridStyle {
                minor: grid_minor,
                major: grid_major,
                cell: 16,
                major_every: 4,
            },
        );
        let fps_norm = ((fps.min(240) * 100) / 240) as u8;
        let rq_norm = ((snap.render_len.min(64) * 100) / 64) as u8;
        unsafe {
            let idx = PULSE_HEAD % SPARK_LEN;
            PULSE_FPS[idx] = fps_norm;
            PULSE_RQ[idx] = rq_norm;
            PULSE_HEAD = (idx + 1) % SPARK_LEN;
        }
        let scan = ((now_ms / 24) as i32) % gw.max(1);
        unsafe {
            draw_sparkline(
                &mut surface,
                PanelRect {
                    x: gx,
                    y: gy,
                    w: gw,
                    h: gh,
                },
                &PULSE_FPS,
                PULSE_HEAD,
                SparklineStyle {
                    color: THEME.accent,
                    bg,
                    clear_bg: false,
                    scan_x: Some(scan),
                },
            );
            draw_sparkline(
                &mut surface,
                PanelRect {
                    x: gx,
                    y: gy,
                    w: gw,
                    h: gh,
                },
                &PULSE_RQ,
                PULSE_HEAD,
                SparklineStyle {
                    color: tint(THEME.accent, -20),
                    bg,
                    clear_bg: false,
                    scan_x: None,
                },
            );
        }
        let line3 = format!("up {}us p {}us", upload_us, present_us);
        let card_lines = [line1.as_str(), line2.as_str(), line3.as_str()];
        draw_card(
            &mut surface,
            PanelPoint {
                x: gx + 4,
                y: gy + 4,
            },
            220,
            "Pulse",
            &card_lines,
            CardStyle {
                title_fg: THEME.accent,
                text_fg: tint(THEME.panel_text, -12),
            },
        );
        let cr = w.client_rect();
        compositor::damage_rect(cr.x, cr.y, w.surf_w, w.surf_h);
        true
    })
}

fn update_trace(now_ms: u64) -> bool {
    compositor::with_window_mut(3, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        if !w.visible {
            return false;
        }
        let Some(buf) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) else {
            return false;
        };
        let sw = w.surf_w as usize;
        let sh = w.surf_h as usize;
        let mut surface = RgbaSurface {
            buf,
            stride: sw,
            w: sw,
            h: sh,
        };
        let snap = runtime::snapshot();
        let last_input_age = if snap.last_input_ms == 0 {
            0
        } else {
            now_ms.saturating_sub(snap.last_input_ms)
        };
        let line1 = format!("IN {} drop {}", snap.input_len, snap.input_drop);
        let line2 = format!(
            "RQ {} drop {} age {}ms",
            snap.render_len, snap.render_drop, last_input_age
        );
        let bg = tint(THEME.window_bg, -6);
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: 0,
                y: 0,
                w: w.surf_w,
                h: w.surf_h,
            },
            pack_rgb(bg),
        );
        let grid_minor = tint(THEME.window_bg, 4);
        let grid_major = tint(THEME.window_bg, 10);
        let pad = 10;
        let gx = pad;
        let gy = pad;
        let gw = (w.surf_w - pad * 2).max(8);
        let gh = (w.surf_h - pad * 2).max(8);
        draw_grid(
            &mut surface,
            PanelRect {
                x: gx,
                y: gy,
                w: gw,
                h: gh,
            },
            GridStyle {
                minor: grid_minor,
                major: grid_major,
                cell: 16,
                major_every: 4,
            },
        );
        let rq_norm = ((snap.render_len.min(64) * 100) / 64) as u8;
        let in_norm = ((snap.input_len.min(64) * 100) / 64) as u8;
        unsafe {
            let idx = TRACE_HEAD % TRACE_LEN;
            TRACE_RQ[idx] = rq_norm;
            TRACE_IN[idx] = in_norm;
            TRACE_HEAD = (idx + 1) % TRACE_LEN;
        }
        let scan = ((now_ms / 20) as i32) % gw.max(1);
        unsafe {
            draw_sparkline(
                &mut surface,
                PanelRect {
                    x: gx,
                    y: gy,
                    w: gw,
                    h: gh,
                },
                &TRACE_RQ,
                TRACE_HEAD,
                SparklineStyle {
                    color: THEME.accent,
                    bg,
                    clear_bg: false,
                    scan_x: Some(scan),
                },
            );
            draw_sparkline(
                &mut surface,
                PanelRect {
                    x: gx,
                    y: gy,
                    w: gw,
                    h: gh,
                },
                &TRACE_IN,
                TRACE_HEAD,
                SparklineStyle {
                    color: tint(THEME.accent, -22),
                    bg,
                    clear_bg: false,
                    scan_x: None,
                },
            );
        }
        let card_lines = [line1.as_str(), line2.as_str()];
        draw_card(
            &mut surface,
            PanelPoint {
                x: gx + 4,
                y: gy + 4,
            },
            260,
            "Trace",
            &card_lines,
            CardStyle {
                title_fg: THEME.accent,
                text_fg: tint(THEME.panel_text, -12),
            },
        );
        let cr = w.client_rect();
        compositor::damage_rect(cr.x, cr.y, w.surf_w, w.surf_h);
        true
    })
}

fn update_inspector(now_ms: u64) -> bool {
    compositor::with_window_mut(4, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        if !w.visible {
            return false;
        }
        let Some(buf) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) else {
            return false;
        };
        let sw = w.surf_w as usize;
        let sh = w.surf_h as usize;
        let mut surface = RgbaSurface {
            buf,
            stride: sw,
            w: sw,
            h: sh,
        };
        let orch = orchestrator::orchestrator_hud_snapshot();
        let storage_status = storage_bootstrap::storage_bootstrap_status();
        let storage_label = storage_bootstrap::storage_bootstrap_status_label(storage_status);
        let storage_phase = storage_bootstrap::storage_bootstrap_phase_label(orch.storage_phase);
        let dev = framebuffer::hud_dev_snapshot();
        let ops_state = if dev.ops_seen && dev.ops_ready != 0 {
            "ready"
        } else {
            "off"
        };
        let uptime_s = now_ms / 1000;
        let line1 = format!("ORCH {}", orch.state.label());
        let line2 = format!("Storage {} {}", storage_phase, storage_label);
        let line3 = format!("RemoteOps {} in {}", ops_state, dev.ops_inflight);
        let line4 = format!("Uptime {}s", uptime_s);
        let bg = tint(THEME.window_bg, -6);
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: 0,
                y: 0,
                w: w.surf_w,
                h: w.surf_h,
            },
            pack_rgb(bg),
        );
        let panel_x = 10;
        let panel_y = 8;
        let ok = [86, 216, 153];
        let warn = [230, 176, 90];
        let bad = [232, 98, 98];
        let storage_ok = matches!(
            storage_status,
            storage_bootstrap::StorageBootstrapStatus::Ready
        );
        let storage_color = if storage_ok { ok } else { warn };
        let ops_color = if dev.ops_seen && dev.ops_ready != 0 {
            ok
        } else if dev.ops_seen {
            warn
        } else {
            bad
        };
        let card_lines = [
            line1.as_str(),
            line2.as_str(),
            line3.as_str(),
            line4.as_str(),
        ];
        draw_card(
            &mut surface,
            PanelPoint {
                x: panel_x,
                y: panel_y,
            },
            300,
            "Inspector",
            &card_lines,
            CardStyle {
                title_fg: THEME.accent,
                text_fg: THEME.panel_text,
            },
        );
        let dot_x = panel_x + CARD_PAD_X - 6;
        let dot_y0 = panel_y + CARD_PAD_Y + LINE_H + 4;
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: dot_x,
                y: dot_y0,
                w: 4,
                h: 4,
            },
            pack_rgb(ok),
        );
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: dot_x,
                y: dot_y0 + LINE_H,
                w: 4,
                h: 4,
            },
            pack_rgb(storage_color),
        );
        fill_rect_rgba(
            &mut surface,
            PanelRect {
                x: dot_x,
                y: dot_y0 + LINE_H * 2,
                w: 4,
                h: 4,
            },
            pack_rgb(ops_color),
        );
        let cr = w.client_rect();
        compositor::damage_rect(cr.x, cr.y, w.surf_w, w.surf_h);
        true
    })
}

pub fn update_dev_panels() -> bool {
    let now_ms = orchestrator::monotonic_ms();
    let last = LAST_UPDATE_MS.load(Ordering::Relaxed);
    if last != 0 && now_ms.wrapping_sub(last) < UPDATE_INTERVAL_MS {
        return false;
    }
    LAST_UPDATE_MS.store(now_ms, Ordering::Relaxed);
    let mut changed = false;
    changed |= update_pulse(now_ms);
    changed |= update_trace(now_ms);
    changed |= update_inspector(now_ms);
    if changed {
        crate::ui::compositor::mark_dirty_tag("devpanel");
        runtime::request_render(runtime::RenderRequest::dirty("devpanel"));
    }
    changed
}

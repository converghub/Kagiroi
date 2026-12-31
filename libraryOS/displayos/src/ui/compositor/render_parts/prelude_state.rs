use core::sync::atomic::{
    AtomicBool, AtomicU16, AtomicU32, AtomicU64, Ordering as AtomicOrdering,
};

use crate::drivers::framebuffer::{self, ClipRect};
use crate::orchestrator;
use crate::ui::gpu::composite as gpu_composite;
use crate::ui::gpu::pipeline;
use crate::ui::gpu::render_graph;
use crate::ui::gpu::scene3d;
use crate::ui::renderer::ActiveRenderer;
use crate::ui::renderer::Renderer;
use crate::ui::soul;
use crate::ui::surfv2;
use crate::ui::terminal;
use crate::ui::theme::TITLE_BAR_H;
use crate::ui::window::{self, Window};
use abi::gsp::{GspAlphaMode, GspRenderItem, GspTransform};

use super::damage::{
    dmg_union, draw_diag_overlay, draw_side_panel_widgets, fold, intersects,
    merge_damage_rects, metrics_on_present, rdtsc, tick_ext_demo, union, Holders, DAMAGE,
    EXT_DEMO, FORCE_PRESENT_HITS, LAST_PRESENT_TSC, PRESENT_CALLS_TOTAL,
};
use super::scene::*;
use crate::util::sync::Mutex;

static DIRECT_SCANOUT: AtomicBool = AtomicBool::new(false);
static DIRECT_SCANOUT_WIN: AtomicU16 = AtomicU16::new(0);
static DIRECT_SCANOUT_DIAG_LOGGED: AtomicBool = AtomicBool::new(false);
static DIRECT_SCANOUT_FAILS: AtomicU32 = AtomicU32::new(0);
static DIRECT_SCANOUT_CALLS: AtomicU32 = AtomicU32::new(0);
static DIRECT_SCANOUT_HUD_LOGGED: AtomicBool = AtomicBool::new(false);
static DIRECT_SCANOUT_CURSOR_LOGGED: AtomicBool = AtomicBool::new(false);
static DIRECT_SCANOUT_SCENE3D_LOGGED: AtomicBool = AtomicBool::new(false);
static DRAW_GUARD: AtomicBool = AtomicBool::new(false);
static DRAW_GUARD_SKIP_LOG: AtomicU32 = AtomicU32::new(0);
static LAST_CURSOR_RECT: Mutex<Option<ClipRect>> = Mutex::new(None);
static GPU_PIPELINE_CFG_LOGGED: AtomicBool = AtomicBool::new(false);
static GPU_COMPOSE_CFG_LOGGED: AtomicBool = AtomicBool::new(false);
static GPU_FULL_SHADOW_FIX_LOGGED: AtomicBool = AtomicBool::new(false);
static GPU_LAYOUT_CFG_LOGGED: AtomicBool = AtomicBool::new(false);
static LAST_DYNAMIC_SURFACE_GRAPH_STATE: AtomicU64 = AtomicU64::new(0);
static LAST_DAWN_TELEMETRY_STATE: AtomicU64 = AtomicU64::new(0);
static LAST_IDLE_SMALL_PRESENT_MS: AtomicU32 = AtomicU32::new(0);
/// Set when a frame deferred its present; the frame then keeps its damage so
/// the next present still covers those rectangles.
static RETRY_SHELL_PRESENT: AtomicBool = AtomicBool::new(false);
static RETAIN_DAMAGE_FOR_DEFERRED_PRESENT: AtomicBool = AtomicBool::new(false);

const DIRECT_SCANOUT_ALLOW_HUD: bool = option_env!("KAGIROI_UI_DIRECT_SCANOUT_ALLOW_HUD").is_some();
const DIRECT_SCANOUT_HUD_COMPAT: bool =
    option_env!("KAGIROI_UI_DIRECT_SCANOUT_HUD_COMPAT").is_some();
const DIRECT_SCANOUT_CURSOR_COMPAT: bool =
    option_env!("KAGIROI_UI_DIRECT_SCANOUT_CURSOR_COMPAT").is_some();

const MAX_UPLOAD_LAYERS: usize = 8;
const MAX_COMPOSE_LAYERS: usize = gpu_composite::MAX_COMPOSITE_LAYERS;
const MAX_UPLOAD_RECTS: usize = 8;
const MAX_GSP_ITEMS: usize = 32;
const MAX_PROJECTED_WINS: usize = MAX_WINDOWS;
/// How far above the windows' own layers a client's popups lie.
const POPUP_LAYER: u32 = 16_384;
/// The most windows whose frames one frame of the display draws.
const MAX_WINDOW_FRAMES: usize = 16;
const FORCE_FULL_DAMAGE_RECTS_DEFAULT: usize = 8;
const FORCE_FULL_DAMAGE_RECTS_GPUFULL: usize = 14;
const FORCE_FULL_DAMAGE_AREA_PCT_DEFAULT: u128 = 60;
const FORCE_FULL_DAMAGE_AREA_PCT_GPUFULL: u128 = 80;
const IDLE_SMALL_DAMAGE_MAX_AREA_PX: u64 = 16_384;
// 既定は defer 無効（0ms）で高フレーム更新を優先。
// 帯域抑制を検証したい場合のみ opt-in で 1000ms defer を有効化する。
const IDLE_SMALL_DAMAGE_PRESENT_INTERVAL_MS: u64 =
    if option_env!("KAGIROI_UI_IDLE_SMALL_PRESENT_DEFER").is_some() {
        1000
    } else {
        0
    };
const DIRECT_SCANOUT_POINTER_HOT_MS: u64 = 160;
#[cfg(target_arch = "aarch64")]
const UPLOAD_FRAME_BUDGET_MS: u64 = 80;
#[cfg(not(target_arch = "aarch64"))]
const UPLOAD_FRAME_BUDGET_MS: u64 = 8;

const GSP_ITEM_ZERO: GspRenderItem = GspRenderItem {
    surface_id: 0,
    buffer_id: 0,
    dst_x: 0,
    dst_y: 0,
    dst_w: 0,
    dst_h: 0,
    z: 0,
    transform: 0,
    alpha_mode: 0,
    reserved0: 0,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GpuFullLayoutMode {
    Demo,
    Single,
}

impl GpuFullLayoutMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Demo => "demo",
            Self::Single => "single",
        }
    }
}

fn selected_gpu_full_layout_mode() -> GpuFullLayoutMode {
    let Some(raw) = option_env!("KAGIROI_UI_GPUFULL_LAYOUT") else {
        return GpuFullLayoutMode::Demo;
    };
    match raw.trim() {
        "single" | "perf" | "scanout" => GpuFullLayoutMode::Single,
        _ => GpuFullLayoutMode::Demo,
    }
}

#[derive(Clone, Copy)]
struct UploadLayer {
    win_id: u16,
    ptr: *const u32,
    stride_px: usize,
    w: usize,
    h: usize,
    rects: [ClipRect; MAX_UPLOAD_RECTS],
    rects_len: usize,
}

impl Default for UploadLayer {
    fn default() -> Self {
        Self {
            win_id: 0,
            ptr: core::ptr::null(),
            stride_px: 0,
            w: 0,
            h: 0,
            rects: [ClipRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            }; MAX_UPLOAD_RECTS],
            rects_len: 0,
        }
    }
}

#[derive(Clone, Copy)]
struct ProjectedWindow {
    id: u16,
    rect: window::Rect,
    layer_z: u32,
}

const PROJECTED_WINDOW_ZERO: ProjectedWindow = ProjectedWindow {
    id: 0,
    rect: window::Rect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    },
    layer_z: 0,
};

fn find_projected_window(
    id: u16,
    projected: &[ProjectedWindow; MAX_PROJECTED_WINS],
    projected_len: usize,
) -> Option<ProjectedWindow> {
    for item in projected.iter().take(projected_len) {
        if item.id == id {
            return Some(*item);
        }
    }
    None
}

fn inflate_clip_rect(rect: ClipRect, inflate_px: i32, fbw: i32, max_y: i32) -> ClipRect {
    if inflate_px <= 0 {
        return rect;
    }
    let x0 = (rect.x - inflate_px).max(0);
    let y0 = (rect.y - inflate_px).max(0);
    let x1 = (rect.x + rect.w + inflate_px).min(fbw.max(0));
    let y1 = (rect.y + rect.h + inflate_px).min(max_y.max(0));
    ClipRect {
        x: x0,
        y: y0,
        w: (x1 - x0).max(0),
        h: (y1 - y0).max(0),
    }
}

fn track_cursor_damage() -> bool {
    let cur = framebuffer::cursor_bbox_px().map(|(x, y, w, h)| ClipRect { x, y, w, h });
    let prev = {
        let mut last = LAST_CURSOR_RECT.lock();
        let prev = *last;
        *last = cur;
        prev
    };
    let mut added = false;
    // The cursor lies over what is under it and changes none of it.
    match (prev, cur) {
        (Some(p), Some(c)) => {
            if p.x != c.x || p.y != c.y || p.w != c.w || p.h != c.h {
                DAMAGE.lock().add_arranged(p);
                DAMAGE.lock().add_arranged(c);
                added = true;
            }
        }
        (Some(p), None) => {
            DAMAGE.lock().add_arranged(p);
            added = true;
        }
        (None, Some(c)) => {
            DAMAGE.lock().add_arranged(c);
            added = true;
        }
        (None, None) => {}
    }
    added
}

struct DrawGuard;

impl DrawGuard {
    fn try_acquire() -> Option<Self> {
        if DRAW_GUARD
            .compare_exchange(
                false,
                true,
                AtomicOrdering::Acquire,
                AtomicOrdering::Relaxed,
            )
            .is_ok()
        {
            Some(DrawGuard)
        } else {
            None
        }
    }
}

impl Drop for DrawGuard {
    fn drop(&mut self) {
        DRAW_GUARD.store(false, AtomicOrdering::Release);
    }
}

#[inline]
fn draw_stage_log(call_idx: u32, stage: &'static str) {
    if call_idx <= 8 {
        crate::serial_println!("[GUI] stage={} call={}", stage, call_idx);
    }
}

/// Whether a window other than the desktop fills the screen.
pub(crate) fn fullscreen_window() -> bool {
    let Some((w, h)) = framebuffer::fb_size() else {
        return false;
    };
    let fills = |rect: window::Rect| {
        rect.x <= 0 && rect.y <= 0 && rect.x + rect.w >= w as i32 && rect.y + rect.h >= h as i32
    };
    let wins = WINS.lock();
    wins.list
        .iter()
        .any(|w| w.id != DESKTOP_WINDOW && w.visible && !w.retired && fills(w.shown_rect()))
}

fn exclusive_surfv2_fullscreen_window() -> Option<u16> {
    let (fbw, fbh) = framebuffer::fb_size()?;
    let fb_area = (fbw as u64).saturating_mul(fbh as u64).max(1);
    let wins = WINS.lock();
    let visible_count = wins.list.iter().filter(|w| w.visible).count();
    if visible_count != 1 {
        return None;
    }
    let mut candidate: Option<(u16, i16)> = None;
    for w in wins.list.iter() {
        if !w.visible {
            continue;
        }
        let Some((_, _, sw, sh)) = window_surface_ptr(w) else {
            continue;
        };
        // Direct scanout は出力解像度一致の surface のみ許可する。
        if sw != fbw || sh != fbh {
            continue;
        }
        let client = w.client_rect();
        if client.w != sw as i32 || client.h != sh as i32 {
            continue;
        }
        if client.x < -2 || client.x > 2 || client.y < -2 || client.y > 2 {
            continue;
        }
        let area = (sw as u64).saturating_mul(sh as u64);
        // 画面をほぼ占有する単一ウィンドウのみ direct scanout 候補にする。
        if area.saturating_mul(100) < fb_area.saturating_mul(95) {
            continue;
        }
        match candidate {
            Some((_, z)) if w.z < z => {}
            Some((_, z)) if w.z == z => return None,
            _ => candidate = Some((w.id, w.z)),
        }
    }
    candidate.map(|(id, _)| id)
}

fn window_surface_ptr(win: &Window) -> Option<(*const u32, usize, usize, usize)> {
    let surfv2_active = surfv2::is_active_for(win.id);
    if surfv2_active {
        if let Some((ptr, stride, w, h)) = surfv2::backbuffer_ref(win.id) {
            if !ptr.is_null() && stride > 0 && w > 0 && h > 0 {
                return Some((ptr, stride, w, h));
            }
        }
    }
    if let Some(ext) = win.ext {
        if !ext.is_null() && ext.stride > 0 && ext.w > 0 && ext.h > 0 {
            return Some((
                ext.pixels,
                ext.stride.max(0) as usize,
                ext.w.max(0) as usize,
                ext.h.max(0) as usize,
            ));
        }
    }
    if win.surf_w > 0 && win.surf_h > 0 {
        if let Some(pix) = window::surf_slice(win.surf_off, win.surf_w, win.surf_h) {
            return Some((
                pix.as_ptr(),
                win.surf_w as usize,
                win.surf_w as usize,
                win.surf_h as usize,
            ));
        }
    }
    None
}

fn clip_client_rect(
    rect: window::Rect,
    reserved_y: i32,
    fbw: i32,
    fbh: i32,
) -> Option<window::Rect> {
    let mut r = rect;
    if r.w <= 0 || r.h <= 0 {
        return None;
    }
    // clip to framebuffer bounds
    if r.x < 0 {
        r.w += r.x;
        r.x = 0;
    }
    if r.y < 0 {
        r.h += r.y;
        r.y = 0;
    }
    let max_x = fbw.max(0);
    let max_y = fbh.max(0);
    if r.x >= max_x || r.y >= max_y {
        return None;
    }
    if r.x + r.w > max_x {
        r.w = max_x - r.x;
    }
    if r.y + r.h > max_y {
        r.h = max_y - r.y;
    }
    // clip to reserved text console area
    if r.y >= reserved_y {
        return None;
    }
    if r.y + r.h > reserved_y {
        r.h = reserved_y - r.y;
    }
    if r.w <= 0 || r.h <= 0 {
        return None;
    }
    Some(r)
}

fn intersect_clip(a: ClipRect, b: ClipRect) -> Option<ClipRect> {
    let x0 = core::cmp::max(a.x, b.x);
    let y0 = core::cmp::max(a.y, b.y);
    let x1 = core::cmp::min(a.x + a.w, b.x + b.w);
    let y1 = core::cmp::min(a.y + a.h, b.y + b.h);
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

/// Replaces rectangles that overlap by the rectangle around both, until
/// none overlap: what is drawn over what lies beneath (a shadow) is then
/// drawn once per pixel.
fn merge_overlapping_damage(rects: &mut [ClipRect], len: &mut usize) {
    let mut i = 0;
    while i < *len {
        let mut j = i + 1;
        let mut merged = false;
        while j < *len {
            if intersect_clip(rects[i], rects[j]).is_some() {
                rects[i] = dmg_union(rects[i], rects[j]);
                rects[j] = rects[*len - 1];
                *len -= 1;
                merged = true;
            } else {
                j += 1;
            }
        }
        // A grown rectangle may now overlap one already passed.
        i = if merged { 0 } else { i + 1 };
    }
}

#[inline]
fn damage_area_px(rects: &[ClipRect], len: usize) -> u64 {
    let mut area = 0u64;
    for rect in rects.iter().take(len) {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        area = area.saturating_add((rect.w as u64).saturating_mul(rect.h as u64));
    }
    area
}

#[inline]
fn damage_hits_rect(rect: window::Rect, damage: &[ClipRect], damage_len: usize) -> bool {
    if rect.w <= 0 || rect.h <= 0 {
        return false;
    }
    for d in damage.iter().take(damage_len) {
        if d.w <= 0 || d.h <= 0 {
            continue;
        }
        if intersects(rect, *d) {
            return true;
        }
    }
    false
}

/// Where a window at `rect` shows on screen: the rectangle and the shadow
/// of its frame (`window::window_shadow_bounds`). A window that moves,
/// changes size, shows, hides or changes place in the order damages this
/// before and after, or a strip of its old shadow stays behind.
fn window_footprint(rect: window::Rect) -> window::Rect {
    window::window_shadow_bounds(rect)
}

/// `window_footprint` as damage.
fn footprint_damage(rect: window::Rect) -> ClipRect {
    as_damage(window_footprint(rect))
}

fn as_damage(r: window::Rect) -> ClipRect {
    ClipRect {
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
    }
}

#[inline]
fn damage_hits_window_chrome(win: &Window, win_rect: window::Rect, damage: ClipRect) -> bool {
    if !win.has_server_chrome() || !intersects(window_footprint(win_rect), damage) {
        return false;
    }
    let client = win.client_rect_for(win_rect);
    if client.w <= 0 || client.h <= 0 {
        return true;
    }
    // The frame's bottom corners are drawn over the client.
    if window::window_bottom_corners(win_rect)
        .iter()
        .any(|corner| intersects(*corner, damage))
    {
        return true;
    }
    // So is the client its pixels do not reach, while a resize is shown.
    if window::window_uncovered_client(win, win_rect)
        .iter()
        .any(|part| part.w > 0 && part.h > 0 && intersects(*part, damage))
    {
        return true;
    }
    let dx0 = damage.x;
    let dy0 = damage.y;
    let dx1 = damage.x.saturating_add(damage.w);
    let dy1 = damage.y.saturating_add(damage.h);
    let cx0 = client.x;
    let cy0 = client.y;
    let cx1 = client.x.saturating_add(client.w);
    let cy1 = client.y.saturating_add(client.h);
    !(dx0 >= cx0 && dy0 >= cy0 && dx1 <= cx1 && dy1 <= cy1)
}

#[inline]
fn scene3d_native_panel_rect(layout: DesktopLayout) -> window::Rect {
    let panel_w = (layout.work_w / 3).clamp(210, 360);
    let panel_h = 86;
    let px = (layout.work_x + layout.work_w - panel_w - 14).max(layout.work_x + 6);
    let py = (layout.work_y + 12).max(layout.work_y);
    window::Rect {
        x: px,
        y: py,
        w: panel_w,
        h: panel_h,
    }
}

#[inline]
fn desktop_chrome_needs_redraw(
    layout: DesktopLayout,
    damage: &[ClipRect],
    damage_len: usize,
) -> bool {
    let top_bar = window::Rect {
        x: 0,
        y: 0,
        w: layout.fbw,
        h: layout.top_h,
    };
    if damage_hits_rect(top_bar, damage, damage_len) {
        return true;
    }
    let side_h = (layout.max_h - layout.top_h).max(0);
    let side_panel = window::Rect {
        x: 0,
        y: layout.top_h,
        w: layout.side_w,
        h: side_h,
    };
    if damage_hits_rect(side_panel, damage, damage_len) {
        return true;
    }
    let dock = window::Rect {
        x: layout.dock_x,
        y: layout.dock_y,
        w: layout.dock_w,
        h: layout.dock_h,
    };
    damage_hits_rect(dock, damage, damage_len)
}

#[inline]
fn redraw_text_console_damage(
    force_full: bool,
    damage: &[ClipRect],
    damage_len: usize,
    text_top: i32,
    fb_h: i32,
) {
    if !framebuffer::text_console_enabled() {
        return;
    }
    let text_dirty = framebuffer::take_text_dirty();
    if force_full || text_dirty {
        framebuffer::redraw_text_region();
        return;
    }
    if damage_len == 0 || text_top >= fb_h {
        return;
    }
    for rect in damage.iter().take(damage_len) {
        if rect.w <= 0 || rect.h <= 0 {
            continue;
        }
        let y0 = rect.y.max(text_top).max(0);
        let y1 = (rect.y + rect.h).min(fb_h);
        if y0 >= y1 {
            continue;
        }
        framebuffer::redraw_text_region_rect(rect.x, y0, rect.w, y1 - y0);
    }
}

fn update_direct_scanout(
    demo_active: bool,
    dev_hud: bool,
    scene3d_active: bool,
) -> bool {
    let gpu_active =
        crate::drivers::virtio_gpu::is_active() && crate::drivers::virtio_gpu::is_healthy();
    let overlay_block =
        crate::ui::shell_palette::is_open()
            || crate::ui::shell_search::anything_shown()
            || crate::ui::shell_menu::is_open()
            || crate::ui::shell_overview::anything_shown()
            || crate::ui::shell_welcome::anything_shown()
            || crate::ui::shell_toast::anything_shown()
            || crate::ui::shell_dock::anything_shown()
            || crate::ui::shell_bar::anything_shown()
            || windows_rising()
            || crate::ui::client_ime::anything_shown();
    let gpu_full_mode = renderer_mode_is_gpu_full();
    let layout_mode = selected_gpu_full_layout_mode();
    let layout_allows_direct = !gpu_full_mode || layout_mode == GpuFullLayoutMode::Single;
    let hud_on = crate::drivers::framebuffer::hud_is_enabled();
    let cursor_on = crate::drivers::framebuffer::cursor_overlay_active();
    let pointer_hot =
        crate::drivers::virtio_input::pointer_active_recent(DIRECT_SCANOUT_POINTER_HOT_MS);
    // HUD/cursor は overlay plane 相当の互換経路が有効な場合、direct scanout を維持する。
    let hud_block = hud_on && !DIRECT_SCANOUT_ALLOW_HUD && !DIRECT_SCANOUT_HUD_COMPAT;
    let cursor_block = cursor_on && pointer_hot && !DIRECT_SCANOUT_CURSOR_COMPAT;
    if hud_block && !DIRECT_SCANOUT_HUD_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!(
            "[GUI][GPU] direct_scanout blocked by HUD (set KAGIROI_UI_DIRECT_SCANOUT_ALLOW_HUD=1 to override)"
        );
    } else if hud_on
        && DIRECT_SCANOUT_HUD_COMPAT
        && !DIRECT_SCANOUT_HUD_LOGGED.swap(true, AtomicOrdering::AcqRel)
    {
        crate::serial_println!("[GUI][GPU] direct_scanout keeps HUD via compat overlay path");
    }
    if cursor_block && !DIRECT_SCANOUT_CURSOR_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!("[GUI][GPU] direct_scanout blocked by cursor overlay");
    } else if cursor_on
        && pointer_hot
        && DIRECT_SCANOUT_CURSOR_COMPAT
        && !DIRECT_SCANOUT_CURSOR_LOGGED.swap(true, AtomicOrdering::AcqRel)
    {
        crate::serial_println!("[GUI][GPU] direct_scanout keeps cursor via compat overlay path");
    }
    if scene3d_active && !DIRECT_SCANOUT_SCENE3D_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!("[GUI][GPU] direct_scanout blocked by scene3d");
    }
    let target = if gpu_active
        && layout_allows_direct
        && !overlay_block
        && !demo_active
        && !dev_hud
        && !scene3d_active
        && !hud_block
        && !cursor_block
    {
        exclusive_surfv2_fullscreen_window()
    } else {
        None
    };
    let call = DIRECT_SCANOUT_CALLS.fetch_add(1, AtomicOrdering::Relaxed);
    if call < 4 {
        crate::serial_println!(
            "[SURF2] direct_scanout enter call={} active={} target={}",
            call + 1,
            surfv2::is_active() as u8,
            target.unwrap_or(0)
        );
    }
    let diag =
        surfv2::is_active() && !DIRECT_SCANOUT_DIAG_LOGGED.swap(true, AtomicOrdering::AcqRel);
    let mut diag_buf: Option<(usize, usize, usize, bool)> = None;
    let mut diag_ok: Option<bool> = None;
    let mut want = target.is_some();
    let mut target_id = target.unwrap_or(0);
    if let Some(win_id) = target {
        if surfv2::is_active_for(win_id) {
            surfv2::set_zero_copy_target(Some(win_id));
        } else {
            surfv2::set_zero_copy_target(None);
        }
        let mut ok = false;
        let mut have_buf = false;
        let mut buf_w = 0usize;
        let mut buf_h = 0usize;
        let mut buf_stride = 0usize;
        let mut surface = None;
        {
            let wins = WINS.lock();
            if let Some(win) = wins.list.iter().find(|w| w.visible && w.id == win_id) {
                surface = window_surface_ptr(win);
            }
        }
        if let Some((ptr, stride, w, h)) = surface {
            have_buf = !ptr.is_null();
            buf_w = w;
            buf_h = h;
            buf_stride = stride;
            ok = crate::drivers::virtio_gpu::set_scanout_surface(win_id, ptr, stride, w, h);
            if diag {
                diag_buf = Some((buf_w, buf_h, buf_stride, have_buf));
                diag_ok = Some(ok);
            }
        } else if diag {
            diag_buf = Some((0, 0, 0, false));
        }
        if !ok {
            let n = DIRECT_SCANOUT_FAILS.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 4 || n.is_power_of_two() {
                crate::serial_println!(
                    "[SURF2] direct_scanout failed win={} buf={}x{} stride={} has_buf={} ok={}",
                    win_id,
                    buf_w,
                    buf_h,
                    buf_stride,
                    have_buf as u8,
                    ok as u8
                );
            }
            want = false;
            target_id = 0;
            surfv2::set_zero_copy_target(None);
            let _ = crate::drivers::virtio_gpu::set_scanout_framebuffer();
        }
    } else {
        surfv2::set_zero_copy_target(None);
        let _ = crate::drivers::virtio_gpu::set_scanout_framebuffer();
    }
    if diag {
        let prev_on = DIRECT_SCANOUT.load(AtomicOrdering::Acquire);
        let prev_id = DIRECT_SCANOUT_WIN.load(AtomicOrdering::Acquire);
        let scanout_fb = crate::drivers::virtio_gpu::scanout_is_framebuffer();
        let (bw, bh, bs, have) = diag_buf.unwrap_or((0, 0, 0, false));
        let ok_tag = match diag_ok {
            Some(true) => "1",
            Some(false) => "0",
            None => "na",
        };
        crate::serial_println!(
            "[SURF2] direct_scanout diag gpu={} layout={} layout_direct={} overlay_block={} demo={} dev_hud={} scene3d={} hud_on={} hud_block={} cursor_on={} pointer_hot={} cursor_block={} target={} prev_on={} prev_win={} scanout_fb={} buf={}x{} stride={} have_buf={} ok={}",
            gpu_active as u8,
            layout_mode.as_str(),
            layout_allows_direct as u8,
            overlay_block as u8,
            demo_active as u8,
            dev_hud as u8,
            scene3d_active as u8,
            hud_on as u8,
            hud_block as u8,
            cursor_on as u8,
            pointer_hot as u8,
            cursor_block as u8,
            target.unwrap_or(0),
            prev_on as u8,
            prev_id,
            scanout_fb as u8,
            bw,
            bh,
            bs,
            have as u8,
            ok_tag
        );
        if target.is_none()
            && gpu_active
            && !overlay_block
            && !demo_active
            && !dev_hud
            && !scene3d_active
        {
            let (fbw, fbh) = framebuffer::fb_size().unwrap_or((0, 0));
            let wins = WINS.lock();
            let mut max_z: Option<i16> = None;
            for w in wins.list.iter() {
                if w.visible {
                    max_z = Some(match max_z {
                        Some(z) => z.max(w.z),
                        None => w.z,
                    });
                }
            }
            let max_z = max_z.unwrap_or(0);
            let mut logged = 0usize;
            for w in wins.list.iter() {
                if !w.visible || logged >= 2 {
                    continue;
                }
                let active = surfv2::is_active_for(w.id);
                let (sw, sh) = if active {
                    surfv2::backbuffer_ref(w.id)
                        .map(|(_, _, w, h)| (w as u32, h as u32))
                        .unwrap_or((0, 0))
                } else {
                    (0, 0)
                };
                crate::serial_println!(
                    "[SURF2] direct_scanout skip win={} z={} max_z={} active={} surf={}x{} fb={}x{}",
                    w.id,
                    w.z,
                    max_z,
                    active as u8,
                    sw,
                    sh,
                    fbw,
                    fbh
                );
                logged += 1;
            }
        }
    }
    let prev = DIRECT_SCANOUT.swap(want, AtomicOrdering::AcqRel);
    let prev_id = DIRECT_SCANOUT_WIN.swap(target_id, AtomicOrdering::AcqRel);
    if prev == want && prev_id == target_id {
        return false;
    }
    if framebuffer::shadow_available() {
        // gpu_full は常時 shadow 無効を維持して CPU->scanout blit 依存を避ける。
        framebuffer::shadow_set_enabled(!want && !gpu_full_mode);
    }
    if want {
        crate::serial_println!(
            "[GUI][GPU] direct_scanout=on win={} shadow={} zero_copy=on",
            target_id,
            framebuffer::shadow_enabled() as u8
        );
    } else {
        crate::serial_println!(
            "[GUI][GPU] direct_scanout=off shadow={}",
            framebuffer::shadow_enabled() as u8
        );
    }
    true
}

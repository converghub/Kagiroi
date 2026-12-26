extern crate alloc;

use super::damage::{Damage, LAST_UPTIME_LOG_S, LAST_UPTIME_TICKS, color_tint};
#[cfg(feature = "mac-graphics-workload")]
use super::damage::{LAST_PRESENT_TSC, PRESENT_CALLS_TOTAL, rdtsc};
use super::render::{damage_rect, force_full_next_tag, mark_dirty, mark_dirty_tag};
use crate::drivers::framebuffer::{self};
use crate::drivers::keyboard;
use crate::orchestrator;
use crate::shell_gate;
use crate::storage_bootstrap;
use crate::ui::renderer::{ActiveRenderer, SoftwareRenderer, VirtioGpuRenderer};
use crate::ui::theme::THEME;
use crate::ui::visual_design::DAWN_SPACING_TOKENS_V1;
use crate::ui::window::WinList;
use alloc::format;
use alloc::string::String;
use ioos::sched;
use kagiroi_compat_rt::{sys_mmap, sys_munmap};
use libos_common::{MmapFlags, MmapProt, bootinfo::BootInfo, telemetry_ring as ring};
// Debug logging for compositor/UI (set false to reduce log noise)
pub(super) const UI_DEBUG: bool = false;
// Heartbeat矩形などデバッグ可視化を行う場合のみ true（通常はフリッカ防止のため無効）
pub(super) const UI_HEARTBEAT_DEBUG: bool = false;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering as AtomicOrdering};

/// The windows there can be at once, with the popups of the ones that have
/// some open.
pub(super) const MAX_WINDOWS: usize = 16;
const _: () = assert!(MAX_WINDOWS <= crate::ui::shell::SHELL_MAX_WINDOWS);
pub(super) static WINS: Mutex<WinList<MAX_WINDOWS>> = Mutex::new(WinList::new());

// Top-bar lanes: the brand/MCP label owns the left edge and the ORCH status
// the right edge; diagnostics may only use what is left between them.
static TOP_BAR_LEFT_END: AtomicI32 = AtomicI32::new(0);
static TOP_BAR_RIGHT_START: AtomicI32 = AtomicI32::new(0);
/// Width kept free at the right edge for the diagnostic heartbeat square.
pub(super) const TOP_BAR_HEARTBEAT_RESERVE_PX: i32 = 22;
const TOP_BAR_LANE_GAP_PX: i32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TopBarLane {
    pub(super) x: i32,
    pub(super) w: i32,
}

pub(super) fn top_bar_center_lane(layout: DesktopLayout) -> TopBarLane {
    let left_end = TOP_BAR_LEFT_END.load(AtomicOrdering::Relaxed).max(12);
    let mut right_start = TOP_BAR_RIGHT_START.load(AtomicOrdering::Relaxed);
    if right_start <= 0 || right_start > layout.fbw {
        right_start = layout.fbw - TOP_BAR_HEARTBEAT_RESERVE_PX;
    }
    let x = left_end + TOP_BAR_LANE_GAP_PX;
    TopBarLane {
        x,
        w: (right_start - TOP_BAR_LANE_GAP_PX - x).max(0),
    }
}

pub(super) static DRAWN_ONCE: Mutex<bool> = Mutex::new(false);
pub(super) static DIRTY: Mutex<bool> = Mutex::new(true);
pub(super) static SOUL_ENABLED: Mutex<bool> = Mutex::new(false); // 既定はオフ（性能優先）
pub(super) static RENDERER: Mutex<ActiveRenderer> =
    Mutex::new(ActiveRenderer::Software(SoftwareRenderer));
static GPU_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
pub(super) static FOCUSED: Mutex<Option<u16>> = Mutex::new(None);
pub(super) static FORCE_FULL: Mutex<bool> = Mutex::new(true); // 初回は全面クリア、その後は必要時のみ全画面再描画
pub(super) static DRAW_CALLS: AtomicU32 = AtomicU32::new(0);
// stall 復帰などで「次の draw_all は必ず present する」ための一時フラグ
pub(super) static FORCE_PRESENT_ONCE: AtomicBool = AtomicBool::new(false);
static DEV_HUD_ENABLED: AtomicBool = AtomicBool::new(false);
static PHASE_HUD_ENABLED: AtomicBool = AtomicBool::new(false);
static PHASE_HUD_LAST_TAG: AtomicU64 = AtomicU64::new(0);
const DIAGNOSTIC_SURFACE_DEFAULT: bool = match option_env!("KAGIROI_UI_DIAGNOSTIC_SURFACE") {
    Some(_) => true,
    None => false,
};
static DIAGNOSTIC_SURFACE_ENABLED: AtomicBool = AtomicBool::new(DIAGNOSTIC_SURFACE_DEFAULT);

const BG_CACHE_MAX_BYTES: usize = 64 * 1024 * 1024;
const BG_CACHE_PAGE_SIZE: usize = 4096;
static BG_CACHE_DISABLED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RendererMode {
    Software,
    Hybrid,
    GpuFull,
}

impl RendererMode {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Software => "sw",
            Self::Hybrid => "hybrid",
            Self::GpuFull => "gpu_full",
        }
    }
}

fn selected_renderer_mode() -> RendererMode {
    let Some(raw) = option_env!("KAGIROI_UI_RENDERER") else {
        if cfg!(target_arch = "aarch64") {
            return RendererMode::GpuFull;
        }
        return RendererMode::Hybrid;
    };
    match raw.trim() {
        "sw" | "software" | "SW" | "Software" => RendererMode::Software,
        "gpu_full" | "full" | "gpu" => RendererMode::GpuFull,
        _ => RendererMode::Hybrid,
    }
}

#[cfg(feature = "mac-graphics-workload")]
pub(crate) fn note_mac_actor_presented() {
    // Called only after the actor has compared actual held readback with its
    // two-source oracle. No software backing job may increment this counter.
    PRESENT_CALLS_TOTAL.fetch_add(1, AtomicOrdering::Relaxed);
    LAST_PRESENT_TSC.store(rdtsc(), AtomicOrdering::Relaxed);
}

pub(crate) fn renderer_mode_is_gpu_full() -> bool {
    if cfg!(feature = "mac-graphics-workload") {
        // The diagnostic actor owns output; ordinary jobs update owned
        // backing only and cannot upload or select a competing scanout.
        return false;
    }
    selected_renderer_mode() == RendererMode::GpuFull
}

struct BackgroundCache {
    w: i32,
    h: i32,
    stride_bytes: usize,
    bg0: [u8; 3],
    bg1: [u8; 3],
    pixels_ptr: *mut u32,
    len: usize,
    map_len: usize,
}

static BG_CACHE: Mutex<Option<BackgroundCache>> = Mutex::new(None);

unsafe impl Send for BackgroundCache {}
unsafe impl Sync for BackgroundCache {}

impl Drop for BackgroundCache {
    fn drop(&mut self) {
        if self.map_len == 0 || self.pixels_ptr.is_null() {
            return;
        }
        let _ = sys_munmap(self.pixels_ptr as usize, self.map_len);
        self.pixels_ptr = core::ptr::null_mut();
        self.map_len = 0;
        self.len = 0;
    }
}

#[derive(Clone, Copy)]
pub(super) struct DesktopLayout {
    pub(super) fbw: i32,
    pub(super) fbh: i32,
    pub(super) max_h: i32,
    pub(super) top_h: i32,
    pub(super) side_w: i32,
    pub(super) dock_h: i32,
    pub(super) dock_w: i32,
    pub(super) dock_x: i32,
    pub(super) dock_y: i32,
    pub(super) work_x: i32,
    pub(super) work_y: i32,
    pub(super) work_w: i32,
    pub(super) work_h: i32,
}

pub(super) fn desktop_layout() -> Option<DesktopLayout> {
    let (fbw_u, fbh_u) = framebuffer::fb_size()?;
    let fbw = fbw_u as i32;
    let fbh = fbh_u as i32;
    let reserve = if framebuffer::text_console_enabled() {
        framebuffer::text_cell_px_h().max(1)
    } else {
        0
    };
    let max_h = (fbh - reserve).max(0);
    if fbw <= 0 || max_h <= 0 {
        return None;
    }
    let diagnostic_surface = diagnostic_surface_enabled();
    let top_h = if diagnostic_surface {
        if max_h < 320 {
            DAWN_SPACING_TOKENS_V1.diagnostic_top_h_compact_px
        } else {
            DAWN_SPACING_TOKENS_V1.diagnostic_top_h_px
        }
    } else {
        0
    };
    let side_w = 0;
    let dock_h = 0;
    let dock_w = 0;
    let dock_x = 0;
    let dock_y = max_h;
    let work_x = 24.min(fbw / 20).max(8);
    let work_y = if diagnostic_surface {
        top_h + DAWN_SPACING_TOKENS_V1.panel_inset_px
    } else {
        DAWN_SPACING_TOKENS_V1.product_margin_px
    };
    let work_w = (fbw - work_x * 2).max(160);
    let work_h = (max_h - work_y - DAWN_SPACING_TOKENS_V1.product_margin_px).max(120);
    Some(DesktopLayout {
        fbw,
        fbh,
        max_h,
        top_h,
        side_w,
        dock_h,
        dock_w,
        dock_x,
        dock_y,
        work_x,
        work_y,
        work_w,
        work_h,
    })
}

fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let af = a as f32;
    let bf = b as f32;
    ((af + (bf - af) * t).clamp(0.0, 255.0)) as u8
}

fn build_bg_cache(layout: DesktopLayout) -> Option<BackgroundCache> {
    if BG_CACHE_DISABLED.load(AtomicOrdering::Acquire) {
        return None;
    }
    let w = layout.fbw.max(0) as usize;
    let h = layout.max_h.max(0) as usize;
    if w == 0 || h == 0 {
        return None;
    }
    let bytes = w.saturating_mul(h).saturating_mul(4);
    if bytes == 0 || bytes > BG_CACHE_MAX_BYTES {
        return None;
    }
    let len = w.saturating_mul(h);
    let map_len = bytes.saturating_add(BG_CACHE_PAGE_SIZE - 1) & !(BG_CACHE_PAGE_SIZE - 1);
    if map_len == 0 {
        return None;
    }
    let prot = (MmapProt::READ | MmapProt::WRITE).to_raw();
    let flags = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
    let pixels_ptr = match sys_mmap(0, map_len, prot, flags, -1, 0) {
        Ok(addr) => addr as *mut u32,
        Err(_) => {
            if !BG_CACHE_DISABLED.swap(true, AtomicOrdering::AcqRel) {
                crate::serial_println!(
                    "[GUI][BG] cache mmap failed bytes=0x{:x} map=0x{:x}",
                    bytes as u64,
                    map_len as u64
                );
            }
            return None;
        }
    };
    let denom = (w + h).max(1) as f32;
    let glow_cx = w as f32 * 0.78;
    let glow_cy = h as f32 * 0.18;
    let glow_r = (w.max(h) as f32) * 0.85;
    let glow_r2 = glow_r * glow_r;
    unsafe {
        let pixels = core::slice::from_raw_parts_mut(pixels_ptr, len);
        for y in 0..h {
            for x in 0..w {
                let t = ((x + y) as f32) / denom;
                let r = lerp_u8(THEME.bg0[0], THEME.bg1[0], t);
                let g = lerp_u8(THEME.bg0[1], THEME.bg1[1], t);
                let b = lerp_u8(THEME.bg0[2], THEME.bg1[2], t);
                let dx = x as f32 - glow_cx;
                let dy = y as f32 - glow_cy;
                let dist2 = dx * dx + dy * dy;
                let mut glow = 1.0 - (dist2 / glow_r2);
                if glow < 0.0 {
                    glow = 0.0;
                }
                let boost = (glow * 0.18).clamp(0.0, 0.18);
                let rr = lerp_u8(r, 255, boost);
                let gg = lerp_u8(g, 255, boost);
                let bb = lerp_u8(b, 255, boost);
                let px: u32 =
                    (bb as u32) | ((gg as u32) << 8) | ((rr as u32) << 16) | (0xFFu32 << 24);
                let idx = y.saturating_mul(w).saturating_add(x);
                if idx < pixels.len() {
                    pixels[idx] = px;
                }
            }
        }
    }
    Some(BackgroundCache {
        w: layout.fbw,
        h: layout.max_h,
        stride_bytes: w.saturating_mul(4),
        bg0: THEME.bg0,
        bg1: THEME.bg1,
        pixels_ptr,
        len,
        map_len,
    })
}

fn bg_cache_guard(
    layout: DesktopLayout,
) -> Option<crate::util::sync::MutexGuard<'static, Option<BackgroundCache>>> {
    let mut guard = BG_CACHE.lock();
    let need_rebuild = match guard.as_ref() {
        None => true,
        Some(c) => {
            c.w != layout.fbw || c.h != layout.max_h || c.bg0 != THEME.bg0 || c.bg1 != THEME.bg1
        }
    };
    if need_rebuild {
        *guard = build_bg_cache(layout);
    }
    if guard.is_some() { Some(guard) } else { None }
}

fn bg_cache_bytes(cache: &BackgroundCache) -> &[u8] {
    unsafe {
        core::slice::from_raw_parts(cache.pixels_ptr as *const u8, cache.len.saturating_mul(4))
    }
}

pub fn desktop_work_area() -> Option<crate::ui::window::Rect> {
    let l = desktop_layout()?;
    Some(crate::ui::window::Rect {
        x: l.work_x,
        y: l.work_y,
        w: l.work_w,
        h: l.work_h,
    })
}

static DAWN_RENDERER_SELECTION: Mutex<abi::klog2::KlogDawnRendererSelectedV1> =
    Mutex::new(abi::klog2::KlogDawnRendererSelectedV1 {
        generation: 0,
        backend: 0,
        capset: 0,
        reason: 0,
        fallback: 0,
    });
pub(crate) fn dawn_renderer_selection() -> abi::klog2::KlogDawnRendererSelectedV1 {
    *DAWN_RENDERER_SELECTION.lock()
}
fn record_dawn_renderer(backend: u32, reason: u32, fallback: bool) {
    let mut selected = DAWN_RENDERER_SELECTION.lock();
    let next = abi::klog2::KlogDawnRendererSelectedV1 {
        generation: selected.generation.saturating_add(1),
        backend,
        capset: u32::from(backend == 3),
        reason,
        fallback: u32::from(fallback),
    };
    if selected.backend == backend
        && selected.reason == reason
        && selected.fallback == next.fallback
    {
        return;
    }
    *selected = next;
    drop(selected);
    crate::trace::klog2::emit_dawn_renderer_selected(&next);
}

/// Try to enable the virtio-gpu backend. On failure, keeps the software path.
pub fn init_renderer(boot_info: *const BootInfo) {
    if cfg!(feature = "mac-graphics-workload") {
        // Keep exact GPU bootstrap/clear. Presentation thereafter belongs to
        // mac_graphics_composition's held-record/ACK session, including before
        // FRAME1. No normal CPU2D queue may stall the Wayland bootstrap here.
        let _ready = crate::drivers::virtio_gpu::init_with_render_path(
            boot_info,
            crate::drivers::virtio_gpu::GpuRenderPathV1::VirglClearRequired,
        );
        *RENDERER.lock() = ActiveRenderer::Software(SoftwareRenderer);
        framebuffer::shadow_set_enabled(framebuffer::shadow_available());
        record_dawn_renderer(1, 10, false);
        force_full_next_tag("mac-gpu-actor-owned-backing");
        return;
    }
    let mode = selected_renderer_mode();
    if framebuffer::shadow_available() {
        framebuffer::shadow_set_enabled(mode != RendererMode::GpuFull);
    }
    if mode == RendererMode::Software {
        record_dawn_renderer(1, 1, false);
        crate::serial_println!("[GUI][GPU] renderer=software mode={}", mode.as_str());
        return;
    }
    let virgl = cfg!(feature = "dawn-virgl");
    let first_ready = if virgl {
        crate::drivers::virtio_gpu::init_dawn_desktop(boot_info)
    } else {
        crate::drivers::virtio_gpu::init(boot_info)
    };
    let cause = crate::drivers::virtio_gpu::dawn_init_reason();
    // The existing lifecycle owner admits a 2D retry only after a known
    // teardown. An uncertain DMA or queue owner stays quarantined.
    let ready = first_ready || (virgl && crate::drivers::virtio_gpu::init(boot_info));
    if ready {
        if first_ready && virgl && crate::drivers::virtio_gpu::dawn_virgl_selected() {
            record_dawn_renderer(3, 3, false);
            crate::ui::window::shell_backdrop_changed();
        } else {
            record_dawn_renderer(2, if virgl { cause } else { 2 }, virgl);
        }
        *RENDERER.lock() = ActiveRenderer::VirtioGpu(VirtioGpuRenderer);
        crate::serial_println!("[GUI][GPU] renderer selected mode={}", mode.as_str());
        crate::ui::runtime::reset_frame_latency_window("gpu_renderer_handoff");
        crate::ui::runtime::reset_input_latency_window("gpu_renderer_handoff");
        if mode == RendererMode::GpuFull {
            *FORCE_FULL.lock() = false;
        }
        damage_desktop_chrome();
        mark_dirty_tag("gpu_renderer");
        if mode == RendererMode::GpuFull && framebuffer::shadow_available() {
            framebuffer::shadow_set_enabled(false);
        }
    } else {
        crate::serial_println!(
            "[GUI][GPU] renderer=software mode={} reason=virtio_gpu_unavailable",
            mode.as_str()
        );
        record_dawn_renderer(1, cause, true);
        // gpu_full turned the shadow off expecting GPU presentation. Without
        // the GPU, composing straight into the scanned-out framebuffer shows
        // half-drawn frames (full clears flash the whole screen), so compose
        // off-screen and let present copy finished frames.
        if framebuffer::shadow_available() {
            framebuffer::shadow_set_enabled(true);
            force_full_next_tag("software_renderer_shadow");
        }
    }
}

pub(super) fn fallback_renderer_locked(rnd: &mut ActiveRenderer, reason: &str) {
    if cfg!(feature = "mac-graphics-workload")
        || !matches!(rnd, ActiveRenderer::VirtioGpu(_))
        || crate::drivers::virtio_gpu::is_healthy()
    {
        return;
    }
    framebuffer::use_dawn_cursor_plane(false);
    let recovered = cfg!(feature = "dawn-virgl")
        && crate::drivers::virtio_gpu::recover_dawn_2d(
            libos_common::bootinfo::BOOTINFO_UVA as *const BootInfo,
        );
    if recovered {
        record_dawn_renderer(2, 9, true);
    } else {
        *rnd = ActiveRenderer::Software(SoftwareRenderer);
        framebuffer::shadow_set_enabled(framebuffer::shadow_available());
        record_dawn_renderer(1, 9, true);
    }
    if !GPU_FALLBACK_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!(
            "[GUI][GPU] fallback={} reason={}",
            if recovered {
                "virtio_2d"
            } else {
                "framebuffer"
            },
            reason
        );
    }
    force_full_next_tag("gpu_renderer_fallback");
}

pub(crate) fn dev_hud_enabled() -> bool {
    DEV_HUD_ENABLED.load(AtomicOrdering::Acquire)
}

pub fn dev_hud_set(on: bool) {
    let prev = DEV_HUD_ENABLED.swap(on, AtomicOrdering::AcqRel);
    if prev == on {
        return;
    }
    // OFF->ON: 次の draw で表示
    // ON->OFF: オーバーレイの消去が必要なので full redraw を要求
    if !on {
        force_full_next_tag("dev_hud_off");
    }
    mark_dirty();
}

pub(crate) fn phase_hud_enabled() -> bool {
    PHASE_HUD_ENABLED.load(AtomicOrdering::Acquire)
        || crate::ui::startup_phase::startup_phase_hud_auto_visible()
}

pub fn phase_hud_set(on: bool) {
    let prev = PHASE_HUD_ENABLED.swap(on, AtomicOrdering::AcqRel);
    if prev == on {
        return;
    }
    if !on {
        force_full_next_tag("phase_hud_off");
    }
    mark_dirty();
}

pub(crate) fn diagnostic_surface_enabled() -> bool {
    DIAGNOSTIC_SURFACE_ENABLED.load(AtomicOrdering::Acquire)
        || dev_hud_enabled()
        || phase_hud_enabled()
        || framebuffer::hud_is_enabled()
}

/// Diagnostics someone asked for (as opposed to the startup auto-HUD).
fn explicit_diagnostic_surface() -> bool {
    DIAGNOSTIC_SURFACE_ENABLED.load(AtomicOrdering::Acquire)
        || dev_hud_enabled()
        || PHASE_HUD_ENABLED.load(AtomicOrdering::Acquire)
        || framebuffer::hud_is_enabled()
}

/// The shell already shows the service states and the frame rate, so the
/// diagnostic top bar only overlays it when explicitly requested.
pub(super) fn diagnostic_top_bar_visible() -> bool {
    if crate::ui::shell_feed::shell_active() {
        explicit_diagnostic_surface()
    } else {
        diagnostic_surface_enabled()
    }
}

pub fn diagnostic_surface_set(on: bool) {
    let prev = DIAGNOSTIC_SURFACE_ENABLED.swap(on, AtomicOrdering::AcqRel);
    if prev == on {
        return;
    }
    force_full_next_tag("diagnostic_surface_toggle");
    mark_dirty();
}

pub fn diagnostic_surface_toggle() -> bool {
    let next = !DIAGNOSTIC_SURFACE_ENABLED.load(AtomicOrdering::Acquire);
    diagnostic_surface_set(next);
    next
}

fn phase_hud_tag() -> u64 {
    let orch = orchestrator::orchestrator_hud_snapshot();
    let storage_status = storage_bootstrap::storage_bootstrap_status();
    let gate_open = shell_gate::gate_is_open();
    let deferred_len = shell_gate::DEFERRED_COMMAND_QUEUE.lock().len();
    let enter_len = shell_gate::ENTER_BACKLOG_QUEUE.lock().len();
    let bypass = shell_gate::enter_backlog_bypass_enabled();
    let key_backlog = keyboard::ring_backlog_len();

    // Cheap mix: pack small fields + a few counters (clamped).
    let mut v = 0u64;
    v |= (orch.state as u8 as u64) & 0xFF;
    v |= ((storage_bootstrap::storage_phase_tag(orch.storage_phase) as u64) & 0xFF) << 8;
    v |= (storage_bootstrap::storage_bootstrap_status_tag(storage_status) as u64) << 16;
    v |= (gate_open as u64) << 24;
    v |= (bypass as u64) << 25;
    v |= ((deferred_len.min(0xFF) as u64) & 0xFF) << 32;
    v |= ((enter_len.min(0xFF) as u64) & 0xFF) << 40;
    v |= ((key_backlog.min(0xFF) as u64) & 0xFF) << 48;
    // Fold in gate epochs (lower bits) to refresh when drains happen.
    let flow = orchestrator::gate_flow_telemetry_snapshot();
    v ^= flow.input.last_epoch.wrapping_mul(0x9E37_79B9_7F4A_7C15u64);
    v ^= flow
        .autoscript
        .last_epoch
        .wrapping_mul(0xC2B2_AE3D_27D4_EB4Fu64);
    // Ensure non-zero to keep "uninitialized" distinguishable.
    v.wrapping_add(1)
}

/// Phase HUD が有効な場合のみ、状態変化を検出して dirty を立てる。
pub fn phase_hud_tick() {
    if !phase_hud_enabled() {
        return;
    }
    let tag = phase_hud_tag();
    let prev = PHASE_HUD_LAST_TAG.swap(tag, AtomicOrdering::AcqRel);
    if prev != tag {
        mark_dirty_tag("phase_hud_tick");
    }
}

pub fn damage_desktop_chrome() {
    let Some(layout) = desktop_layout() else {
        return;
    };
    if layout.top_h > 0 {
        damage_rect(0, 0, layout.fbw, layout.top_h);
    } else {
        let shell_band_h = (layout.work_y + 20).min(layout.max_h).max(1);
        damage_rect(0, 0, layout.fbw, shell_band_h);
    }
}

pub(super) fn draw_desktop_background_full(layout: DesktopLayout) {
    #[cfg(target_arch = "aarch64")]
    {
        // On aarch64 dev-fast boots, full-screen gradient generation can stall
        // early shell bring-up. Prefer a fast solid background fill.
        framebuffer::fill_rect_bg(0, 0, layout.fbw, layout.max_h);
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if framebuffer::fb_bpp_bytes() == 4 {
            if let Some(cache_guard) = bg_cache_guard(layout) {
                if let Some(cache) = cache_guard.as_ref() {
                    let bytes = bg_cache_bytes(cache);
                    let _ = framebuffer::rect_copy_buf_to_fb(
                        0,
                        0,
                        layout.fbw,
                        layout.max_h,
                        bytes,
                        cache.stride_bytes,
                    );
                    return;
                }
            }
        }
        framebuffer::fill_gradient_diagonal_rect(
            0,
            0,
            layout.fbw,
            layout.max_h,
            THEME.bg0,
            THEME.bg1,
        );
    }
}

pub(super) fn draw_desktop_background_damage(layout: DesktopLayout, dmg: &Damage<16>) {
    #[cfg(target_arch = "aarch64")]
    {
        for i in 0..dmg.n {
            let r = dmg.rects[i];
            if r.h <= 0 || r.w <= 0 {
                continue;
            }
            if r.y >= layout.max_h {
                continue;
            }
            let mut h = r.h;
            let max_h = layout.max_h - r.y;
            if max_h <= 0 {
                continue;
            }
            if h > max_h {
                h = max_h;
            }
            framebuffer::fill_rect_bg(r.x, r.y, r.w, h);
        }
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        if framebuffer::fb_bpp_bytes() == 4 {
            if let Some(cache_guard) = bg_cache_guard(layout) {
                if let Some(cache) = cache_guard.as_ref() {
                    let bytes = bg_cache_bytes(cache);
                    for i in 0..dmg.n {
                        let r = dmg.rects[i];
                        if r.h <= 0 || r.w <= 0 {
                            continue;
                        }
                        if r.y >= layout.max_h {
                            continue;
                        }
                        let mut h = r.h;
                        let max_h = layout.max_h - r.y;
                        if max_h <= 0 {
                            continue;
                        }
                        if h > max_h {
                            h = max_h;
                        }
                        let xoff = r.x.max(0) as usize;
                        let yoff = r.y.max(0) as usize;
                        let _ = framebuffer::rect_copy_buf_to_fb_sub_px(
                            framebuffer::FbCopyRect {
                                x: r.x,
                                y: r.y,
                                w: r.w,
                                h,
                            },
                            bytes,
                            cache.stride_bytes,
                            framebuffer::BufferPixelOffset {
                                x_px: xoff,
                                y_rows: yoff,
                            },
                        );
                    }
                    return;
                }
            }
        }
        for i in 0..dmg.n {
            let r = dmg.rects[i];
            if r.h <= 0 || r.w <= 0 {
                continue;
            }
            if r.y >= layout.max_h {
                continue;
            }
            let mut h = r.h;
            let max_h = layout.max_h - r.y;
            if max_h <= 0 {
                continue;
            }
            if h > max_h {
                h = max_h;
            }
            framebuffer::fill_gradient_diagonal_rect(r.x, r.y, r.w, h, THEME.bg0, THEME.bg1);
        }
    }
}

pub(super) fn draw_desktop_chrome(layout: DesktopLayout) {
    if !diagnostic_top_bar_visible() {
        return;
    }
    let panel_bg = color_tint(THEME.panel_bg, -6);
    framebuffer::fill_rect_rgb(0, 0, layout.fbw, layout.top_h, THEME.bar_bg);
    if layout.top_h > 1 {
        framebuffer::fill_rect_rgb(0, layout.top_h - 1, layout.fbw, 1, THEME.bar_accent);
    }
    let panel_h = (layout.max_h - layout.top_h).max(0);
    if panel_h > 0 && layout.side_w > 0 {
        framebuffer::fill_rect_rgb(0, layout.top_h, layout.side_w, panel_h, panel_bg);
        framebuffer::fill_rect_rgb(
            layout.side_w - 1,
            layout.top_h,
            1,
            panel_h,
            THEME.panel_border,
        );
    }
    if layout.dock_w > 0 && layout.dock_h > 0 {
        framebuffer::fill_round_rect_rgb(
            layout.dock_x,
            layout.dock_y,
            layout.dock_w,
            layout.dock_h,
            12,
            THEME.dock_bg,
        );
        framebuffer::fill_rect_rgb(
            layout.dock_x,
            layout.dock_y,
            layout.dock_w,
            1,
            THEME.dock_border,
        );
        framebuffer::fill_rect_rgb(
            layout.dock_x,
            layout.dock_y + layout.dock_h - 1,
            layout.dock_w,
            1,
            THEME.dock_border,
        );
        draw_dock_icons(layout);
    }
    let left_label = "Kagiroi";
    framebuffer::draw_text_px(12, 6, left_label, THEME.bar_text);
    let left_w = (left_label.len() as i32) * 8;
    let orch = orchestrator::orchestrator_hud_snapshot();
    let storage_status = storage_bootstrap::storage_bootstrap_status();
    let storage_status_label = storage_bootstrap::storage_bootstrap_status_label(storage_status);
    let storage_phase = storage_bootstrap::storage_bootstrap_phase_label(orch.storage_phase);
    let gate_open = shell_gate::gate_is_open();
    let snap = framebuffer::hud_dev_snapshot();
    let mcp_text = if snap.ops_seen
        && snap.ops_ready != 0
        && snap.ops_timebase == ring::OPS_TIMEBASE_MONO_MS
    {
        let mut status = "RY";
        let mut age_text = String::from("--");
        if snap.ops_last_rx_ms != 0 {
            let now_ms = if snap.diag_mono_ms != 0 {
                snap.diag_mono_ms
            } else {
                orchestrator::monotonic_ms()
            };
            if snap.ops_last_rx_ms <= now_ms {
                let age_ms = now_ms.wrapping_sub(snap.ops_last_rx_ms);
                if age_ms > 1000 {
                    status = "ST";
                }
                if age_ms >= 10_000 {
                    age_text = format!("{}s", age_ms / 1000);
                } else {
                    age_text = format!("{}ms", age_ms);
                }
            }
        }
        let mut text = format!(
            "MCP {} a{} i{} q{}",
            status, age_text, snap.ops_inflight, snap.ops_sendq_len
        );
        if snap.ops_rate_limited_total != 0 {
            text.push_str(" rl");
            text.push_str(&format!("{}", snap.ops_rate_limited_total));
        }
        if snap.ops_last_err_code != 0 {
            text.push_str(" e");
            text.push_str(&format!("{}", snap.ops_last_err_code));
        }
        text
    } else {
        String::from("MCP --")
    };
    let mut telem_ticks = None;
    let mut mono_ms_opt: Option<u64> = None;
    let uptime_s = if let Some(tel) = sched::telemetry_snapshot() {
        telem_ticks = Some(tel.scheduler_ticks);
        const SCHED_HZ: u64 = if cfg!(target_arch = "aarch64") {
            1000
        } else {
            100
        };
        let ticks = tel.scheduler_ticks;
        let prev_ticks = LAST_UPTIME_TICKS.swap(ticks, AtomicOrdering::Relaxed);
        if ticks != 0 && ticks != prev_ticks {
            ticks.saturating_div(SCHED_HZ.max(1))
        } else {
            let mono_ms = orchestrator::monotonic_ms();
            mono_ms_opt = Some(mono_ms);
            mono_ms / 1000
        }
    } else {
        let mono_ms = orchestrator::monotonic_ms();
        mono_ms_opt = Some(mono_ms);
        mono_ms / 1000
    };
    let prev_uptime = LAST_UPTIME_LOG_S.load(AtomicOrdering::Relaxed);
    if prev_uptime != uptime_s {
        LAST_UPTIME_LOG_S.store(uptime_s, AtomicOrdering::Relaxed);
        let mono_ms = mono_ms_opt.unwrap_or_else(orchestrator::monotonic_ms);
        let ticks = telem_ticks.unwrap_or(0);
        crate::serial_println!(
            "[GUI][HUD] uptime_s={} ticks={} mono_ms={}",
            uptime_s,
            ticks,
            mono_ms
        );
    }
    let orch_label = orch.label();
    let storage_status_short = match storage_status_label {
        "no_device" => "no_dev",
        "mounted" => "mnt",
        other => other,
    };
    let right = format!(
        "ORCH {} | STOR {}/{} | GATE {} | {}s",
        orch_label,
        storage_phase,
        storage_status_short,
        if gate_open { "open" } else { "lock" },
        uptime_s
    );
    let text_w = (right.len() as i32) * 8;
    let x = (layout.fbw - text_w - TOP_BAR_HEARTBEAT_RESERVE_PX).max(layout.side_w + 12);
    framebuffer::draw_text_px(x, 6, &right, THEME.bar_text);
    let mcp_w = (mcp_text.len() as i32) * 8;
    let mcp_x = 12 + left_w + 12;
    let mut left_end = 12 + left_w;
    if mcp_x + mcp_w + 12 <= x {
        framebuffer::draw_text_px(mcp_x, 6, &mcp_text, THEME.bar_text);
        left_end = mcp_x + mcp_w;
    }
    TOP_BAR_LEFT_END.store(left_end, AtomicOrdering::Relaxed);
    TOP_BAR_RIGHT_START.store(x, AtomicOrdering::Relaxed);
}

fn draw_dock_icons(layout: DesktopLayout) {
    let icon_sz = (layout.dock_h - 16).max(12);
    let count = 5i32;
    let gap = 10i32;
    let total_w = icon_sz * count + gap * (count - 1);
    if total_w <= 0 {
        return;
    }
    let mut x = layout.dock_x + (layout.dock_w - total_w) / 2;
    let y = layout.dock_y + (layout.dock_h - icon_sz) / 2;
    let accents = [
        THEME.accent,
        color_tint(THEME.accent, 20),
        color_tint(THEME.accent, -10),
        color_tint(THEME.accent, 30),
        color_tint(THEME.accent, -20),
    ];
    for i in 0..count {
        let col = accents[(i as usize).min(accents.len() - 1)];
        framebuffer::fill_round_rect_rgb(x, y, icon_sz, icon_sz, 4, col);
        x += icon_sz + gap;
    }
}

// ---- Damage tracking (simple union list) ----

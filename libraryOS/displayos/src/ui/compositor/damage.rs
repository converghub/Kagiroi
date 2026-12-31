extern crate alloc;

use crate::util::sync::Mutex;
use alloc::format;
use alloc::string::String;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering as AtomicOrdering};

pub(super) use super::damage_set::{Damage, Holders, dmg_union, fold, rect_area_u128};
use super::render::{damage_rect, draw_call_count, present_count};
use super::scene::*;
use super::upload_budget;
use crate::diagnostics_ring;
use crate::drivers::framebuffer;
use crate::drivers::framebuffer::ClipRect;
use crate::drivers::keyboard;
use crate::drivers::virtio_gpu;
use crate::orchestrator;
use crate::shell_gate;
use crate::storage_bootstrap;
use crate::ui::surface::ExternalSurfaceRef;
use crate::ui::surfv2;
use crate::ui::theme::THEME;
use crate::ui::window::Rect;
use ioos::sched;
use libos_common::telemetry_ring as ring;

pub(super) static DAMAGE: Mutex<Damage<16>> = Mutex::new(Damage::new());

pub(super) fn merge_damage_rects(rects: &mut [ClipRect], n: &mut usize, target: usize) {
    if *n <= target || target == 0 {
        return;
    }
    let mut count = *n;
    while count > target {
        let mut best_i = 0usize;
        let mut best_j = 1usize;
        let mut best_cost = u128::MAX;
        let mut best_area = u128::MAX;
        let mut best_union = rects[0];
        for i in 0..count {
            for j in (i + 1)..count {
                let union = dmg_union(rects[i], rects[j]);
                let area_union = rect_area_u128(union);
                let area_i = rect_area_u128(rects[i]);
                let area_j = rect_area_u128(rects[j]);
                let cost = area_union.saturating_sub(area_i.saturating_add(area_j));
                if cost < best_cost || (cost == best_cost && area_union < best_area) {
                    best_cost = cost;
                    best_area = area_union;
                    best_i = i;
                    best_j = j;
                    best_union = union;
                }
            }
        }
        rects[best_i] = best_union;
        count -= 1;
        rects[best_j] = rects[count];
    }
    *n = count;
}

// ---- External surface demo (optional animation) ----
pub(super) struct ExtDemo {
    win_id: u16,
    ptr: usize,
    w: i32,
    h: i32,
    stride: i32,
    tick: u32,
}
pub(super) static EXT_DEMO: Mutex<Option<ExtDemo>> = Mutex::new(None);

pub(super) fn tick_ext_demo() {
    // ext_demo 無効化のため何もしない。
}

/// Public: tick any compositor-managed external animations and mark dirty if needed.
/// This lets the main loop drive animations even when no damage events are coming in yet.
pub fn tick_externals() {
    if demo_animation_heavy_active() {
        tick_ext_demo();
    }
}

/// Whether an external demo is currently registered (used to keep UI pumping).
pub fn demo_active() -> bool {
    EXT_DEMO.lock().is_some()
}

pub fn demo_animation_heavy_active() -> bool {
    !crate::ui::dawn::dawn_runtime_input_critical_background_active() && EXT_DEMO.lock().is_some()
}

/// Attach an external ARGB8888 surface to a window (by id). Prefers external on next redraw.
pub fn set_external_surface(win_id: u16, s: ExternalSurfaceRef) -> bool {
    attach_external_surface(win_id, s, None)
}

pub(crate) fn attach_external_surface(
    win_id: u16,
    s: ExternalSurfaceRef,
    provenance: Option<(
        crate::ui::window::ownership::WindowLease,
        abi::klog2::DawnSurfaceCommit,
    )>,
) -> bool {
    let mut damaged = None;
    {
        let mut wins = WINS.lock();
        for w in wins.list.iter_mut() {
            if w.id == win_id {
                damaged = Some(w.client_rect());
                if provenance.is_some_and(|(lease, _)| w.owner != Some(lease) || w.retired) {
                    return false;
                }
                w.ext = Some(s);
                w.wayland_commit = provenance.map(|(_, commit)| commit);
                *DIRTY.lock() = true;
                break;
            }
        }
    }
    if let Some(rect) = damaged {
        damage_rect(rect.x, rect.y, rect.w, rect.h);
        return true;
    }
    false
}

/// Clear external surface attachment, reverting to internal backing store.
pub fn clear_external_surface(win_id: u16) {
    let mut damaged = None;
    {
        let mut wins = WINS.lock();
        for w in wins.list.iter_mut() {
            if w.id == win_id {
                damaged = Some(w.client_rect());
                w.ext = None;
                w.wayland_commit = None;
                *DIRTY.lock() = true;
                break;
            }
        }
    }
    if let Some(rect) = damaged {
        damage_rect(rect.x, rect.y, rect.w, rect.h);
    }
}

#[inline]
pub(super) fn union(a: Rect, b: Rect) -> ClipRect {
    let x0 = core::cmp::min(a.x, b.x);
    let y0 = core::cmp::min(a.y, b.y);
    let x1 = core::cmp::max(a.x + a.w, b.x + b.w);
    let y1 = core::cmp::max(a.y + a.h, b.y + b.h);
    ClipRect {
        x: x0,
        y: y0,
        w: x1 - x0,
        h: y1 - y0,
    }
}

#[inline]
pub(super) fn intersects(a: Rect, b: ClipRect) -> bool {
    let x0 = core::cmp::max(a.x, b.x);
    let y0 = core::cmp::max(a.y, b.y);
    let x1 = core::cmp::min(a.x + a.w, b.x + b.w);
    let y1 = core::cmp::min(a.y + a.h, b.y + b.h);
    x0 < x1 && y0 < y1
}

// ---- Simple metrics (TSC-based) ----
static FRAME_COUNT: Mutex<u32> = Mutex::new(0);
static ACCUM_DRAW_CYC: Mutex<u128> = Mutex::new(0);
static LAST_LOG_TSC: Mutex<u64> = Mutex::new(0);
static LAST_LOG_TICK: Mutex<u64> = Mutex::new(0);
static DIAG_FPS: AtomicU32 = AtomicU32::new(0);
static DIAG_FRAME_US: AtomicU32 = AtomicU32::new(0);

/// Latest (presented frames per second, average frame time in us).
pub fn diag_frame_metrics() -> (u32, u32) {
    (
        DIAG_FPS.load(AtomicOrdering::Relaxed),
        DIAG_FRAME_US.load(AtomicOrdering::Relaxed),
    )
}
static DIAG_HEARTBEAT: AtomicU32 = AtomicU32::new(0);
pub(super) static LAST_PRESENT_TSC: AtomicU64 = AtomicU64::new(0);
pub(super) static FORCE_PRESENT_HITS: AtomicU32 = AtomicU32::new(0);
pub(super) static PRESENT_CALLS_TOTAL: AtomicU32 = AtomicU32::new(0);
pub(super) static LAST_UPTIME_LOG_S: AtomicU64 = AtomicU64::new(u64::MAX);
pub(super) static LAST_UPTIME_TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_GPU_STATS_MS: AtomicU64 = AtomicU64::new(0);
const GTK4_CARD_PROFILE_MAX: usize = 24;

#[derive(Clone, Copy)]
struct Gtk4RuntimeCardSnapshot {
    runtime_count: u32,
    lead_pid: u32,
    lead_state: abi::proc::ProcStateV1,
    wayland_clients: u32,
    surface_count: u32,
    toplevel_count: u32,
    portal_sessions: u32,
    ime_events: u32,
    ime_active: bool,
    dbus_sessions: u32,
    frame_p95_us: u32,
    frame_p99_us: u32,
    profile: [u8; GTK4_CARD_PROFILE_MAX],
    profile_len: u8,
    show: bool,
}

impl Gtk4RuntimeCardSnapshot {
    const fn empty() -> Self {
        Self {
            runtime_count: 0,
            lead_pid: 0,
            lead_state: abi::proc::ProcStateV1::Unknown,
            wayland_clients: 0,
            surface_count: 0,
            toplevel_count: 0,
            portal_sessions: 0,
            ime_events: 0,
            ime_active: false,
            dbus_sessions: 0,
            frame_p95_us: 0,
            frame_p99_us: 0,
            profile: [0; GTK4_CARD_PROFILE_MAX],
            profile_len: 0,
            show: false,
        }
    }

    fn profile_label(&self) -> &str {
        let len = (self.profile_len as usize).min(self.profile.len());
        core::str::from_utf8(&self.profile[..len]).unwrap_or("-")
    }

    fn set_profile(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let bytes = value.as_bytes();
        let len = bytes.len().min(self.profile.len());
        self.profile[..len].copy_from_slice(&bytes[..len]);
        self.profile[len..].fill(0);
        self.profile_len = len as u8;
    }
}

#[derive(Clone, Copy)]
struct PresentPerfLog {
    calls: u64,
    avg_bytes: u64,
    avg_rects: u64,
    full_bytes: u64,
    cov_pct: u32,
}

#[inline]
fn ratio_pct(num: u64, den: u64) -> u32 {
    if den == 0 {
        return 0;
    }
    let pct = num.saturating_mul(100).saturating_div(den);
    pct.min(u32::MAX as u64) as u32
}

fn calc_present_perf(stats: virtio_gpu::PresentStats) -> Option<PresentPerfLog> {
    if stats.calls == 0 || stats.full_bytes == 0 {
        return None;
    }
    let avg_bytes = stats.bytes.saturating_div(stats.calls);
    let avg_rects = stats.rects.saturating_div(stats.calls);
    let cov_pct = ratio_pct(avg_bytes, stats.full_bytes).min(100);
    Some(PresentPerfLog {
        calls: stats.calls,
        avg_bytes,
        avg_rects,
        full_bytes: stats.full_bytes,
        cov_pct,
    })
}

#[inline(always)]
pub(super) fn rdtsc() -> u64 {
    crate::ui::runtime::rdtsc()
}

pub(super) fn metrics_on_present(draw_cycles: u64) {
    // accumulate
    {
        let mut a = ACCUM_DRAW_CYC.lock();
        *a += draw_cycles as u128;
    }
    {
        let mut f = FRAME_COUNT.lock();
        *f = f.wrapping_add(1);
    }
    // log roughly every ~0.5s or after a batch of frames, whichever comes first (but cap total spam)
    let now = rdtsc();
    let mut last = LAST_LOG_TSC.lock();
    let cyc_delta = now.wrapping_sub(*last);
    let frames = *FRAME_COUNT.lock();
    let call_idx = PRESENT_CALLS_TOTAL.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if *last == 0 {
        *last = now;
        return;
    }
    static LOGGED_PRESENTS: AtomicU32 = AtomicU32::new(0);
    let tsc_hz = crate::drivers::framebuffer::hud_tsc_hz();
    let cyc_limit = if tsc_hz > 0 {
        // 0.5秒相当。周波数が極端に低い場合の下限を設ける。
        (tsc_hz / 2).max(200_000_000u64)
    } else {
        500_000_000u64
    };
    let frame_limit = 60u32;
    // 常に継続ログを少量出す（present が止まっていないか可視化するため）
    static ALWAYS_LOGGED: AtomicU32 = AtomicU32::new(0);
    let always_idx = ALWAYS_LOGGED.fetch_add(1, AtomicOrdering::Relaxed);
    if always_idx < 4 || always_idx.is_power_of_two() {
        crate::serial_println!(
            "[GUI] present-poll call={} frames_accum={} cyc_delta={}",
            call_idx,
            frames,
            cyc_delta
        );
        let acc = *ACCUM_DRAW_CYC.lock();
        let avg = if frames > 0 {
            acc / (frames as u128)
        } else {
            0
        };
        let fps_est = if tsc_hz > 0 && frames > 0 && cyc_delta > 0 {
            ((frames as u128 * tsc_hz as u128) / (cyc_delta as u128)).min(u32::MAX as u128) as u32
        } else {
            0
        };
        let frame_us = if tsc_hz > 0 && frames > 0 {
            ((avg * 1_000_000u128) / (tsc_hz as u128)).min(u32::MAX as u128) as u32
        } else {
            0
        };
        crate::serial_println!("[GUI] latency fps={} ft_us={} src=tsc", fps_est, frame_us);
    }
    if cyc_delta >= cyc_limit || frames >= frame_limit {
        let acc = *ACCUM_DRAW_CYC.lock();
        let avg = if frames > 0 {
            acc / (frames as u128)
        } else {
            0
        };
        let mut fps_est = 0u32;
        let mut frame_us = 0u32;
        let mut used_ticks = false;
        if let Some(tel) = sched::telemetry_snapshot() {
            let ticks_now = tel.scheduler_ticks;
            let mut last_tick = LAST_LOG_TICK.lock();
            if *last_tick != 0 {
                let tick_delta = ticks_now.wrapping_sub(*last_tick);
                if tick_delta > 0 && frames > 0 {
                    const SCHED_HZ: u64 = if cfg!(target_arch = "aarch64") {
                        1000
                    } else {
                        100
                    };
                    let fps = (frames as u128)
                        .saturating_mul(SCHED_HZ as u128)
                        .saturating_div(tick_delta as u128);
                    let total_us = (tick_delta as u128)
                        .saturating_mul(1_000_000u128)
                        .saturating_div(SCHED_HZ as u128);
                    let avg_us = total_us.saturating_div(frames as u128);
                    fps_est = fps.min(u32::MAX as u128) as u32;
                    frame_us = avg_us.min(u32::MAX as u128) as u32;
                    used_ticks = true;
                }
            }
            *last_tick = ticks_now;
        }
        if !used_ticks {
            fps_est = if cyc_delta > 0 && frames > 0 {
                ((frames as u128 * tsc_hz as u128) / (cyc_delta as u128)).min(u32::MAX as u128)
                    as u32
            } else {
                0
            };
            frame_us = if tsc_hz > 0 {
                ((avg * 1_000_000u128) / (tsc_hz as u128)).min(u32::MAX as u128) as u32
            } else {
                0
            };
        }
        DIAG_FPS.store(fps_est, AtomicOrdering::Relaxed);
        DIAG_FRAME_US.store(frame_us, AtomicOrdering::Relaxed);
        // update HUD with latest metrics (also keep lightweight serial log)
        crate::drivers::framebuffer::hud_set_gui_metrics(frames, avg);
        // Emit structured log for HUD/collectors
        {
            let mut payload = [0u8; 12];
            payload[0..4].copy_from_slice(&frames.to_le_bytes());
            let avg64 = (avg as u64).to_le_bytes();
            payload[4..12].copy_from_slice(&avg64);
            crate::logs::emit_slog(abi::slog::facility::GUI, abi::slog::level::INFO, &payload);
        }
        // Keep lightweight serial log for visibility
        // 改行が欠落して見づらくなるケースがあるため、1回のwriteで改行まで出力する
        let log_count = LOGGED_PRESENTS.fetch_add(1, AtomicOrdering::Relaxed);
        if log_count < 8 || log_count.is_power_of_two() {
            let src = if used_ticks { "sched" } else { "tsc" };
            crate::serial_println!(
                "[GUI] latency fps={} ft_us={} src={}",
                fps_est,
                frame_us,
                src
            );
        }
        if log_count < 8 {
            crate::serial_print!(
                "[GUI] present frames={} draw_cyc_avg={} call_idx={}\n",
                frames,
                avg,
                call_idx
            );
        }
        *FRAME_COUNT.lock() = 0;
        *ACCUM_DRAW_CYC.lock() = 0;
        *last = now;
    }

    let now_ms = orchestrator::monotonic_ms();
    let last_ms = LAST_GPU_STATS_MS.load(AtomicOrdering::Relaxed);
    if now_ms.wrapping_sub(last_ms) >= 1000
        && LAST_GPU_STATS_MS
            .compare_exchange(
                last_ms,
                now_ms,
                AtomicOrdering::Relaxed,
                AtomicOrdering::Relaxed,
            )
            .is_ok()
    {
        let stats = virtio_gpu::take_present_stats();
        if let Some(perf) = calc_present_perf(stats) {
            let _ = upload_budget::record_present_summary(
                perf.avg_bytes,
                perf.avg_rects,
                perf.full_bytes,
            );
            let fps = DIAG_FPS.load(AtomicOrdering::Relaxed);
            let frame_us = DIAG_FRAME_US.load(AtomicOrdering::Relaxed);
            crate::serial_println!(
                "[PERF][GUI] fps={} ft_us={} present_calls={} avg_bytes={} full_bytes={} cov_pct={} avg_rects={}",
                fps,
                frame_us,
                perf.calls,
                perf.avg_bytes,
                perf.full_bytes,
                perf.cov_pct,
                perf.avg_rects
            );
        }
    }
}

pub fn tile_damage_budget_receipt_snapshot() -> upload_budget::TileDamageBudgetReceiptV1 {
    upload_budget::last_tile_damage_budget_receipt()
}

pub(super) fn draw_diag_overlay() {
    if !diagnostic_top_bar_visible() {
        return;
    }
    let hb = DIAG_HEARTBEAT
        .fetch_add(1, AtomicOrdering::Relaxed)
        .wrapping_add(1);
    if let Some(layout) = desktop_layout() {
        let sz = 10;
        let x = layout.fbw - sz - 6;
        let y = 6;
        let color = if (hb & 1) == 0 {
            [48, 192, 96]
        } else {
            [64, 160, 220]
        };
        framebuffer::fill_rect_rgb(x, y, sz, sz, color);
        let fps = DIAG_FPS.load(AtomicOrdering::Relaxed);
        let us = DIAG_FRAME_US.load(AtomicOrdering::Relaxed);
        let time_text = if us >= 10_000 {
            let ms = us / 1000;
            let dec = (us % 1000) / 100;
            format!("{:>2}.{}ms", ms.min(99), dec)
        } else {
            format!("{:>4}us", us)
        };
        let rt = framebuffer::hud_runtime_debug_snapshot();
        let vin = crate::drivers::virtio_input::debug_snapshot();
        let age_text = if rt.last_input_age_ms == 0 {
            String::from("--")
        } else if rt.last_input_age_ms >= 10_000 {
            format!("{}s", rt.last_input_age_ms / 1000)
        } else {
            format!("{}ms", rt.last_input_age_ms)
        };
        let rt_text = format!(
            " RT q{}/{} a{}{}",
            rt.input_len,
            rt.render_len,
            age_text,
            if rt.render_pending { " p" } else { "" }
        );
        let vin_text = if vin.dev_count == 0 {
            String::new()
        } else {
            let now_ms = crate::orchestrator::monotonic_ms();
            let vin_age = if vin.last_event_ms == 0 {
                String::from("--")
            } else if now_ms.wrapping_sub(vin.last_event_ms) >= 10_000 {
                format!("{}s", now_ms.wrapping_sub(vin.last_event_ms) / 1000)
            } else {
                format!("{}ms", now_ms.wrapping_sub(vin.last_event_ms))
            };
            format!(
                " VIN d{} ev{} u{} idx{} t{:x} a{}",
                vin.dev_count,
                vin.event_total,
                vin.used_adv_total,
                vin.last_used_idx,
                vin.last_event_type,
                vin_age
            )
        };
        // The top bar's left edge belongs to the brand/MCP label and its right
        // edge to the ORCH status, so the diagnostics run centered between them
        // and shed the VIN detail before they would overlap either side.
        let full = format!(
            "FPS {:>3} {}{}{}",
            fps.min(999),
            time_text,
            rt_text,
            vin_text
        );
        let short = format!("FPS {:>3} {}{}", fps.min(999), time_text, rt_text);
        let lane = top_bar_center_lane(layout);
        for text in [full, short] {
            let text_w = (text.len() as i32) * 8;
            if text_w <= lane.w {
                let tx = lane.x + (lane.w - text_w) / 2;
                framebuffer::draw_text_px(tx, 6, &text, THEME.bar_text);
                break;
            }
        }
    }
}

pub(super) fn color_tint(col: [u8; 3], delta: i16) -> [u8; 3] {
    let mut out = [0u8; 3];
    for (i, v) in col.iter().enumerate() {
        let nv = (*v as i16 + delta).clamp(0, 255) as u8;
        out[i] = nv;
    }
    out
}

pub(super) fn draw_side_panel_widgets(layout: DesktopLayout) {
    let line_h = framebuffer::text_cell_px_h().max(1);
    let pad = 8i32;
    let w = (layout.side_w - 16).max(0);
    if w <= 0 {
        return;
    }
    let mut y = layout.top_h + 8;
    let max_y = layout.max_h - 8;
    let gap = 8i32;

    let gtk4_card = gtk4_runtime_card_snapshot();
    if gtk4_card.show {
        let lines = 5i32;
        let card_h = pad * 2 + line_h * (lines + 1);
        if y + card_h <= max_y {
            let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "GTK4 RUNTIME", line_h);
            let l1 = if gtk4_card.runtime_count > 0 {
                format!(
                    "APP {} lead {} {}",
                    gtk4_card.runtime_count,
                    gtk4_card.lead_pid,
                    gtk4_runtime_state_label(gtk4_card.lead_state)
                )
            } else {
                String::from("APP 0 lead -")
            };
            let l2 = format!(
                "WL {} SURF {} TOP {}",
                gtk4_card.wayland_clients, gtk4_card.surface_count, gtk4_card.toplevel_count
            );
            let l3 = format!(
                "DBUS {} PORTAL {} IME {}",
                gtk4_card.dbus_sessions, gtk4_card.portal_sessions, gtk4_card.ime_events
            );
            let l4 = format!(
                "APP {} IME:{}",
                gtk4_card.profile_label(),
                if gtk4_card.ime_active { "on" } else { "off" }
            );
            let l5 = format!(
                "FRAME p95 {}us p99 {}us",
                gtk4_card.frame_p95_us, gtk4_card.frame_p99_us
            );
            framebuffer::draw_text_px(tx, ty, &l1, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l2, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l3, THEME.panel_muted);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l4, THEME.panel_muted);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l5, THEME.panel_muted);
            y += card_h + gap;
        }
        // GTK4 status is rendered only from runtime state to keep a single source of truth.
    }

    if phase_hud_enabled() {
        let orch = orchestrator::orchestrator_hud_snapshot();
        let failure = orch.failure_stage.map(|s| s.label()).unwrap_or("-");
        let (storage_phase, pending_seq, wait_attempts) =
            if let Some(ctx) = storage_bootstrap::STORAGE_BOOTSTRAP_CTX.try_lock() {
                (
                    storage_bootstrap::storage_bootstrap_phase_label(ctx.phase),
                    ctx.pending_seq_value(),
                    ctx.wait_attempts,
                )
            } else {
                (
                    storage_bootstrap::storage_bootstrap_phase_label(orch.storage_phase),
                    0,
                    0,
                )
            };
        let storage_status = storage_bootstrap::storage_bootstrap_status();
        let storage_status_label =
            storage_bootstrap::storage_bootstrap_status_label(storage_status);
        let gate_open = shell_gate::gate_is_open();
        let deferred_len = shell_gate::DEFERRED_COMMAND_QUEUE.lock().len();
        let enter_len = shell_gate::ENTER_BACKLOG_QUEUE.lock().len();
        let key_backlog = keyboard::ring_backlog_len();
        let flow = orchestrator::gate_flow_telemetry_snapshot();

        let lines = 5i32;
        let card_h = pad * 2 + line_h * (lines + 1);
        if y + card_h <= max_y {
            let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "SYSTEM", line_h);
            let l1 = format!("ORCH {} fail {}", orch.state.label(), failure);
            let l2 = format!("STOR {} {}", storage_phase, storage_status_label);
            let l3 = format!(
                "GATE {} def {} ent {}",
                if gate_open { "open" } else { "lock" },
                deferred_len,
                enter_len
            );
            let l4 = format!(
                "KEY {} in {} ent {}",
                key_backlog, flow.input.last_epoch, flow.input.last_entries
            );
            let l5 = format!(
                "AS ep {} ent {} rem {}",
                flow.autoscript.last_epoch,
                flow.autoscript.last_entries,
                flow.autoscript.last_remain
            );
            framebuffer::draw_text_px(tx, ty, &l1, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l2, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l3, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l4, THEME.panel_muted);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l5, THEME.panel_muted);
            y += card_h + gap;
        }
    }

    if dev_hud_enabled() {
        let snap = framebuffer::hud_dev_snapshot();
        let fps = DIAG_FPS.load(AtomicOrdering::Relaxed);
        let us = DIAG_FRAME_US.load(AtomicOrdering::Relaxed);
        let lines = 6i32;
        let card_h = pad * 2 + line_h * (lines + 1);
        if y + card_h <= max_y {
            let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "RUNTIME", line_h);
            let l1 = format!(
                "GUI f{} t{}us d{} p{}",
                fps.min(999),
                us.min(999_999),
                draw_call_count(),
                present_count()
            );
            let l2 = format!(
                "RT i{}/{} r{}/{}",
                snap.rt_in_enq, snap.rt_in_drop, snap.rt_ren_enq, snap.rt_ren_drop
            );
            let l3 = format!(
                "PF {} SP {} R {}",
                snap.pf_count,
                snap.spawn_count,
                if snap.route_ring { "Ring" } else { "Ser" }
            );
            let l4 = if snap.lease_known {
                format!(
                    "CAP {} L {}/{}/{}",
                    snap.caps_total, snap.lease_active, snap.lease_revoking, snap.lease_revoked
                )
            } else {
                format!("CAP {} L --", snap.caps_total)
            };
            let l5 = format!(
                "DB a{} t{} s{} c{}",
                snap.doorbell_active,
                snap.doorbell_total,
                snap.doorbell_suppressed,
                snap.doorbell_coalesced
            );
            let l6 = if snap.spec_hash_valid {
                format!("SPEC {:08X}", snap.spec_hash_prefix)
            } else {
                String::from("SPEC ----")
            };
            framebuffer::draw_text_px(tx, ty, &l1, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l2, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l3, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l4, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l5, THEME.panel_muted);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l6, THEME.panel_muted);
            y += card_h + gap;
        }

        let db = diagnostics_ring::diagnostics_doorbell_snapshot();
        let lines = 3i32;
        let card_h = pad * 2 + line_h * (lines + 1);
        if y + card_h <= max_y {
            let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "POLICY", line_h);
            let l1 = if db.ready && (db.rate != 0 || db.burst != 0) {
                if db.event_id != 0 {
                    format!("DB diag r{} b{} id{}", db.rate, db.burst, db.event_id)
                } else {
                    format!("DB diag r{} b{}", db.rate, db.burst)
                }
            } else {
                String::from("DB diag --")
            };
            let l2 = String::from("GOV external owner");
            let l3 = String::from("CAP/GATE delegated");
            framebuffer::draw_text_px(tx, ty, &l1, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l2, THEME.panel_text);
            ty += line_h;
            framebuffer::draw_text_px(tx, ty, &l3, THEME.panel_muted);
            y += card_h + gap;
        }

        let show_ops = snap.ops_seen
            || snap.ops_ready != 0
            || snap.ops_rx_total != 0
            || snap.ops_tx_total != 0
            || snap.ops_last_err_code != 0;
        if show_ops {
            let lines = 4i32;
            let card_h = pad * 2 + line_h * (lines + 1);
            if y + card_h <= max_y {
                let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "MCP", line_h);
                let mut status = "--";
                let mut age_text = String::from("--");
                let mut now_ms = 0u64;
                if snap.ops_seen
                    && snap.ops_ready != 0
                    && snap.ops_timebase == ring::OPS_TIMEBASE_MONO_MS
                {
                    status = "RY";
                    if snap.ops_last_rx_ms != 0 {
                        now_ms = if snap.diag_mono_ms != 0 {
                            snap.diag_mono_ms
                        } else {
                            crate::orchestrator::monotonic_ms()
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
                }
                let err_age_text = if snap.ops_last_err_code == 0
                    || snap.ops_timebase != ring::OPS_TIMEBASE_MONO_MS
                {
                    String::from("--")
                } else {
                    if now_ms == 0 {
                        now_ms = if snap.diag_mono_ms != 0 {
                            snap.diag_mono_ms
                        } else {
                            crate::orchestrator::monotonic_ms()
                        };
                    }
                    if snap.ops_last_err_ms != 0 && snap.ops_last_err_ms <= now_ms {
                        let err_age_ms = now_ms.wrapping_sub(snap.ops_last_err_ms);
                        if err_age_ms >= 10_000 {
                            format!("{}s", err_age_ms / 1000)
                        } else {
                            format!("{}ms", err_age_ms)
                        }
                    } else {
                        String::from("--")
                    }
                };
                let l1 = format!("MCP {} age {}", status, age_text);
                let l2 = format!(
                    "RX {} TX {} inflight {} q {}",
                    snap.ops_rx_total, snap.ops_tx_total, snap.ops_inflight, snap.ops_sendq_len
                );
                let l3 = format!(
                    "RL {} dedupe {}",
                    snap.ops_rate_limited_total, snap.ops_dedupe_hit_total
                );
                let l4 = format!("ERR {} age {}", snap.ops_last_err_code, err_age_text);
                framebuffer::draw_text_px(tx, ty, &l1, THEME.panel_text);
                ty += line_h;
                framebuffer::draw_text_px(tx, ty, &l2, THEME.panel_text);
                ty += line_h;
                framebuffer::draw_text_px(tx, ty, &l3, THEME.panel_muted);
                ty += line_h;
                framebuffer::draw_text_px(tx, ty, &l4, THEME.panel_muted);
                y += card_h + gap;
            }
        }

        if y + pad * 2 + line_h * 2 < max_y {
            const LOG_LINES: usize = 6;
            let mut log_buf = [0u8; 1024];
            let log_n = framebuffer::scrollback_tail_ascii(LOG_LINES, &mut log_buf);
            let log_s = core::str::from_utf8(&log_buf[..log_n]).unwrap_or("");
            let mut log_count = log_s.split('\n').filter(|l| !l.is_empty()).count();
            let max_lines = ((max_y - y - pad * 2) / line_h).saturating_sub(1);
            if max_lines > 0 {
                log_count = log_count.min(max_lines as usize);
            } else {
                log_count = 0;
            }
            if log_count > 0 {
                let card_h = pad * 2 + line_h * (log_count as i32 + 1);
                if y + card_h <= max_y {
                    let (tx, mut ty) = draw_panel_card(8, y, w, card_h, "LOG TAIL", line_h);
                    for line in log_s.split('\n').filter(|l| !l.is_empty()).take(log_count) {
                        framebuffer::draw_text_px(tx, ty, line, THEME.panel_muted);
                        ty += line_h;
                    }
                }
            }
        }
    }
}

fn draw_panel_card(x: i32, y: i32, w: i32, h: i32, title: &str, line_h: i32) -> (i32, i32) {
    if w <= 0 || h <= 0 {
        return (x, y);
    }
    let bg = color_tint(THEME.panel_bg, 6);
    framebuffer::fill_round_rect_rgb(x, y, w, h, 8, bg);
    framebuffer::fill_rect_rgb(x, y, w, 1, THEME.panel_border);
    framebuffer::fill_rect_rgb(x, y + h - 1, w, 1, THEME.panel_border);
    framebuffer::fill_rect_rgb(x, y, 1, h, THEME.panel_border);
    framebuffer::fill_rect_rgb(x + w - 1, y, 1, h, THEME.panel_border);
    if w > 4 {
        framebuffer::fill_rect_rgb(x + 2, y + 2, w - 4, 2, THEME.accent);
    }
    let tx = x + 8;
    let ty = y + 6;
    framebuffer::draw_text_px(tx, ty, title, THEME.panel_title);
    let content_y = ty + line_h + 4;
    (tx, content_y)
}

fn gtk4_runtime_card_snapshot() -> Gtk4RuntimeCardSnapshot {
    let wl = crate::runtime::tasks::wayland_runtime_snapshot();
    let mut snap = Gtk4RuntimeCardSnapshot::empty();
    snap.runtime_count = wl.runtime_count.max(wl.total_clients);
    snap.lead_pid = wl.lead_pid;
    snap.lead_state = wl.lead_state;
    snap.wayland_clients = wl.total_clients;
    snap.surface_count = wl.total_surfaces;
    snap.toplevel_count = wl.total_toplevels;
    snap.portal_sessions = wl.portal_sessions;
    snap.ime_events = wl.ime_events;
    snap.ime_active = wl.ime_active;
    snap.dbus_sessions = wl.dbus_sessions;
    snap.frame_p95_us = wl.frame_p95_us;
    snap.frame_p99_us = wl.frame_p99_us;
    let lead_app_id = wl.lead_app_id_label();
    if !lead_app_id.is_empty() {
        snap.set_profile(lead_app_id);
    } else if (wl.client_count as usize) > 0 {
        let first = wl.clients[0].app_id_label();
        if !first.is_empty() {
            snap.set_profile(first);
        }
    }
    if snap.lead_pid == 0 && (wl.client_count as usize) > 0 {
        let first = wl.clients[0];
        snap.lead_pid = first.pid;
        snap.lead_state = first.state;
    }
    snap.show = wl.listener_ready || wl.total_clients > 0 || wl.runtime_count > 0;
    if snap.profile_len == 0 {
        snap.set_profile("-");
    }
    snap
}

fn gtk4_runtime_state_label(state: abi::proc::ProcStateV1) -> &'static str {
    match state {
        abi::proc::ProcStateV1::Running => "running",
        abi::proc::ProcStateV1::Runnable => "runnable",
        abi::proc::ProcStateV1::Dormant => "dormant",
        abi::proc::ProcStateV1::Unknown => "unknown",
    }
}

/// Keep track of last present time and force a repaint if UI stalls for too long.
pub fn heartbeat_force_dirty(max_us: u64) {
    // 何も動いていない静止画面では dirty を起こさない（フリッカ防止）
    let input_critical = crate::ui::dawn::dawn_runtime_input_critical_background_active();
    let demo = !input_critical && EXT_DEMO.lock().is_some();
    let surf = surfv2::needs_continuous_draw();
    if !*DIRTY.lock() && !demo && !surf {
        return;
    }
    let now = rdtsc();
    let last = LAST_PRESENT_TSC.load(AtomicOrdering::Relaxed);
    if last == 0 {
        LAST_PRESENT_TSC.store(now, AtomicOrdering::Relaxed);
        return;
    }
    let delta = now.wrapping_sub(last);
    let tsc_hz = framebuffer::hud_tsc_hz();
    let limit_cyc = if tsc_hz > 0 {
        let cyc_per_us = (tsc_hz / 1_000_000).max(1);
        max_us.saturating_mul(cyc_per_us)
    } else {
        // fallback ≈0.5s
        500_000_000u64
    };
    if delta >= limit_cyc {
        *DIRTY.lock() = true;
        if UI_DEBUG {
            crate::serial_println!(
                "[UIDBG] heartbeat force dirty delta_cyc={} limit_cyc={}",
                delta,
                limit_cyc
            );
        }
    }
}

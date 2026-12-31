pub fn force_present_if_stalled(max_us: u64) {
    let now = rdtsc();
    let last = LAST_PRESENT_TSC.load(AtomicOrdering::Relaxed);
    if last == 0 {
        return;
    }
    let tsc_hz = framebuffer::hud_tsc_hz();
    let limit_cyc = if tsc_hz > 0 {
        let cyc_per_us = (tsc_hz / 1_000_000).max(1);
        max_us.saturating_mul(cyc_per_us)
    } else {
        // fallback ≈1s
        1_500_000_000u64
    };
    let delta = now.wrapping_sub(last);
    if delta >= limit_cyc {
        // 完全停止を避けるため、idle でも最低限の present を入れる
        FORCE_PRESENT_ONCE.store(true, AtomicOrdering::Release);
        *DIRTY.lock() = true;
        draw_all();
        // ログは少数回に抑制
        let hit = FORCE_PRESENT_HITS.fetch_add(1, AtomicOrdering::Relaxed);
        if hit < 4 {
            crate::serial_println!(
                "[GUI] force_present_if_stalled delta_cyc={} limit_cyc={}",
                delta,
                limit_cyc
            );
        }
    }
}

pub fn demo_draw_once() {
    // Draw only once to avoid interfering with shell repaint
    let mut once = DRAWN_ONCE.lock();
    if *once {
        return;
    }
    *once = true;

    // Create demo windows if none exists
    let mut specs = [(0u16, "", 0i32, 0i32, 0i32, 0i32); 6];
    let mut count = 0usize;
    // Pulse/Trace/Inspector は既定無効（必要時に opt-in）。
    const DEV_PANEL_WINDOWS_ENABLED: bool = option_env!("KAGIROI_UI_DEVPANELS").is_some();
    let gap = 16i32;
    let min_w = 260i32;
    let min_h = 180i32;
    let max_w = 520i32;
    let max_h = 320i32;
    let gpu_full_mode = renderer_mode_is_gpu_full();
    let gpu_layout = selected_gpu_full_layout_mode();
    if gpu_full_mode && !GPU_LAYOUT_CFG_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!("[GUI][GPU] gpu_full_layout={}", gpu_layout.as_str());
    }
    let area = desktop_work_area().unwrap_or(window::Rect {
        x: 24,
        y: 48,
        w: 720,
        h: 420,
    });
    let fits_grid = area.w >= min_w * 2 + gap * 3 && area.h >= min_h * 2 + gap * 3;
    if !DEV_PANEL_WINDOWS_ENABLED {
        if gpu_full_mode {
            match gpu_layout {
                GpuFullLayoutMode::Single => {
                    if let Some((fbw, fbh)) = framebuffer::fb_size() {
                        // client が出力解像度と一致するように title/border を画面外へ退避。
                        // Single/scanout mode is still the product Dawn surface, not a terminal demo.
                        let reactor_w = fbw as i32 + 2;
                        let reactor_h = fbh as i32 + TITLE_BAR_H + 2;
                        let reactor_x = -1;
                        let reactor_y = -TITLE_BAR_H - 1;
                        specs[count] = (
                            6,
                            "Dawn Reactor",
                            reactor_x,
                            reactor_y,
                            reactor_w,
                            reactor_h,
                        );
                        count += 1;
                    }
                }
                GpuFullLayoutMode::Demo => {
                    // Falls through to the full-bleed Dawn placement below.
                }
            }
        }
        if count == 0 {
            // The shell carries its own margins, so Dawn fills the whole
            // framebuffer with its chrome pushed off-screen.
            if let Some((fbw, fbh)) = framebuffer::fb_size() {
                specs[count] = (
                    6,
                    "Dawn Reactor",
                    -1,
                    -TITLE_BAR_H - 1,
                    fbw as i32 + 2,
                    fbh as i32 + TITLE_BAR_H + 2,
                );
                count += 1;
            }
        }
        if count == 0 {
            specs[count] = (
                6,
                "Dawn Reactor",
                area.x - 1,
                area.y - TITLE_BAR_H - 1,
                area.w + 2,
                area.h + TITLE_BAR_H + 2,
            );
            count += 1;
        }
    } else if fits_grid {
        let cell_w = ((area.w - gap * 3) / 2).clamp(min_w, max_w);
        let cell_h = ((area.h - gap * 3) / 2).clamp(min_h, max_h);
        let grid_w = cell_w * 2 + gap;
        let grid_h = cell_h * 2 + gap;
        let x0 = area.x + (area.w - grid_w) / 2;
        let y0 = area.y + (area.h - grid_h) / 2;
        let x1 = x0 + cell_w + gap;
        let y1 = y0 + cell_h + gap;
        specs[count] = (1, "Terminal", x0, y0, cell_w, cell_h);
        count += 1;
        if DEV_PANEL_WINDOWS_ENABLED {
            specs[count] = (2, "Pulse", x1, y0, cell_w, cell_h);
            count += 1;
            specs[count] = (3, "Trace", x0, y1, cell_w, cell_h);
            count += 1;
            specs[count] = (4, "Inspector", x1, y1, cell_w, cell_h);
            count += 1;
        }
        if DEV_PANEL_WINDOWS_ENABLED && area.w >= 900 && area.h >= 520 && count < specs.len() {
            let w2 = (cell_w * 3 / 4).clamp(220, 360);
            let h2 = (cell_h * 3 / 4).clamp(160, 240);
            let x2 = (area.x + area.w - w2 - gap).max(area.x);
            let y2 = (area.y + cell_h / 2).max(area.y + gap / 2);
            specs[count] = (5, "Notes", x2, y2, w2, h2);
            count += 1;
        }
    } else {
        let base_w = area.w.min(max_w).max(320);
        let base_h = area.h.min(max_h).max(220);
        let x = area.x + gap;
        let y = area.y + gap;
        let cascade = 28;
        specs[count] = (1, "Terminal", x, y + cascade * 2, base_w, base_h);
        count += 1;
        if DEV_PANEL_WINDOWS_ENABLED {
            specs[count] = (2, "Pulse", x + cascade, y, base_w, base_h);
            count += 1;
            specs[count] = (3, "Trace", x + cascade * 2, y + cascade, base_w, base_h);
            count += 1;
        }
    }

    let mut wins = WINS.lock();
    if wins.list.is_empty() {
        for &(id, title, x, y, w, h) in specs.iter().take(count) {
            if w > 0 && h > 0 {
                let win = Window::new(id, x, y, w, h, title);
                let _ = wins.push(win);
            }
        }
        // Dawn owns the first viewport. Developer terminal surfaces are opt-in.
        drop(wins);
        set_focus(Some(6));
    } else {
        drop(wins);
    }
    // Paint outlines for all windows (front-to-back order is not important yet)
    // First composite pass
    draw_all();
}

fn refresh_dynamic_surfaces_for_render_graph(input_critical: bool) -> bool {
    if input_critical {
        return false;
    }
    let plan = render_graph::last_plan();
    let raw_telemetry_state = dawn_telemetry_state();
    let animation_refresh_enabled = crate::ui::dawn::dawn_runtime_background_animation_enabled();
    let monotonic_ms = if animation_refresh_enabled {
        crate::orchestrator::monotonic_ms()
    } else {
        0
    };
    let refresh_input = crate::ui::gpu::zero_waste::DawnDynamicSurfaceRefreshInputV1 {
        pass_mask: plan.pass_mask,
        effect_mode: plan.effect_mode,
        scene3d_mode: plan.scene3d_mode,
        item_count: plan.item_count,
        same_run_bound: plan.v2_proof.same_run_bound,
        accepted: plan.v2_proof.accepted,
        monotonic_ms,
        animation_refresh_enabled,
        input_critical,
        raw_telemetry_state,
        last_graph_state: LAST_DYNAMIC_SURFACE_GRAPH_STATE.load(AtomicOrdering::Acquire),
        last_telemetry_state: LAST_DAWN_TELEMETRY_STATE.load(AtomicOrdering::Acquire),
    };
    let refresh_state =
        crate::ui::gpu::zero_waste::dawn_dynamic_surface_refresh_state(refresh_input);
    let graph_changed = refresh_state.graph_changed;
    let telemetry_changed = refresh_state.telemetry_changed;
    if !graph_changed && !telemetry_changed {
        return false;
    }
    if graph_changed {
        LAST_DYNAMIC_SURFACE_GRAPH_STATE.store(refresh_state.graph_state, AtomicOrdering::Release);
    }
    if telemetry_changed {
        LAST_DAWN_TELEMETRY_STATE.store(refresh_state.telemetry_state, AtomicOrdering::Release);
    }
    let graph_surface_refresh = graph_changed && animation_refresh_enabled;
    if !graph_surface_refresh {
        return false;
    }

    let mut refreshed = false;
    {
        let mut wins = WINS.lock();
        for win in wins.list.iter_mut() {
            if !win.visible || !window::refresh_dynamic_surface(win) {
                continue;
            }
            refreshed = true;
            DAMAGE.lock().add(ClipRect {
                x: win.rect.x,
                y: win.rect.y,
                w: win.rect.w,
                h: win.rect.h,
            });
        }
    }
    if refreshed {
        *DIRTY.lock() = true;
    }
    refreshed
}

fn dawn_telemetry_state() -> u64 {
    let frame = crate::ui::runtime::frame_pacer_receipt_snapshot();
    let damage = crate::ui::compositor::tile_damage_budget_receipt_snapshot();
    let latency_budget = frame.present_budget_us.saturating_mul(2);
    let latency_status = if frame.frame_p95_us == 0 {
        1u64
    } else if !frame.acceptance_eligible && (frame.frame_p95_us as u64) > latency_budget {
        3
    } else {
        2
    };
    let damage_status = if damage.acceptance_eligible {
        2u64
    } else if damage.degraded_reason == "present_summary_pending" {
        1
    } else {
        3
    };
    (latency_status << 32)
        | (damage_status << 24)
        | ((frame.target_hz.min(255)) << 16)
        | ((damage.coverage_pct.min(100) as u64) << 8)
        | (damage.rect_count.min(255) as u64)
}

fn ext_demo_heavy_draw_active(input_critical: bool) -> bool {
    !input_critical && EXT_DEMO.lock().is_some()
}

#[allow(clippy::too_many_arguments)]
fn try_present_cursor_overlay_only(
    call_idx: u32,
    t0: u64,
    cursor_damage_only: bool,
    input_critical: bool,
    terminal_surface_changed: bool,
    dynamic_surface_refreshed: bool,
    surface_damage_drained: bool,
    force_full: bool,
    force_full_present: bool,
    force_present_once: bool,
    direct_scanout: bool,
    demo_active: bool,
    surf_needs: bool,
    dev_hud_active: bool,
) -> bool {
    // The frame is the cursor's alone only when nothing else asked for one:
    // a request without a rectangle (`DIRTY` alone) is drawn the full way.
    if framebuffer::dawn_cursor_plane() || !cursor_damage_only
        || *DIRTY.lock()
        || !input_critical
        || terminal_surface_changed
        || dynamic_surface_refreshed
        || surface_damage_drained
        || force_full
        || force_full_present
        || force_present_once
        || direct_scanout
        || demo_active
        || surf_needs
        || dev_hud_active
        || !crate::drivers::virtio_gpu::is_active()
        || !crate::drivers::virtio_gpu::is_healthy()
    {
        return false;
    }

    let mut rects: [ClipRect; 2] = [ClipRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }; 2];
    let n = {
        let dmg = DAMAGE.lock();
        if dmg.n == 0 || dmg.n > rects.len() {
            return false;
        }
        let n = dmg.n;
        rects[..n].copy_from_slice(&dmg.rects[..n]);
        n
    };
    let mut rnd = RENDERER.lock();
    if !matches!(&*rnd, ActiveRenderer::VirtioGpu(_)) {
        return false;
    }
    draw_stage_log(call_idx, "cursor_overlay_present_begin");
    if !rnd.present_damage(&rects[..n]) {
        mark_dirty_tag("cursor_overlay_present_retry");
        return false;
    }

    let t1 = rdtsc();
    LAST_PRESENT_TSC.store(t1, AtomicOrdering::Relaxed);
    metrics_on_present(t1.wrapping_sub(t0));
    LAST_IDLE_SMALL_PRESENT_MS.store(orchestrator::monotonic_ms() as u32, AtomicOrdering::Relaxed);
    let tsc_hz = framebuffer::hud_tsc_hz();
    let total_us = t1
        .saturating_sub(t0)
        .saturating_mul(1_000_000u64)
        .checked_div(tsc_hz)
        .unwrap_or(0);
    crate::trace::klog2::observe_frame_timing(t0, t0, t1, tsc_hz);
    crate::ui::runtime::record_frame_us(total_us, 0, total_us);
    DAMAGE.lock().clear();
    *DIRTY.lock() = false;
    draw_stage_log(call_idx, "cursor_overlay_present_done");
    draw_stage_log(call_idx, "exit");
    if call_idx <= 8 || call_idx.is_multiple_of(512) {
        crate::serial_println!(
            "[GUI] draw_exit call={} dirty={} draws={} presents={} cursor_overlay_fast=1",
            call_idx,
            *DIRTY.lock(),
            call_idx,
            PRESENT_CALLS_TOTAL.load(AtomicOrdering::Relaxed)
        );
    }
    true
}

fn try_present_cursor_overlay_before_prelude(
    call_idx: u32,
    t0: u64,
    input_critical: bool,
    pointer_input_critical: bool,
    terminal_surface_changed: bool,
    dynamic_surface_refreshed: bool,
    surface_damage_drained: bool,
    surf_needs_before_tick: bool,
    cursor_damage_only: bool,
) -> bool {
    if !pointer_input_critical {
        return false;
    }
    let force_full = *FORCE_FULL.lock();
    let force_present_once = FORCE_PRESENT_ONCE.load(AtomicOrdering::Acquire);
    let demo_active =
        ext_demo_heavy_draw_active(input_critical) || surfv2::os_demo_needs_initial_draw();
    let dev_hud_active = if pointer_input_critical {
        false
    } else {
        dev_hud_enabled() || phase_hud_enabled()
    };
    let direct_scanout = DIRECT_SCANOUT.load(AtomicOrdering::Acquire);
    try_present_cursor_overlay_only(
        call_idx,
        t0,
        cursor_damage_only,
        input_critical,
        terminal_surface_changed,
        dynamic_surface_refreshed,
        surface_damage_drained,
        force_full,
        false,
        force_present_once,
        direct_scanout,
        demo_active,
        surf_needs_before_tick,
        dev_hud_active,
    )
}

fn try_present_cursor_overlay_before_input_prework(
    call_idx: u32,
    t0: u64,
    input_critical: bool,
    pointer_input_critical: bool,
    cursor_damage_only: bool,
) -> bool {
    if !pointer_input_critical
        || !cursor_damage_only
        || !terminal::terminal_drain_deferred_during_pointer_input(true)
        || surfv2::needs_continuous_draw()
    {
        return false;
    }
    try_present_cursor_overlay_before_prelude(
        call_idx,
        t0,
        input_critical,
        pointer_input_critical,
        false,
        false,
        false,
        false,
        true,
    )
}

#[track_caller]
pub fn draw_all() {
    draw_frame(false);
}

/// Only a job admitted by FramePacer may advance the shell animation clock.
#[track_caller]
pub(crate) fn draw_admitted() {
    draw_frame(true);
}

#[track_caller]
fn draw_frame(admitted: bool) {
    #[cfg(feature = "task-permit-runner")]
    crate::runtime::idle_window::note_site_caller(
        crate::runtime::idle_window_core::SITE_DRAW_ALL,
        core::panic::Location::caller(),
    );
    let _guard = match DrawGuard::try_acquire() {
        Some(g) => g,
        None => {
            let n = DRAW_GUARD_SKIP_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!(
                    "[GUI] draw_skip reason=reentry draws={}",
                    draw_call_count()
                );
            }
            mark_dirty_tag("draw_reentry");
            return;
        }
    };
    // Keep both the retained atlas and the shell surface owned by one frame
    // until the previous virtio flush completes, including pointer-only draws.
    if crate::drivers::virtio_gpu::dawn_grains_available() && !crate::drivers::virtio_gpu::animation_frame_ready() {
        mark_dirty_tag("dawn_frame_in_flight");
        return;
    }
    // A window carried by its title bar or its edges is placed where the
    // pointer is now, once per drawn frame, so it moves with the cursor this
    // frame draws. Its damage also keeps the frame off the cursor-only path.
    crate::ui::dispatch::follow_pointer();
    // So is what the pointer carries over the shell.
    crate::ui::window::shell_carry_follow();
    // A window that came into view is veiled before its first frame, so
    // that the shell can show it arriving.
    shell_fx_watch();
    rise_tick();
    const GUI_LOG_DENSE_MAX: u32 = 8;
    const GUI_LOG_SPARSE_INTERVAL: u32 = 512;
    const MAX_PRESENT_RECTS: usize = 6;

    let draw_t0 = rdtsc();
    window::complete_spatial_present();
    let _frame_clock=crate::drivers::virtio_gpu::dawn_draw_clock(draw_t0);
    let input_critical = crate::ui::dawn::dawn_runtime_input_critical_background_active();
    let pointer_input_critical =
        input_critical && crate::ui::runtime::pointer_recent(orchestrator::monotonic_ms(), 160);
    let shell_due = admitted && shell_frame_due(orchestrator::monotonic_ms(), pointer_input_critical);
    let retrying_shell = RETRY_SHELL_PRESENT.load(AtomicOrdering::Relaxed);
    let shell_frame = shell_due && !retrying_shell && crate::drivers::virtio_gpu::animation_frame_ready();
    if shell_frame {
        if pointer_input_critical && !crate::ui::window::shell_flying() {
            let _ = shell_move_tick() || shell_fx_tick();
        } else {
            shell_tick();
        }
    }
    let call_idx: u32 = DRAW_CALLS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    draw_stage_log(call_idx, "enter");
    let mut cursor_damage_pre_empty = false;
    let mut cursor_damage_added = false;
    let mut cursor_damage_tracked = false;
    if pointer_input_critical {
        cursor_damage_pre_empty = DAMAGE.lock().is_empty();
        cursor_damage_added = track_cursor_damage();
        cursor_damage_tracked = true;
        if try_present_cursor_overlay_before_input_prework(
            call_idx,
            draw_t0,
            input_critical,
            pointer_input_critical,
            cursor_damage_pre_empty && cursor_damage_added,
        ) {
            return;
        }
    }
    const DEV_PANEL_WINDOWS_ENABLED: bool = option_env!("KAGIROI_UI_DEVPANELS").is_some();
    if DEV_PANEL_WINDOWS_ENABLED {
        let _ = window::update_dev_panels();
    }
    let dynamic_surface_refreshed = refresh_dynamic_surfaces_for_render_graph(input_critical);
    // Drain terminal PTY output after product surfaces refresh so Dawn fallback
    // console pixels remain a diagnostic overlay, not the product background.
    let terminal_surface_changed =
        terminal::surface_drain_and_render_budgeted(pointer_input_critical);
    let dirty_flag = *DIRTY.lock();
    let current_draws = DRAW_CALLS.load(AtomicOrdering::Relaxed);
    let current_presents = PRESENT_CALLS_TOTAL.load(AtomicOrdering::Relaxed);
    if dynamic_surface_refreshed
        && (current_draws < GUI_LOG_DENSE_MAX || current_draws.is_multiple_of(256))
    {
        crate::serial_println!(
            "[GUI][GPU] dynamic_surface_refreshed graph_run_id={} graph_state=0x{:x}",
            render_graph::last_plan().run_id,
            LAST_DYNAMIC_SURFACE_GRAPH_STATE.load(AtomicOrdering::Acquire)
        );
    }
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none()
        && (current_draws < GUI_LOG_DENSE_MAX
            || (current_draws.is_multiple_of(GUI_LOG_SPARSE_INTERVAL) && current_draws != 0))
    {
        crate::serial_println!(
            "[GUI] draw_enter dirty={} draws={} presents={}",
            dirty_flag,
            current_draws,
            current_presents
        );
    }
    // Dynamic demos are animation work; keep them quiet on the pointer-critical path.
    if !input_critical {
        tick_ext_demo();
    }
    let surf_needs_before_tick = surfv2::needs_continuous_draw();
    // Input-critical cursor frames must not pull SURF/Wayland progress work into
    // the pointer present path unless a real SURF damage backlog already exists.
    let surface_damage_drained = if input_critical && !surf_needs_before_tick {
        false
    } else {
        surfv2::tick()
    };
    // Cursor move needs damage to avoid full present.
    if !cursor_damage_tracked {
        cursor_damage_pre_empty = DAMAGE.lock().is_empty();
        cursor_damage_added = track_cursor_damage();
    }
    let cursor_damage_only = cursor_damage_pre_empty && cursor_damage_added;
    if try_present_cursor_overlay_before_prelude(
        call_idx,
        draw_t0,
        input_critical,
        pointer_input_critical,
        terminal_surface_changed,
        dynamic_surface_refreshed,
        surface_damage_drained,
        surf_needs_before_tick,
        cursor_damage_only,
    ) {
        return;
    }
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none() {
        if call_idx <= GUI_LOG_DENSE_MAX {
            crate::serial_println!("[GUI] draw_all call idx={}", call_idx);
        } else if call_idx.is_multiple_of(GUI_LOG_SPARSE_INTERVAL) {
            crate::serial_println!(
                "[GUI] draw_all call idx={} dirty={} force_full_pending={}",
                call_idx,
                dirty_flag,
                *FORCE_FULL.lock()
            );
        }
    }
    let log_summary =
        (call_idx > GUI_LOG_DENSE_MAX && call_idx <= 32 && call_idx.is_multiple_of(4))
            || (call_idx > 32 && call_idx.is_multiple_of(GUI_LOG_SPARSE_INTERVAL));
    let mut have_damage = { !DAMAGE.lock().is_empty() };
    let mut force_full = { *FORCE_FULL.lock() };
    let force_present_once = FORCE_PRESENT_ONCE.swap(false, AtomicOrdering::AcqRel);
    let wins_len_snapshot = { WINS.lock().list.len() };
    let layout = desktop_layout();
    let gpu_cfg = pipeline::active_config();
    let scene3d_active = gpu_cfg.scene3d.is_active();
    let demo_active_early =
        ext_demo_heavy_draw_active(input_critical) || surfv2::os_demo_needs_initial_draw();
    let surf_needs_early = if surface_damage_drained || surf_needs_before_tick {
        true
    } else if input_critical {
        false
    } else {
        surfv2::needs_continuous_draw()
    };
    let dev_hud_active = (dev_hud_enabled() || phase_hud_enabled()) && !pointer_input_critical;
    let mut direct_scanout_changed = false;
    if !GPU_PIPELINE_CFG_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!(
            "[GUI][GPU] pipeline colorspace={} hdr={} effects={} scene3d={} native_ui={}",
            gpu_cfg.colorspace.as_str(),
            gpu_cfg.hdr.as_str(),
            gpu_cfg.effects.as_str(),
            gpu_cfg.scene3d.as_str(),
            gpu_cfg.native_ui as u8
        );
    }
    // SURF v2 / デモ / オーバーレイがなく、ダメージも無いなら早期リターンしてちらつきを防ぐ
    {
        let direct_changed =
            update_direct_scanout(demo_active_early, dev_hud_active, scene3d_active);
        if direct_changed {
            direct_scanout_changed = true;
            crate::ui::runtime::reset_frame_latency_window("direct_scanout_transition");
            crate::ui::runtime::reset_input_latency_window("direct_scanout_transition");
            force_full = true;
            *FORCE_FULL.lock() = true;
            *DIRTY.lock() = true;
        }
        // 初回描画や present 未実行状態ではスキップしない
        let present_done = present_count() > 0;
        if present_done
            && call_idx > 1
            && !force_full
            && !have_damage
            && !demo_active_early
            && !surf_needs_early
            && !scene3d_active
            && !force_present_once
            && !dirty_flag
        {
            *DIRTY.lock() = false;
            return;
        }
    }
    let direct_scanout = DIRECT_SCANOUT.load(AtomicOrdering::Acquire);
    let gpu_full_mode = renderer_mode_is_gpu_full();
    if gpu_full_mode && crate::drivers::virtio_gpu::is_healthy() && framebuffer::shadow_enabled() {
        framebuffer::shadow_set_enabled(false);
        if !GPU_FULL_SHADOW_FIX_LOGGED.swap(true, AtomicOrdering::AcqRel) {
            crate::serial_println!("[GUI][GPU] force shadow=off in gpu_full mode");
        }
    }
    let gpu_compose_candidate = gpu_full_mode
        && crate::drivers::virtio_gpu::is_active()
        && crate::drivers::virtio_gpu::is_healthy();
    let demote_gpu_full_force_full = gpu_full_mode
        && force_full
        && have_damage
        && present_count() > 0
        && !direct_scanout
        && !demo_active_early
        && !dev_hud_active
        && !scene3d_active;
    if demote_gpu_full_force_full {
        force_full = false;
        *FORCE_FULL.lock() = false;
        static GPU_FULL_FORCE_DEMOTE_LOGS: AtomicU32 = AtomicU32::new(0);
        let n = GPU_FULL_FORCE_DEMOTE_LOGS.fetch_add(1, AtomicOrdering::Relaxed);
        if n < 4 || n.is_power_of_two() {
            crate::serial_println!(
                "[GUI][GPU] demote_force_full_to_damage count={} dmg=1",
                n + 1
            );
        }
    }
    if (dirty_flag || force_present_once) && !have_damage && !force_full && !direct_scanout {
        damage_desktop_chrome();
        have_damage = !DAMAGE.lock().is_empty();
        static DIRTY_NO_DAMAGE_LOGS: AtomicU32 = AtomicU32::new(0);
        let n = DIRTY_NO_DAMAGE_LOGS.fetch_add(1, AtomicOrdering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[GUI][damage] dirty_without_rect normalized=desktop_chrome count={}",
                n + 1
            );
        }
    }
    let skip_window_redraw = direct_scanout || (!force_full && !have_damage);
    let t0 = rdtsc();
    let mut t_upload_done = 0u64;
    let mut t_present_done = 0u64;
    static mut REPAINT_BEGIN_COUNT: u32 = 0;
    unsafe {
        REPAINT_BEGIN_COUNT = REPAINT_BEGIN_COUNT.saturating_add(1);
        if REPAINT_BEGIN_COUNT <= 8 {
            crate::serial_println!(
                "[GUI] repaint_begin idx={} force_full={} dmg={}",
                REPAINT_BEGIN_COUNT,
                force_full,
                have_damage
            );
        }
    }
    // damageが多いときは全面再描画へフォールバック
    let mut force_full_present = false;
    if have_damage && !gpu_full_mode {
        let d = DAMAGE.lock();
        let full_rect_limit = if gpu_full_mode {
            FORCE_FULL_DAMAGE_RECTS_GPUFULL
        } else {
            FORCE_FULL_DAMAGE_RECTS_DEFAULT
        };
        if d.n >= full_rect_limit {
            force_full = true;
            force_full_present = true;
        }
        if !force_full {
            if let Some((w, h)) = framebuffer::fb_size() {
                let mut area: u128 = 0;
                for i in 0..d.n {
                    let r = d.rects[i];
                    if r.w > 0 && r.h > 0 {
                        area = area.saturating_add((r.w as u128).saturating_mul(r.h as u128));
                    }
                }
                let total = (w as u128).saturating_mul(h as u128);
                let full_area_pct = if gpu_full_mode {
                    FORCE_FULL_DAMAGE_AREA_PCT_GPUFULL
                } else {
                    FORCE_FULL_DAMAGE_AREA_PCT_DEFAULT
                };
                if total > 0 && area.saturating_mul(100) >= total.saturating_mul(full_area_pct) {
                    force_full = true;
                    force_full_present = true;
                }
            }
        }
        drop(d);
    }
    if call_idx <= 12 || log_summary {
        crate::serial_println!(
            "[GUI] repaint_flags call={} force_full={} damage={} wins={}",
            call_idx,
            force_full,
            have_damage,
            wins_len_snapshot
        );
    }
    if try_present_cursor_overlay_only(
        call_idx,
        t0,
        cursor_damage_only,
        input_critical,
        terminal_surface_changed,
        dynamic_surface_refreshed,
        surface_damage_drained,
        force_full,
        force_full_present,
        force_present_once,
        direct_scanout,
        demo_active_early,
        surf_needs_early,
        dev_hud_active,
    ) {
        return;
    }
    // Renderer and background
    if call_idx <= 8 {
        crate::serial_println!("[GUI] renderer_lock begin call={}", call_idx);
    }
    let mut rnd = RENDERER.lock();
    if call_idx <= 8 {
        crate::serial_println!("[GUI] renderer_lock ok call={}", call_idx);
    }
    if !direct_scanout {
        if call_idx <= 8 {
            crate::serial_println!("[GUI] repaint_enter call={}", call_idx);
        }
        // repaint_begin restores the pixels saved under the software cursor.
        // Composition writes the framebuffer without updating that save, so
        // the restored pixels can be stale (e.g. the black boot screen). Keep
        // the cursor box in this frame's damage so it is always recomposed
        // before repaint_end re-saves it and draws the pointer on top.
        // The independent GPU cursor has no saved software pixels. Joining
        // its box to a one-pixel Ink update can upload the entire display.
        if !framebuffer::dawn_cursor_plane()
            && let Some((x, y, w, h)) = framebuffer::cursor_bbox_px()
        {
            DAMAGE.lock().add_arranged(ClipRect { x, y, w, h });
        }
        framebuffer::repaint_begin();
        if call_idx <= 8 {
            crate::serial_println!("[GUI] repaint_begin_done call={}", call_idx);
        }
        if !skip_window_redraw && !gpu_compose_candidate {
            if call_idx <= 8 {
                crate::serial_println!("[GUI] bg_begin call={}", call_idx);
            }
            let soul_on = *SOUL_ENABLED.lock();
            let soul_decorative_damage_suppressed = soul_on
                && pointer_input_critical
                && cursor_damage_only
                && have_damage
                && !force_full;
            if let Some(layout) = layout {
                if force_full {
                    if soul_on {
                        soul::draw_background(&mut *rnd);
                    } else {
                        draw_desktop_background_full(layout);
                    }
                } else if have_damage {
                    // Avoid background clears when SURFv2 is active to reduce visible flicker.
                    if !surfv2::is_active() {
                        let dmg = DAMAGE.lock();
                        if soul_on && !soul_decorative_damage_suppressed {
                            soul::draw_background_damage(&mut *rnd, &dmg.rects[..dmg.n]);
                        } else {
                            draw_desktop_background_damage(layout, &dmg);
                        }
                        drop(dmg);
                    }
                } else if soul_on {
                    soul::draw_background(&mut *rnd);
                }
            } else {
                if force_full {
                    if let Some((w, h)) = framebuffer::fb_size() {
                        framebuffer::fill_rect_bg(0, 0, w as i32, h as i32);
                    }
                } else if have_damage {
                    if !surfv2::is_active() {
                        if soul_on && !soul_decorative_damage_suppressed {
                            let dmg = DAMAGE.lock();
                            soul::draw_background_damage(&mut *rnd, &dmg.rects[..dmg.n]);
                            drop(dmg);
                        } else {
                            let dmg = DAMAGE.lock();
                            for i in 0..dmg.n {
                                let r = dmg.rects[i];
                                framebuffer::fill_rect_bg(r.x, r.y, r.w, r.h);
                            }
                            drop(dmg);
                        }
                    }
                } else if soul_on {
                    soul::draw_background(&mut *rnd);
                }
            }
            if call_idx <= 8 {
                crate::serial_println!("[GUI] bg_done call={}", call_idx);
            }
        }
    }

    // 1) オクルージョン設定（全体）
    let resize_preview = *RESIZE_PREVIEW.lock();
    let wins = WINS.lock();
    let palette_open = crate::ui::shell_palette::hides_windows();
    let crossing = !direct_scanout && !skip_window_redraw && window::shell_crossing_space();
    let (departing, held_focus) = if !palette_open && crossing {
        departing_windows(&wins.list)
    } else {
        (alloc::vec::Vec::new(), None)
    };
    let leaving = if palette_open || crossing {
        alloc::vec::Vec::new()
    } else {
        leaving_windows(&wins.list)
    };
    let visible_windows = || {
        wins.list.iter().filter_map(|w| {
            if w.visible_in_workspace(palette_open) {
                Some(w)
            } else {
                departing.iter().chain(&leaving).find(|paint| paint.id == w.id)
            }
        })
    };
    let first_win = visible_windows().next().map(|w| (w.id, w.rect));
    let mut upload_layers: [UploadLayer; MAX_UPLOAD_LAYERS] =
        [UploadLayer::default(); MAX_UPLOAD_LAYERS];
    let mut upload_len = 0usize;
    let mut compose_layers: [gpu_composite::CompositeLayer; MAX_COMPOSE_LAYERS] =
        [gpu_composite::CompositeLayer::default(); MAX_COMPOSE_LAYERS];
    let mut compose_len = 0usize;
    let mut gsp_items: [GspRenderItem; MAX_GSP_ITEMS] = [GSP_ITEM_ZERO; MAX_GSP_ITEMS];
    let mut gsp_len = 0usize;
    let gsp_enabled = crate::drivers::virtio_gpu::is_active();
    let using_gpu_renderer = matches!(&*rnd, ActiveRenderer::VirtioGpu(_));
    let gpu_compose_enabled = gpu_compose_candidate && !direct_scanout;
    // 非 direct-scanout 時の mirror upload は既定無効。CPU 合成フレームの重複転送を避ける。
    const LEGACY_UPLOAD_ENABLED: bool = option_env!("KAGIROI_UI_UPLOAD_MIRROR").is_some();
    let upload_enabled = crate::drivers::virtio_gpu::is_active()
        && crate::drivers::virtio_gpu::is_healthy()
        && (using_gpu_renderer || direct_scanout)
        && (direct_scanout || LEGACY_UPLOAD_ENABLED)
        && !gpu_compose_enabled;
    if gpu_compose_enabled && !GPU_COMPOSE_CFG_LOGGED.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!(
            "[GUI][GPU] compose_path=on mode=gpu_full direct_scanout={} upload={}",
            direct_scanout as u8,
            upload_enabled as u8
        );
    }
    let mut dmg_rects: [ClipRect; 16] = [ClipRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    }; 16];
    let mut dmg_len = 0usize;
    // Where what is shown changed, not only where something moved: what a
    // window's retained tile is drawn again for.
    let mut content_rects = dmg_rects;
    let mut content_len = 0usize;
    if have_damage {
        let dmg = DAMAGE.lock();
        dmg_len = dmg.n.min(dmg_rects.len());
        dmg_rects[..dmg_len].copy_from_slice(&dmg.rects[..dmg_len]);
        content_len = dmg.content_n.min(content_rects.len());
        content_rects[..content_len].copy_from_slice(&dmg.content[..content_len]);
    }
    if direct_scanout || !gpu_compose_enabled {
        scene_staged(false);
        crate::drivers::virtio_gpu::set_dawn_ink(None);
        crate::ui::terminal::cells_submitted(false);
        let restored = visible_windows().any(window::restore_spatial_pixels);
        if restore_cpu_cells(visible_windows()) || restored || crossing {
            force_full = true;
            force_full_present = true;
            dmg_len = 0;
        }
    }
    let upload_full = force_full || force_full_present;
    let (fbw_u, fbh_u) = framebuffer::fb_size().unwrap_or((0, 0));
    let fbw = fbw_u as i32;
    let fbh = fbh_u as i32;
    let reserved_y = if framebuffer::text_console_enabled() {
        fbh.saturating_sub(framebuffer::text_cell_px_h())
    } else {
        fbh
    };
    let effect_inflate_px = pipeline::effect_inflate_px(gpu_cfg.effects);
    if effect_inflate_px > 0 && dmg_len > 0 {
        for rect in dmg_rects.iter_mut().take(dmg_len) {
            *rect = inflate_clip_rect(*rect, effect_inflate_px, fbw, reserved_y);
        }
    }
    // Frames are drawn per rectangle after all of them were composed: where
    // two overlapped, a window's shadow would darken twice.
    merge_overlapping_damage(&mut dmg_rects, &mut dmg_len);
    let focused = held_focus.or(*FOCUSED.lock());
    // A window's layer is its place in the order the windows lie in, which
    // is the order they take the pointer in.
    let top = visible_windows().count().saturating_sub(1) as i32;
    let focus_at = visible_windows()
        .position(|w| focused == Some(w.id))
        .map_or(top, |at| at as i32);
    let mut projected_windows: [ProjectedWindow; MAX_PROJECTED_WINS] =
        [PROJECTED_WINDOW_ZERO; MAX_PROJECTED_WINS];
    let mut projected_len = 0usize;
    for (at, w) in visible_windows().enumerate() {
        if projected_len >= projected_windows.len() {
            continue;
        }
        let depth_rank = top - at as i32;
        let focus_delta = at as i32 - focus_at;
        // A window being resized is drawn at the frame the drag shows.
        let rect = match resize_preview {
            Some((id, preview)) if id == w.id => preview,
            _ => w.shown_rect(),
        };
        // A dialog lies above the window it belongs to, also while that one
        // has the keyboard.
        let in_front =
            focused.is_some_and(|f| f == w.id || lies_over(&wins.list, w.id, f));
        let projected = scene3d::project_window_rect(
            rect,
            depth_rank,
            focus_delta,
            in_front,
            window_is_initial_dawn_workspace(w),
            fbw,
            reserved_y,
            gpu_cfg.scene3d,
        );
        projected_windows[projected_len] = ProjectedWindow {
            id: w.id,
            rect: projected.rect,
            // A popup lies above every window, the focused one too, and one
            // that goes into the dock above those that stay.
            layer_z: if w.is_popup() {
                projected.layer_z.saturating_add(POPUP_LAYER)
            } else if leaving.iter().any(|own| own.id == w.id) {
                projected.layer_z.saturating_add(LEAVING_LAYER)
            } else {
                projected.layer_z
            },
        };
        projected_len += 1;
    }
    let direct_target_id = if direct_scanout {
        DIRECT_SCANOUT_WIN.load(AtomicOrdering::Acquire)
    } else {
        0
    };
    let corner_radius =
        if !direct_scanout && visible_windows().any(window_is_initial_dawn_workspace) {
            window::shell_shown_layout().map_or(0, |layout| i32::from(layout.theme.radius).min(24))
        } else {
            0
        };
    for w in visible_windows() {
        let projected = find_projected_window(w.id, &projected_windows, projected_len).unwrap_or(
            ProjectedWindow {
                id: w.id,
                rect: w.rect,
                layer_z: if w.z < 0 { 0 } else { w.z as u32 },
            },
        );
        let Some((ptr, stride, sw, sh)) = window_surface_ptr(w) else {
            continue;
        };
        let mut client = w.client_rect_for(projected.rect);
        let radius = corner_radius.min(client.w / 2).min(client.h / 2);
        let rounding =
            (!w.has_server_chrome() && !window_is_initial_dawn_workspace(w) && radius >= 2)
                .then_some(gpu_composite::RoundedClip {
                    bounds: ClipRect {
                        x: client.x,
                        y: client.y,
                        w: client.w,
                        h: client.h,
                    },
                    radius,
                });
        let direct_target = direct_scanout && w.id == direct_target_id;
        if direct_target {
            // Direct scanout uses surface-space coords; keep origin but expand to full surface size.
            client.w = sw as i32;
            client.h = sh as i32;
        } else {
            let Some(clipped) = clip_client_rect(client, reserved_y, fbw, fbh) else {
                continue;
            };
            // The margin a client draws its shadow in may begin left of the
            // screen or above it. Its layer keeps that origin and is cut
            // where it is drawn, or its pixels would start at the wrong one.
            if w.has_server_chrome() || window_is_initial_dawn_workspace(w) {
                client = clipped;
            }
        }
        // A client buffer smaller than the window leaves part of the client
        // area uncovered; back it with the window's own opaque surface so the
        // desktop never shows through an app window. Same z and pushed first,
        // so the stable layer sort keeps it underneath.
        if w.ext.is_some()
            && w.surf_w > 0
            && !direct_target
            && (client.w > sw as i32 || client.h > sh as i32)
        {
            if let Some(bg) = window::surf_slice(w.surf_off, w.surf_w, w.surf_h) {
                let bw = client.w.min(w.surf_w);
                let bh = client.h.min(w.surf_h);
                if bw > 0 && bh > 0 && compose_len < compose_layers.len() {
                    compose_layers[compose_len] = gpu_composite::CompositeLayer {
                        win_id: w.id,
                        ptr: bg.as_ptr(),
                        stride_px: w.surf_w as usize,
                        src_w: w.surf_w as usize,
                        src_h: w.surf_h as usize,
                        dst_x: client.x,
                        dst_y: client.y,
                        dst_w: bw,
                        dst_h: bh,
                        z: projected.layer_z,
                        alpha_mode: GspAlphaMode::None as u32,
                        opacity_u8: 255,
                        rounding,
                    };
                    compose_len += 1;
                }
            }
        }
        let max_w = core::cmp::min(client.w, sw as i32);
        let max_h = core::cmp::min(client.h, sh as i32);
        client.w = max_w.max(0);
        client.h = max_h.max(0);
        if client.w <= 0 || client.h <= 0 {
            continue;
        }
        let is_focused = focused == Some(w.id);
        // XRGB client buffers carry padding in the alpha byte; blending them
        // would make every unfocused client window invisible. DisplayOS's own
        // opaque pool surfaces are written with A=0xFF, so blending them only
        // burns CPU (a full-screen Dawn behind a focused app would drop the
        // compositor to a per-pixel blend every frame).
        let source_opaque = match w.ext {
            Some(ext) => ext.opaque,
            None => {
                !surfv2::is_active_for(w.id)
                    && w.owned_alpha == crate::ui::window::owned_alpha::OwnedSurfaceAlpha::Opaque
            }
        };
        let alpha_mode = if let Some(ext) = w.ext.filter(|_| !surfv2::is_active_for(w.id)) {
            crate::ui::window::owned_alpha::OwnedSurfaceAlpha::of_client_buffer(ext.opaque)
                .composition() as u32
        } else if w.ext.is_none()
            && !surfv2::is_active_for(w.id)
            && w.owned_alpha == crate::ui::window::owned_alpha::OwnedSurfaceAlpha::Premultiplied
        {
            w.owned_alpha.composition() as u32
        } else if is_focused || source_opaque {
            GspAlphaMode::None as u32
        } else {
            GspAlphaMode::Straight as u32
        };
        if gsp_len < gsp_items.len() {
            let shown = clip_client_rect(client, reserved_y, fbw, fbh).unwrap_or(client);
            gsp_items[gsp_len] = GspRenderItem {
                surface_id: w.id as u64,
                buffer_id: w.id as u64,
                dst_x: shown.x,
                dst_y: shown.y,
                dst_w: shown.w as u32,
                dst_h: shown.h as u32,
                z: projected.layer_z,
                transform: GspTransform::Identity as u32,
                alpha_mode,
                reserved0: 0,
            };
            gsp_len += 1;
        }
        if compose_len < compose_layers.len() {
            compose_layers[compose_len] = gpu_composite::CompositeLayer {
                win_id: w.id,
                ptr,
                stride_px: stride,
                src_w: sw,
                src_h: sh,
                dst_x: client.x,
                dst_y: client.y,
                dst_w: client.w,
                dst_h: client.h,
                z: projected.layer_z,
                alpha_mode,
                opacity_u8: 255,
                rounding,
            };
            compose_len += 1;
        }
        if !upload_enabled || upload_len >= upload_layers.len() {
            continue;
        }
        let mut layer = UploadLayer {
            win_id: w.id,
            ptr,
            stride_px: stride,
            w: sw,
            h: sh,
            rects: [ClipRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            }; MAX_UPLOAD_RECTS],
            rects_len: 0,
        };
        let allow_full_upload = upload_full && (!direct_target || direct_scanout_changed);
        if allow_full_upload {
            layer.rects[0] = ClipRect {
                x: 0,
                y: 0,
                w: client.w,
                h: client.h,
            };
            layer.rects_len = 1;
        } else if !direct_target || surface_damage_drained || have_damage {
            let client_clip = ClipRect {
                x: client.x,
                y: client.y,
                w: client.w,
                h: client.h,
            };
            for &dmg_rect in dmg_rects.iter().take(dmg_len) {
                if let Some(inter) = intersect_clip(dmg_rect, client_clip) {
                    if layer.rects_len < layer.rects.len() {
                        layer.rects[layer.rects_len] = ClipRect {
                            x: inter.x - client.x,
                            y: inter.y - client.y,
                            w: inter.w,
                            h: inter.h,
                        };
                        layer.rects_len += 1;
                    } else if direct_target {
                        merge_damage_rects(
                            &mut layer.rects,
                            &mut layer.rects_len,
                            MAX_UPLOAD_RECTS.saturating_sub(1),
                        );
                        if layer.rects_len < layer.rects.len() {
                            layer.rects[layer.rects_len] = ClipRect {
                                x: inter.x - client.x,
                                y: inter.y - client.y,
                                w: inter.w,
                                h: inter.h,
                            };
                            layer.rects_len += 1;
                        }
                    } else {
                        layer.rects[0] = ClipRect {
                            x: 0,
                            y: 0,
                            w: client.w,
                            h: client.h,
                        };
                        layer.rects_len = 1;
                        break;
                    }
                }
            }
        }
        if direct_target
            && layer.rects_len == 0
            && (force_full || force_full_present)
            && direct_scanout_changed
        {
            layer.rects[0] = ClipRect {
                x: 0,
                y: 0,
                w: client.w,
                h: client.h,
            };
            layer.rects_len = 1;
        }
        if layer.rects_len > 0 {
            upload_layers[upload_len] = layer;
            upload_len += 1;
        }
    }
    let graph_plan = render_graph::compose_plan(
        &gsp_items[..gsp_len],
        &dmg_rects[..dmg_len],
        direct_scanout,
        force_full || force_full_present,
        render_graph::RenderGraphPipeline {
            pass_mask: pipeline::pass_mask(
                gpu_cfg,
                direct_scanout,
                force_full || force_full_present,
            ),
            colorspace: gpu_cfg.colorspace.to_gsp(),
            hdr_eotf: gpu_cfg.hdr.to_gsp(),
            effect_mode: gpu_cfg.effects as u32,
            scene3d_mode: gpu_cfg.scene3d as u32,
            native_ui: gpu_cfg.native_ui,
        },
    );
    render_graph::publish_plan(&graph_plan);

    // The carry pieces the scene shows as quads; the rest are drawn here.
    let mut carry_staged = 0u16;
    let mut retained_clients = false;
    if !direct_scanout {
        if gpu_compose_enabled {
            if !skip_window_redraw {
                let scene_enabled=stage_window_scene(visible_windows(), &projected_windows[..projected_len],
                    &compose_layers[..compose_len], &content_rects[..content_len], force_full || force_full_present || dmg_len==0, focused,reserved_y);
                let restored = (!scene_enabled || !crate::drivers::virtio_gpu::can_retain_dawn_ink())
                    && visible_windows().any(window::restore_spatial_pixels);
                if restored {
                    crate::drivers::virtio_gpu::set_dawn_ink(None);
                }
                let restored_cells = restore_cpu_cells(visible_windows());
                if restored_cells || restored || (!scene_enabled && crossing) {
                    force_full = true;
                    force_full_present = true;
                    dmg_len = 0;
                    if scene_enabled && restored_cells {
                        // A dedicated terminal window may already have copied
                        // its old client rows into a retained app texture.
                        stage_window_scene(visible_windows(), &projected_windows[..projected_len],
                            &compose_layers[..compose_len], &[], true, focused,reserved_y);
                    }
                }
                let previous_scene = SCENE_STAGED.load(AtomicOrdering::Acquire);
                if scene_enabled && !previous_scene {
                    // A software frame can leave clients in the desktop
                    // layer. Restore the whole background once before a
                    // later move can reuse it at the old window position.
                    force_full_present = true;
                }
                // The moved client is wholly in the atlas on both frames.
                // Its old and new positions are drawn by the GPU. Keep
                // independent desktop damage, even if it was inside the
                // old footprint. CPU fallback still sees the full union.
                retained_clients = scene_enabled && previous_scene
                    && framebuffer::dawn_cursor_plane() && !crossing && !force_full
                    && !force_full_present && !retrying_shell
                    && !framebuffer::text_console_enabled()
                    && dmg_len > 0 && DAMAGE.lock().client_moved();
                if retained_clients {
                    let damage = DAMAGE.lock();
                    let desktop = damage.for_desktop(true);
                    dmg_len = desktop.len().min(dmg_rects.len());
                    dmg_rects[..dmg_len].copy_from_slice(&desktop[..dmg_len]);
                    drop(damage);
                    if effect_inflate_px > 0 {
                        for rect in &mut dmg_rects[..dmg_len] {
                            *rect = inflate_clip_rect(*rect, effect_inflate_px, fbw, reserved_y);
                        }
                    }
                }
                scene_staged(scene_enabled);
                if scene_enabled {
                    carry_staged = CARRY_IN_SCENE.load(AtomicOrdering::Acquire);
                }
                damage_for_carry(
                    carry_staged,
                    force_full || force_full_present || dmg_len == 0,
                    &mut dmg_rects,
                    &mut dmg_len,
                );
                let gpu_windows=scene_enabled && (crate::drivers::virtio_gpu::dawn_ink_active() || crate::ui::terminal::cells_active() || crate::drivers::virtio_gpu::dawn_boot_active() || visible_windows().any(|w|!window_is_initial_dawn_workspace(w)));
                if framebuffer::dawn_cursor_plane() && !gpu_windows {
                    // The new software cursor can be outside the old damage.
                    force_full_present = true;
                }
                framebuffer::use_dawn_cursor_plane(gpu_windows);
                if scene_enabled {
                    let mut kept=0;
                    for i in 0..compose_len {
                        if visible_windows().any(|w|w.id==compose_layers[i].win_id && window_is_initial_dawn_workspace(w)) {
                            compose_layers[kept]=compose_layers[i]; kept+=1;
                        }
                    }
                    compose_len=kept;
                }
                let mut occlusion: [ClipRect; 16] = [ClipRect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                }; 16];
                let mut occ_len = 0usize;
                for layer in compose_layers.iter().take(compose_len) {
                    if layer.dst_w <= 0 || layer.dst_h <= 0 {
                        continue;
                    }
                    if occ_len < occlusion.len() {
                        let Some(solid) = layer.opaque_bounds(ClipRect {
                            x: layer.dst_x,
                            y: layer.dst_y,
                            w: layer.dst_w,
                            h: layer.dst_h,
                        }) else {
                            continue;
                        };
                        occlusion[occ_len] = solid;
                        occ_len += 1;
                    }
                }
                if framebuffer::text_console_enabled() {
                    framebuffer::set_text_occlusion(if scene_enabled {&[]}else{&occlusion[..occ_len]});
                    redraw_text_console_damage(
                        force_full || force_full_present,
                        &dmg_rects[..dmg_len],
                        dmg_len,
                        reserved_y,
                        fbh,
                    );
                } else {
                    framebuffer::set_text_occlusion(&[]);
                }
                if call_idx <= 8 {
                    crate::serial_println!("[GUI][GPU] compose_begin call={}", call_idx);
                }
                // gpu_full 合成では client 面は compose_layers で描画する。
                // 枠/タイトル/シャドウ/ボタンは chrome 専用描画で前景合成する。
                // The frames in the order of their layers, lowest first, as
                // `compose_layers` orders the clients. A frame is drawn only
                // where no framed window on a higher layer lies: drawn after
                // the clients, it would otherwise show through the windows
                // above. A client that draws its own frame cannot cut it so
                // (its buffer may be clear in places), so the windows are
                // drawn in bands (`gpu_composite::window_bands`): such a
                // client over a framed window is composed only after the
                // frames beneath it are drawn.
                let mut frames: [Option<(&Window, window::Rect, u32)>; MAX_WINDOW_FRAMES] =
                    [None; MAX_WINDOW_FRAMES];
                let mut frame_len = 0usize;
                for w in visible_windows() {
                    if scene_enabled || window_is_initial_dawn_workspace(w) || frame_len == frames.len() {
                        continue;
                    }
                    let projected = find_projected_window(w.id, &projected_windows, projected_len)
                        .unwrap_or(ProjectedWindow {
                            id: w.id,
                            rect: w.rect,
                            layer_z: if w.z < 0 { 0 } else { w.z as u32 },
                        });
                    let mut at = frame_len;
                    while at > 0 && frames[at - 1].is_some_and(|(_, _, z)| z > projected.layer_z) {
                        frames[at] = frames[at - 1];
                        at -= 1;
                    }
                    frames[at] = Some((w, projected.rect, projected.layer_z));
                    frame_len += 1;
                }
                let mut band_kinds = [(0u32, false); MAX_WINDOW_FRAMES];
                for (kind, (w, _, z)) in band_kinds.iter_mut().zip(frames.iter().flatten()) {
                    *kind = (*z, w.has_server_chrome());
                }
                let mut band_starts = [0usize; MAX_WINDOW_FRAMES];
                let band_cuts =
                    gpu_composite::window_bands(&band_kinds[..frame_len], &mut band_starts);
                let draw_frames = |damage: Option<ClipRect>, band: core::ops::Range<usize>| {
                    for (at, frame) in frames.iter().take(band.end).enumerate().skip(band.start) {
                        let Some((w, rect, _)) = *frame else {
                            continue;
                        };
                        let clip = match damage {
                            Some(r) if !damage_hits_window_chrome(w, rect, r) => continue,
                            Some(r) => window::Rect {
                                x: r.x,
                                y: r.y,
                                w: r.w,
                                h: r.h,
                            },
                            None => window::window_chrome_whole_clip(rect),
                        };
                        // Only a window with a frame of its own is known to
                        // fill its rectangle: a client that draws its own
                        // may leave a margin of it clear.
                        let mut above = [rect; MAX_WINDOW_FRAMES];
                        let mut above_len = 0usize;
                        for (upper, upper_rect, _) in frames[at + 1..frame_len].iter().flatten() {
                            if upper.has_server_chrome() {
                                above[above_len] = *upper_rect;
                                above_len += 1;
                            }
                        }
                        let is_focused = focused == Some(w.id);
                        let mut parts = [clip; scene3d::UNCOVERED_MAX];
                        match scene3d::uncovered(clip, &above[..above_len], &mut parts) {
                            Some(len) => {
                                for part in parts.iter().take(len) {
                                    window::draw_window_chrome_with_rect_focus_clip(
                                        w,
                                        rect,
                                        is_focused,
                                        *part,
                                    );
                                }
                            }
                            // Too many pieces to cut it: the whole clip.
                            None => window::draw_window_chrome_with_rect_focus_clip(
                                w,
                                rect,
                                is_focused,
                                clip,
                            ),
                        }
                    }
                };
                let mut stats = gpu_composite::CompositeStats::default();
                let partial = !force_full && !force_full_present && dmg_len > 0;
                for band in 0..=band_cuts {
                    let start = if band == 0 { 0 } else { band_starts[band - 1] };
                    let end = if band == band_cuts { frame_len } else { band_starts[band] };
                    let z_of = |at: usize| frames[at].map_or(0, |(_, _, z)| z);
                    let part = gpu_composite::compose_layer_band(
                        &compose_layers[..compose_len],
                        &dmg_rects[..dmg_len],
                        force_full || force_full_present || dmg_len == 0,
                        reserved_y,
                        if band == 0 { 0 } else { z_of(start) },
                        (band < band_cuts).then(|| z_of(end)),
                    );
                    stats.layers = stats.layers.max(part.layers);
                    stats.blits += part.blits;
                    stats.opaque_blits += part.opaque_blits;
                    stats.pixels += part.pixels;
                    stats.culled_pixels += part.culled_pixels;
                    // Composite and chrome must repaint precisely the same pixels,
                    // including any expansion for desktop effects.
                    if scene_enabled {
                    } else if partial {
                        for &r in &dmg_rects[..dmg_len] {
                            draw_frames(Some(r), start..end);
                        }
                    } else {
                        draw_frames(None, start..end);
                    }
                }
                if call_idx <= 8 || log_summary {
                    crate::serial_println!(
                        "[GUI][GPU] compose_done layers={} blits={} opaque_blits={} pixels={} culled={}",
                        stats.layers,
                        stats.blits,
                        stats.opaque_blits,
                        stats.pixels,
                        stats.culled_pixels
                    );
                }
                // The rounded corners once more, as the windows lie. Composed
                // above, every client lay there at once and the frames under a
                // window were cut away, so outside a corner's arc neither shows
                // what is beneath it. Within each corner square the desktop and
                // then every window, lowest first, are drawn whole: each reads
                // what it covers before it is drawn and shows that outside its
                // own arcs.
                let dawn = visible_windows().find(|w| window_is_initial_dawn_workspace(w)).map(|w| {
                    let rect = find_projected_window(w.id, &projected_windows, projected_len)
                        .map_or(w.rect, |p| p.rect);
                    (w, rect)
                });
                let draw_corners = |damage: ClipRect| {
                    for (w, rect, _) in frames.iter().take(frame_len).flatten() {
                        if !w.has_server_chrome() {
                            // The compositor rounded this client itself.
                            continue;
                        }
                        for square in window::window_corner_squares(*rect) {
                            let square = ClipRect { x: square.x, y: square.y, w: square.w, h: square.h };
                            let Some(s) = intersect_clip(square, damage) else {
                                continue;
                            };
                            let s = window::Rect { x: s.x, y: s.y, w: s.w, h: s.h };
                            if let Some((d, drect)) = dawn {
                                if let Some(c) = window_client_clip(d, drect, s) {
                                    window::draw_window_solid_with_rect_focus_clip(d, drect, focused == Some(d.id), c);
                                }
                            }
                            for (lw, lrect, _) in frames.iter().take(frame_len).flatten() {
                                window::draw_window_solid_with_rect_focus_clip(lw, *lrect, focused == Some(lw.id), s);
                            }
                        }
                    }
                };
                if scene_enabled {
                } else if partial {
                    for &r in &dmg_rects[..dmg_len] {
                        draw_corners(r);
                    }
                } else {
                    draw_corners(ClipRect { x: 0, y: 0, w: fbw, h: reserved_y });
                }
                if let Some(layout) = layout {
                    let desktop_dirty = force_full
                        || force_full_present
                        || !have_damage
                        || desktop_chrome_needs_redraw(layout, &dmg_rects[..dmg_len], dmg_len);
                    if desktop_dirty {
                        draw_desktop_chrome(layout);
                        draw_side_panel_widgets(layout);
                    }
                    if scene3d_active
                        && gpu_cfg.native_ui
                        && (desktop_dirty
                            || damage_hits_rect(
                                scene3d_native_panel_rect(layout),
                                &dmg_rects[..dmg_len],
                                dmg_len,
                            ))
                    {
                        draw_scene3d_native_panel(
                            layout,
                            gpu_cfg.scene3d.as_str(),
                            gpu_cfg.colorspace.as_str(),
                            gpu_cfg.hdr.as_str(),
                        );
                    }
                }
            } else {
                framebuffer::set_text_occlusion(&[]);
            }
        } else {
            if !skip_window_redraw {
                damage_for_carry(
                    0,
                    force_full || force_full_present || dmg_len == 0,
                    &mut dmg_rects,
                    &mut dmg_len,
                );
                let mut rects: [ClipRect; 16] = [ClipRect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                }; 16];
                let mut n = 0usize;
                for w in visible_windows() {
                    let projected = find_projected_window(w.id, &projected_windows, projected_len)
                        .unwrap_or(ProjectedWindow {
                            id: w.id,
                            rect: w.rect,
                            layer_z: if w.z < 0 { 0 } else { w.z as u32 },
                        });
                    let r = ClipRect {
                        x: projected.rect.x,
                        y: projected.rect.y,
                        w: projected.rect.w,
                        h: projected.rect.h,
                    };
                    if r.w <= 0 || r.h <= 0 {
                        continue;
                    }
                    if n < rects.len() {
                        rects[n] = r;
                        n += 1;
                    }
                }
                if framebuffer::text_console_enabled() {
                    framebuffer::set_text_occlusion(&rects[..n]);
                    if UI_DEBUG {
                        crate::serial_println!("[UIDBG] set_text_occlusion n={}", n);
                    }
                    redraw_text_console_damage(
                        force_full || force_full_present,
                        &dmg_rects[..dmg_len],
                        dmg_len,
                        reserved_y,
                        fbh,
                    );
                } else {
                    // テキストコンソール無効時はオクルージョン/再描画を抑止
                    framebuffer::set_text_occlusion(&[]);
                }
            } else {
                // オクルージョンをリセットしてテキストを維持
                framebuffer::set_text_occlusion(&[]);
            }

            // 3) ウィンドウ描画
            if !skip_window_redraw {
                if call_idx <= 8 {
                    crate::serial_println!("[GUI] wins_begin call={}", call_idx);
                }
                if have_damage && !force_full {
                    let dmg = DAMAGE.lock();
                    for i in 0..dmg.n {
                        let r = dmg.rects[i];
                        let clip = window::Rect {
                            x: r.x,
                            y: r.y,
                            w: r.w,
                            h: r.h,
                        };
                        for w in visible_windows() {
                            let projected =
                                find_projected_window(w.id, &projected_windows, projected_len)
                                    .unwrap_or(ProjectedWindow {
                                        id: w.id,
                                        rect: w.rect,
                                        layer_z: if w.z < 0 { 0 } else { w.z as u32 },
                                    });
                            // A window's shadow reaches past its rectangle.
                            if intersects(w.footprint_at(projected.rect), r) {
                                let is_focused = focused == Some(w.id);
                                if window_is_initial_dawn_workspace(w) {
                                    if let Some(client_clip) =
                                        window_client_clip(w, projected.rect, clip)
                                    {
                                        window::draw_window_solid_with_rect_focus_clip(
                                            w,
                                            projected.rect,
                                            is_focused,
                                            client_clip,
                                        );
                                    }
                                } else {
                                    window::draw_window_solid_with_rect_focus_clip(
                                        w,
                                        projected.rect,
                                        is_focused,
                                        clip,
                                    );
                                }
                            }
                        }
                    }
                } else {
                    for w in visible_windows() {
                        let projected =
                            find_projected_window(w.id, &projected_windows, projected_len)
                                .unwrap_or(ProjectedWindow {
                                    id: w.id,
                                    rect: w.rect,
                                    layer_z: if w.z < 0 { 0 } else { w.z as u32 },
                                });
                        let is_focused = focused == Some(w.id);
                        if window_is_initial_dawn_workspace(w) {
                            if let Some(client_clip) =
                                window_client_clip(w, projected.rect, projected.rect)
                            {
                                window::draw_window_solid_with_rect_focus_clip(
                                    w,
                                    projected.rect,
                                    is_focused,
                                    client_clip,
                                );
                            }
                        } else {
                            window::draw_window_solid_with_rect_focus(
                                w,
                                projected.rect,
                                is_focused,
                            );
                        }
                    }
                }
                if call_idx <= 8 {
                    crate::serial_println!("[GUI] wins_done call={}", call_idx);
                }
            }
            if let Some(layout) = layout {
                let desktop_dirty = force_full
                    || force_full_present
                    || !have_damage
                    || desktop_chrome_needs_redraw(layout, &dmg_rects[..dmg_len], dmg_len);
                if desktop_dirty {
                    draw_desktop_chrome(layout);
                    draw_side_panel_widgets(layout);
                }
                if scene3d_active
                    && gpu_cfg.native_ui
                    && (desktop_dirty
                        || damage_hits_rect(
                            scene3d_native_panel_rect(layout),
                            &dmg_rects[..dmg_len],
                            dmg_len,
                        ))
                {
                    draw_scene3d_native_panel(
                        layout,
                        gpu_cfg.scene3d.as_str(),
                        gpu_cfg.colorspace.as_str(),
                        gpu_cfg.hdr.as_str(),
                    );
                }
            }
        }

        if !skip_window_redraw {
            let full = force_full || force_full_present || dmg_len == 0;
            let px = if full {
                (fbw.max(0) as u64) * (reserved_y.max(0) as u64)
            } else {
                dmg_rects[..dmg_len]
                    .iter()
                    .map(|r| (r.w.max(0) as u64) * (r.h.max(0) as u64))
                    .sum()
            };
            note_composed(px, full);
        }
        if crossing && let Some(shell) = visible_windows().find(|w| window_is_initial_dawn_workspace(w)) {
            let rect=find_projected_window(shell.id, &projected_windows, projected_len)
                .map_or(shell.rect, |p|p.rect);
            window::paint_spatial_passage(shell, shell.client_rect_for(rect), [fbw, reserved_y]);
        }
        // What the pointer carries over the shell lies over the windows,
        // drawn where this frame drew them: blended once per frame.
        if !skip_window_redraw {
            draw_carry_pieces(
                &dmg_rects[..dmg_len],
                force_full || force_full_present || dmg_len == 0,
                carry_staged,
                ClipRect {
                    x: 0,
                    y: 0,
                    w: fbw,
                    h: reserved_y,
                },
            );
        }

        // デバッグ: 左上に色付き矩形をトグル描画して、実際に再描画が走っているか視覚確認
        if UI_HEARTBEAT_DEBUG {
            let color = if (call_idx & 1) == 0 {
                [220, 40, 40]
            } else {
                [40, 220, 80]
            };
            framebuffer::fill_rect_rgb(4, 4, 18, 18, color);
            if call_idx <= 4 {
                if let Some(px) = framebuffer::debug_sample_xy(4, 4) {
                    crate::serial_println!(
                        "[GUI] hb_rect call={} sample_top_left=0x{:08x} color_sel={}",
                        call_idx,
                        px,
                        if (call_idx & 1) == 0 { 0 } else { 1 }
                    );
                }
            }
        }
        // 入力中のカーソル専用フレームでは、通常HUD/診断overlayの再描画を遅延する。
        let hud_redraw_allowed = !crate::ui::dawn::dawn_runtime_input_critical_background_active()
            || force_full
            || force_full_present
            || ext_demo_heavy_draw_active(input_critical)
            || surfv2::os_demo_needs_initial_draw()
            || surfv2::needs_continuous_draw()
            || dev_hud_enabled()
            || phase_hud_enabled();
        // 最前面要素は present 前に描画して GPU へ確実に転送する
        if !direct_scanout && hud_redraw_allowed {
            draw_diag_overlay();
            framebuffer::hud_render();
        }
        framebuffer::repaint_end();
    } else if framebuffer::text_console_enabled() {
        framebuffer::set_text_occlusion(&[]);
    }
    // 終了: オーバーレイ継続中はDIRTYを維持して次フレームも再描画
    // 外部デモ稼働時は継続して再描画してアニメを確実に進める
    let demo_active = ext_demo_heavy_draw_active(input_critical);
    let surf_needs = surfv2::needs_continuous_draw();

    draw_stage_log(call_idx, "upload_begin");
    let mut upload_any = false;
    let mut upload_failed = false;
    let tsc_hz = framebuffer::hud_tsc_hz();
    let upload_deadline_tsc = if tsc_hz > 0 {
        let budget = tsc_hz
            .saturating_mul(UPLOAD_FRAME_BUDGET_MS)
            .saturating_div(1000);
        rdtsc().saturating_add(budget.max(1))
    } else {
        0
    };
    let upload_deadline_ms = orchestrator::monotonic_ms().saturating_add(UPLOAD_FRAME_BUDGET_MS);
    if upload_len > 0 {
        let direct_target = if direct_scanout {
            DIRECT_SCANOUT_WIN.load(AtomicOrdering::Acquire)
        } else {
            0
        };
        for &layer in upload_layers.iter().take(upload_len) {
            if layer.rects_len == 0 {
                continue;
            }
            // UploadLayer is a legacy Copy raw-pointer view and does not own a
            // mapping generation, so pixel-derived digest publication is
            // fail-closed until SurfV2 exposes a non-Copy owner-issued read
            // guard. Do not recreate a caller-attested/raw-pointer digest path.
            if !upload_enabled {
                continue;
            }
            let over_budget = if tsc_hz > 0 {
                rdtsc() > upload_deadline_tsc
            } else {
                orchestrator::monotonic_ms() > upload_deadline_ms
            };
            if over_budget {
                upload_failed = true;
                crate::serial_println!(
                    "[GUI][GPU] surf_upload budget exceeded ms={}",
                    UPLOAD_FRAME_BUDGET_MS
                );
                break;
            }
            if direct_scanout && layer.win_id != direct_target {
                continue;
            }
            upload_any = true;
            let ok = crate::drivers::virtio_gpu::upload_surface_damage(
                layer.win_id,
                layer.ptr,
                layer.stride_px,
                layer.w,
                layer.h,
                &layer.rects[..layer.rects_len],
            );
            if !ok {
                upload_failed = true;
                break;
            }
        }
    }
    if upload_failed {
        fallback_renderer_locked(&mut rnd, "surf_upload_failed");
    }
    draw_stage_log(call_idx, "upload_done");
    t_upload_done = rdtsc();

    // GPU backend present (damage-driven). Keep software path as no-op.
    if cfg!(feature = "mac-graphics-workload") {
        // Owned backing/damage updates above are complete. The GPU actor
        // publishes actual presentation separately; no normal present metric
        // or framebuffer transfer is fabricated for this backing-only job.
        draw_stage_log(call_idx, "present_owned_by_mac_actor");
        t_present_done = rdtsc();
    } else if !direct_scanout {
        draw_stage_log(call_idx, "present_begin");
        if gsp_enabled {
            crate::gsp::set_pending_frame_meta(crate::gsp::PendingFrameMeta {
                colorspace: gpu_cfg.colorspace.to_gsp(),
                hdr_eotf: gpu_cfg.hdr.to_gsp(),
                acquire_timeline_id: 0,
                acquire_fence_value: 0,
                release_timeline_id: 0,
                release_fence_value: 0,
            });
        }
        let no_damage_dirty = dirty_flag && !have_damage;
        let need_full_present =
            force_full || demo_active || no_damage_dirty;
        let now_ms = orchestrator::monotonic_ms();
        let pointer_recent = crate::drivers::virtio_input::pointer_active_recent(160);
        let idle_small_damage = !need_full_present
            && have_damage
            && dmg_len > 0
            && !pointer_recent
            && damage_area_px(&dmg_rects, dmg_len) <= IDLE_SMALL_DAMAGE_MAX_AREA_PX;
        let mut defer_present = false;
        if idle_small_damage && !shell_frame && !retrying_shell {
            let interval_ms = IDLE_SMALL_DAMAGE_PRESENT_INTERVAL_MS;
            let last = LAST_IDLE_SMALL_PRESENT_MS.load(AtomicOrdering::Relaxed) as u64;
            if interval_ms != 0 && now_ms.saturating_sub(last) < interval_ms {
                defer_present = true;
            }
        }
        let mut using_gpu = matches!(&*rnd, ActiveRenderer::VirtioGpu(_));
        if using_gpu && !crate::drivers::virtio_gpu::is_healthy() {
            fallback_renderer_locked(&mut rnd, "gpu_unhealthy");
            using_gpu = false;
        }
        let mut present_ok = true;
        let mut did_present = false;
        if defer_present {
            // The shadow already holds these pixels; keep their damage so the
            // deferred present still copies them instead of only the next
            // frame's (e.g. caret) rectangles.
            RETAIN_DAMAGE_FOR_DEFERRED_PRESENT.store(true, AtomicOrdering::Relaxed);
            mark_dirty_tag("idle_small_present_deferred");
        } else if need_full_present {
            let full = [ClipRect {
                x: 0,
                y: 0,
                w: fbw,
                h: fbh,
            }];
            if gsp_enabled {
                crate::gsp::set_pending_render_items(&gsp_items[..gsp_len]);
            }
            present_ok = rnd.present();
            did_present = present_ok;
        } else if have_damage {
            let mut rects: [ClipRect; 16] = [ClipRect {
                x: 0,
                y: 0,
                w: 0,
                h: 0,
            }; 16];
            let mut n = 0usize;
            let dmg = DAMAGE.lock();
            let desktop = dmg.for_desktop(retained_clients && !upload_failed);
            n = desktop.len().min(rects.len());
            rects[..n].copy_from_slice(&desktop[..n]);
            drop(dmg);
            if n > 0 {
                if n > MAX_PRESENT_RECTS {
                    merge_damage_rects(&mut rects[..], &mut n, MAX_PRESENT_RECTS);
                }
                if gsp_enabled {
                    crate::gsp::set_pending_render_items(&gsp_items[..gsp_len]);
                }
                if force_full_present {
                    present_ok = rnd.present();
                } else {
                    present_ok = rnd.present_damage(&rects[..n]);
                }
                did_present = present_ok;
            }
        }
        if !present_ok && (shell_frame || retrying_shell ||
            crate::ui::shell::active_navigation().is_some() && visible_windows().any(window_is_initial_dawn_workspace)) {
            RETRY_SHELL_PRESENT.store(true, AtomicOrdering::Relaxed);
            RETAIN_DAMAGE_FOR_DEFERRED_PRESENT.store(true, AtomicOrdering::Relaxed);
        } else if did_present && retrying_shell {
            RETRY_SHELL_PRESENT.store(false, AtomicOrdering::Relaxed);
        }
        if using_gpu && !present_ok {
            if !crate::drivers::virtio_gpu::is_healthy() {
                fallback_renderer_locked(&mut rnd, "present_failed");
            } else {
                // soft failure: keep GPU path and retry on next frame
                mark_dirty_tag("present_retry");
            }
        }
        if did_present {
            let t1 = rdtsc();
            if visible_windows().any(window_is_initial_dawn_workspace) {
                window::observe_spatial_present(t1, framebuffer::hud_tsc_hz(), using_gpu);
            }
            crate::trace::klog2::observe_frame_timing(
                t0,
                t_upload_done,
                t1,
                framebuffer::hud_tsc_hz(),
            );
            LAST_PRESENT_TSC.store(t1, AtomicOrdering::Relaxed);
            metrics_on_present(t1.wrapping_sub(t0));
            LAST_IDLE_SMALL_PRESENT_MS.store(now_ms as u32, AtomicOrdering::Relaxed);
            draw_stage_log(call_idx, "present_done");
            t_present_done = t1;
            #[cfg(feature = "live-sentence-trial")]
            crate::runtime::live_trial::shown(t1.saturating_sub(t0));
        } else if defer_present {
            draw_stage_log(call_idx, "present_deferred");
            t_present_done = t_upload_done.max(rdtsc());
        } else {
            draw_stage_log(call_idx, "present_done");
            t_present_done = rdtsc();
        }
    } else {
        draw_stage_log(call_idx, "present_begin");
        let t1 = rdtsc();
        LAST_PRESENT_TSC.store(t1, AtomicOrdering::Relaxed);
        // Direct scanout still needs a present-equivalent heartbeat for metrics/logging.
        metrics_on_present(t1.wrapping_sub(t0));
        draw_stage_log(call_idx, "present_done");
        t_present_done = t1;
    }

    if t_upload_done != 0 || t_present_done != 0 {
        let tsc_hz = framebuffer::hud_tsc_hz();
        let total_cycles = t_present_done.saturating_sub(t0);
        let upload_cycles = t_upload_done.saturating_sub(t0);
        let present_cycles = t_present_done.saturating_sub(t_upload_done.max(t0));
        let to_us = |cyc: u64| {
            cyc.saturating_mul(1_000_000u64)
                .checked_div(tsc_hz)
                .unwrap_or(0)
        };
        let total_us = to_us(total_cycles);
        let upload_us = to_us(upload_cycles);
        let present_us = to_us(present_cycles);
        crate::ui::runtime::record_frame_us(total_us, upload_us, present_us);
        static PERF_LOGS: AtomicU32 = AtomicU32::new(0);
        let n = PERF_LOGS
            .fetch_add(1, AtomicOrdering::Relaxed)
            .saturating_add(1);
        // 毎フレーム出力は serial ボトルネック化しやすいため、通常時は粗い間隔で記録する。
        let slow = tsc_hz > 0 && total_us >= 40_000;
        let periodic = n <= 8 || n.is_power_of_two() || (n & 0x7) == 0;
        let slow_due = if slow {
            static LAST_SLOW_FRAME_LOG_MS: AtomicU32 = AtomicU32::new(0);
            let now_ms = orchestrator::monotonic_ms() as u32;
            let last_ms = LAST_SLOW_FRAME_LOG_MS.load(AtomicOrdering::Relaxed);
            if last_ms == 0 || now_ms.wrapping_sub(last_ms) >= 1000 {
                LAST_SLOW_FRAME_LOG_MS.store(now_ms, AtomicOrdering::Relaxed);
                true
            } else {
                false
            }
        } else {
            false
        };
        if periodic || slow_due {
            crate::serial_println!(
                "[PERF][GUI] frame_us total={} upload={} present={} tsc_hz={} source={}",
                total_us,
                upload_us,
                present_us,
                tsc_hz,
                if cfg!(feature = "mac-graphics-workload") {
                    "owned_backing_raster_only"
                } else {
                    "normal_compositor_job"
                }
            );
        }
    }

    if !RETAIN_DAMAGE_FOR_DEFERRED_PRESENT.swap(false, AtomicOrdering::Relaxed) {
        DAMAGE.lock().clear();
    }
    let retry_pending = RETRY_SHELL_PRESENT.load(AtomicOrdering::Relaxed);
    if force_full && !retry_pending {
        *FORCE_FULL.lock() = false;
    }
    draw_stage_log(call_idx, "exit");
    // 描画終了時に DIRTY を落とし、アニメ/SURFv2 稼働時のみ継続描画
    let needs_continuous = retry_pending
        || demo_active
        || surf_needs
        || crate::ui::window::shell_boot_active()
        || crate::ui::window::shell_in_motion()
        || crate::ui::window::shell_fx_active()
        || crate::ui::window::shell_sliding()
        || windows_rising();
    *DIRTY.lock() = needs_continuous;
    if call_idx <= GUI_LOG_DENSE_MAX || call_idx.is_multiple_of(GUI_LOG_SPARSE_INTERVAL) {
        crate::serial_println!(
            "[GUI] draw_exit call={} dirty={} draws={} presents={}",
            call_idx,
            *DIRTY.lock(),
            call_idx,
            PRESENT_CALLS_TOTAL.load(AtomicOrdering::Relaxed)
        );
    }
    // Window redraw clears overlay; request overlay to refresh once
    // ピクセルサンプルを継続的に監視（デバッグ）
    if call_idx.is_multiple_of(GUI_LOG_SPARSE_INTERVAL) || call_idx <= GUI_LOG_DENSE_MAX {
        if let Some(([tl, center, br], (w, h))) = framebuffer::debug_sample_triplet() {
            crate::serial_println!(
                "[GUI] draw_sample call={} tl=0x{:08x} center=0x{:08x} br=0x{:08x} size={}x{}",
                call_idx,
                tl,
                center,
                br,
                w,
                h
            );
        } else {
            crate::serial_println!("[GUI] draw_sample call={} <none>", call_idx);
        }
        if let Some(([tl, center, br], (w, h))) = framebuffer::debug_sample_triplet_scanout() {
            crate::serial_println!(
                "[GUI] scanout_sample call={} tl=0x{:08x} center=0x{:08x} br=0x{:08x} size={}x{}",
                call_idx,
                tl,
                center,
                br,
                w,
                h
            );
        } else {
            crate::serial_println!("[GUI] scanout_sample call={} <none>", call_idx);
        }
    }
    let hb_ms = orchestrator::monotonic_ms();
    orchestrator::record_display_heartbeat(hb_ms);
    // 軽量な一度きりの可視性ログ（序盤の黒画面検出用）
    static LOGGED_FIRST_FRAME: AtomicBool = AtomicBool::new(false);
    if !LOGGED_FIRST_FRAME.swap(true, AtomicOrdering::Relaxed) {
        crate::serial_println!(
            "[GUI] draw_all first_frame wins={} force_full={} damage={} now_ms={}",
            wins.list.len(),
            force_full,
            have_damage,
            hb_ms
        );
        match framebuffer::debug_sample_triplet() {
            Some(([tl, center, br], (w, h))) => {
                crate::serial_println!(
                    "[GUI] first_draw samples tl=0x{:08x} center=0x{:08x} br=0x{:08x} size={}x{} force_full={} damage={}",
                    tl,
                    center,
                    br,
                    w,
                    h,
                    force_full,
                    have_damage
                );
            }
            None => {
                crate::serial_println!(
                    "[GUI] first_draw pixel=<none> force_full={} damage={}",
                    force_full,
                    have_damage
                );
            }
        }
        // ついでに先頭数ピクセルをダンプ
        framebuffer::debug_dump_prefix(8);
    }

    // SURFv2 のバックバッファ更新はメインループ側で先行実行するため、ここでは呼ばない
    if call_idx <= 8 {
        if let Some((id, rect)) = first_win {
            crate::serial_println!(
                "[GUI] draw_call={} wins={} first_id={} rect=({},{} {}x{}) force_full={} damage={}",
                call_idx,
                wins_len_snapshot,
                id,
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                force_full,
                have_damage
            );
        } else {
            crate::serial_println!(
                "[GUI] draw_call={} wins={} first_id=<none> force_full={} damage={}",
                call_idx,
                wins_len_snapshot,
                force_full,
                have_damage
            );
        }
        if let Some(([tl, center, br], (w, h))) = framebuffer::debug_sample_triplet() {
            crate::serial_println!(
                "[GUI] draw_call={} sample tl=0x{:08x} center=0x{:08x} br=0x{:08x} size={}x{}",
                call_idx,
                tl,
                center,
                br,
                w,
                h
            );
        }
    } else if log_summary {
        let demo_active = ext_demo_heavy_draw_active(input_critical);
        let s_window = framebuffer::debug_sample_xy(40, 60);
        let s_info = framebuffer::debug_sample_xy(140, 140);
        if let Some(([tl, center, br], (w, h))) = framebuffer::debug_sample_triplet() {
            crate::serial_println!(
                "[GUI] draw_summary call={} wins={} force_full={} damage={} demo={} sample=0x{:08x}/0x{:08x}/0x{:08x} win_px=0x{:08x} info_px=0x{:08x} size={}x{}",
                call_idx,
                wins_len_snapshot,
                force_full,
                have_damage,
                demo_active as u8,
                tl,
                center,
                br,
                s_window.unwrap_or(0),
                s_info.unwrap_or(0),
                w,
                h
            );
        } else {
            crate::serial_println!(
                "[GUI] draw_summary call={} wins={} force_full={} damage={} demo={} sample=<none> win_px=0x{:08x} info_px=0x{:08x}",
                call_idx,
                wins_len_snapshot,
                force_full,
                have_damage,
                demo_active as u8,
                s_window.unwrap_or(0),
                s_info.unwrap_or(0)
            );
        }
    }
}

fn draw_scene3d_native_panel(
    layout: DesktopLayout,
    scene_mode: &'static str,
    colorspace: &'static str,
    hdr_mode: &'static str,
) {
    let hdr_on = hdr_mode != "sdr";
    let edge = if hdr_on {
        [92, 196, 212]
    } else {
        [92, 124, 212]
    };
    let chip_w = (layout.fbw - 16).clamp(150, 276);
    let chip_h = 18;
    let px = (layout.fbw - chip_w - 12).max(8);
    let py = (layout.top_h + 4).max(4);
    framebuffer::fill_rect_rgb(px, py, chip_w, chip_h, [8, 12, 16]);
    framebuffer::fill_rect_rgb(px, py + chip_h - 1, chip_w, 1, edge);
    framebuffer::draw_text_px(px + 8, py + 4, "3D", [236, 240, 246]);
    framebuffer::draw_text_px(px + 38, py + 4, scene_mode, [190, 208, 238]);
    framebuffer::draw_text_px(px + 160, py + 4, colorspace, [176, 210, 182]);
    framebuffer::draw_text_px(px + 214, py + 4, hdr_mode, [246, 202, 170]);
}

fn window_is_initial_dawn_workspace(w: &Window) -> bool {
    w.id == 6 && w.title == "Dawn Reactor"
}

fn window_client_clip(
    win: &Window,
    rect: window::Rect,
    clip: window::Rect,
) -> Option<window::Rect> {
    let client = win.client_rect_for(rect);
    if client.w <= 0 || client.h <= 0 || clip.w <= 0 || clip.h <= 0 {
        return None;
    }
    let x0 = client.x.max(clip.x);
    let y0 = client.y.max(clip.y);
    let x1 = client
        .x
        .saturating_add(client.w)
        .min(clip.x.saturating_add(clip.w));
    let y1 = client
        .y
        .saturating_add(client.h)
        .min(clip.y.saturating_add(clip.h));
    if x0 < x1 && y0 < y1 {
        Some(window::Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        })
    } else {
        None
    }
}

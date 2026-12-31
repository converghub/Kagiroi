{
        // The host window or a viewer asked for another display size.
        if let Some((width, height)) = crate::drivers::virtio_gpu::poll_display_mode() {
            ui::compositor::display_mode_changed(width, height);
        }
        if crate::drivers::virtio_gpu::poll_dawn_desktop() {
            ui::compositor::mark_dirty_tag("virgl_deferred_damage");
        }
        if crate::storage::persistence::poll_command(now_ms_loop) && !overlay_active {
            redraw_line(&line_buf[..line_len], cursor);
        }
        crate::storage::documents::step();
        crate::shell::history_store::step();
        crate::runtime::picture::step(now_ms_loop);
        let printed = crate::storage::documents::take_printed();
        let power_changed = crate::runtime::machine_power::poll(now_ms_loop);
        if (printed || power_changed) && !overlay_active {
            redraw_line(&line_buf[..line_len], cursor);
        }
        let pointer_input_critical_prework =
            ui::dawn::dawn_runtime_input_critical_background_active()
                && ui_runtime::pointer_recent(now_ms_loop, 160);
        // Drive only the Wayland control plane before pointer flush during
        // pointer-critical input. The full service tick can run after cursor
        // present, so DBus/data/bootstrap/KLog work cannot sit in front of the
        // cursor path.
        if pointer_input_critical_prework {
            crate::runtime::tasks::wayland_runtime_control_tick(now_ms_loop);
        } else {
            crate::runtime::tasks::wayland_runtime_service_tick(now_ms_loop);
        }
        // What programs run from a terminal wrote and what became of
        // launches, drawn in the terminal that asked for it.
        crate::shell::terminal_sessions::late_output(
            now_ms_loop,
            &line_buf[..line_len],
            cursor,
            overlay_active,
        );
        // 入力が無いタイミングでのみ子出力を取り込み、全て処理してから再描画
        // 大量出力でもUIを止めないため、1フレームの処理量に上限を設ける
        // 高速化: レコードあたりの処理を分割しつつ、フレームあたり64件まで処理
        let defer_stdout_pty_prework = pointer_input_critical_prework;
        let defer_runtime_hud_prework = pointer_input_critical_prework;
        let mut any = false;
        if !defer_stdout_pty_prework {
            any = drain_stdout_to_fb_budgeted(64);
        }
        // PTY サービス（入力→出力への簡易エコー）
        if !defer_stdout_pty_prework {
            pty::service_tick();
        }
        // 端末: サーフェスにレンダ（フォーカスに関わらずバッファ更新）
        let pointer_input_critical_pre_drain = pointer_input_critical_prework;
        let term_any =
            ui::terminal::surface_drain_and_render_budgeted(pointer_input_critical_pre_drain);
        {
            static PHASE_LOG: AtomicU32 = AtomicU32::new(0);
            let n = PHASE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] loop_phase=after_stdout hb={} any={} term_any={}",
                    MAIN_LOOP_HB.load(AtomicOrdering::Relaxed),
                    any as u8,
                    term_any as u8
                );
            }
        }
        // virtio-input の used ring を必ず回し、PS/2/virtio どちらでも反応できるようにする
        drivers::virtio_input::pump();
        {
            static PHASE_LOG_VI: AtomicU32 = AtomicU32::new(0);
            let n = PHASE_LOG_VI.fetch_add(1, AtomicOrdering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] loop_phase=after_vinput hb={}",
                    MAIN_LOOP_HB.load(AtomicOrdering::Relaxed)
                );
            }
        }
        // PS/2 IRQ12 のイベントをこのループでも吸い上げる
        drivers::mouse::pump_and_render_cursor();
        {
            static PHASE_LOG_MOUSE: AtomicU32 = AtomicU32::new(0);
            let n = PHASE_LOG_MOUSE.fetch_add(1, AtomicOrdering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] loop_phase=after_mouse hb={}",
                    MAIN_LOOP_HB.load(AtomicOrdering::Relaxed)
                );
            }
        }
        let cursor_before = framebuffer::cursor_bbox_px();
        // 合算したマウス移動/ホイールを1度だけ反映（ここでカーソル座標とボタン状態が更新）
        let mouse_moved = drivers::mouse::flush_coalesced();
        let _mouse_pending = drivers::mouse::take_event_pending();
        let cursor_after = framebuffer::cursor_bbox_px();
        let cursor_changed = cursor_before != cursor_after;
        let mouse_moved = mouse_moved || cursor_changed;
        let (mx, my) = framebuffer::cursor_xy_px();
        let buttons = mouse::buttons_state();
        ui_runtime::record_pointer_if_changed(mx as i32, my as i32, buttons, mouse_moved);
        if mouse_moved {
            // The shape follows the move before the present below shows it.
            ui::pointer::refresh_cursor();
            // The frame adds the cursor's last presented and current boxes to
            // its damage itself (`track_cursor_damage`). Neither damage nor
            // DIRTY is set here, so a move with nothing else changed takes
            // the cursor-only present.
            ui_runtime::request_render(RenderRequest::dirty("cursor-move"));
            // カーソル移動は可視性優先で即時ドレインして renderq の詰まりを回避する。
            drain_render_pending_once("cursor-move");
        }
        if defer_stdout_pty_prework {
            pty::service_tick();
            any |= drain_stdout_to_fb_budgeted(64);
        }
        if pointer_input_critical_prework {
            crate::runtime::tasks::wayland_runtime_service_tick(now_ms_loop);
        }
        // 毎ループ、先にocclusionだけ適用（窓内へ文字を描かない）
        ui::compositor::apply_occlusion_only();
        // スクロール等で延期されたテキスト再描画を1フレームにまとめる
        let mut need_input_redraw = false;
        if drivers::framebuffer::take_text_dirty() {
            drivers::framebuffer::repaint_begin();
            // redraw only text region (full text area using cached view function)
            // sb_redraw_view is called inside redraw_text_region
            drivers::framebuffer::redraw_text_region();
            // Overlay HUD last
            drivers::framebuffer::hud_render();
            drivers::framebuffer::repaint_end();
            // 入力行は repaint の外で軽量に再描画する（ロック順・描画順のデッドロック回避）
            need_input_redraw = true;
        }
        // 部分テキスト再描画の直後に入力行を復元
        if need_input_redraw {
            redraw_line(&line_buf[0..line_len], cursor);
        }
        let mut pointer_copied = false;
        // Each press goes, at the place it happened, to what lay under it:
        // the shell's parts, the terminal's grid or a floating window. Its
        // owner alone sees the gesture through the release (`ui::pointer`).
        let routed = ui::pointer::route();
        ui::window::shell_panel_pointer(&routed.shell, routed.lost);
        {
            // The terminal's gesture: on the edit line a press places the
            // caret and a drag selects in the line; elsewhere on the grid a
            // drag selects the text written, which the release copies. A
            // double click takes a word and a triple click a line, and the
            // drag then goes on by them; a drag held above or below the grid
            // scrolls the history toward the pointer.
            use core::sync::atomic::{AtomicU8, Ordering as GestureOrdering};
            const NO_GESTURE: u8 = 0;
            const EDIT_LINE: u8 = 1;
            const TEXT: u8 = 2;
            static GESTURE: AtomicU8 = AtomicU8::new(NO_GESTURE);
            // Single, double and triple clicks on the terminal, and on the
            // edit line the count of the press under way and what it took.
            static CLICKS: crate::util::sync::Mutex<ui::pointer::clicks::Clicks> =
                crate::util::sync::Mutex::new(ui::pointer::clicks::Clicks::NONE);
            static EDIT_SPAN: crate::util::sync::Mutex<(u8, usize, usize)> =
                crate::util::sync::Mutex::new((1, 0, 0));
            if routed.lost {
                GESTURE.store(NO_GESTURE, GestureOrdering::Relaxed);
                CLICKS.lock().reset();
            }
            for &(x, y, down) in routed.terminal.iter() {
                let hit = ui::terminal::input_char_index_at_pointer(&line_buf[0..line_len], x, y);
                if down {
                    let clicks = CLICKS.lock().press(orchestrator::monotonic_ms(), x, y);
                    ui::terminal::selection_clear();
                    if let Some(hit) = hit {
                        GESTURE.store(EDIT_LINE, GestureOrdering::Relaxed);
                        cursor = hit.min(line_len);
                        // A double click takes the word there, a triple click
                        // the whole line.
                        let (lo, hi) = match clicks {
                            2 => ui::terminal::input_word_bounds(&line_buf[0..line_len], cursor),
                            3 => (0, line_len),
                            _ => (cursor, cursor),
                        };
                        *EDIT_SPAN.lock() = (clicks, lo, hi);
                        line_selection_anchor = Some(lo);
                        cursor = hi;
                        ui::terminal::set_input_selection(Some((lo, hi)));
                        redraw_line(&line_buf[0..line_len], cursor);
                    } else {
                        if line_selection_anchor.take().is_some() {
                            ui::terminal::clear_input_selection();
                        }
                        let started = ui::terminal::selection_press(x, y, clicks);
                        GESTURE.store(
                            if started { TEXT } else { NO_GESTURE },
                            GestureOrdering::Relaxed,
                        );
                    }
                    continue;
                }
                match GESTURE.swap(NO_GESTURE, GestureOrdering::Relaxed) {
                    EDIT_LINE => {
                        if let (Some(hit), Some(_)) = (hit, line_selection_anchor) {
                            let (clicks, lo, hi) = *EDIT_SPAN.lock();
                            let (anchor, at) = ui::terminal::input_selection_reach(
                                &line_buf[0..line_len],
                                clicks,
                                (lo, hi),
                                hit,
                            );
                            line_selection_anchor = Some(anchor);
                            cursor = at;
                            ui::terminal::set_input_selection(Some((
                                anchor.min(cursor),
                                anchor.max(cursor),
                            )));
                            redraw_line(&line_buf[0..line_len], cursor);
                        }
                        if let Some(anchor) = line_selection_anchor {
                            let lo = anchor.min(cursor).min(line_len);
                            let hi = anchor.max(cursor).min(line_len);
                            if hi > lo {
                                let text: String = line_buf[lo..hi].iter().collect();
                                if ui::clipboard::set_text(text.as_str()) > 0 {
                                    pointer_copied = true;
                                    ui::shell_feed::notify(
                                        ui::shell::ShellNoticeKindV1::Ok,
                                        "選んだ文字をコピーしました",
                                    );
                                }
                            } else {
                                line_selection_anchor = None;
                                ui::terminal::clear_input_selection();
                            }
                        }
                    }
                    TEXT => {
                        if ui::terminal::selection_release(x, y) > 0 {
                            pointer_copied = true;
                            ui::shell_feed::notify(
                                ui::shell::ShellNoticeKindV1::Ok,
                                "選んだ文字をコピーしました",
                            );
                        }
                    }
                    _ => {}
                }
            }
            // The head under the pointer shows what it offers.
            if GESTURE.load(GestureOrdering::Relaxed) == NO_GESTURE {
                ui::terminal::selection_hover(mx as i32, my as i32);
            }
            // While the button is held the gesture follows the pointer.
            if routed.owner == ui::pointer::Owner::Terminal {
                match GESTURE.load(GestureOrdering::Relaxed) {
                    EDIT_LINE => {
                        if let (Some(hit), Some(_)) = (
                            ui::terminal::input_char_index_at_pointer(
                                &line_buf[0..line_len],
                                mx as i32,
                                my as i32,
                            ),
                            line_selection_anchor,
                        ) {
                            let (clicks, lo, hi) = *EDIT_SPAN.lock();
                            let (anchor, at) = ui::terminal::input_selection_reach(
                                &line_buf[0..line_len],
                                clicks,
                                (lo, hi),
                                hit,
                            );
                            if (Some(anchor), at) != (line_selection_anchor, cursor) {
                                line_selection_anchor = Some(anchor);
                                cursor = at;
                                ui::terminal::set_input_selection(Some((
                                    anchor.min(cursor),
                                    anchor.max(cursor),
                                )));
                                redraw_line(&line_buf[0..line_len], cursor);
                            }
                        }
                    }
                    TEXT => {
                        ui::terminal::selection_drag(mx as i32, my as i32);
                        // Above or below the grid the view scrolls toward
                        // the pointer; step_wait arms the next scroll.
                        let _ = ui::terminal::selection_autoscroll(
                            mx as i32,
                            my as i32,
                            orchestrator::monotonic_ms(),
                        );
                    }
                    _ => {}
                }
            }
        }
        crate::shell::pointer_observation::observe_shell_pointer(
            mx,
            my,
            mouse_prev_buttons,
            buttons,
            &line_buf[0..line_len],
            cursor,
            line_selection_anchor,
            pointer_copied,
        );
        mouse_prev_buttons = buttons;
        // Presses and releases on floating windows. A carried window moves
        // with the drawn frames (`dispatch::follow_pointer`), not here.
        ui::dispatch::step(&routed.window, routed.lost);
        ui::memo::pointer(&routed, mx as i32, my as i32);
        ui::memo::step(orchestrator::monotonic_ms());
        ui::files::pointer(&routed, mx as i32, my as i32);
        ui::files::step(orchestrator::monotonic_ms());
        ui::pointer::update_cursor(routed.owner);
        if !defer_runtime_hud_prework {
            ui::compositor::phase_hud_tick();
            #[cfg(feature = "dawn-virgl")]
            ui::compositor::shell_light_tick();
        }
        ui_runtime::drain_inputs_to_stats();

        overlay_active = pager_state.is_some() || reverse_isearch.is_some();
        // any（子出力あり）でも、入力行は触っていないなら再描画しない（大幅軽量化）
        // キャレットの点滅は時刻だけで決まる（ui::terminal::blink）。ここで今の相に
        // し、次に相が変わる時刻は step_wait が TIMER0 の期限として arm する。
        // 以前の点滅は待機中にループを起こす時計が無く、消える相が 1 フレームに
        // 縮んでいた。
        ui::terminal::caret_blink_step(orchestrator::monotonic_ms());
        // The list of words Tab opened, the lit word of a fix, the busy bar
        // and the newest block's mark: a frame while one moves
        // (ui::terminal::assist), nothing at rest.
        ui::terminal::assist_step(orchestrator::monotonic_ms());
        if !handled_key && !any && !term_any && idle_stalled {
            // nohang を PermitRunner に伝播し、待機は Pending で委譲する。
            idle_wait_nohang = true;
        }
        // SURF v2: まずOS側バックバッファのアニメ（有効時）→外部ダメージも取り込み
        ui::surfv2::os_demo_tick();
        ui::surfv2::tick_input_budgeted(ui::dawn::dawn_runtime_input_critical_background_active());
        if !defer_runtime_hud_prework {
            let snap = ui_runtime::snapshot();
            let now_ms = orchestrator::monotonic_ms();
            let age_ms = if snap.last_input_ms == 0 {
                0
            } else {
                now_ms.wrapping_sub(snap.last_input_ms)
            };
            drivers::framebuffer::hud_set_runtime_stats(
                snap.input_enq,
                snap.input_drop,
                snap.render_enq,
                snap.render_drop,
                age_ms,
            );
            let ptr_pack = snap.last_pointer_pack;
            let ptr_x = (ptr_pack >> 32) as u32 as i32;
            let ptr_y = ((ptr_pack >> 16) & 0xFFFF) as u16 as i16 as i32;
            let ptr_btn = (ptr_pack & 0xFF) as u8;
            drivers::framebuffer::hud_set_runtime_debug(
                snap.input_len,
                snap.render_len,
                snap.render_pending,
                ptr_x,
                ptr_y,
                ptr_btn,
                snap.last_pointer_seen,
            );
        }
        // 停止回復は「描画すべきものがある時」に限定し、idle 時の無駄な full present を抑える。
        const HB_LIMIT_US: u64 = 500_000; // 0.5s: 止まった時だけ DIRTY を立てる
        const PRESENT_LIMIT_US: u64 = 400_000; // 0.4s: present 停止時のみ強制
        let active_render = ui::compositor::is_dirty() || ui_runtime::render_pending();
        if active_render {
            ui::compositor::heartbeat_force_dirty(HB_LIMIT_US);
            if !pointer_input_critical_prework {
                ui::compositor::force_present_if_stalled(PRESENT_LIMIT_US);
            }
        }
        // 停止回復フェイルセーフは opt-in。既定では無効にして idle 時の keepalive 描画を避ける。
        const LIVENESS_STALE_ENABLED: bool = option_env!("KAGIROI_UI_LIVENESS_STALE").is_some();
        if LIVENESS_STALE_ENABLED {
            let active_render = ui::compositor::is_dirty() || ui_runtime::render_pending();
            if active_render && !pointer_input_critical_prework {
                #[inline(always)]
                fn rdtsc_now() -> u64 {
                    ui_runtime::rdtsc()
                }
                static mut LAST_TSC: u64 = 0;
                static mut LAST_DRAW: u32 = 0;
                static mut LAST_PRESENT: u32 = 0;
                static mut STALE_COUNT: u32 = 0;
                let now = rdtsc_now();
                let hz = drivers::framebuffer::hud_tsc_hz().max(1);
                let interval = (hz / 4).max(1); // ≈0.25秒
                let last = unsafe { LAST_TSC };
                if last == 0 || now.wrapping_sub(last) >= interval {
                    let draws = ui::compositor::draw_call_count();
                    let pres = ui::compositor::present_count();
                    let stale = unsafe { draws == LAST_DRAW && pres == LAST_PRESENT };
                    let n = if stale {
                        let n = unsafe { STALE_COUNT.wrapping_add(1) };
                        unsafe { STALE_COUNT = n };
                        n
                    } else {
                        unsafe { STALE_COUNT = 0 };
                        0
                    };
                    // stale 1回目から描画を再点火し、停止を確実に解消する
                    if stale || n >= 1 {
                        ui::compositor::mark_dirty_tag("liveness-stale");
                        ui::compositor::force_present_once();
                        crate::serial_println!(
                            "[GUI] liveness_draw draws={} presents={} stale={}",
                            draws,
                            pres,
                            n
                        );
                        ui_runtime::request_render(RenderRequest::force_full("liveness-stale"));
                        unsafe { STALE_COUNT = 0 };
                    }
                    unsafe {
                        LAST_TSC = now;
                        LAST_DRAW = draws;
                        LAST_PRESENT = pres;
                    }
                }
            }
        }
        const STALL_RECOVERY_ENABLED: bool = option_env!("KAGIROI_UI_STALL_RECOVERY").is_some();
        if STALL_RECOVERY_ENABLED {
            let active_render = ui::compositor::is_dirty() || ui_runtime::render_pending();
            if active_render && !pointer_input_critical_prework {
                // presents が一定時間更新されない場合の強制再点火（Identify 等で止まった場合の保険）
                static mut LAST_STALL_MS: u64 = 0;
                static mut LAST_STALL_PRESENT: u32 = 0;
                static STALL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
                let pres = ui::compositor::present_count();
                let last_ms = unsafe { LAST_STALL_MS };
                let last_pres = unsafe { LAST_STALL_PRESENT };
                if pres != last_pres {
                    unsafe {
                        LAST_STALL_MS = now_ms_loop;
                        LAST_STALL_PRESENT = pres;
                    }
                } else {
                    const STALL_LIMIT_MS: u64 = 1_500;
                    if now_ms_loop.saturating_sub(last_ms) >= STALL_LIMIT_MS {
                        let log_sample = STALL_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                        if log_sample < 8 || log_sample.is_power_of_two() {
                            crate::serial_println!(
                                "[GUI] stall_detect draws={} presents={} ms_delta={} now_ms={} last_ms={}",
                                ui::compositor::draw_call_count(),
                                pres,
                                now_ms_loop.saturating_sub(last_ms),
                                now_ms_loop,
                                last_ms
                            );
                        }
                        ui::compositor::mark_dirty_tag("stall-recover");
                        ui::compositor::force_present_once();
                        ui_runtime::request_render(RenderRequest::force_full("stall-recover"));
                        drivers::framebuffer::hud_render();
                        unsafe {
                            LAST_STALL_MS = now_ms_loop;
                            LAST_STALL_PRESENT = ui::compositor::present_count();
                        }
                    }
                }
            }
        }
        // presents が一定ループ数更新されない場合の保険（TSC計測が止まるケース向け）
        {
            static mut LAST_PRESENT_COUNT: u32 = 0;
            static mut PRESENT_STALL_LOOPS: u32 = 0;
            static PRESENT_STALL_LOG: AtomicU32 = AtomicU32::new(0);
            const PRESENT_STALL_LOOP_LIMIT: u32 = 64;
            let pres = ui::compositor::present_count();
            unsafe {
                if pres != LAST_PRESENT_COUNT {
                    LAST_PRESENT_COUNT = pres;
                    PRESENT_STALL_LOOPS = 0;
                } else {
                    let dirty = ui::compositor::is_dirty();
                    if pointer_input_critical_prework {
                        PRESENT_STALL_LOOPS = 0;
                    } else if !dirty {
                        PRESENT_STALL_LOOPS = 0;
                    } else {
                        PRESENT_STALL_LOOPS = PRESENT_STALL_LOOPS.saturating_add(1);
                        if PRESENT_STALL_LOOPS >= PRESENT_STALL_LOOP_LIMIT {
                            let log_sample =
                                PRESENT_STALL_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                            if log_sample < 8 || log_sample.is_power_of_two() {
                                crate::serial_println!(
                                    "[GUI] loop_stall_trigger loops={} draws={} presents={}",
                                    PRESENT_STALL_LOOPS,
                                    ui::compositor::draw_call_count(),
                                    pres
                                );
                                let snap = ui_runtime::snapshot();
                                crate::serial_println!(
                                    "[GUI] loop_stall_state last_present={} loops={} rt_inq={} renq={} rendr={} rpend={}",
                                    LAST_PRESENT_COUNT,
                                    PRESENT_STALL_LOOPS,
                                    snap.input_enq,
                                    snap.render_enq,
                                    snap.render_drain,
                                    snap.render_pending as u8
                                );
                            }
                            ui_runtime::request_render(RenderRequest::force_full("loop-stall"));
                            ui::compositor::mark_dirty_tag("loop-stall");
                            ui::compositor::mark_dirty();
                            ui::compositor::force_present_once();
                            ui_runtime::request_render(RenderRequest::force_full(
                                "loop-stall-present",
                            ));
                            // 強制 present: render queue 消化後に HUD を重ねて確実に可視化
                            drivers::framebuffer::hud_render();
                            PRESENT_STALL_LOOPS = 0;
                            LAST_PRESENT_COUNT = ui::compositor::present_count();
                        }
                    }
                }
            }
        }
        // Draw windows when needed (UI dirtied).
        if handled_key {
            ui::compositor::compose_whole_after_key();
        }
        if crate::drivers::virtio_gpu::poll_dawn_desktop() {
            ui::compositor::mark_dirty_tag("virgl_deferred_damage");
        }
        let frame_tsc = ui_runtime::rdtsc();
        // TSC が停止した場合は実在する scheduler clock を選ぶ。
        {
            static LAST_TSC: AtomicU64 = AtomicU64::new(0);
            static LAST_CHECK_MS: AtomicU64 = AtomicU64::new(0);
            static STALL_COUNT: AtomicU32 = AtomicU32::new(0);
            static LAST_LOOP_TSC: AtomicU64 = AtomicU64::new(0);
            static LOOP_STALL_COUNT: AtomicU32 = AtomicU32::new(0);
            let prev_loop = LAST_LOOP_TSC.swap(frame_tsc, AtomicOrdering::Relaxed);
            if prev_loop != 0 && frame_tsc == prev_loop {
                let n = LOOP_STALL_COUNT
                    .fetch_add(1, AtomicOrdering::Relaxed)
                    .saturating_add(1);
                if n >= 1024 && !HUD_TSC_FORCE_UNRELIABLE.swap(true, AtomicOrdering::Relaxed) {
                    crate::serial_println!("[HUD] tsc stall detected; scheduler clock required");
                }
            } else {
                LOOP_STALL_COUNT.store(0, AtomicOrdering::Relaxed);
            }
            let last_ms = LAST_CHECK_MS.load(AtomicOrdering::Relaxed);
            if last_ms == 0 {
                LAST_CHECK_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
                LAST_TSC.store(frame_tsc, AtomicOrdering::Relaxed);
            } else if now_ms_loop.wrapping_sub(last_ms) >= 200 {
                let prev_tsc = LAST_TSC.load(AtomicOrdering::Relaxed);
                if frame_tsc == prev_tsc {
                    let n = STALL_COUNT
                        .fetch_add(1, AtomicOrdering::Relaxed)
                        .saturating_add(1);
                    if n >= 5 && !HUD_TSC_FORCE_UNRELIABLE.swap(true, AtomicOrdering::Relaxed) {
                        crate::serial_println!(
                            "[HUD] tsc stall detected; scheduler clock required"
                        );
                    }
                } else {
                    STALL_COUNT.store(0, AtomicOrdering::Relaxed);
                }
                LAST_TSC.store(frame_tsc, AtomicOrdering::Relaxed);
                LAST_CHECK_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            }
        }
        let dirty = ui::compositor::is_dirty();
        // 常時 60fps を維持（入力/描画が無い場合も一定ペースで present）
        let input_recent = ui_runtime::input_recent(now_ms_loop, 120);
        let input_critical_surf_anim = ui::dawn::dawn_runtime_input_critical_background_active();
        let surf_anim_active = ui::surfv2::progress_drive_allowed(input_critical_surf_anim)
            && ui::surfv2::needs_continuous_draw();
        let anim_active = ui::compositor::demo_animation_heavy_active() || surf_anim_active;
        let base_target_hz = ui_runtime::target_frame_hz();
        let mut target_hz = base_target_hz;
        let tsc_reliable = hud_tsc_reliable();
        let tsc_hz = drivers::framebuffer::hud_tsc_hz();
        let input_active = input_recent && (dirty || ui_runtime::render_pending() || anim_active);
        let mut burst_hz = 0u64;
        {
            let input_burst_hz = ui_runtime::input_burst_hz();
            let input_burst_ms = ui_runtime::input_burst_ms();
            static BURST_UNTIL_MS: AtomicU64 = AtomicU64::new(0);
            if input_active {
                BURST_UNTIL_MS.store(
                    now_ms_loop.saturating_add(input_burst_ms),
                    AtomicOrdering::Relaxed,
                );
            }
            let burst_until = BURST_UNTIL_MS.load(AtomicOrdering::Relaxed);
            if now_ms_loop <= burst_until {
                let (_, max_hz) = ui_runtime::target_frame_hz_bounds();
                burst_hz = input_burst_hz.min(max_hz);
                if burst_hz > target_hz {
                    target_hz = burst_hz;
                }
            }
        }
        ui_runtime::frame_pacer().set_target_hz(tsc_hz, target_hz);
        let ready_tsc = if tsc_reliable {
            ui_runtime::frame_pacer().ready(frame_tsc)
        } else {
            false
        };
        let frame_ms = orchestrator::frame_clock_ms();
        let ready_ms = frame_ms.is_some_and(|ms| ui_runtime::frame_pacer().ready_ms(ms));
        let admission = ui_runtime::frame_pacer().admission(tsc_reliable, frame_tsc, frame_ms);
        let ready = admission.ready;
        let use_tsc = matches!(
            admission.clock,
            ui_runtime::frame_cadence::CadenceClockV1::ReliableTsc
        );
        if use_tsc {
            static TSC_MISMATCH_COUNT: AtomicU32 = AtomicU32::new(0);
            static PACER_LAST_READY_MS: AtomicU64 = AtomicU64::new(0);
            let last_ready = PACER_LAST_READY_MS.load(AtomicOrdering::Relaxed);
            if last_ready == 0 {
                PACER_LAST_READY_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            }
            if ready_tsc {
                PACER_LAST_READY_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            } else if now_ms_loop.wrapping_sub(last_ready) >= 200
                && !HUD_TSC_FORCE_UNRELIABLE.swap(true, AtomicOrdering::Relaxed)
            {
                crate::serial_println!("[HUD] tsc pacer stall; disable tsc pacing");
            }
            if ready_ms && !ready_tsc {
                let n = TSC_MISMATCH_COUNT
                    .fetch_add(1, AtomicOrdering::Relaxed)
                    .saturating_add(1);
                if n >= 8 && !HUD_TSC_FORCE_UNRELIABLE.swap(true, AtomicOrdering::Relaxed) {
                    crate::serial_println!("[HUD] tsc pacer mismatch; disable tsc pacing");
                }
            } else {
                TSC_MISMATCH_COUNT.store(0, AtomicOrdering::Relaxed);
            }
        }
        if !use_tsc && !HUD_TSC_PACER_FALLBACK_LOG.swap(true, AtomicOrdering::Relaxed) {
            crate::serial_println!(
                "[HUD] frame cadence clock={:?} rate_limit=retained",
                admission.clock
            );
        }
        let pacer_budget = if use_tsc {
            ui_runtime::frame_pacer().budget_tsc()
        } else {
            0
        };
        let pacer_last = if use_tsc {
            ui_runtime::frame_pacer().last_frame_tsc()
        } else {
            frame_tsc
        };
        let pacer_delta = frame_tsc.wrapping_sub(pacer_last);
        let pacer_budget_us = if use_tsc {
            ((pacer_budget as u128)
                .saturating_mul(1_000_000u128)
                .saturating_div(tsc_hz as u128)) as u64
        } else {
            0
        };
        let pacer_delta_us = if use_tsc {
            ((pacer_delta as u128)
                .saturating_mul(1_000_000u128)
                .saturating_div(tsc_hz as u128)) as u64
        } else {
            0
        };
        let pacer_wait_us = pacer_budget_us.saturating_sub(pacer_delta_us);
        {
            static PACER_LOG_MS: AtomicU64 = AtomicU64::new(0);
            let last_ms = PACER_LOG_MS.load(AtomicOrdering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (last_ms == 0 || now_ms_loop.wrapping_sub(last_ms) >= 1000)
                && PACER_LOG_MS
                    .compare_exchange(
                        last_ms,
                        now_ms_loop,
                        AtomicOrdering::Relaxed,
                        AtomicOrdering::Relaxed,
                    )
                    .is_ok()
            {
                let burst_active = (burst_hz > base_target_hz) as u8;
                crate::serial_println!(
                    "[PERF][GUI] pacer base_hz={} target_hz={} burst_hz={} burst_active={} tsc_hz={} budget_us={} delta_us={} wait_us={} ready={} ready_ms={} tsc_rel={} input_recent={} dirty={} pending={} anim={} clock={:?} ms={:?} last_ms={} budget_ms={}",
                    base_target_hz,
                    target_hz,
                    burst_hz,
                    burst_active,
                    tsc_hz,
                    pacer_budget_us,
                    pacer_delta_us,
                    pacer_wait_us,
                    ready as u8,
                    ready_ms as u8,
                    tsc_reliable as u8,
                    input_recent as u8,
                    dirty as u8,
                    ui_runtime::render_pending() as u8,
                    anim_active as u8,
                    admission.clock,
                    frame_ms,
                    ui_runtime::frame_pacer().last_frame_ms(),
                    ui_runtime::frame_pacer().budget_ms()
                );
            }
        }
        let mut render_witness = RenderWitness::capture();
        if dirty && !ready {
            static NOT_READY_LOG: AtomicU32 = AtomicU32::new(0);
            let n = NOT_READY_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!(
                    "[GUI][renderq] dirty_not_ready frame_tsc=0x{:x} last=0x{:x} budget=0x{:x}",
                    frame_tsc,
                    pacer_last,
                    pacer_budget
                );
            }
        }
        // idle 時の強制更新は転送コストが高いため既定無効（必要時のみ opt-in）。
        const FPS_FLOOR_ENABLED: bool = option_env!("KAGIROI_UI_FPS_FLOOR").is_some();
        if FPS_FLOOR_ENABLED && ready && !ui_runtime::render_pending() && !dirty {
            ui_runtime::request_render(RenderRequest::dirty("fps-floor"));
        }
        let shell_due = ready && ui::compositor::shell_frame_due(now_ms_loop, defer_runtime_hud_prework);
        if (dirty || shell_due) && ready && !ui_runtime::render_pending() {
            render_witness.note_request();
            ui_runtime::request_render(RenderRequest::dirty("main-loop"));
            static READY_LOG: AtomicU32 = AtomicU32::new(0);
            let n = READY_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[GUI][renderq] main_ready frame_tsc=0x{:x} last=0x{:x} budget=0x{:x}",
                    frame_tsc,
                    pacer_last,
                    pacer_budget
                );
            }
        }
        // 描画キューがある場合のみ drain し、二重描画とフリッカを抑止
        let render_snap = ui_runtime::snapshot();
        if admission.allows_work(
            render_snap.render_pending || render_snap.render_len > 0,
            false,
        ) {
            ui_runtime::drain_render_admitted(|req| {
                if req.force_full {
                    ui::compositor::force_full_next_tag(req.reason);
                }
                ui::compositor::draw_admitted();
                render_witness.note_present();
                // present インクリメント位置の軽量計測（頻度制限）
                {
                    static PRESENT_INC_LOG: AtomicU32 = AtomicU32::new(0);
                    let s = PRESENT_INC_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                    if s < 8 || s.is_power_of_two() {
                        crate::serial_println!(
                            "[GUI] present_inc draws={} presents={}",
                            ui::compositor::draw_call_count(),
                            ui::compositor::present_count()
                        );
                    }
                }
                if !overlay_active {
                    // ウィンドウ再描画でテキスト領域（SB再描画）が入るため、
                    // プロンプト/編集中行はSBに載せず、最前面で毎回再描画して確実に可視化する。
                    redraw_line_overlay_now(&line_buf[0..line_len], cursor);
                    // ウィンドウ移動・リサイズ等の直後にHUDが消えたように見える問題への対策：
                    // 全面再描画後にHUDを必ずオーバーレイする。
                    drivers::framebuffer::hud_render();
                    prompt_drawn = true;
                }
            });
        }
        // デモ稼働時は描画が止まらないよう、最後にもう一度だけDIRTYを維持
        if ui::compositor::demo_animation_heavy_active() {
            ui::compositor::mark_dirty();
        }
        render_witness.seal();
}

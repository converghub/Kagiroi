{
        let _ = permit;
        crate::orchestrator::soft_tick_once();
        #[cfg(feature = "verify-net-namespace")]
        {
            let _ = crate::runtime::tasks::run_net_namespace_verify_if_pending();
        }
        let mut pending_storage_bootstrap = ctx.pending_storage_bootstrap;
        let mut pager_state = ctx.pager_state.take();
        let mut reverse_isearch = ctx.reverse_isearch.take();
        let line_buf = &mut ctx.line_buf;
        let mut line_len = ctx.line_len;
        let mut cursor = ctx.cursor;
        ensure_line_storage(line_buf);
        if line_len > line_buf.len() {
            line_len = line_buf.len();
        }
        if cursor > line_len {
            cursor = line_len;
        }
        let mut prompt_drawn_last = ctx.prompt_drawn_last;
        let mut blink_tick = ctx.blink_tick;
        let mut hb_count = ctx.hb_count;
        let mut input_probe_done = ctx.input_probe_done;
        let mut poweroff_armed = ctx.poweroff_armed;
        let mut line_selection_anchor = ctx.line_selection_anchor;
        let mut mouse_prev_buttons = ctx.mouse_prev_buttons;
        ui::terminal::ime_set_preedit(
            ctx.composer.preedit(),
            ctx.composer.caret(),
            ctx.composer.candidates().map(|_| ctx.composer.focused()),
        );
        let orch_rt = &mut ctx.orch_rt;
        let orch_task = &mut ctx.orch_task;
        let input_task = &mut ctx.input_task;
        let render_task = &mut ctx.render_task;
        let storage_task = &mut ctx.storage_task;
        let storage_ctx = &mut ctx.storage_ctx;
        let mut wait_plan = WaitPlan::new();
        wait_plan.add_render(WaitSet::TIMER0);
        let gpu_perf_quiet = crate::runtime::tasks::gpu_perf_visual_quiet_mode();
        try_calibrate_tsc_from_sched();
        let mut now_ms_loop = if let Some(tel) = ioos::sched::telemetry_snapshot() {
            const SCHED_HZ: u64 = if cfg!(target_arch = "aarch64") {
                1000
            } else {
                100
            };
            let ticks = tel.scheduler_ticks;
            if ticks != 0 && ticks != ctx.last_sched_ticks {
                ctx.last_sched_ticks = ticks;
                ticks.saturating_mul(1000).saturating_div(SCHED_HZ.max(1))
            } else {
                crate::orchestrator::monotonic_ms()
            }
        } else {
            crate::orchestrator::monotonic_ms()
        };
        if now_ms_loop < ctx.last_now_ms {
            now_ms_loop = ctx.last_now_ms;
        } else {
            ctx.last_now_ms = now_ms_loop;
        }
        let input_critical_bootstrap_visual =
            ui::dawn::dawn_runtime_input_critical_background_active()
                && ui_runtime::pointer_recent(now_ms_loop, 160);
        let global_last = MAIN_LOOP_LAST_MS.load(AtomicOrdering::Relaxed);
        if now_ms_loop < global_last {
            now_ms_loop = global_last;
            ctx.last_now_ms = global_last;
        }
        // DiagnosticsOS は namespace registry 反映が遅れる場合があるため、
        // service kick で ready hint を出す。ただし頻度を抑え、single-core での UI starvation を避ける。
        const DIAG_KEEPALIVE_MIN_INTERVAL_MS: u64 = 120;
        const DIAG_KEEPALIVE_MIN_INTERVAL_SINGLE_MS: u64 = 250;
        let single_core = libos_common::scheduler::default_affinity_mask().count_ones() <= 1;
        if namespace_registry::contains_flavor(LibOsFlavor::Diagnostics) {
            let diag_keepalive_min_ms = if single_core {
                DIAG_KEEPALIVE_MIN_INTERVAL_SINGLE_MS
            } else {
                DIAG_KEEPALIVE_MIN_INTERVAL_MS
            };
            let _ = progress::request_progress(
                progress::ProgressTarget::Service(progress::ServiceId::Diagnostics),
                progress::ProgressAction::ServiceKick,
                diag_keepalive_min_ms,
                progress::ProgressReason::from_legacy("diag_keepalive"),
                "diag_keepalive",
            );
        }
        // NetworkOS keepalive は low-frequency で駆動し、single-core での progress 圧を抑える。
        if namespace_registry::contains_flavor(LibOsFlavor::Network) {
            crate::runtime::tasks::request_network_keepalive_progress();
        }
        let idle_stalled = if now_ms_loop <= ctx.last_idle_ms {
            ctx.idle_stall_count = ctx.idle_stall_count.saturating_add(1);
            true
        } else {
            ctx.last_idle_ms = now_ms_loop;
            ctx.idle_stall_count = 0;
            false
        };
        let mut idle_wait_nohang = false;
        // Idle tick は opt-in。既定は無効にし、無変更時の無駄な描画ループを避ける。
        const IDLE_RENDER_TICK_ENABLED: bool = option_env!("KAGIROI_UI_IDLE_TICK").is_some();
        if IDLE_RENDER_TICK_ENABLED {
            static LAST_IDLE_RENDER_MS: AtomicU64 = AtomicU64::new(0);
            let last = LAST_IDLE_RENDER_MS.load(AtomicOrdering::Relaxed);
            let elapsed = if last == 0 {
                0
            } else {
                now_ms_loop.wrapping_sub(last)
            };
            if last == 0 || elapsed >= 16 {
                let render_busy =
                    ui_runtime::render_pending() || ui_runtime::snapshot().render_len > 0;
                let input_hot = ui_runtime::input_recent(now_ms_loop, 120);
                if !render_busy && !input_hot {
                    ui::compositor::mark_dirty_tag("idle-tick");
                    ui_runtime::request_render(RenderRequest::dirty("idle-tick"));
                    wait_plan.add_render(WaitSet::TIMER0);
                } else {
                    static IDLE_SKIP_LOG: AtomicU32 = AtomicU32::new(0);
                    let n = IDLE_SKIP_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                    if n < 8 || n.is_power_of_two() {
                        crate::serial_println!(
                            "[GUI][idle] skip idle-tick render_busy={} input_hot={}",
                            render_busy as u8,
                            input_hot as u8
                        );
                    }
                }
                LAST_IDLE_RENDER_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            }
        }
        // HUD有効時は1Hzで更新を入れて、静止画化を防ぐ
        {
            static LAST_HUD_TICK_TSC: AtomicU64 = AtomicU64::new(0);
            static LAST_HUD_TICK_MS: AtomicU64 = AtomicU64::new(0);
            if drivers::framebuffer::hud_is_enabled() && !input_critical_bootstrap_visual {
                let tsc_hz = drivers::framebuffer::hud_tsc_hz();
                let tsc_ok = hud_tsc_reliable();
                let mut due = false;
                if tsc_ok && tsc_hz > 0 {
                    let now_tsc = ui_runtime::rdtsc();
                    let last = LAST_HUD_TICK_TSC.load(AtomicOrdering::Relaxed);
                    if last == 0 || now_tsc.wrapping_sub(last) >= tsc_hz {
                        LAST_HUD_TICK_TSC.store(now_tsc, AtomicOrdering::Relaxed);
                        due = true;
                    }
                } else {
                    let last = LAST_HUD_TICK_MS.load(AtomicOrdering::Relaxed);
                    let elapsed = if last == 0 {
                        0
                    } else {
                        now_ms_loop.wrapping_sub(last)
                    };
                    if last == 0 || elapsed >= 1000 {
                        LAST_HUD_TICK_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
                        due = true;
                    }
                }
                if due {
                    if drivers::framebuffer::cursor_bbox_px().is_none() {
                        drivers::framebuffer::cursor_init();
                        if let Some((x, y, w, h)) = drivers::framebuffer::cursor_bbox_px() {
                            ui::compositor::damage_rect(x, y, w, h);
                        }
                    }
                    if let Some((x, y, w, h)) = drivers::framebuffer::hud_status_rect_px() {
                        ui::compositor::damage_rect(x, y, w, h);
                    }
                    ui::compositor::mark_dirty_tag("hud-tick");
                    ui_runtime::request_render(RenderRequest::dirty("hud-tick"));
                    wait_plan.add_render(WaitSet::TIMER0);
                }
            }
        }
        // Compositor HUD/トップバーは内容変化があっても dirty が立たないため、1Hz で更新を促す
        {
            static LAST_COMP_HUD_MS: AtomicU64 = AtomicU64::new(0);
            static LAST_CHROME_TICK_S: AtomicU64 = AtomicU64::new(0);
            let hud_on = ui::compositor::diagnostic_surface_enabled();
            let last_ms = LAST_COMP_HUD_MS.load(AtomicOrdering::Relaxed);
            let elapsed_ms = if last_ms == 0 {
                0
            } else {
                now_ms_loop.wrapping_sub(last_ms)
            };
            let now_s = now_ms_loop / 1000;
            let last_s = LAST_CHROME_TICK_S.load(AtomicOrdering::Relaxed);
            let chrome_due =
                hud_on && !input_critical_bootstrap_visual && (last_s == 0 || now_s != last_s);
            let hud_due =
                hud_on && !input_critical_bootstrap_visual && (last_ms == 0 || elapsed_ms >= 1000);
            if chrome_due || hud_due {
                ui::compositor::damage_desktop_chrome();
                ui::compositor::mark_dirty_tag("hud-tick");
                ui_runtime::request_render(RenderRequest::dirty("hud-tick"));
                wait_plan.add_render(WaitSet::TIMER0);
                LAST_COMP_HUD_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
                LAST_CHROME_TICK_S.store(now_s, AtomicOrdering::Relaxed);
            }
        }
        if !gpu_perf_quiet {
            udp_demo_tick();
        }
        #[cfg(feature = "verify-net-namespace")]
        net_namespace_verify_tick();
        wait_plan.add_storage(storage_queue_guard::wait_hint(now_ms_loop));
        log_flow_step_span(
            "loop_top",
            now_ms_loop,
            WaitSet::from_bits_truncate(wait_plan.bits()),
        );
        // virtio 側に残タスクがある場合は必ず TIMER0 を併走させ、次ループで poll を強制
        if virtio::poll_pending() {
            wait_plan.add_storage(WaitSet::TIMER0);
            ui::compositor::mark_dirty_tag("virtio-poll-pending");
            ui_runtime::request_render(RenderRequest::dirty("virtio-poll"));
        }
        // The storage queue's own wait hint (added above) carries its timer
        // while the queue is masked or rebuilding. A render does not advance
        // the queue, so its state never asks for a draw without damage.

        // ループ突入を必ず記録（後続で save_and_return しても失われない）
        let mut first_entry = false;
        {
            let witness = ctx.loop_witness.get_or_insert_with(|| {
                first_entry = true;
                LoopWitness::enter(now_ms_loop)
            });
            witness.touch(now_ms_loop);
        }
        if first_entry {
            // runtime_tail まで進まない初回 loop でも、interactive handoff 後の
            // deferred bootstrap を必ず一度だけ開始する。
            crate::boot::init::drive_post_interactive_bootstrap_once(now_ms_loop);
        }

        let cache_witness_top = CacheWitness::capture("loop_top");
        wait_plan.add_storage(cache_witness_top.wait_hint());
        cache_witness_top.drain_once("loop_top");
        let entry_sample = MAIN_LOOP_ENTRY_LOG.fetch_add(1, AtomicOrdering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && entry_sample < 8 {
            crate::serial_println!(
                "[FSDBG] shell_loop_entry sample={} pending_bootstrap={} wait_mask=0x{:x}",
                entry_sample + 1,
                pending_storage_bootstrap as u8,
                wait_plan.bits()
            );
        }

        // Storage 制御は shell loop から切り離し、描画優先で進める。
        let shell_storage_bootstrap_drive = storage_auto_bootstrap_enabled();

        // ループ冒頭で completion を強制観測・ドレインし、pid/ns queue missing を早期に検知する
        {
            let stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
            if stats.cache_len > 0 {
                wait_plan.add_storage(WaitSet::IPC_STOR);
                if shell_storage_bootstrap_drive {
                    storage_bootstrap::resume_dispatch_and_drain("main_loop_top");
                }
            } else {
                static STORAGE_LOOP_SKIP_POLL_LOG: AtomicU32 = AtomicU32::new(0);
                let n = STORAGE_LOOP_SKIP_POLL_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                if !gpu_perf_quiet && (n < 8 || n.is_power_of_two()) {
                    crate::serial_println!(
                        "[SHELL][TRACE] storage_loop_top skip poll cache_len={} wait_seq=0x{:016x}",
                        stats.cache_len,
                        stats.wait_seq
                    );
                }
            }
        }

        // 先頭でストレージ状態を軽く観測（序盤のみ）
        {
            static SHELL_STORAGE_LOG: AtomicUsize = AtomicUsize::new(0);
            let sample = SHELL_STORAGE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && (sample < 32 || sample.is_power_of_two()) {
                if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                    crate::serial_println!(
                        "[FSDBG] shell_loop enter sample={} flag={} phase={:?} pending_seq=0x{:016x}",
                        sample + 1,
                        storage_bootstrap_flag() as u8,
                        ctx.phase,
                        ctx.pending_seq_value()
                    );
                } else {
                    crate::serial_println!(
                        "[FSDBG] shell_loop enter sample={} flag={} ctx_lock_busy",
                        sample + 1,
                        storage_bootstrap_flag() as u8
                    );
                }
            }
        }
        if first_entry {
            MAIN_LOOP_LAST_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            PROMPT_REFRESH_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            if shell_storage_bootstrap_drive {
                // 初回ループで storage を 1 ステップ強制駆動し、Grant/Identify の取りこぼしを防ぐ
                let kick = storage_bootstrap_drive_once("main_loop_enter_kick");
                if crate::SHELL_TRACE_ENABLED {
                    crate::serial_println!(
                        "[FSDBG] main_loop_enter_kick pending={} finished={} arm_ms={:?}",
                        kick.pending as u8,
                        kick.finished as u8,
                        kick.arm_ms
                    );
                }
                if kick.pending {
                    MAIN_LOOP_LAST_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
                }
            }
            if !input_probe_done {
                input_probe_done = true;
                // 入力プローブは初回のみだが、実機入力を誤って消費しないように
                // ここでは poll せずにログだけ残す。
                crate::serial_println!(
                    "[SHELL][INPUT] bootstrap_poll skipped backlog={}",
                    drivers::keyboard::ring_backlog_len()
                );
            }
            orch_rt.debug_deadline("main_loop_enter");
        }
        // 進捗が止まっても高負荷時は一時的に 500ms 超の停滞が起きるため、
        // watchdog はフェイルオープンで回復ループを継続する。
        let last_ms = MAIN_LOOP_LAST_MS.load(AtomicOrdering::Relaxed);
        if now_ms_loop.wrapping_sub(last_ms) >= 500 {
            let phase_busy = STORAGE_BOOTSTRAP_CTX
                .try_lock()
                .map(|ctx| !matches!(ctx.phase, StorageBootstrapPhase::Idle))
                .unwrap_or(true);
            let bootstrap_busy = storage_bootstrap_flag() || phase_busy;
            if bootstrap_busy {
                MAIN_LOOP_LAST_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
                crate::serial_println!(
                    "[SHELL][WATCHDOG] main loop busy (bootstrap) now={}ms last={}ms backlog={}",
                    now_ms_loop,
                    last_ms,
                    drivers::keyboard::ring_backlog_len()
                );
            } else {
                crate::serial_println!(
                    "[SHELL][WATCHDOG] main loop stalled now={}ms last={}ms backlog={}",
                    now_ms_loop,
                    last_ms,
                    drivers::keyboard::ring_backlog_len()
                );
                MAIN_LOOP_LAST_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            }
        }
        // 入力ルート生存確認: IRQ リングを再バインドし、一定間隔でプロンプトを再描画
        drivers::keyboard::ensure_irq_ring_bound();
        let last_prompt_ms = PROMPT_REFRESH_MS.load(AtomicOrdering::Relaxed);
        if now_ms_loop.wrapping_sub(last_prompt_ms) >= PROMPT_REFRESH_INTERVAL_MS {
            PROMPT_REFRESH_MS.store(now_ms_loop, AtomicOrdering::Relaxed);
            redraw_line(&line_buf[..line_len], cursor);
        }
        drive_auto_fence_commands();
        let hb = MAIN_LOOP_HB.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if crate::SHELL_TRACE_ENABLED && (hb <= 32 || hb.is_power_of_two()) {
            crate::serial_println!(
                "[SHELL][HB] loop iter={} dirty={} draw_calls={} presents={}",
                hb,
                ui::compositor::is_dirty(),
                ui::compositor::draw_call_count(),
                ui::compositor::present_count()
            );
        }
        // 追加の描画系ヘルスチェック（低頻度）
        hb_count = hb_count.wrapping_add(1);
        if crate::SHELL_TRACE_ENABLED && !gpu_perf_quiet && hb_count & 0x3f == 0 {
            crate::serial_println!(
                "[SHELL][HB2] dirty={} draw_calls={} presents={} stdout_ready={} ping_flag={}",
                ui::compositor::is_dirty(),
                ui::compositor::draw_call_count(),
                ui::compositor::present_count(),
                stdout_ring::is_ready() as u8,
                storage_bootstrap_flag() as u8
            );
            // 入出力の生存確認: stdout ring をドレインし、プロンプトを再描画
            if stdout_ring::is_ready() {
                drain_stdout_to_fb();
                redraw_line(&line_buf[..line_len], cursor);
                ui::compositor::mark_dirty();
                ui_runtime::request_render(RenderRequest::dirty("stdout-ready"));
            }
        }
        // keepalive 強制描画は既定で無効。必要時のみ opt-in する。
        const HB_KEEPALIVE_ENABLED: bool = option_env!("KAGIROI_UI_HB_KEEPALIVE").is_some();
        if HB_KEEPALIVE_ENABLED && !input_critical_bootstrap_visual && (hb_count & 0xff == 0) {
            let active_render = ui::compositor::is_dirty() || ui_runtime::render_pending();
            if active_render {
                ui::compositor::mark_dirty_tag("hb-keepalive");
                ui_runtime::request_render(RenderRequest::dirty("hb-keepalive"));
            }
        }
        // presents が一定時間増えない場合のフェイルセーフ（入力・dirty が無い環境向け）
        if !gpu_perf_quiet {
            static LAST_PRES_MS: AtomicU64 = AtomicU64::new(0);
            static LAST_PRES_CNT: AtomicU32 = AtomicU32::new(0);
            static LAST_RATE_MS: AtomicU64 = AtomicU64::new(0);
            static LAST_RATE_CNT: AtomicU32 = AtomicU32::new(0);
            static RATE_LOG: AtomicU32 = AtomicU32::new(0);
            static RATE_SAMPLE_LOG: AtomicU32 = AtomicU32::new(0);
            static ZERO_STREAK: AtomicU32 = AtomicU32::new(0);
            // 低レート補正は opt-in。既定では無効にして idle 時の不要な描画挿入を抑える。
            const PRESENT_RATE_GUARD_ENABLED: bool =
                option_env!("KAGIROI_UI_PRESENT_RATE_GUARD").is_some();
            let pres = ui::compositor::present_count();
            let now = now_ms_loop;
            let last_ms = LAST_PRES_MS.load(AtomicOrdering::Relaxed);
            let last_pres = LAST_PRES_CNT.load(AtomicOrdering::Relaxed);
            let active_render = ui::compositor::is_dirty() || ui_runtime::render_pending();
            if pres != last_pres {
                LAST_PRES_CNT.store(pres, AtomicOrdering::Relaxed);
                LAST_PRES_MS.store(now, AtomicOrdering::Relaxed);
            } else if active_render
                && !input_critical_bootstrap_visual
                && last_ms != 0
                && now.wrapping_sub(last_ms) >= 2_000
            {
                ui::compositor::mark_dirty_tag("present-guard");
                ui_runtime::request_render(RenderRequest::dirty("present-guard"));
                wait_plan.add_render(WaitSet::TIMER0);
                drain_render_pending_once("present-guard");
                LAST_PRES_MS.store(now, AtomicOrdering::Relaxed);
            }
            // 低レート検知: 一定時間で present 増分が小さい場合も強制描画して可視性を確保
            let rate_last_ms = LAST_RATE_MS.load(AtomicOrdering::Relaxed);
            let rate_last_cnt = LAST_RATE_CNT.load(AtomicOrdering::Relaxed);
            let rate_interval = now.wrapping_sub(rate_last_ms);
            // 約1秒ごとに進行レートをサンプリング
            const RATE_SAMPLE_MS: u64 = 1_000;
            if rate_last_ms == 0 || rate_interval >= RATE_SAMPLE_MS {
                let delta = pres.saturating_sub(rate_last_cnt);
                if PRESENT_RATE_GUARD_ENABLED {
                    let sample = RATE_SAMPLE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                    if sample < 32 || sample.is_power_of_two() {
                        crate::serial_println!(
                            "[GUI] present_rate_sample delta={} pres={} interval_ms={}",
                            delta,
                            pres,
                            rate_interval
                        );
                    }
                    // 低レート（約 <32/秒）なら強制 dirty/present を挿入
                    if active_render
                        && !input_critical_bootstrap_visual
                        && rate_last_ms != 0
                        && delta < 32
                    {
                        let log_sample = RATE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                        if log_sample < 32 || log_sample.is_power_of_two() {
                            crate::serial_println!(
                                "[GUI] present_rate_guard delta={} pres={} interval_ms={}",
                                delta,
                                pres,
                                rate_interval
                            );
                        }
                        ui::compositor::mark_dirty_tag("present-rate");
                        ui::compositor::mark_dirty();
                        ui::compositor::force_present_once();
                        ui_runtime::request_render(RenderRequest::dirty("present-rate"));
                        wait_plan.add_render(WaitSet::TIMER0);
                        drain_render_pending_once("present-rate");
                        drivers::framebuffer::hud_render();
                        LAST_PRES_MS.store(now, AtomicOrdering::Relaxed);
                        LAST_PRES_CNT.store(pres, AtomicOrdering::Relaxed);
                    }
                    // 完全に増えない状態が続く場合の追加フェイルセーフ
                    if active_render
                        && !input_critical_bootstrap_visual
                        && rate_last_ms != 0
                        && delta == 0
                    {
                        let z = ZERO_STREAK.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                        if z >= 2 {
                            crate::serial_println!(
                                "[GUI] present_rate_zero_guard streak={} pres={} interval_ms={}",
                                z,
                                pres,
                                rate_interval
                            );
                            ui::compositor::mark_dirty_tag("present-zero");
                            ui::compositor::mark_dirty();
                            ui::compositor::force_present_once();
                            ui_runtime::request_render(RenderRequest::dirty("present-zero"));
                            wait_plan.add_render(WaitSet::TIMER0);
                            drain_render_pending_once("present-zero");
                            drivers::framebuffer::hud_render();
                            ZERO_STREAK.store(0, AtomicOrdering::Relaxed);
                            LAST_PRES_MS.store(now, AtomicOrdering::Relaxed);
                            LAST_PRES_CNT.store(pres, AtomicOrdering::Relaxed);
                        }
                    } else {
                        ZERO_STREAK.store(0, AtomicOrdering::Relaxed);
                    }
                } else {
                    ZERO_STREAK.store(0, AtomicOrdering::Relaxed);
                }
                LAST_RATE_MS.store(now, AtomicOrdering::Relaxed);
                LAST_RATE_CNT.store(pres, AtomicOrdering::Relaxed);
            }
        }
    (
        pending_storage_bootstrap,
        pager_state,
        reverse_isearch,
        line_buf,
        line_len,
        cursor,
        prompt_drawn_last,
        blink_tick,
        hb_count,
        hb,
        input_probe_done,
        poweroff_armed,
        line_selection_anchor,
        mouse_prev_buttons,
        orch_rt,
        orch_task,
        input_task,
        render_task,
        storage_task,
        storage_ctx,
        wait_plan,
        now_ms_loop,
        idle_stalled,
        idle_wait_nohang,
    )
}

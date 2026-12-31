{
        // caret is drawn in-surface; no extra overlay draw to avoid flicker

        // 軽量テールログ: ループの末尾まで到達しているかを確認（初回のみ）
        {
            static LOOP_TAIL_LOG: AtomicU32 = AtomicU32::new(0);
            let idx = LOOP_TAIL_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if idx < 8 {
                crate::serial_println!(
                    "[GUI] loop_tail iter={} dirty={} dragging={}",
                    idx + 1,
                    ui::compositor::is_dirty(),
                    ui::dispatch::is_dragging()
                );
            }
        }

        // 編集バッファの状態を保存（resume_quick で再入しても入力を保持）
        {
            let mut st = LINE_STATE.lock();
            st.line_buf.clear();
            st.line_buf.extend_from_slice(&line_buf[..line_len]);
            st.line_len = line_len;
            st.cursor = cursor;
        }

        // 次フレームに持ち越すプロンプト描画フラグ
        prompt_drawn_last = prompt_drawn;

        if pending_storage_bootstrap {
            wait_plan.add_storage(WaitSet::IPC_STOR);
            wait_plan.add_render(WaitSet::TIMER0);
        }
        if crate::storage::persistence::has_pending_wait()
            || crate::storage::documents::pending()
            || crate::shell::history_store::pending()
            || crate::runtime::picture::pending()
            || crate::runtime::machine_power::in_progress()
        {
            wait_plan.add(WaitSet::TIMER0);
        }
        // The GPU renderer takes a display size once the request has rested:
        // come back for it instead of sleeping until the next event.
        if crate::drivers::virtio_gpu::display_mode_awaited() {
            wait_plan.add_render(WaitSet::TIMER0);
            idle_wait_nohang = true;
        }
        // SURF v2 が有効でも、入力中にpending damageが無い場合は起床を増やさない。
        let surf2_active = ui::surfv2::is_active();
        let surf2_pending = ui::surfv2::needs_continuous_draw();
        let input_critical_surf = ui::dawn::dawn_runtime_input_critical_background_active();
        let pointer_wait_drain_deferred =
            input_critical_surf && ui_runtime::pointer_recent(orchestrator::monotonic_ms(), 160);
        if surf2_active && (!input_critical_surf || surf2_pending) {
            wait_plan.add_render(WaitSet::TIMER0);
        }
        // ダメージ滞留時は nohang で停止しないようにし、リング消費を継続する。
        if surf2_pending {
            idle_wait_nohang = true;
        }
        let gpu_perf_quiet = crate::runtime::tasks::gpu_perf_visual_quiet_mode();

        // 待機セットのサンプルログ（低頻度）
        {
            static WAIT_SAMPLE: AtomicU32 = AtomicU32::new(0);
            let s = WAIT_SAMPLE.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_quiet && (s < 8 || s.is_power_of_two()) {
                let wait_bits = wait_plan.bits();
                let rp = ui_runtime::render_pending();
                let dirty_now = ui::compositor::is_dirty();
                crate::serial_println!(
                    "[SHELL][WAIT] sample={} wait=0x{:x} dirty={} render_pending={} hb={}",
                    s + 1,
                    wait_bits,
                    dirty_now,
                    rp as u8,
                    MAIN_LOOP_HB.load(AtomicOrdering::Relaxed)
                );
            }
        }
        // ループ末尾で render_pending が残っている場合は必ずドレインして取りこぼしを防ぐ
        if ui_runtime::render_pending() {
            let now_ms = orchestrator::monotonic_ms();
            let age = ui_runtime::render_pending_age_ms(now_ms);
            if age >= 200 {
                crate::serial_println!(
                    "[GUI][renderq] pending_tail age_ms={} qlen={} last={}",
                    age,
                    ui_runtime::snapshot().render_len,
                    ui_runtime::snapshot().last_render_reason
                );
                drain_render_pending_once("render-pending-tail");
            }
        }
        if idle_wait_nohang {
            hooks.hint_nohang();
        }
        if crate::orchestrator::spawn::orch_run_pending_take() {
            let _ = crate::runtime::service_kick::service_kick(
                crate::runtime::progress::ServiceId::Orchestrator,
                crate::runtime::service_kick::ServiceKickReason::SpawnRequestQueued,
            );
            hooks.hint_nohang();
        }
        let cache_witness = CacheWitness::capture("shell_wait");
        wait_plan.add_storage(cache_witness.wait_hint());
        cache_witness.drain_once("shell_wait");
        let stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
        let phase_snapshot = STORAGE_BOOTSTRAP_CTX.lock().phase;
        input_nudge_before_wait("shell_wait", &mut wait_plan);
        // IRQ リングは割り込みで起きないため、非 x86 では常に TIMER を併用してポーリングを継続する。
        #[cfg(not(target_arch = "x86_64"))]
        {
            if gpu_perf_quiet {
                let now = orchestrator::monotonic_ms();
                orch_rt.arm_timer(now.saturating_add(1));
                idle_wait_nohang = true;
                hooks.hint_nohang();
            }
        }
        // Wayland/GTK4 実行中は待機レイテンシを詰め、描画 cadence の落ち込みを防ぐ。
        let mut gtk_frame_critical = false;
        let mut gtk_pre_client_runtime_bootstrap = false;
        let mut gtk_pre_hello_runtime_handoff = false;
        let mut gtk_prewindow_activation_handoff = false;
        {
            let now = orchestrator::monotonic_ms();
            let wl = crate::runtime::tasks::wayland_runtime_snapshot();
            static GTK_WAIT_STAGE_LOG: AtomicU32 = AtomicU32::new(0);
            let gtk_wait_sample = {
                let n = GTK_WAIT_STAGE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                !gpu_perf_quiet && (n < 8 || n.is_power_of_two())
            };
            if gtk_wait_sample {
                crate::serial_println!(
                    "[GUI][wait] stage=wayland_snapshot now_ms={} listener_ready={} runtime_count={} clients={} lead_pid={} lead_state={:?} aux_pid={} aux2_pid={}",
                    now,
                    if wl.listener_ready { 1 } else { 0 },
                    wl.runtime_count,
                    wl.total_clients,
                    wl.lead_pid,
                    wl.lead_state,
                    wl.aux_pid,
                    wl.aux2_pid
                );
            }
            let gtk_listener_ready = wl.listener_ready;
            // A connection or a client's send wakes the loop: the listeners
            // and the clients are armed (stage U-3).
            if gtk_listener_ready && crate::runtime::tasks::wayland_runtime_arm_wake() {
                wait_plan.add_storage(WaitSet::IPC_STOR);
            }
            let gtk_runtime_active = wl.runtime_count > 0 || wl.total_clients > 0;
            gtk_pre_client_runtime_bootstrap = gtk_listener_ready
                && wl.runtime_count > 0
                && wl.total_clients == 0
                && wl.dbus_client_peers == 0;
            gtk_pre_hello_runtime_handoff = gtk_listener_ready
                && wl.runtime_count > 0
                && wl.total_clients == 0
                && wl.dbus_client_peers > wl.dbus_sessions;
            gtk_prewindow_activation_handoff =
                crate::runtime::tasks::wayland_runtime_prewindow_activation_pending(&wl);
            if gtk_pre_client_runtime_bootstrap
                || gtk_pre_hello_runtime_handoff
                || gtk_prewindow_activation_handoff
            {
                // step_render normally drives the full Wayland service tick.
                // However, once a first surface exists but window progress is still
                // pending, some runs stop re-entering step_render often enough to
                // reopen the provisional-surface quiet window. In that phase we need
                // the full service tick from wait-path so DBus/data/bootstrap work
                // can keep advancing, not just control-plane maintenance.
                if gtk_prewindow_activation_handoff {
                    crate::runtime::tasks::wayland_runtime_service_tick(now);
                } else {
                    crate::runtime::tasks::wayland_runtime_control_tick(now);
                }
            }
            if gtk_runtime_active && gtk_wait_sample {
                crate::serial_println!(
                    "[GUI][wait] stage=runtime_active_snapshot now_ms={} runtime_count={} clients={} lead_pid={} lead_state={:?} dbus_sessions={} window_progress_clients={} first_toplevel_ms={}",
                    now,
                    wl.runtime_count,
                    wl.total_clients,
                    wl.lead_pid,
                    wl.lead_state,
                    wl.dbus_sessions,
                    wl.window_progress_clients,
                    wl.first_toplevel_ms
                );
            }
            if !gpu_perf_quiet && gtk_runtime_active {
                wait_plan.add_render(WaitSet::TIMER0);
                // 既存 deadline より短い期限を優先して arm し、低FPS化を回避する。
                orch_rt.arm_timer(now.saturating_add(2));
            } else if !gpu_perf_quiet && gtk_listener_ready {
                // Listener only, no runtime or client: the duty is the
                // listening sockets' accept poll (a listening socket has no
                // readiness wake), on the input poll's period.
                wait_plan.add_render(WaitSet::TIMER0);
                orch_rt.arm_timer(now.saturating_add(crate::ui::task::INPUT_POLL_IDLE_MS));
            }
            if !gpu_perf_quiet && gtk_runtime_active {
                // Presence is diagnostic state, not pending local work. The
                // normal wait boundary must let runnable clients execute.
                gtk_frame_critical = true;
            }
        }
        // Nothing wakes the shell for what a program wrote or for the end of
        // one: while something is run or followed, it looks again soon. The
        // program list is read in the steps left over.
        {
            let now = orchestrator::monotonic_ms();
            let pressed = ui_runtime::input_recent(now, 500);
            let mut look = [
                crate::runtime::run_job::next_look(now),
                crate::runtime::launch_report::next_look(now),
                crate::shell::commands::pkg_live_next(now),
                crate::runtime::files::next_look(now),
            ];
            if !pressed && matches!(
                    crate::orchestrator::orchestrator_state(),
                    OrchestratorState::Runtime
                ) && crate::shell::program_catalog::reading() {
                crate::shell::program_catalog::tick();
                look[0] = Some(now.saturating_add(1));
            }
            if let Some(at) = look.into_iter().flatten().min() {
                wait_plan.add_render(WaitSet::TIMER0);
                orch_rt.arm_timer(at);
            }
        }
        // ポインタ/キー入力が直近で続いている間は wait 停滞を避ける。
        {
            let now = orchestrator::monotonic_ms();
            if ui_runtime::input_recent(now, 90) {
                wait_plan.add_render(WaitSet::TIMER0);
                orch_rt.arm_timer(now.saturating_add(1));
                idle_wait_nohang = true;
                hooks.hint_nohang();
            }
        }
        let mut input_backlog_critical = false;
        // Headless/autoscript command injection can leave hundreds of key events
        // queued. If the shell enters a blocking wait while backlog remains, a
        // long command can stall before Enter reaches the line editor. Keep the
        // wait boundary explicit but non-blocking until the input queues drain.
        {
            let key_backlog = drivers::keyboard::ring_backlog_len();
            let input_queue_len = ui_runtime::snapshot().input_len;
            if key_backlog > 0 || input_queue_len > 0 {
                input_backlog_critical = true;
                wait_plan.add_input(WaitSet::IRQ_KBD | WaitSet::IRQ_OTHER);
                wait_plan.add_render(WaitSet::TIMER0);
                let now = orchestrator::monotonic_ms();
                orch_rt.arm_timer(now.saturating_add(1));
                idle_wait_nohang = true;
                hooks.hint_nohang();
                static INPUT_BACKLOG_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
                let n = INPUT_BACKLOG_WAIT_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                if !gpu_perf_quiet && (n < 8 || n.is_power_of_two()) {
                    crate::serial_println!(
                        "[SHELL][WAIT] input_backlog_nohang key_backlog={} input_queue_len={} wait=0x{:x}",
                        key_backlog,
                        input_queue_len,
                        wait_plan.bits()
                    );
                }
            }
        }
        // 待機に入る直前に描画が停滞していないかを軽くチェック
        liveness_nudge_before_wait("shell_wait", &mut wait_plan);
        // 低頻度のキープアライブ描画を挿入して present を進める（過剰描画を防ぐためサンプリング）
        {
            static KEEPALIVE_CNT: AtomicU32 = AtomicU32::new(0);
            let n = KEEPALIVE_CNT.fetch_add(1, AtomicOrdering::Relaxed);
            let now_ms = orchestrator::monotonic_ms();
            let pending = ui_runtime::render_pending();
            let pending_age_ms = ui_runtime::render_pending_age_ms(now_ms);
            // pending が滞留した時だけ軽い nudge を行い、無駄な full present を避ける。
            if !pointer_wait_drain_deferred && n.is_multiple_of(3) && pending && pending_age_ms >= 64
            {
                ui_runtime::request_render(RenderRequest::dirty("wait-keepalive"));
                wait_plan.add_render(WaitSet::TIMER0);
                drain_render_pending_once("wait-keepalive");
            } else if !pointer_wait_drain_deferred {
                drain_render_pending_once("shell_wait");
            }
        }
        // 待機直前の状態を低頻度で記録し、停滞時の手掛かりにする
        {
            static SAVE_RETURN_LOG: AtomicU32 = AtomicU32::new(0);
            let s = SAVE_RETURN_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_quiet && (s < 8 || s.is_multiple_of(512)) {
                crate::serial_println!(
                    "[FSDBG] wait_snapshot reason={} idx={} wait=0x{:x} render_pending={} dirty={} draws={} pres={}",
                    "shell_wait",
                    s + 1,
                    wait_plan.bits(),
                    ui_runtime::render_pending() as u8,
                    ui::compositor::is_dirty() as u8,
                    ui::compositor::draw_call_count(),
                    ui::compositor::present_count()
                );
            }
        }
        {
            static SAVE_RETURN_TRACE_LOG: AtomicU32 = AtomicU32::new(0);
            let n = SAVE_RETURN_TRACE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_quiet && (n < 8 || n.is_power_of_two()) {
                crate::serial_println!(
                    "[SHELL][TRACE] save_return reason={} wait=0x{:x} flag={} phase={:?} cache_len={} cache_peek=0x{:016x} wait_seq=0x{:016x}",
                    "shell_wait",
                    wait_plan.bits(),
                    storage_bootstrap_flag() as u8,
                    phase_snapshot,
                    stats.cache_len,
                    crate::runtime::tasks::storage_completion_cache_peek_seq().unwrap_or(0),
                    stats.wait_seq
                );
            }
        }
        // Storage bootstrap の実駆動は shell loop では行わず、待機集合のみ維持する。
        let shell_storage_bootstrap_drive = storage_auto_bootstrap_enabled();

        // bootstrap が pending の場合は待ちに入る前に最低 1 ステップ駆動し、タイマも必ず arm する
        {
            let storage_busy = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                storage_bootstrap_flag() || !matches!(ctx.phase, StorageBootstrapPhase::Idle)
            };
            if storage_busy {
                if shell_storage_bootstrap_drive {
                    let outcome = storage_bootstrap::storage_bootstrap_drive_once("save_and_return");
                    if outcome.pending {
                        let arm = orch_rt.now_ms().saturating_add(
                            outcome
                                .arm_ms
                                .unwrap_or(storage_bootstrap::STORAGE_BOOTSTRAP_TICK_MS),
                        );
                        let deadline = match orch_rt.take_deadline_ms() {
                            Some(d) => core::cmp::min(d, arm),
                            None => arm,
                        };
                        orch_rt.arm_timer(deadline);
                    }
                }
                wait_plan.add_storage(WaitSet::IPC_STOR);
                wait_plan.add_render(WaitSet::TIMER0);
            }
        }
        let now = crate::orchestrator::monotonic_ms();
        MAIN_LOOP_LAST_MS.store(now, AtomicOrdering::Relaxed);
        ctx.pending_storage_bootstrap = pending_storage_bootstrap;
        ctx.line_len = line_len;
        ctx.cursor = cursor;
        ctx.prompt_drawn_last = prompt_drawn_last;
        ctx.blink_tick = blink_tick;
        ctx.hb_count = hb_count;
        ctx.input_probe_done = input_probe_done;
        ctx.poweroff_armed = poweroff_armed;
        ctx.line_selection_anchor = line_selection_anchor;
        ctx.mouse_prev_buttons = mouse_prev_buttons;
        ctx.pager_state = pager_state;
        ctx.reverse_isearch = reverse_isearch;
        // timer 未武装のまま待ちに入らないよう、安全側で軽量アームする。
        // macOS/HVF の HMP/QMP mouse input は IRQ wake として見えない場合が
        // あるため、mouse wait 中だけ 1ms poll に寄せて pointer latency を守る。
        let now_for_wait_arm = orchestrator::monotonic_ms();
        // While the pointer is idle its IRQ wake and the shell's own deadlines
        // are enough; the 1ms poll is a deadline only while it moves.
        let mouse_wait_armed = (wait_plan.bits() & WaitSet::IRQ_MOUSE.bits())
            == WaitSet::IRQ_MOUSE.bits()
            && ui_runtime::pointer_recent(now_for_wait_arm, 500);
        if mouse_wait_armed {
            orch_rt.arm_timer(now_for_wait_arm.saturating_add(1));
        }
        // single-core では IRQ 偏りで待機復帰が詰まりやすいため、
        // 明示的に TIMER0 を待機集合へ入れて main loop の再開機会を維持する。
        if libos_common::scheduler::default_affinity_mask().count_ones() <= 1 {
            wait_plan.add_render(WaitSet::TIMER0);
        }
        {
            static GTK_WAIT_DRAIN_LOG: AtomicU32 = AtomicU32::new(0);
            let n = GTK_WAIT_DRAIN_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_quiet && (n < 8 || n.is_power_of_two()) {
                crate::serial_println!(
                    "[GUI][wait] stage=drain_pending_enter gtk_frame_critical={} wait=0x{:x}",
                    if gtk_frame_critical { 1 } else { 0 },
                    wait_plan.bits()
                );
            }
        }
        // GTK bootstrap and first DBus AUTH/HELLO handoff already get explicit service ticks
        // from step_render. Draining the generic progress queue here can pin the shell loop
        // inside a long runtime bootstrap exactly when the bus handshake needs service time.
        if !gtk_pre_client_runtime_bootstrap
            && !gtk_pre_hello_runtime_handoff
            && !gtk_prewindow_activation_handoff
        {
            if !gpu_perf_quiet {
                progress::drain_pending("shell_wait");
            }
        }
        {
            static GTK_WAIT_DRAIN_DONE_LOG: AtomicU32 = AtomicU32::new(0);
            let n = GTK_WAIT_DRAIN_DONE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_quiet && (n < 8 || n.is_power_of_two()) {
                crate::serial_println!(
                    "[GUI][wait] stage=drain_pending_exit gtk_frame_critical={} wait=0x{:x}",
                    if gtk_frame_critical { 1 } else { 0 },
                    wait_plan.bits()
                );
            }
        }
        // progress drive 後に入ってきた描画要求を取りこぼさない
        if !gpu_perf_quiet && !pointer_wait_drain_deferred {
            drain_render_pending_once("shell_wait-tail");
        }
        // The GPU returns control-queue fences independently of keyboard and
        // Wayland activity. Service completed entries before sleeping, and arm
        // the next frame even after this frame consumed all desktop damage.
        if crate::drivers::virtio_gpu::poll_dawn_desktop() {
            ui::compositor::mark_dirty_tag("virgl_deferred_damage");
        }
        crate::runtime::tasks::service_dawn_boot_frame();
        crate::drivers::virtio_gpu::compare_idle_dawn_sample();
        let pending_sample = crate::drivers::virtio_gpu::poll_dawn_window_sample();
        let pending_gpu = pending_sample || crate::drivers::virtio_gpu::dawn_frame_in_flight();
        let animating=ui::window::shell_boot_active() || ui::window::shell_fx_active()
            || ui::window::shell_in_motion() || ui::window::shell_sliding()
            || ui::window::shell_flying() || ui::compositor::windows_rising();
        // A drag held above or below the terminal scrolls it on time.
        ui::terminal::tuning::step(now);
        if let Some(at) = ui::terminal::tuning::deadline() {
            wait_plan.add(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        if let Some(at) = ui::terminal::selection_autoscroll_deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // So does what the Memo window does on its own: its caret's blink,
        // and keeping what was typed and not saved.
        if let Some(at) = ui::memo::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // And what moves in the window of the files.
        if let Some(at) = ui::files::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The sheet of what is open comes, goes and is looked at again.
        if let Some(at) = ui::shell_overview::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The first guide comes, turns its pages and settles what is chosen.
        if let Some(at) = ui::shell_welcome::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The cards of the notices move, run out and fold on time.
        if let Some(at) = ui::shell_toast::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The search comes, grows and goes at the display's pace.
        if let Some(at) = ui::shell_search::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // A card of the bar comes, goes over to the next sign and goes.
        if let Some(at) = ui::shell_bar::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The signs of the dock move at the display's pace.
        if let Some(at) = ui::shell_dock::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The candidates for a client's field wait no longer for its caret.
        if let Some(at) = ui::client_ime::deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // So does the wash of a chosen row on its way to its new row.
        if let Some(at) = ui::shell_palette::slide_deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // The caret's next blink is drawn on time, not at some later wake.
        if let Some(at) = ui::terminal::caret_blink_deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        // So is the next frame of what moves in the terminal's assist.
        if let Some(at) = ui::terminal::assist_deadline() {
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(at);
        }
        if pending_gpu || animating {
            let now=orchestrator::monotonic_ms();
            let pacer=ui_runtime::frame_pacer();
            let deadline=if pending_gpu { now.saturating_add(1) }
              else {pacer.last_frame_ms().saturating_add(pacer.budget_ms()).max(now.saturating_add(1))};
            wait_plan.add_render(WaitSet::TIMER0);
            orch_rt.arm_timer(deadline);
        }
        let waitset = wait_plan.ensure();
        log_flow_step_span("shell_wait", now, waitset);

        // SURF v2: idle で pending に落ちる前にダメージ取り込みを進める
        if surf2_active {
            ui::surfv2::os_demo_tick();
            ui::surfv2::tick_input_budgeted(input_critical_surf);
        }
        if input_backlog_critical {
            // Input backlog is local shell work. Do not enter the cooperative
            // wait boundary while queued key events still need the line editor;
            // re-enter the shell loop and drain the bounded key batches instead.
            crate::orchestrator::spawn::observe_shell_step_exit();
            return kagiroi_rt::permit::ready(());
        }
        // A connected/mapped client alone must not keep this protected UI task
        // runnable. Enter the existing wait/dispatch boundary after local work.
        // TIMER0 ends at the earliest deadline the shell armed, not the next tick.
        match orch_rt.peek_deadline_ms() {
            Some(deadline) if waitset.contains(WaitSet::TIMER0) => {
                let now = orchestrator::monotonic_ms();
                kagiroi_rt::permit::pending_with_timeout(
                    waitset,
                    deadline.saturating_sub(now).max(1),
                )
            }
            _ => kagiroi_rt::permit::pending(waitset),
        }
}

{
        let gpu_perf_quiet = crate::runtime::tasks::gpu_perf_visual_quiet_mode();
        // Direct-QEMU auth projection owns the opaque UART lease while armed.
        // Progress it before every command-admission or input-backlog path;
        // the unarmed Waiting state is intentionally a no-op.
        crate::runtime::tasks::guest_codex_auth_projection_tick(now_ms_loop);
        let _ = crate::runtime::tasks::guest_codex_auth_projection_emit_pending_v1();
        // The Mac's display lane looks at the UART on its own deadline.
        if let Some(due) = crate::runtime::tasks::host_view::tick(now_ms_loop) {
            orch_rt.arm_timer(due);
        }
        // M5 新 DoD では自動 poweroff 不要。将来再有効化する場合は AUTO_POWEROFF_ENABLED を true にする。
        if AUTO_POWEROFF_ENABLED {
            // poweroff をメインループ開始直後に判定し、待ちセットに入る前に必ずアームする
            let (storage_phase_now, storage_pending_seq_snapshot) = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                (ctx.phase, ctx.pending_seq_value())
            };
            let storage_pending_flag = storage_bootstrap_flag();
            let storage_bootstrap_done = storage_bootstrap::storage_bootstrap_done();
            {
                static AUTO_LOG: AtomicUsize = AtomicUsize::new(0);
                let s = AUTO_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                if s < 16 {
                    crate::serial_println!(
                        "[SHELL][AUTO] probe sample={} armed={} done={} phase={:?} pending_flag={} pending_seq=0x{:016x}",
                        s + 1,
                        poweroff_armed as u8,
                        storage_bootstrap_done as u8,
                        storage_phase_now,
                        storage_pending_flag as u8,
                        storage_pending_seq_snapshot
                    );
                }
            }
            if !poweroff_armed
                && ((matches!(storage_phase_now, StorageBootstrapPhase::Mount)
                    && !storage_pending_flag
                    && storage_pending_seq_snapshot == 0)
                    || (storage_bootstrap_done
                        && matches!(
                            storage_phase_now,
                            StorageBootstrapPhase::Idle | StorageBootstrapPhase::Mount
                        )))
            {
                poweroff_armed = true;
                let seq = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                crate::serial_println!(
                    "[SHELL][AUTO] poweroff arm early seq={} gate={} done={}",
                    seq,
                    storage_command_phase_allows_execution() as u8,
                    storage_bootstrap_done as u8
                );
                shell_storage_log("auto_poweroff_arm", |log| {
                    log.seq(seq);
                    log.phase(storage_bootstrap_phase_label(storage_phase_now));
                    log.bool_flag("done", storage_bootstrap_done);
                    log.note("path", "early");
                });
                if storage_command_phase_allows_execution() {
                    handle_command_vec_with_meta(
                        &POWEROFF_CMD,
                        false,
                        seq,
                        DISPATCH_SOURCE_INTERNAL,
                    );
                } else {
                    enqueue_deferred_command(&POWEROFF_CMD, storage_phase_now);
                }
            }
        }
        // KLog2 producer hot path から IO を外したまま、cold path で DiagnosticsOS log mesh へ
        // binary chunk fragment を少量ずつ流す。
        let _ = crate::trace::klog2::drain_log_mesh_tick();
        #[cfg(feature = "verify-net-namespace")]
        net_namespace_verify_tick();
        // Shell sub-steps report their wait and deadline; only this Permit task
        // turns them into its one Pending (RT04: no second task contract).
        let orch_step = orch_task.step(orchestrator::monotonic_ms());
        if let Some(due) = orch_step.due_ms {
            orch_rt.arm_timer(due);
        }
        if !orch_step.progressed {
            // orch_task が pending の場合でも入力を軽く吸い上げて virtio-input を枯らさない
            if !gpu_perf_quiet {
                for _ in 0..4 {
                    if let Some(ev) = keyboard::poll_event() {
                        ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                    } else {
                        break;
                    }
                }
            }
            wait_plan.add(orch_step.wait);
        }
        // DisplayRuntime は最短 deadline を 1 つだけ保持するので、ここで TIMER を確実にアームする
        // A deadline exists only when a sub-step or duty asked for one; with
        // none, the shell waits for its events (no safety tick).
        if let Some(deadline) = orch_rt.take_deadline_ms() {
            let now = orchestrator::monotonic_ms();
            let arm = core::cmp::max(deadline, now.saturating_add(1));
            orch_rt.arm_timer(arm);
            wait_plan.add_render(WaitSet::TIMER0);
        }
        if !gpu_perf_quiet {
            // 入力ポーリング Task
            let mut input_witness = InputWitness::capture();
            let mut pointer_witness = PointerWitness::capture();
            let input_step = input_task.step();
            if let Some(due) = input_step.due_ms {
                orch_rt.arm_timer(due);
            }
            input_witness.observe_after();
            pointer_witness.observe_after();
            if !input_step.progressed {
                // wait に入る前に軽量ポーリングでキー遅延を緩和
                for _ in 0..4 {
                    if let Some(ev) = keyboard::poll_event() {
                        ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                    } else {
                        break;
                    }
                }
                // 入力待機中の keepalive 描画は opt-in（既定無効）。
                const INPUT_PENDING_KEEPALIVE: bool =
                    option_env!("KAGIROI_UI_INPUT_PENDING_KEEPALIVE").is_some();
                if INPUT_PENDING_KEEPALIVE
                    && !ui_runtime::render_pending()
                    && !ui::compositor::is_dirty()
                {
                    ui::compositor::mark_dirty_tag("input-pending");
                    ui::compositor::force_present_once();
                    ui_runtime::request_render(RenderRequest::dirty("input-pending"));
                    wait_plan.add_render(WaitSet::TIMER0);
                }
                drain_render_pending_once("input_pending");
            }
            input_witness.enforce(&mut wait_plan);
            pointer_witness.enforce(&mut wait_plan);
            if !input_step.progressed {
                wait_plan.add(input_step.wait);
            }
            input_witness.seal(&wait_plan);
            pointer_witness.seal(&wait_plan);
        }
        // 描画 Task（dirty 集約）
        crate::runtime::tasks::service_dawn_boot_frame();
        let render_step = render_task.step();
        if let Some(due) = render_step.due_ms {
            orch_rt.arm_timer(due);
        }
        if !render_step.progressed {
            // Pointer latency is user-visible. Keep IRQ_MOUSE armed even
            // when this loop did not just observe motion so the next
            // move can wake the shell without waiting for a timer poll.
            wait_plan.add(render_step.wait);
        }
        // render_pending が一定時間以上残留した場合は強制ドレインして停滞を避ける
        if ui_runtime::render_pending() {
            let now_ms = orchestrator::monotonic_ms();
            let age = ui_runtime::render_pending_age_ms(now_ms);
            if age >= 200 {
                let snap = ui_runtime::snapshot();
                crate::serial_println!(
                    "[GUI][renderq] pending_guard age_ms={} qlen={} last={}",
                    age,
                    snap.render_len,
                    snap.last_render_reason
                );
                drain_render_pending_once("render-pending-guard");
            }
        }
        // Storage 制御は shell loop から切り離し、描画優先で進める。
        let storage_status = storage_bootstrap::storage_bootstrap_status();
        let storage_terminal = matches!(
            storage_status,
            storage_bootstrap::StorageBootstrapStatus::Ready
                | storage_bootstrap::StorageBootstrapStatus::NoDevice
                | storage_bootstrap::StorageBootstrapStatus::Degraded(_)
        );
        let shell_storage_bootstrap_drive = storage_auto_bootstrap_enabled();
        if shell_storage_bootstrap_drive {
            // StorageBootstrapTask を単回評価（バックログ高い場合は Idle ならスキップ）
            // Identify completion が queue/cache に滞留している場合は強制的に IdentifyWait へ遷移させる
            let wg_stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
            if !storage_terminal && wg_stats.cache_len > 0 {
                if let Some(seq) = crate::runtime::tasks::storage_completion_cache_peek_seq()
                    .and_then(core::num::NonZeroU64::new)
                {
                    let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                    if !matches!(
                        ctx.phase,
                        StorageBootstrapPhase::IdentifyWait { .. }
                            | StorageBootstrapPhase::Mount
                            | StorageBootstrapPhase::Idle
                    ) {
                        ctx.phase = StorageBootstrapPhase::IdentifyWait { pending: seq };
                        STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
                        if crate::SHELL_TRACE_ENABLED {
                            crate::serial_println!(
                                "[FSDBG] storage force IdentifyWait seq=0x{:016x} cache_len={}",
                                seq.get(),
                                wg_stats.cache_len
                            );
                        }
                    }
                }
            }
            let storage_should_step = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                storage_bootstrap_flag()
                    || (!storage_terminal
                        && (wg_stats.cache_len > 0
                            || !matches!(ctx.phase, StorageBootstrapPhase::Idle)))
            };
            {
                static STORAGE_LOOP_LOG: AtomicUsize = AtomicUsize::new(0);
                let sample = STORAGE_LOOP_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                if crate::SHELL_TRACE_ENABLED
                    && !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                    && (sample < 32 || sample.is_power_of_two())
                {
                    let stats = wg_stats;
                    let cache_peek =
                        crate::runtime::tasks::storage_completion_cache_peek_seq().unwrap_or(0);
                    let (phase_snapshot, pending_seq_snapshot) = {
                        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                        (ctx.phase, ctx.pending_seq_value())
                    };
                    crate::serial_println!(
                        "[SHELL][TRACE] storage_loop sample={} should_step={} flag={} phase={:?} seq=0x{:016x} cache_len={} cache_peek=0x{:016x} wait_seq=0x{:016x}",
                        sample + 1,
                        storage_should_step as u8,
                        storage_bootstrap_flag() as u8,
                        phase_snapshot,
                        pending_seq_snapshot,
                        stats.cache_len,
                        cache_peek,
                        stats.wait_seq
                    );
                }
            }
            // cache が溜まっている場合は即座に drain を試み、IdentifyWait を駆動する
            {
                let stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
                if !storage_terminal && stats.cache_len > 0 {
                    storage_bootstrap::resume_dispatch_and_drain("shell_loop_cache_drain");
                    let phase = {
                        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                        ctx.phase
                    };
                    if !matches!(phase, StorageBootstrapPhase::IdentifyWait { .. }) {
                        let ctrl = storage_bootstrap::storage_bootstrap_identify_wait();
                        crate::serial_println!(
                            "[SHELL][TRACE] identify_wait_inline ctrl={:?} cache_len={} wait_seq=0x{:016x}",
                            ctrl,
                            stats.cache_len,
                            stats.wait_seq
                        );
                    }
                }
            }
            // ループが長時間静止しても進めるためのフェイルセーフドライブ
            {
                static STORAGE_FORCE_DRIVE_TICK: AtomicUsize = AtomicUsize::new(0);
                let tick = STORAGE_FORCE_DRIVE_TICK.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                if !storage_terminal && tick.is_multiple_of(32) {
                    let ctx_snap = {
                        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                        (ctx.phase, ctx.pending_seq_value())
                    };
                    if !(storage_bootstrap_done()
                        && matches!(ctx_snap.0, StorageBootstrapPhase::Idle))
                    {
                        storage_bootstrap_request("shell_loop_force");
                        let outcome =
                            storage_bootstrap::storage_bootstrap_drive_once("shell_loop_force");
                        if crate::SHELL_TRACE_ENABLED {
                            crate::serial_println!(
                                "[FSDBG] shell_loop force_drive tick={} phase={:?} pending_seq=0x{:016x} pending={} finished={} arm_ms={:?}",
                                tick,
                                ctx_snap.0,
                                ctx_snap.1,
                                outcome.pending as u8,
                                outcome.finished as u8,
                                outcome.arm_ms
                            );
                        }
                    }
                }
            }
            // Grant 以降に進まない場合の観測用ログ（軽量サンプル）
            if storage_should_step {
                static STORAGE_TASK_STEP_LOG: AtomicUsize = AtomicUsize::new(0);
                let sample = STORAGE_TASK_STEP_LOG.fetch_add(1, AtomicOrdering::Relaxed);
                if crate::SHELL_TRACE_ENABLED && (sample < 32 || sample.is_power_of_two()) {
                    let guard_stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
                    let cache_peek =
                        crate::runtime::tasks::storage_completion_cache_peek_seq().unwrap_or(0);
                    if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                        let pending_seq = ctx.phase.pending_seq().map(|v| v.get()).unwrap_or(0);
                        crate::serial_println!(
                            "[FSDBG] storage_task step enter sample={} flag={} phase={:?} pending_seq=0x{:016x} cache_len={} cache_peek=0x{:016x} wait_seq=0x{:016x}",
                            sample + 1,
                            storage_bootstrap_flag() as u8,
                            ctx.phase,
                            pending_seq,
                            guard_stats.cache_len,
                            cache_peek,
                            guard_stats.wait_seq
                        );
                    } else {
                        crate::serial_println!(
                            "[FSDBG] storage_task step enter sample={} flag={} ctx_lock_busy cache_len={} cache_peek=0x{:016x} wait_seq=0x{:016x}",
                            sample + 1,
                            storage_bootstrap_flag() as u8,
                            guard_stats.cache_len,
                            cache_peek,
                            guard_stats.wait_seq
                        );
                    }
                }
            }
            if storage_should_step {
                // 1ループで最大4ステップまで駆動し、TIMER/IPC待ちが発生したら打ち切る
                #[cfg(feature = "task-permit-runner")]
                {
                    // cache が残っていれば強制 1 ステップ（Identify completion 取りこぼし防止）
                    let stats = crate::runtime::tasks::storage_wait_guard_stats_snapshot();
                    if stats.cache_len > 0 {
                        let outcome = storage_bootstrap_drive_once("main_loop_drive_cache");
                        crate::serial_println!(
                            "[SHELL][TRACE] shell_loop drive_cache pending={} finished={} arm_ms={:?}",
                            outcome.pending as u8,
                            outcome.finished as u8,
                            outcome.arm_ms
                        );
                    }
                    // PermitRunner でブロックしないよう、非同期キックだけ実行
                    for drive_iter in 0..4 {
                        let outcome = storage_bootstrap_drive_once("main_loop_drive");
                        if crate::SHELL_TRACE_ENABLED {
                            crate::serial_println!(
                                "[FSDBG] shell_loop drive_iter={} pending={} finished={} arm_ms={:?}",
                                drive_iter,
                                outcome.pending as u8,
                                outcome.finished as u8,
                                outcome.arm_ms
                            );
                        }
                        if outcome.pending {
                            wait_plan.add_storage(WaitSet::IPC_STOR);
                            wait_plan.add_render(WaitSet::TIMER0);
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
                        if outcome.finished {
                            break;
                        }
                        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                            if matches!(ctx.phase, StorageBootstrapPhase::Idle) {
                                break;
                            }
                        }
                        if !outcome.pending {
                            break;
                        }
                    }
                }
                #[cfg(not(feature = "task-permit-runner"))]
                {
                    for _ in 0..4 {
                        let mut should_break = false;
                        match storage_task.step(storage_ctx, orch_rt) {
                            TaskPoll::Ready(_) => {
                                should_break = true;
                            }
                            TaskPoll::Pending(ws) => {
                                if !ws.contains(WaitSet::CANCEL) {
                                    wait_plan.add(ws);
                                    should_break = true;
                                }
                            }
                        }
                        // Phase が Idle に戻ったら抜ける（flag の一時的な揺れに左右されない）
                        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                            if matches!(ctx.phase, StorageBootstrapPhase::Idle) {
                                should_break = true;
                            }
                        }
                        if should_break {
                            break;
                        }
                    }
                }
            }
        }
        if (hb & 0x1f) == 0 {
            let _ = namespace_registry::contains_flavor(LibOsFlavor::Storage);
        }
        let loop_sample = MAIN_LOOP_HEARTBEAT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if should_log_loop_sample(loop_sample, POLL_BATCH_LOG_LIMIT) {
            let ctx_snapshot = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                (ctx.phase, ctx.pending_seq_value())
            };
            if loop_sample < 8 || loop_sample.is_power_of_two() {
                crate::serial_println!(
                    "[SHELL] main loop enter sample={} pending_ping={} swap_pending={} ctx_phase={:?} ctx_seq=0x{:016x}",
                    loop_sample + 1,
                    pending_storage_bootstrap as u8,
                    STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst) as u8,
                    ctx_snapshot.0,
                    ctx_snapshot.1
                );
            }
        }
        // 低頻度のループ健全性ログ: 長時間実行時にも周回しているかを可視化
        let gpu_perf_quiet = crate::runtime::tasks::gpu_perf_visual_quiet_mode();
        if !gpu_perf_quiet && (loop_sample < 8 || (loop_sample & 0xfff) == 0) {
            crate::serial_println!(
                "[SHELL][HB3] loop_iter={} wait=0x{:x} draws={} presents={}",
                loop_sample + 1,
                wait_plan.bits(),
                ui::compositor::draw_call_count(),
                ui::compositor::present_count()
            );
        }
        // 描画停止切り分け: 毎ループ dirty/draw/present をサンプリング
        {
            let d = ui::compositor::is_dirty();
            let draws = ui::compositor::draw_call_count();
            let pres = ui::compositor::present_count();
            if crate::SHELL_TRACE_ENABLED && !gpu_perf_quiet && (loop_sample < 32 || loop_sample.is_power_of_two()) {
                crate::serial_println!(
                    "[SHELL][HB2] loop_sample={} dirty={} draw_calls={} presents={}",
                    loop_sample + 1,
                    d,
                    draws,
                    pres
                );
            }
        }
        let ctx_snapshot = {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            (ctx.phase, ctx.pending_seq_value())
        };
        let pending_flag = storage_bootstrap_flag();
        // ノイズ抑制: 序盤数回と 1024 サンプル毎だけ出力
        static STORAGE_BOOTSTRAP_LOOP_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
        let log_sample = STORAGE_BOOTSTRAP_LOOP_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && (log_sample < 8 || log_sample.is_power_of_two()) {
            crate::serial_println!(
                "[FSDBG] storage bootstrap loop top pending={} flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
                pending_storage_bootstrap as u8,
                pending_flag as u8,
                ctx_snapshot.0,
                ctx_snapshot.1
            );
        }
        drivers::keyboard::ensure_irq_ring_bound();
        {
            static PENDING_STATE_LOG: AtomicUsize = AtomicUsize::new(0);
            let sample = PENDING_STATE_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && (sample < 32 || sample.is_power_of_two()) {
                let pending = crate::orchestrator::spawn::spawn_pending_storage();
                crate::serial_println!(
                    "[FSDBG] storage pending_state iter={} pending={} cache={}",
                    sample + 1,
                    pending as u8,
                    crate::runtime::tasks::storage_pid_cached()
                );
            }
        }
        let swap_pending_now = STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst);
        if swap_pending_now && !pending_storage_bootstrap && storage_swaptest_can_execute() {
            let mode = storage_swaptest_mode_current();
            crate::serial_println!(
                "[SHELL] swaptest auto-run mode={} pending_ping={}",
                mode.label(),
                pending_storage_bootstrap as u8
            );
            shell_storage_log("swaptest_auto_run", |log| {
                log.note("mode", mode.label());
            });
            let _ = storage_cmd_swap_test(mode);
            storage_bootstrap_clear("swaptest_auto_run");
            pending_storage_bootstrap = false;
        }
        if pending_storage_bootstrap {
            let storage_pid = storage_pid_cached();
            if storage_pid != 0 {
                let nudge_sample =
                    STORAGE_SCHED_NUDGE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                if crate::SHELL_TRACE_ENABLED && nudge_sample < 32 {
                    crate::serial_println!(
                        "[FSDBG] storage sched_nudge iter={} pid={}",
                        nudge_sample + 1,
                        storage_pid
                    );
                }
                let _ = syscall::sys_sched_set_next(0, storage_pid);
                let _ = syscall::sys_sched_set_next(1, storage_pid);
            }
        }
        {
            let sample = LOOP_POST_LAUNCH_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && sample < 32 {
                crate::serial_println!(
                    "[SHELL] loop post_launch iter={} pending={} storage_pid={}",
                    sample,
                    pending_storage_bootstrap as u8,
                    storage_pid_cached()
                );
            }
        }
        #[cfg(debug_assertions)]
        {
            use core::sync::atomic::{AtomicU64, Ordering};
            static LOOP_COUNTER: AtomicU64 = AtomicU64::new(0);
            let prev = LOOP_COUNTER.fetch_add(1, Ordering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && !crate::runtime::tasks::gpu_perf_visual_quiet_mode() && prev.is_multiple_of(1024) {
                crate::serial_println!("[SHELL] main loop iter={prev}");
            }
        }
        {
            static mut LOOP_SAMPLER: u32 = 0;
            unsafe {
                if crate::SHELL_TRACE_ENABLED && LOOP_SAMPLER < 16 {
                    crate::serial_println!("[SHELL] loop sampler iter={}", LOOP_SAMPLER);
                    LOOP_SAMPLER = LOOP_SAMPLER.wrapping_add(1);
                }
            }
        }
        if let Some(telemetry) = ioos::sched::telemetry_snapshot() {
            let prev = LAST_TELEMETRY_VERSION.swap(telemetry.version, AtomicOrdering::Relaxed);
            if telemetry.version != EXPECTED_TELEMETRY_VERSION && prev != telemetry.version {
                crate::serial_println!(
                    "[SCHED][HUD] telemetry version mismatch expected={} got={}",
                    EXPECTED_TELEMETRY_VERSION,
                    telemetry.version
                );
            }
            drivers::framebuffer::hud_update_scheduler(telemetry);
            let mut rq_buf =
                [ioos::sched::RunqueueCoreSnapshot::default(); ioos::sched::MAX_CORES_SUPPORTED];
            let rq_count = ioos::sched::snapshot_runqueues(&mut rq_buf);
            drivers::framebuffer::hud_update_runqueues(&rq_buf[..rq_count]);
            let mut diff_buf = [SchedDiffEntry::default(); SCHED_DIFF_MAX_BATCH];
            let diff_count = ioos::sched::drain_diff_entries(&mut diff_buf);
            for entry in diff_buf.iter().take(diff_count) {
                log_scheduler_diff(entry);
            }
        }
        {
            static mut NEXT_ORD_HUD_MS: u64 = 0;
            let now_ms = crate::orchestrator::monotonic_ms();
            unsafe {
                if NEXT_ORD_HUD_MS == 0 || now_ms >= NEXT_ORD_HUD_MS {
                    NEXT_ORD_HUD_MS = now_ms.saturating_add(500);
                    hud_ordinance_tick();
                }
            }
        }
        crate::pager::drive_reclaim();
        // Drive OS-side external demo only when active (SURFv2 not yet registered)
        if ui::compositor::demo_animation_heavy_active() {
            ui::compositor::tick_externals();
            ui::compositor::mark_dirty();
        }
        let (storage_phase_now, storage_pending_seq_snapshot) = {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            (ctx.phase, ctx.pending_seq_value())
        };
        let storage_bootstrap_done = storage_bootstrap::storage_bootstrap_done();
        storage_bootstrap_track_phase(storage_phase_now, now_ms_loop);
        if storage_bootstrap_flag() && storage_bootstrap_stalled(now_ms_loop, storage_phase_now) {
            shell_storage_log("storage_bootstrap_stall_observed", |log| {
                log.phase(storage_bootstrap_phase_label(storage_phase_now));
                log.dec("backlog", keyboard::ring_backlog_len() as u64);
                log.note("reason", "stall_timeout");
            });
            if crate::SHELL_TRACE_ENABLED {
                crate::serial_println!(
                    "[FSDBG] storage bootstrap stalled observed phase={:?}",
                    storage_phase_now
                );
            }
        }
        let storage_pending_flag = storage_bootstrap_flag();
        pending_storage_bootstrap |= storage_pending_flag;
        if AUTO_POWEROFF_ENABLED
            && !poweroff_armed
            && ((matches!(storage_phase_now, StorageBootstrapPhase::Mount)
                && !storage_pending_flag
                && storage_pending_seq_snapshot == 0)
                || (storage_bootstrap_done
                    && matches!(
                        storage_phase_now,
                        StorageBootstrapPhase::Idle | StorageBootstrapPhase::Mount
                    )))
        {
            poweroff_armed = true;
            let seq = SHELL_ENTER_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            crate::serial_println!(
                "[SHELL][AUTO] poweroff arm after mount seq={} gate={} done={}",
                seq,
                storage_command_phase_allows_execution() as u8,
                storage_bootstrap_done as u8
            );
            shell_storage_log("auto_poweroff_arm", |log| {
                log.seq(seq);
                log.phase(storage_bootstrap_phase_label(storage_phase_now));
                log.bool_flag("done", storage_bootstrap_done);
            });
            if storage_command_phase_allows_execution() {
                handle_command_vec_with_meta(&POWEROFF_CMD, false, seq, DISPATCH_SOURCE_INTERNAL);
            } else {
                enqueue_deferred_command(&POWEROFF_CMD, storage_phase_now);
            }
        }
        if !matches!(storage_phase_now, StorageBootstrapPhase::Idle) {
            pending_storage_bootstrap = true;
        }
        {
            static LOOP_PENDING_LOG: AtomicUsize = AtomicUsize::new(0);
            let sample = LOOP_PENDING_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && sample < 16 {
                crate::serial_println!(
                    "[FSDBG] run_shell pending sample={} pending={} flag={} phase={:?} seq=0x{:016x}",
                    sample + 1,
                    pending_storage_bootstrap as u8,
                    storage_pending_flag as u8,
                    storage_phase_now,
                    storage_pending_seq_snapshot
                );
            }
        }
        let mut has_pending_ping = pending_storage_bootstrap;
        const SHELL_STORAGE_FASTPATH: bool = false;
        if SHELL_STORAGE_FASTPATH
            && !storage_terminal
            && !has_pending_ping
            && crate::runtime::tasks::storage_completion_cache_peek_seq()
                .and_then(NonZeroU64::new)
                .is_some()
        {
            has_pending_ping = true;
        }
        let (allow_ping_now_raw, throttle_counter) =
            storage_bootstrap_post_mount_allow(has_pending_ping, storage_phase_now);
        let mut allow_ping_now = allow_ping_now_raw;
        let key_backlog = keyboard::ring_backlog_len();
        if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
            && allow_ping_now
            && key_backlog >= KEY_INPUT_BACKLOG_PAUSE
        {
            let backlog_before = key_backlog;
            keyboard::ring_backlog_len_labeled("storage_bootstrap_pause");
            let pause_sample = KEY_BACKLOG_PAUSE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && (pause_sample < 64 || pause_sample.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] storage bootstrap pause label=key_backlog backlog={} pending={} phase={:?} seq=0x{:016x}",
                    key_backlog,
                    pending_storage_bootstrap as u8,
                    storage_phase_now,
                    storage_pending_seq_snapshot
                );
            }
            shell_storage_log("storage_bootstrap_pause_input", |log| {
                log.dec("backlog", key_backlog as u64);
                log.phase(storage_bootstrap_phase_label(storage_phase_now));
                log.seq(storage_pending_seq_snapshot);
                log.bool_flag("pending", pending_storage_bootstrap);
            });
            log_enter_backlog_queue_snapshot("pause_input");
            // autoscript 由来で backlog が高止まりしても Identify が進むよう、キューをドレインしてから再判定する
            set_enter_backlog_bypass(true, "storage_bootstrap_backlog");
            drive_enter_backlog_commands("storage_bootstrap_backlog");
            replay_deferred_commands("storage_bootstrap_backlog");
            let backlog_after = keyboard::ring_backlog_len();
            let force_resume = pending_storage_bootstrap || storage_pending_seq_snapshot != 0;
            if backlog_after > KEY_INPUT_BACKLOG_PAUSE && force_resume {
                if crate::SHELL_TRACE_ENABLED {
                    crate::serial_println!(
                        "[FSDBG] storage bootstrap backlog drain forced resume backlog_before={} backlog_after={} phase={:?} pending={}",
                        backlog_before,
                        backlog_after,
                        storage_phase_now,
                        pending_storage_bootstrap as u8
                    );
                }
                allow_ping_now = true;
            } else {
                allow_ping_now = backlog_after < KEY_INPUT_BACKLOG_PAUSE;
            }
        }
        if matches!(
            storage_phase_now,
            StorageBootstrapPhase::WaitNamespace
                | StorageBootstrapPhase::Grant
                | StorageBootstrapPhase::Identify { .. }
                | StorageBootstrapPhase::IdentifyWait { .. }
                | StorageBootstrapPhase::IdentifyBackoff { .. }
        ) {
            // 初期フェーズは backlog が高くても強行して進める
            allow_ping_now = true;
        }
        if !allow_ping_now
            && throttle_counter > 0
            && should_log_loop_sample(throttle_counter as usize, POLL_BATCH_LOG_LIMIT)
            && crate::SHELL_TRACE_ENABLED
        {
            crate::serial_println!(
                "[FSDBG] storage bootstrap throttle skip phase={:?} counter={}",
                storage_phase_now,
                throttle_counter
            );
        }
        if allow_ping_now {
            pending_storage_bootstrap |= storage_bootstrap_flag();
        } else {
            pending_storage_bootstrap |= storage_pending_flag;
        }
        {
            static STORAGE_LOOP_CHECK_COUNT: AtomicU64 = AtomicU64::new(0);
            let sample = STORAGE_LOOP_CHECK_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && sample < 64 {
                crate::serial_println!(
                    "[FSDBG] storage loop pending_check iter={} pending={} flag={}",
                    sample + 1,
                    pending_storage_bootstrap as u8,
                    storage_bootstrap_flag() as u8
                );
            }
        }
        if pending_storage_bootstrap {
            let ctx_snapshot = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                (ctx.phase, ctx.pending_seq_value())
            };
            static STORAGE_LOOP_PENDING_LOG: AtomicU64 = AtomicU64::new(0);
            let sample = STORAGE_LOOP_PENDING_LOG.fetch_add(1, AtomicOrdering::Relaxed) as usize;
            if crate::SHELL_TRACE_ENABLED && should_log_loop_sample(sample, POLL_BATCH_LOG_LIMIT) {
                crate::serial_println!(
                    "[FSDBG] storage bootstrap loop state label=loop_pending pending_flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
                    storage_bootstrap_flag() as u8,
                    ctx_snapshot.0,
                    ctx_snapshot.1
                );
            }
        }
        if !pending_storage_bootstrap {
            static STORAGE_LOOP_IDLE_COUNT: AtomicU64 = AtomicU64::new(0);
            let sample = STORAGE_LOOP_IDLE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            if crate::SHELL_TRACE_ENABLED && sample < 32 {
                let ctx_snapshot = {
                    let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                    (ctx.phase, ctx.pending_seq_value())
                };
                crate::serial_println!(
                    "[FSDBG] storage loop idle iter={} flag={} ctx_phase={:?} ctx_pending_seq=0x{:016x}",
                    sample + 1,
                    storage_bootstrap_flag() as u8,
                    ctx_snapshot.0,
                    ctx_snapshot.1
                );
            }
        }
        if !storage_terminal && !gate_is_open() && !storage_bootstrap_flag() {
            let phase_now = {
                let ctx = STORAGE_BOOTSTRAP_CTX.lock();
                ctx.phase
            };
            if matches!(
                phase_now,
                StorageBootstrapPhase::Idle
                    | StorageBootstrapPhase::Grant
                    | StorageBootstrapPhase::WaitNamespace
            ) && crate::SHELL_TRACE_ENABLED
            {
                crate::serial_println!(
                    "[FSDBG] storage bootstrap delegated (gate locked) phase={:?}",
                    phase_now
                );
            }
        }
        // storage_task で Pending となっている間は flag を維持する
        pending_storage_bootstrap |= storage_bootstrap_flag();
        crate::boot::init::drive_post_interactive_bootstrap_once(now_ms_loop);
        // Keep the spawn transport progressing from the main loop as well.
        // Control requests (heartbeat / orch_event / mark_spawned) otherwise
        // accumulate responses and can backpressure the req ring under recovery lanes.
        crate::orchestrator::spawn::spawn_transport_tick(now_ms_loop);
        crate::runtime::tasks::guest_command_executor_tick(now_ms_loop);
        crate::runtime::tasks::hello_world_process::tick(now_ms_loop);
        crate::runtime::tasks::endpoint_mmio_probe::tick(now_ms_loop);
        crate::runtime::tasks::gpu_probe::tick(now_ms_loop);
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        crate::runtime::fido_probe::tick(now_ms_loop);
        #[cfg(feature = "gio-proxy-diagnostic")]
        crate::trace::klog2::gio_transport::tick();
        #[cfg(feature = "gio-proxy-diagnostic")]
        crate::runtime::tasks::gio_probe::tick(now_ms_loop);
        diagnostics_ring::poll(now_ms_loop);
        #[cfg(all(target_arch = "aarch64", target_os = "none", feature = "hello-hotload"))]
        crate::runtime::tasks::hello_hotload::tick(now_ms_loop);
        drive_enter_backlog_commands("main_loop");
        crate::runtime::tasks::import_queue_poll(now_ms_loop);
        // post-loop での追加 storage 駆動は廃止（単回評価で UI ブロックを回避）
        drivers::virtio::poll_irq();
        // マウス/キーボードは keyboard::poll_event 側でリングを一括デマルチプレクス
        // （ここでの個別pollは行わない）
        static POLL_LOOP_ENTRY_COUNT: AtomicUsize = AtomicUsize::new(0);
        let sample = POLL_LOOP_ENTRY_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if crate::SHELL_TRACE_ENABLED && should_log_loop_sample(sample, KEY_LOOP_LOG_LIMIT) {
            crate::serial_println!(
                "[FSDBG] run_shell keyloop entry iter={} pending={}",
                sample + 1,
                pending_storage_bootstrap as u8
            );
        }
        log_shell_loop_snapshot(sample, pending_storage_bootstrap);
        if sample < 4 {
            crate::serial_println!(
                "[SHELL] keyloop sample={} pending={} flag={}",
                sample + 1,
                pending_storage_bootstrap as u8,
                storage_bootstrap_flag() as u8
            );
        }
        // 入力イベントをバースト処理して取りこぼしを抑制
        let mut handled_key = false;
        let mut saw_event = false;
    (
        pending_storage_bootstrap,
        pager_state,
        reverse_isearch,
        line_len,
        cursor,
        prompt_drawn_last,
        blink_tick,
        hb_count,
        input_probe_done,
        poweroff_armed,
        line_selection_anchor,
        mouse_prev_buttons,
        wait_plan,
        now_ms_loop,
        idle_stalled,
        idle_wait_nohang,
        handled_key,
        saw_event,
    )
}

pub(crate) fn storage_bootstrap_post_mount_allow(
    has_pending: bool,
    phase: StorageBootstrapPhase,
) -> (bool, u32) {
    if !has_pending {
        STORAGE_BOOTSTRAP_POST_MOUNT_SKIP.store(0, AtomicOrdering::Relaxed);
        return (true, 0);
    }
    match phase {
        StorageBootstrapPhase::Mount => {
            let counter =
                STORAGE_BOOTSTRAP_POST_MOUNT_SKIP.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if counter >= STORAGE_BOOTSTRAP_POST_MOUNT_INTERVAL {
                STORAGE_BOOTSTRAP_POST_MOUNT_SKIP.store(0, AtomicOrdering::Relaxed);
                (true, counter)
            } else {
                (false, counter)
            }
        }
        _ => {
            STORAGE_BOOTSTRAP_POST_MOUNT_SKIP.store(0, AtomicOrdering::Relaxed);
            (true, 0)
        }
    }
}

pub(crate) fn storage_cmd_bootstrap() -> StepOutcome {
    static STORAGE_CMD_CALLS: AtomicU64 = AtomicU64::new(0);
    let call = STORAGE_CMD_CALLS.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let ctx_snapshot = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        (ctx.phase, ctx_pending_seq_u64(&ctx), ctx.wait_attempts)
    };
    let bootstrap_done = STORAGE_BOOTSTRAP_DONE.load(AtomicOrdering::Acquire);
    let bootstrap_force = STORAGE_BOOTSTRAP_FORCE.load(AtomicOrdering::Acquire);
    if bootstrap_done && !bootstrap_force {
        let device_missing = STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed);
        if !device_missing && storage_queue_guard::is_present() {
            if !matches!(ctx_snapshot.0, StorageBootstrapPhase::Idle) {
                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                ctx.phase = StorageBootstrapPhase::Idle;
                ctx.wait_attempts = 0;
            }
            let prev_pending = STORAGE_BOOTSTRAP_PENDING.swap(false, AtomicOrdering::SeqCst);
            let cleared = storage_client::completion_cache_clear("terminal_ready_guard");
            if prev_pending || cleared > 0 {
                crate::serial_println!(
                    "[FSDBG] storage bootstrap ready guard cleared pending_prev={} cache_cleared={}",
                    prev_pending as u8,
                    cleared
                );
            }
            return StepOutcome::idle(None);
        }
    }

    if let Some(done) = storage_bootstrap_check_no_device(ctx_snapshot.0) {
        return done;
    }

    let ident_elapsed = {
        let start = IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire);
        (start != 0).then(|| orchestrator::monotonic_ms().wrapping_sub(start))
    };
    if storage_queue_guard::is_present()
        && ident_elapsed.is_some_and(|elapsed| elapsed >= FORCE_IDENT_TIMEOUT_MS)
        && matches!(
            ctx_snapshot.0,
            StorageBootstrapPhase::Identify { .. }
                | StorageBootstrapPhase::IdentifyWait { .. }
                | StorageBootstrapPhase::IdentifyBackoff { .. }
        )
    {
        let guard_stats = storage_client::wait_guard_stats_snapshot();
        let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
        let cache_peek = storage_client::completion_cache_peek_seq().unwrap_or(0);
        let last_seq = STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
        let decision = storage_identify_single_flight_decision_with_snapshot(
            NonZeroU64::new(ctx_snapshot.1),
            last_seq,
            alias_seq,
            guard_stats.wait_seq,
            guard_stats.wait_active,
            ident_elapsed,
            FORCE_IDENT_TIMEOUT_MS,
        );
        if last_seq == 0 && cache_peek == 0 && !decision.suppress_regrant_backoff {
            return storage_bootstrap_mark_no_device_step(
                orchestrator::monotonic_ms(),
                "storage_device_missing_timeout",
            );
        }
        crate::serial_println!(
            "[FSDBG] identify_timeout continue_wait phase={:?} pending=0x{:016x} elapsed_ms={} live={} suppress={} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} last_seq=0x{:016x} cache_peek=0x{:016x}",
            ctx_snapshot.0,
            ctx_snapshot.1,
            ident_elapsed.unwrap_or(0),
            decision.pending_live as u8,
            decision.suppress_regrant_backoff as u8,
            alias_seq,
            guard_stats.wait_seq,
            guard_stats.wait_active as u8,
            last_seq,
            cache_peek
        );
        IDENT_FORCE_START_MS.store(orchestrator::monotonic_ms(), AtomicOrdering::Release);
    }

    // Mount 完了後の抑止は一旦解除し、異常時も再試行できるようにする。
    //
    // ただし、Mount 完了済み（bootstrap_done=1）かつ pending=0 の状態で task を駆動すると、
    // phase=Idle から Grant に巻き戻って capability grant が二重実行されやすい。
    // headless 実行での shell 再入などでも発火するため、明示的な要求が無い限り no-op にする。
    if matches!(ctx_snapshot.0, StorageBootstrapPhase::Idle)
        && STORAGE_BOOTSTRAP_DONE.load(AtomicOrdering::Acquire)
        && !STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::Acquire)
    {
        return StepOutcome::idle(None);
    }

    // Idle まで完了した後に誤って pending フラグだけが残ったケースを潰す。
    // fastpath dump 直後に queue_ready を再解釈して Identify に巻き戻るのを防ぐ。
    if matches!(ctx_snapshot.0, StorageBootstrapPhase::Idle)
        && STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::Acquire)
        && gate_is_open()
        && STORAGE_BOOTSTRAP_MOUNTED_FASTPATH.load(AtomicOrdering::Acquire)
    {
        let cache_seq = storage_client::completion_cache_peek_seq().unwrap_or(0);
        let guard = storage_client::wait_guard_stats_snapshot();
        if cache_seq == 0 && guard.wait_seq == 0 && guard.cache_len == 0 {
            let cleared = storage_client::completion_cache_clear("idle_stale_pending");
            STORAGE_BOOTSTRAP_PENDING.store(false, AtomicOrdering::SeqCst);
            crate::serial_println!(
                "[FSDBG] storage_cmd_bootstrap ignore stale pending (idle) cleared_cache={}",
                cleared
            );
            shell_storage_log("storage_bootstrap_flag", |log| {
                log.note("op", "clear");
                log.note("reason", "idle_stale_pending");
            });
            return StepOutcome::idle(None);
        }
    }
    // Phase が Idle 以外であれば pending フラグを必ず立て直しておく。
    // Identify 以降で flag が落ちて Task 駆動が止まるのを防ぐ。
    if !matches!(ctx_snapshot.0, StorageBootstrapPhase::Idle) {
        STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
    }
    // Waiting for absent DMA queues is ordinary during graphical startup.
    // Keep early and logarithmic samples while preserving every transition.
    if !matches!(ctx_snapshot.0, StorageBootstrapPhase::WaitNamespace)
        || ctx_snapshot.1 != 0
        || ctx_snapshot.2 <= 4
        || ctx_snapshot.2.is_power_of_two()
    {
        crate::serial_println!(
            "[FSDBG] storage_cmd_bootstrap enter call={} phase={:?} pending_seq=0x{:016x} wait_attempts={} pending_flag={}",
            call,
            ctx_snapshot.0,
            ctx_snapshot.1,
            ctx_snapshot.2,
            STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::Acquire) as u8
        );
    }
    STORAGE_BOOTSTRAP_IDLE_SPIN.store(0, AtomicOrdering::Relaxed);
    // デバイス未接続の場合はストレージフローを諦めてゲートを開放する
    let mut dma_info = abi::storage::StorageQueueDmaInfo::default();
    // Multiple shell/Orchestrator callers can drive this same pending step
    // in one tick. Honor the retry deadline when no queue or request exists.
    static NO_DMA_RETRY_AT: AtomicU64 = AtomicU64::new(0);
    if matches!(ctx_snapshot.0, StorageBootstrapPhase::WaitNamespace)
        && ctx_snapshot.1 == 0
        && !bootstrap_force
        && STORAGE_DEVICE_MISSING.load(AtomicOrdering::Acquire)
        && !crate::drivers::virtio::block_device_present()
    {
        let now = orchestrator::monotonic_ms();
        let remaining = NO_DMA_RETRY_AT
            .load(AtomicOrdering::Relaxed)
            .saturating_sub(now);
        if (1..=STORAGE_BOOTSTRAP_TICK_MS).contains(&remaining) {
            return StepOutcome::pending(Some(remaining));
        }
    }
    if let Err(err) = linux_storage_queue_dma_info(&mut dma_info) {
        let ticket = STORAGE_DMA_INFO_ERR_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        let now_ms = orchestrator::monotonic_ms();
        let start_ms = STORAGE_BOOTSTRAP_START_MS.load(AtomicOrdering::Acquire);
        let elapsed_ms = if start_ms == 0 {
            STORAGE_BOOTSTRAP_START_MS.store(now_ms, AtomicOrdering::Release);
            0
        } else {
            now_ms.saturating_sub(start_ms)
        };
        // The legacy queue can only come from this process's BootInfo, and the
        // native boot (the one that projects StorageOS's named-file channel)
        // never carries it: nothing to wait for. The desktop's storage is
        // that channel; this bootstrap only settles the legacy mount.
        let queue_never_arrives =
            matches!(err, Error::NotFound) && crate::storage::persistence::channel_mapped();
        let timeout_reached =
            elapsed_ms >= STORAGE_BOOTSTRAP_NO_DEVICE_TIMEOUT_MS || queue_never_arrives;
        if ticket < 8 || ticket.is_power_of_two() {
            let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
            crate::serial_println!(
                "[FSDBG] storage queue dma_info err={:?} blk_present={} queue_present={} pid_cached={} alias_seq=0x{:016x} elapsed_ms={} timeout_ms={}",
                err,
                crate::drivers::virtio::block_device_present() as u8,
                storage_queue_guard::is_present() as u8,
                storage_client::storage_pid_cached(),
                alias_seq,
                elapsed_ms,
                STORAGE_BOOTSTRAP_NO_DEVICE_TIMEOUT_MS
            );
        }
        if matches!(err, Error::NotFound | Error::InvalidArgument) {
            NO_DMA_RETRY_AT.store(
                now_ms.saturating_add(STORAGE_BOOTSTRAP_TICK_MS),
                AtomicOrdering::Relaxed,
            );
            STORAGE_DEVICE_MISSING.store(true, AtomicOrdering::Relaxed);
            storage_queue_guard::mark_missing(now_ms, "queue_dma_info_missing");
            if timeout_reached {
                let reason = if queue_never_arrives {
                    "storage_legacy_queue_not_projected"
                } else {
                    "storage_device_missing"
                };
                return storage_bootstrap_mark_no_device_step(now_ms, reason);
            }
            if let Some(mut ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                if matches!(ctx.phase, StorageBootstrapPhase::Idle) {
                    ctx.phase = StorageBootstrapPhase::WaitNamespace;
                    set_status(StorageBootstrapStatus::WaitNamespace);
                } else if matches!(ctx.phase, StorageBootstrapPhase::Mount) {
                    ctx.phase = StorageBootstrapPhase::Grant;
                    set_status(StorageBootstrapStatus::GrantQueues);
                }
                ctx.wait_attempts = ctx.wait_attempts.saturating_add(1);
            } else {
                crate::serial_println!("[FSDBG] storage_cmd_bootstrap ctx lock busy (dma_missing)");
                return StepOutcome::pending(Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            if ticket < 8 || ticket.is_power_of_two() {
                crate::serial_println!(
                    "[FS] storage queue dma_info transient miss err={:?} elapsed_ms={} -> retry",
                    err,
                    elapsed_ms
                );
            }
            let done = storage_bootstrap_update_pending(false, "storage_dma_info_retry");
            return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
        }
    } else {
        STORAGE_DEVICE_MISSING.store(false, AtomicOrdering::Relaxed);
    }
    let spawned = spawn_storage_if_needed("cmd_kick");
    let mut run_inline = false;
    if let Some(mut ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
        if spawned {
            ctx.phase = StorageBootstrapPhase::WaitNamespace;
            ctx.wait_attempts = 0;
            set_status(StorageBootstrapStatus::WaitNamespace);
        } else if matches!(ctx.phase, StorageBootstrapPhase::Idle) {
            let _ = storage_client::completion_cache_clear("cmd_kick_idle_to_grant");
            ctx.phase = StorageBootstrapPhase::Grant;
            ctx.wait_attempts = 0;
            set_status(StorageBootstrapStatus::GrantQueues);
            crate::serial_println!("[FSDBG] storage bootstrap kick -> Grant (cmd entry)");
            storage_bootstrap_log_pending_seq(
                "cmd_kick",
                ctx_pending_seq(&ctx),
                ctx.phase,
                ctx.wait_attempts,
            );
            // メインループに戻れない場合でも Grant を即座に進めるため、1ステップだけここで駆動する。
            run_inline = true;
        }
    } else {
        crate::serial_println!("[FSDBG] storage_cmd_bootstrap ctx lock busy (cmd_kick)");
        return StepOutcome::pending(Some(STORAGE_BOOTSTRAP_TICK_MS));
    }
    STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
    if run_inline {
        // STORAGE_BOOTSTRAP_TASK_STATE のロックを保持したまま再入しないよう、
        // inline 駆動は行わずメインループに委譲する。
        crate::serial_println!("[FSDBG] storage_cmd_bootstrap run_inline deferred to main loop");
        shell_storage_log("storage_bootstrap_inline", |log| {
            log.bool_flag("kicked", false);
            log.note("reason", "cmd_kick_inline_deferred");
        });
    }
    const STORAGE_NS_LOG_INTERVAL: usize = 64;
    const IDLE_SPIN_WATCHDOG_LIMIT: usize = 256;
    const IDLE_SPIN_LOG_INTERVAL: usize = 64;

    let steps: usize = 1;
    let (mut phase, mut pending_seq_opt, mut wait_attempts_snapshot) = {
        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            (ctx.phase, ctx_pending_seq(&ctx), ctx.wait_attempts)
        } else {
            crate::serial_println!("[FSDBG] storage_cmd_bootstrap ctx lock busy (loop snapshot)");
            return StepOutcome::pending(Some(STORAGE_BOOTSTRAP_TICK_MS));
        }
    };
    let mut pending_seq_snapshot = pending_seq_opt.map(NonZeroU64::get).unwrap_or(0);
    let key_backlog = keyboard::ring_backlog_len();
    let backlog_high = key_backlog >= KEY_INPUT_BACKLOG_PAUSE;
    let backlog_pause_allowed = matches!(
        phase,
        StorageBootstrapPhase::Identify { .. }
            | StorageBootstrapPhase::IdentifyWait { .. }
            | StorageBootstrapPhase::IdentifyBackoff { .. }
            | StorageBootstrapPhase::Mount
    );
    if backlog_high && backlog_pause_allowed {
        let pause_sample = KEY_BACKLOG_PAUSE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if pause_sample < 64 || pause_sample.is_power_of_two() {
            crate::serial_println!(
                "[FSDBG] storage bootstrap pause label=cmd_loop backlog={} phase={:?} seq=0x{:016x}",
                key_backlog,
                phase,
                pending_seq_snapshot
            );
        }
        shell_storage_log("storage_bootstrap_pause_input", |log| {
            log.dec("backlog", key_backlog as u64);
            log.phase(storage_bootstrap_phase_label(phase));
            log.seq(pending_seq_snapshot);
            log.note("label", "cmd_loop");
        });
        set_enter_backlog_bypass(true, "storage_bootstrap_backlog");
        drive_enter_backlog_commands("storage_bootstrap_backlog");
        log_enter_backlog_queue_snapshot("pause_input");
    } else if backlog_high {
        let pause_sample = KEY_BACKLOG_PAUSE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        if pause_sample < 64 || pause_sample.is_power_of_two() {
            crate::serial_println!(
                "[FSDBG] storage bootstrap backlog high={} phase={:?} (pause skipped in {:?})",
                key_backlog,
                phase,
                phase
            );
        }
        drive_enter_backlog_commands("cmd_loop_backlog_relief");
    }
    if !matches!(phase, StorageBootstrapPhase::Idle) {
        STORAGE_BOOTSTRAP_IDLE_SPIN.store(0, AtomicOrdering::Relaxed);
    }
    crate::serial_println!(
        "[FSDBG] storage bootstrap iter step={} phase={:?} pending_seq=0x{:016x} wait_attempts={}",
        steps,
        phase,
        pending_seq_snapshot,
        wait_attempts_snapshot
    );
    storage_bootstrap_log_phase_first("loop-step", phase, pending_seq_opt, wait_attempts_snapshot);
    let swap_pending = STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst);
    shell_storage_log("storage_bootstrap_step", |log| {
        log.dec("step", steps as u64);
        log.phase(storage_bootstrap_phase_label(phase));
        log.seq(pending_seq_snapshot);
        log.dec("wait_attempts", wait_attempts_snapshot as u64);
        log.bool_flag(
            "bootstrap_pending",
            STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::SeqCst),
        );
        log.bool_flag("swap_pending", swap_pending);
    });
    crate::serial_println!(
        "[FS] storage bootstrap step={} phase={:?} pending_seq=0x{:016x} wait_attempts={}",
        steps,
        phase,
        pending_seq_snapshot,
        wait_attempts_snapshot
    );
    if let Some(progress) = storage_bootstrap_drive_identify_phase(phase) {
        return match progress {
            StorageBootstrapLoopControl::Continue => storage_bootstrap_continue_step(
                "identify_continue",
                Some(STORAGE_BOOTSTRAP_TICK_MS),
            ),
            StorageBootstrapLoopControl::Return(done) => {
                StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS))
            }
        };
    }
    match phase {
        StorageBootstrapPhase::Idle => {
            // 何も pending でなく Idle のままなら、無限にログを出さずに抜ける
            if !STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::Acquire) {
                STORAGE_BOOTSTRAP_IDLE_SPIN.store(0, AtomicOrdering::Relaxed);
                let done = storage_bootstrap_update_pending(false, "idle_no_pending");
                return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            let mut idle_spin =
                STORAGE_BOOTSTRAP_IDLE_SPIN.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if idle_spin.is_multiple_of(IDLE_SPIN_LOG_INTERVAL) {
                storage_client::wait_guard_stats_log("storage_bootstrap_idle_watchdog");
                storage_client::debug_completion_cache("storage_bootstrap_idle_watchdog");
            }
            if idle_spin >= IDLE_SPIN_WATCHDOG_LIMIT {
                shell_storage_log("storage_bootstrap_idle_watchdog", |log| {
                    log.phase(storage_bootstrap_phase_label(phase));
                    log.seq(pending_seq_snapshot);
                    log.dec("wait_attempts", wait_attempts_snapshot as u64);
                    log.dec("idle_spin", idle_spin as u64);
                });
                storage_client::wait_guard_force_recover("storage_bootstrap_idle_watchdog");
                {
                    let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                    ctx.phase = StorageBootstrapPhase::Grant;
                    ctx.wait_attempts = 0;
                    set_status(StorageBootstrapStatus::GrantQueues);
                    storage_bootstrap_log_pending_seq(
                        "idle_watchdog_restart",
                        None,
                        ctx.phase,
                        ctx.wait_attempts,
                    );
                }
                STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
                STORAGE_BOOTSTRAP_IDLE_SPIN.store(0, AtomicOrdering::Relaxed);
                crate::serial_println!("[FS] storage bootstrap idle watchdog reset -> Grant");
                log_storage_phase_transition("idle_watchdog_restart", StorageBootstrapPhase::Grant);
                let done = storage_bootstrap_update_pending(false, "idle_watchdog_restart");
                return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            set_enter_backlog_bypass(false, "storage_bootstrap_idle");
            if crate::orchestrator::spawn::spawn_pending_storage() {
                crate::serial_println!("[FS] storage spawn pending launch exists");
                idle_spin = 0;
                let done = storage_bootstrap_update_pending(false, "spawn_pending");
                return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            {
                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                ctx.wait_attempts = 0;
                storage_bootstrap_log_pending_seq("idle_reset", None, ctx.phase, ctx.wait_attempts);
            }
            if spawn_storage_if_needed("idle_spawn") {
                let done = storage_bootstrap_update_pending(false, "idle_spawn");
                return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            let done = storage_bootstrap_update_pending(false, "idle_wait");
            StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS))
        }
        StorageBootstrapPhase::WaitNamespace => {
            set_status(StorageBootstrapStatus::WaitNamespace);
            let now_ms = orchestrator::monotonic_ms();
            let start_ms = {
                let current = STORAGE_NS_WAIT_START_MS.load(AtomicOrdering::Acquire);
                if current == 0 {
                    STORAGE_NS_WAIT_START_MS.store(now_ms, AtomicOrdering::Release);
                    now_ms
                } else {
                    current
                }
            };
            let elapsed_ms = now_ms.wrapping_sub(start_ms);
            let attempts = { STORAGE_BOOTSTRAP_CTX.lock().wait_attempts };
            crate::orchestrator::spawn::spawn_transport_tick(now_ms);
            let mut ready = crate::namespace_registry::contains_flavor(LibOsFlavor::Storage);
            if !ready {
                let pid_hint = crate::storage_client::storage_pid_live();
                let pid_hint = if pid_hint != 0 {
                    pid_hint
                } else {
                    crate::namespace_registry::STORAGEOS_RESERVED_PID
                };
                if storage_pid_alive(pid_hint) {
                    let _ = storage_request_progress(
                        pid_hint,
                        STORAGE_PROGRESS_QUANTUM,
                        STORAGE_PROGRESS_INTERVAL_MS,
                        "storage_ns_wait",
                        "storage_ns_wait",
                    );
                }
                register_storage_namespace_if_alive(
                    crate::namespace_registry::STORAGEOS_RESERVED_PID,
                    "namespace_poll",
                );
                ready = crate::namespace_registry::contains_flavor(LibOsFlavor::Storage);
            }
            crate::serial_println!(
                "[FSDBG] storage namespace poll attempts={} ready={} elapsed_ms={} pid_cached={}",
                attempts,
                ready as u8,
                elapsed_ms,
                crate::storage_client::storage_pid_cached()
            );
            if ready {
                STORAGE_NS_WAIT_START_MS.store(0, AtomicOrdering::Release);
                crate::serial_println!(
                    "[FS] storage namespace ready polls={} elapsed={}ms",
                    attempts + 1,
                    elapsed_ms
                );
                STORAGE_BOOTSTRAP_CTX.lock().phase = StorageBootstrapPhase::Grant;
                set_status(StorageBootstrapStatus::GrantQueues);
                crate::serial_println!("[FS] storage phase -> Grant (namespace ready)");
                log_storage_phase_transition("namespace_ready", StorageBootstrapPhase::Grant);
                let done = storage_bootstrap_update_pending(false, "namespace_ready");
                return StepOutcome::from_done(done, Some(STORAGE_NS_WAIT_RETRY_MS));
            }
            if elapsed_ms >= STORAGE_NS_WAIT_TIMEOUT_MS {
                storage_status_print("[storage] storage namespace timeout; retrying\n");
                crate::serial_println!(
                    "[FS] storage namespace wait timeout elapsed={}ms attempts={}",
                    elapsed_ms,
                    attempts + 1
                );
                let respawned = spawn_storage_force("namespace_timeout_retry");
                shell_storage_log("storage_namespace_timeout", |log| {
                    log.dec("elapsed_ms", elapsed_ms);
                    log.dec("attempts", attempts as u64 + 1);
                    log.bool_flag("respawned", respawned);
                });
                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                ctx.phase = StorageBootstrapPhase::WaitNamespace;
                ctx.wait_attempts = 0;
                set_status(StorageBootstrapStatus::WaitNamespace);
                STORAGE_NS_WAIT_START_MS.store(now_ms, AtomicOrdering::Release);
                drop(ctx);
                crate::orchestrator::record_failure(
                    "namespace_timeout_retry",
                    crate::orchestrator::FailureStage::Identify,
                );
                let done = storage_bootstrap_update_pending(false, "namespace_timeout_retry");
                return StepOutcome::from_done(done, Some(STORAGE_NS_WAIT_RETRY_MS));
            }
            if attempts % STORAGE_NS_LOG_INTERVAL == 0 {
                crate::serial_println!(
                    "[FS] storage namespace waiting attempt={} elapsed={}ms",
                    attempts + 1,
                    elapsed_ms
                );
            }
            STORAGE_BOOTSTRAP_CTX.lock().wait_attempts = attempts + 1;
            let done = storage_bootstrap_update_pending(false, "namespace_wait");
            StepOutcome::from_done(done, Some(STORAGE_NS_WAIT_RETRY_MS))
        }
        StorageBootstrapPhase::Grant => {
            set_status(StorageBootstrapStatus::GrantQueues);
            let pid = kagiroi_rt::storage::storage_pid_cached();
            if pid == 0 || !storage_pid_alive(pid) {
                crate::serial_println!("[FSDBG] storage pid missing; retry grant");
                let done = storage_bootstrap_update_pending(false, "storage_pid_missing");
                return StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS));
            }
            let namespace = NamespaceId::root();
            let mask = 1u32;
            crate::serial_println!("[FS] storage bootstrap begin");
            crate::serial_println!(
                "[FSDBG] storage bootstrap grant_enter pid={} ns=0x{:x} mask=0x{:x}",
                pid,
                namespace.raw(),
                mask
            );
            match storage_client::namespace_grant(namespace, mask) {
                Ok(()) => {
                    storage_status_print("[storage] namespace grant ns=0 mask=0x1 ok\n");
                    crate::serial_println!("[FS] storage namespace grant ok mask=0x1");
                    orchestrator::grant_capability(
                        ORCH_NODE_STORAGE,
                        ORCH_NODE_DISPLAY,
                        ORCH_CAP_STORAGE_NAMESPACE,
                    );
                    match storage_client::ensure_queue_ready() {
                        Ok(()) => {
                            orchestrator::grant_capability(
                                ORCH_NODE_STORAGE,
                                ORCH_NODE_DISPLAY,
                                ORCH_CAP_STORAGE_QUEUE,
                            );
                            orchestrator::grant_capability(
                                ORCH_NODE_STORAGE,
                                ORCH_NODE_NETWORK,
                                ORCH_CAP_STORAGE_QUEUE,
                            );
                            storage_queue_guard::mark_ready(crate::orchestrator::monotonic_ms());
                            STORAGE_DEVICE_MISSING.store(false, AtomicOrdering::Relaxed);
                            crate::orchestrator::record_storage_ready("queue_ready");
                            if !ensure_queue_alias_mapped() {
                                crate::serial_println!("[FSDBG] storage queue alias map pending");
                            }
                            let next_phase = StorageBootstrapPhase::Identify {
                                pending: NonZeroU64::new(1).unwrap(),
                            };
                            let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                            ctx.phase = next_phase;
                            ctx.wait_attempts = 0;
                            set_status(StorageBootstrapStatus::DetectDevice);
                            drop(ctx);
                            STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
                            crate::serial_println!(
                                "[FS] storage phase -> Identify (queue ready normal path)"
                            );
                            log_storage_phase_transition("queue_ready_identify", next_phase);
                            crate::serial_println!(
                                "[FSDBG] storage_cmd_bootstrap call={} -> identify_start inline",
                                call
                            );
                            let identify_progress = storage_bootstrap_identify_start();
                            // Identify submit 直後に completion を強制的に掘り起こす。
                            // 後続ループが止まっても Mount まで進めるためのフェイルセーフ。
                            resume_dispatch_and_drain("identify_inline_after_start");
                            let mut finished = match identify_progress {
                                StorageBootstrapLoopControl::Continue => {
                                    // 続行なので pending を維持しつつ未完了とする
                                    let _ = storage_bootstrap_update_pending(
                                        false,
                                        "queue_ready_identify",
                                    );
                                    false
                                }
                                StorageBootstrapLoopControl::Return(done) => done,
                            };
                            if !finished {
                                // Identify submit 直後に completion を即座に消化して Mount まで進める。
                                match storage_bootstrap_identify_wait() {
                                    StorageBootstrapLoopControl::Continue => {
                                        let _ = storage_bootstrap_update_pending(
                                            false,
                                            "queue_ready_identify_wait",
                                        );
                                    }
                                    StorageBootstrapLoopControl::Return(wait_done) => {
                                        finished = wait_done;
                                    }
                                }
                            }
                            StepOutcome::from_done(finished, Some(STORAGE_BOOTSTRAP_TICK_MS))
                        }
                        Err(err) => {
                            crate::serial_println!("[FS] storage queue ready wait err={:?}", err);
                            storage_queue_guard::mark_missing(
                                crate::orchestrator::monotonic_ms(),
                                "queue_ready_err",
                            );
                            let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                            ctx.wait_attempts = ctx.wait_attempts.saturating_add(1);
                            ctx.phase = StorageBootstrapPhase::Grant;
                            drop(ctx);
                            let done = storage_bootstrap_update_pending(false, "queue_ready_retry");
                            StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS))
                        }
                    }
                }
                Err(err) => {
                    storage_status_print("[storage] namespace grant failed\n");
                    crate::serial_println!("[FS] storage namespace grant err={:?}", err);
                    let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                    ctx.phase = StorageBootstrapPhase::Idle;
                    ctx.wait_attempts = 0;
                    drop(ctx);
                    if matches!(err, Error::InvalidArgument | Error::NotFound) {
                        storage_queue_guard::mark_missing(
                            crate::orchestrator::monotonic_ms(),
                            "grant_device_missing",
                        );
                        crate::serial_println!(
                            "[FS] storage device missing; grant skipped and gate unlocked"
                        );
                        STORAGE_DEVICE_MISSING.store(true, AtomicOrdering::Relaxed);
                        set_status(StorageBootstrapStatus::NoDevice);
                        unlock_shell_commands("storage_device_missing_grant");
                        gate_set(GateState::Open);
                        log_storage_phase_transition(
                            "device_missing_grant",
                            StorageBootstrapPhase::Idle,
                        );
                        let done = storage_bootstrap_update_pending(true, "grant_device_missing");
                        StepOutcome::from_done(done, None)
                    } else {
                        crate::serial_println!("[FS] storage phase -> Idle (grant err)");
                        log_storage_phase_transition("grant_err", StorageBootstrapPhase::Idle);
                        crate::orchestrator::record_failure(
                            "grant_error",
                            crate::orchestrator::FailureStage::Identify,
                        );
                        set_status(StorageBootstrapStatus::Degraded(
                            StorageDegradedReason::GrantFailed,
                        ));
                        let done = storage_bootstrap_update_pending(true, "grant_err");
                        StepOutcome::from_done(done, None)
                    }
                }
            }
        }
        StorageBootstrapPhase::Mount => {
            let res = storage_bootstrap_do_mount("mount_ok");
            match res {
                StorageBootstrapLoopControl::Continue => storage_bootstrap_continue_step(
                    "mount_loop_continue",
                    Some(STORAGE_BOOTSTRAP_TICK_MS),
                ),
                StorageBootstrapLoopControl::Return(done) => {
                    StepOutcome::from_done(done, Some(STORAGE_BOOTSTRAP_TICK_MS))
                }
            }
        }
        StorageBootstrapPhase::Identify { .. }
        | StorageBootstrapPhase::IdentifyWait { .. }
        | StorageBootstrapPhase::IdentifyBackoff { .. } => unreachable!(),
    }
}

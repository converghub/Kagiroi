pub(crate) fn storage_bootstrap_log_identify_counters(label: &str) {
    let counters = storage_client::identify_try_finish_counters();
    if counters.call == 0 {
        return;
    }
    const IDENTIFY_COUNTER_LOG_MAX: u64 = 64;
    let call = counters.call as u64;
    if call <= IDENTIFY_COUNTER_LOG_MAX && (counters.call <= 64 || counters.call.is_power_of_two())
    {
        crate::serial_println!(
            "[FSDBG] identify_try_finish counters label={} call={} cache_hit={} poll_match={} poll_miss={} notfound={} error={}",
            label,
            counters.call,
            counters.cache_hit,
            counters.poll_match,
            counters.poll_miss,
            counters.notfound,
            counters.error
        );
        shell_storage_log("storage_identify_counters", |log| {
            log.note("label", label);
            log.dec("call", counters.call as u64);
            log.dec("cache_hit", counters.cache_hit as u64);
            log.dec("poll_match", counters.poll_match as u64);
            log.dec("poll_miss", counters.poll_miss as u64);
            log.dec("notfound", counters.notfound as u64);
            log.dec("error", counters.error as u64);
        });
    }
}

pub(crate) fn storage_bootstrap_log_pending_seq(
    label: &str,
    pending_seq: Option<NonZeroU64>,
    phase: StorageBootstrapPhase,
    wait_attempts: usize,
) {
    let pending_seq = pending_seq.map(NonZeroU64::get).unwrap_or(0);
    let guard_stats = storage_client::wait_guard_stats_snapshot();
    crate::serial_println!(
        "[FSDBG] storage pending_seq update label={} seq=0x{:016x} phase={:?} wait_attempts={} wait_seq=0x{:016x} wait_active={} active_debug_id={} cache_len={}",
        label,
        pending_seq,
        phase,
        wait_attempts,
        guard_stats.wait_seq,
        guard_stats.wait_active as u8,
        guard_stats.active_debug_id,
        guard_stats.cache_len
    );
}

pub(crate) fn storage_bootstrap_log_ctx_state(label: &str) {
    let (phase, pending_seq, wait_attempts) = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        (ctx.phase, ctx_pending_seq_u64(&ctx), ctx.wait_attempts)
    };
    let log_failures = storage_client::log_failure_count();
    crate::serial_println!(
        "[FSDBG] storage bootstrap ctx label={} phase={:?} pending_seq=0x{:016x} wait_attempts={} log_failures={}",
        label,
        phase,
        pending_seq,
        wait_attempts,
    log_failures
    );
}

#[derive(Debug, Copy, Clone, Default)]
struct ForceConsumeResult {
    advanced: bool,
    finished: bool,
    consumed: usize,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct StorageIdentifySingleFlightDecision {
    pub(crate) pending_live: bool,
    pub(crate) suppress_regrant_backoff: bool,
}

#[inline]
pub(crate) fn storage_identify_single_flight_decision(
    pending_seq: Option<NonZeroU64>,
    elapsed_ms: Option<u64>,
) -> StorageIdentifySingleFlightDecision {
    let guard_stats = storage_client::wait_guard_stats_snapshot();
    storage_identify_single_flight_decision_with_snapshot(
        pending_seq,
        STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire),
        storage_queue_alias_last_seq().unwrap_or(0),
        guard_stats.wait_seq,
        guard_stats.wait_active,
        elapsed_ms,
        FORCE_IDENT_TIMEOUT_MS,
    )
}

#[inline]
pub(crate) fn storage_identify_single_flight_decision_with_snapshot(
    pending_seq: Option<NonZeroU64>,
    last_complete_seq: u64,
    alias_last_seq: u64,
    wait_guard_seq: u64,
    wait_guard_active: bool,
    elapsed_ms: Option<u64>,
    watchdog_ms: u64,
) -> StorageIdentifySingleFlightDecision {
    let Some(pending_seq) = pending_seq.map(NonZeroU64::get) else {
        return StorageIdentifySingleFlightDecision::default();
    };
    if pending_seq <= last_complete_seq {
        return StorageIdentifySingleFlightDecision::default();
    }
    let pending_live = elapsed_ms.is_some_and(|elapsed| elapsed < watchdog_ms)
        || alias_last_seq >= pending_seq
        || (wait_guard_active && wait_guard_seq == pending_seq);
    let suppress_regrant_backoff = pending_live
        || alias_last_seq > last_complete_seq
        || (wait_guard_active && wait_guard_seq > last_complete_seq)
        || pending_seq.saturating_sub(last_complete_seq) > 1;
    StorageIdentifySingleFlightDecision {
        pending_live,
        suppress_regrant_backoff,
    }
}

#[inline]
fn storage_identify_should_force_drain_with_snapshot(
    pending_seq: u64,
    alias_last_seq: u64,
    wait_guard_seq: u64,
    wait_guard_active: bool,
    cache_len: usize,
) -> bool {
    if pending_seq == 0 || cache_len != 0 {
        return false;
    }
    alias_last_seq >= pending_seq || (wait_guard_active && wait_guard_seq == pending_seq)
}

fn storage_identify_try_force_drain_pending(
    label: &str,
    pending: InFlightSeq,
) -> Result<Option<abi::storage::StorageCompletion>, crate::Error> {
    let guard_stats = storage_client::wait_guard_stats_snapshot();
    let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
    if !storage_identify_should_force_drain_with_snapshot(
        pending.get(),
        alias_seq,
        guard_stats.wait_seq,
        guard_stats.wait_active,
        guard_stats.cache_len,
    ) {
        return Ok(None);
    }
    let (drained, cache_len_after) = storage_client::force_drain_completions(label);
    crate::serial_println!(
        "[FSDBG] identify_force_drain label={} pending=0x{:016x} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} drained={} cache_len_before={} cache_len_after={}",
        label,
        pending.get(),
        alias_seq,
        guard_stats.wait_seq,
        guard_stats.wait_active as u8,
        drained,
        guard_stats.cache_len,
        cache_len_after
    );
    if drained == 0 && cache_len_after == 0 {
        return Ok(None);
    }
    CacheOps::pop_target(pending, label)
}

fn storage_identify_force_consume(label: &str, limit: usize) -> ForceConsumeResult {
    storage_client::wait_guard_force_recover("identify_force_consume");
    resume_dispatch_and_drain("identify_force_consume");
    let mut consumed = 0usize;
    for idx in 0..limit {
        let front = CacheOps::peek();
        let cache_len = CacheOps::len();
        if front.is_none() && cache_len == 0 {
            break;
        }
        let result = if let Some(seq) = front {
            CacheOps::pop_target(seq, label)
        } else {
            CacheOps::pop_any(label)
        };
        match result {
            Ok(Some(entry)) => {
                crate::serial_println!(
                    "[FSDBG] identify_force_consume ok label={} idx={} seq=0x{:016x} status=0x{:04x}",
                    label,
                    idx,
                    entry.seq_no,
                    entry.status
                );
                storage_handle_identify_completion(entry);
                consumed += 1;
                let phase_after = STORAGE_BOOTSTRAP_CTX.lock().phase;
                if matches!(
                    phase_after,
                    StorageBootstrapPhase::Mount | StorageBootstrapPhase::Idle
                ) {
                    break;
                }
            }
            Ok(None) => break,
            Err(Error::NotFound) => break,
            Err(err) => {
                crate::serial_println!(
                    "[FSDBG] identify_force_consume err label={} err={:?} cache_len={}",
                    label,
                    err,
                    CacheOps::len()
                );
                break;
            }
        }
    }
    let phase_after = STORAGE_BOOTSTRAP_CTX.lock().phase;
    let advanced = matches!(
        phase_after,
        StorageBootstrapPhase::Mount | StorageBootstrapPhase::Idle
    );
    let finished = matches!(phase_after, StorageBootstrapPhase::Idle);
    if consumed > 0 {
        storage_bootstrap_log_identify_counters("identify_force_consume");
        storage_bootstrap_log_ctx_state(label);
    }
    ForceConsumeResult {
        advanced,
        finished,
        consumed,
    }
}

fn next_storage_token() -> u64 {
    STORAGE_TOKEN_SEQ.fetch_add(1, AtomicOrdering::Relaxed)
}

fn storage_bootstrap_do_mount(reason: &'static str) -> StorageBootstrapLoopControl {
    let namespace = NamespaceId::root();
    crate::serial_println!(
        "[FSDBG] mount_enter ns=0x{:x} cap={}",
        namespace.raw(),
        DEFAULT_STORAGE_CAPACITY
    );
    match mount_global_logfs(namespace, DEFAULT_STORAGE_CAPACITY) {
        Ok(true) => {
            let device_missing = STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed);
            if device_missing {
                storage_status_print("[storage] mount ok (dummy, no device)\n");
                crate::serial_println!(
                    "[FS] storage mount ok (dummy) capacity={} note=no_device",
                    DEFAULT_STORAGE_CAPACITY
                );
            } else {
                storage_status_print("[storage] mount ok\n");
                crate::serial_println!(
                    "[FS] storage mount ok capacity={}",
                    DEFAULT_STORAGE_CAPACITY
                );
            }
            set_status(StorageBootstrapStatus::Ready);
        }
        Ok(false) => {
            storage_status_print("[storage] already mounted\n");
            crate::serial_println!("[FS] storage mount skipped (already mounted)");
            set_status(StorageBootstrapStatus::Ready);
        }
        Err(err) => {
            storage_status_print("[storage] mount failed (see serial.log)\n");
            crate::serial_println!("[FS] storage mount err={:?}", err);
            let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
            ctx.phase = StorageBootstrapPhase::Idle;
            ctx.wait_attempts = 0;
            crate::serial_println!("[FSDBG] mount_exit_err -> Idle");
            drop(ctx);
            log_storage_phase_transition("mount_error", StorageBootstrapPhase::Idle);
            crate::orchestrator::record_failure(
                "mount_error",
                crate::orchestrator::FailureStage::Mount,
            );
            set_status(StorageBootstrapStatus::Degraded(
                StorageDegradedReason::MountFailed,
            ));
            STORAGE_BOOTSTRAP_START_MS.store(0, AtomicOrdering::Release);
            return StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
                true,
                "mount_error",
            ));
        }
    }
    crate::orchestrator::record_mount_complete(reason);
    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::Idle;
        ctx.wait_attempts = 0;
    }
    STORAGE_BOOTSTRAP_START_MS.store(0, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_DONE.store(true, AtomicOrdering::Release);
    crate::serial_println!("[FSDBG] mount_exit_ok -> Idle");
    log_storage_phase_transition("mount_complete", StorageBootstrapPhase::Idle);
    crate::log_shell_command_gate_state("storage_phase_mount_done");
    unlock_shell_commands("mount_complete");
    // mount complete is publish-only here; follow-on service spawn is owned elsewhere.
    gate_set(GateState::Open);
    StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(true, "mount_complete"))
}

pub(crate) fn storage_handle_identify_completion(entry: abi::storage::StorageCompletion) {
    // 同一 seq の二重処理を防止
    let last_seq = STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
    if last_seq == entry.seq_no && last_seq != 0 {
        crate::serial_println!(
            "[FSDBG] storage identify completion duplicate seq=0x{:016x} skipped",
            entry.seq_no
        );
        return;
    }
    STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.store(entry.seq_no, AtomicOrdering::Release);
    IDENT_FORCE_START_MS.store(0, AtomicOrdering::Release);

    crate::serial_println!(
        "[DISPLAYOS] storage identify completion seq=0x{:016x} status=0x{:04x} token=0x{:016x}",
        entry.seq_no,
        entry.status,
        entry.user_token
    );
    crate::orchestrator::record_identify_complete("identify_complete", entry.seq_no, entry.status);
    let msg = format!(
        "[storage] identify completion seq=0x{:x} status=0x{:x}\n",
        entry.seq_no, entry.status
    );
    storage_status_print(&msg);
    crate::serial_println!(
        "[FS] storage identify seq=0x{:016x} status=0x{:04x}",
        entry.seq_no,
        entry.status
    );
    let failures = storage_client::drain_log_failures();
    if failures > 0 {
        crate::serial_println!(
            "[FS] storage log channel dropped lines={} during identify",
            failures
        );
    }
    if entry.status != abi::storage::STORAGE_COMPLETION_STATUS_OK {
        let done = storage_bootstrap_mark_no_device_done(
            orchestrator::monotonic_ms(),
            "storage_device_missing_identify_status",
        );
        crate::serial_println!(
            "[FS] storage identify completion non_ok status=0x{:04x} -> no_device done={}",
            entry.status,
            done
        );
        return;
    }
    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::Mount;
        ctx.wait_attempts = 0;
        STORAGE_BOOTSTRAP_MOUNTED_FASTPATH.store(false, AtomicOrdering::Relaxed);
        set_status(StorageBootstrapStatus::MountRoot);
        storage_bootstrap_log_pending_seq("identify_complete", None, ctx.phase, ctx.wait_attempts);
    }
    log_storage_bootstrap_state(
        "identify_complete",
        crate::STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
    );
    // Identify 完了後に残留 completion が再び拾われないようキャッシュと wait_guard を明示的にリセット
    let _ = storage_client::completion_cache_clear("identify_complete");
    storage_client::wait_guard_force_recover("identify_complete");
    // Mount フェーズは DumpDmesg を廃したので、ここで即座に実行して Idle に戻す。
    // pending を残さず一気に処理することでハングを防ぐ。
    crate::serial_println!("[FSDBG] identify_complete -> mount dispatch");
    let mount_outcome = storage_bootstrap_do_mount("identify_complete");
    crate::serial_println!(
        "[FSDBG] identify_complete mount_outcome={:?}",
        mount_outcome
    );
    STORAGE_BOOTSTRAP_DONE.store(true, AtomicOrdering::Release);
}

fn storage_handle_identify_error(err: crate::Error) -> bool {
    crate::serial_println!("[FS] storage identify err={:?}", err);
    let failures = storage_client::drain_log_failures();
    if failures > 0 {
        crate::serial_println!(
            "[FS] storage log channel dropped lines={} during identify",
            failures
        );
    }
    let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
    match err {
        transient @ (crate::Error::IOError | crate::Error::WouldBlock) => {
            crate::serial_println!("[FS] storage identify entering backoff err={:?}", transient);
            drop(ctx);
            let force = storage_identify_force_consume(
                "identify_retry_consume",
                IDENTIFY_FORCE_CONSUME_LIMIT,
            );
            if force.finished || force.advanced {
                storage_bootstrap_update_pending(false, "identify_retry_recovered");
                return force.finished;
            }
            let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
            ctx.phase = StorageBootstrapPhase::IdentifyBackoff {
                pending: NonZeroU64::new(1).unwrap(),
            };
            ctx.wait_attempts = 0;
            storage_bootstrap_log_pending_seq(
                "identify_retry_backoff",
                None,
                ctx.phase,
                ctx.wait_attempts,
            );
            drop(ctx);
            crate::serial_println!("[FS] storage phase -> IdentifyBackoff (retry)");
            log_storage_phase_transition(
                "identify_retry",
                StorageBootstrapPhase::IdentifyBackoff {
                    pending: NonZeroU64::new(1).unwrap(),
                },
            );
            log_storage_bootstrap_state(
                "identify_retry_backoff",
                crate::STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
            );
            crate::serial_println!(
                "[FS] storage identify finish done=false err={:?}",
                transient
            );
            false
        }
        missing @ (crate::Error::NotFound | crate::Error::InvalidArgument) => {
            drop(ctx);
            let now_ms = orchestrator::monotonic_ms();
            let done =
                storage_bootstrap_mark_no_device_done(now_ms, "storage_device_missing_identify");
            crate::serial_println!(
                "[FS] storage identify finish done={} err={:?} reason=storage_device_missing_identify",
                done,
                missing
            );
            done
        }
        other => {
            storage_status_print("[storage] identify failed (see serial.log)\n");
            ctx.phase = StorageBootstrapPhase::Idle;
            ctx.wait_attempts = 0;
            storage_bootstrap_log_pending_seq(
                "identify_error_idle",
                None,
                ctx.phase,
                ctx.wait_attempts,
            );
            drop(ctx);
            crate::serial_println!("[FS] storage phase -> Idle (identify err)");
            log_storage_phase_transition("identify_error", StorageBootstrapPhase::Idle);
            log_storage_bootstrap_state(
                "identify_error_idle",
                crate::STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
            );
            crate::orchestrator::record_failure(
                "identify_error",
                crate::orchestrator::FailureStage::Identify,
            );
            set_status(StorageBootstrapStatus::Degraded(
                StorageDegradedReason::IdentifyFailed,
            ));
            crate::serial_println!("[FS] storage identify finish done=true err={:?}", other);
            true
        }
    }
}

static IDENTIFY_RESULT_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn log_identify_try_finish_result(
    label: &str,
    result: &Result<Option<abi::storage::StorageCompletion>, crate::Error>,
) {
    let count = IDENTIFY_RESULT_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let should_log = count <= 16 || count.is_power_of_two();
    if !should_log {
        return;
    }
    match result {
        Ok(Some(entry)) => {
            crate::serial_println!(
                "[IDENTDBG] identify_try_finish label={} -> some seq=0x{:016x} status=0x{:04x}",
                label,
                entry.seq_no,
                entry.status
            );
        }
        Ok(None) => {
            crate::serial_println!(
                "[IDENTDBG] identify_try_finish label={} -> none (sample={})",
                label,
                count
            );
        }
        Err(err) => {
            crate::serial_println!(
                "[IDENTDBG] identify_try_finish label={} -> err={:?} (sample={})",
                label,
                err,
                count
            );
        }
    }
}

pub(crate) fn storage_identify_try_recover_pending_seq(label: &str) -> Option<NonZeroU64> {
    let candidate = CacheOps::peek()
        .map(|seq| (seq.get(), "cache"))
        .or_else(|| {
            storage_queue_alias_last_seq()
                .filter(|seq| *seq != 0)
                .map(|seq| (seq, "alias"))
        })
        .or_else(|| {
            let stats = storage_client::wait_guard_stats_snapshot();
            if stats.wait_seq != 0 {
                Some((stats.wait_seq, "wait_guard"))
            } else {
                None
            }
        })?;
    let (seq_raw, source) = candidate;
    let seq = NonZeroU64::new(seq_raw)?;
    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        if !matches!(ctx.phase, StorageBootstrapPhase::Identify { .. }) {
            return None;
        }
        // 確実に completion cache の先頭が同じ seq を指している場合のみ復元する。
        if CacheOps::peek().map(|s| s.get()) != Some(seq.get()) {
            return None;
        }
        phase_set_identify_wait(&mut ctx, seq);
    }
    STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
    storage_bootstrap_log_pending_seq(
        label,
        Some(seq),
        StorageBootstrapPhase::IdentifyWait { pending: seq },
        0,
    );
    storage_bootstrap_log_ctx_state(label);
    crate::serial_println!(
        "[FSDBG] storage identify pending seq recovered label={} source={} seq=0x{:016x}",
        label,
        source,
        seq.get()
    );
    Some(seq)
}

pub(crate) fn storage_bootstrap_identify_start() -> StorageBootstrapLoopControl {
    let namespace = NamespaceId::root();
    let token = next_storage_token();
    let force = storage_identify_force_consume("identify_start_pre", IDENTIFY_FORCE_CONSUME_LIMIT);
    if force.finished || force.advanced {
        // Mount/Idle まで進んでいれば bootstrap 完了扱いで抜ける
        return StorageBootstrapLoopControl::Return(force.finished);
    }
    if force.consumed > 0 {
        storage_bootstrap_update_pending(false, "identify_start_pre_consume");
        return StorageBootstrapLoopControl::Continue;
    }
    if storage_identify_try_recover_pending_seq("identify_start_recover").is_some() {
        storage_bootstrap_update_pending(false, "identify_start_recover_pending");
        return StorageBootstrapLoopControl::Continue;
    }
    if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
        crate::serial_println!(
            "[FSDBG] identify_start entry token=0x{:016x} flag={} phase={:?}",
            token,
            storage_bootstrap_flag() as u8,
            ctx.phase
        );
    } else {
        crate::serial_println!(
            "[FSDBG] identify_start entry token=0x{:016x} flag={} phase=ctx_lock_busy",
            token,
            storage_bootstrap_flag() as u8
        );
    }
    crate::serial_println!("[IDENTDBG] identify branch reached");
    crate::serial_println!("[FS] storage identify begin token=0x{:016x}", token);
    crate::serial_println!(
        "[IDENTDBG] identify_start submit namespace=0x{:08x} token=0x{:016x}",
        namespace.raw(),
        token
    );
    crate::serial_println!("[IDENTDBG] identify_start_call begin");
    if IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire) == 0 {
        IDENT_FORCE_START_MS.store(orchestrator::monotonic_ms(), AtomicOrdering::Release);
    }
    // completion cache / waitguard に残存している場合は再 submit せず即座に wait フェーズへ移行
    if let Some(seq_existing) =
        storage_client::completion_cache_peek_seq().and_then(NonZeroU64::new)
    {
        {
            let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
            phase_set_identify_wait(&mut ctx, seq_existing);
        }
        storage_bootstrap_update_pending(false, "identify_start_cached_seq");
        crate::serial_println!(
            "[FSDBG] identify_start skip submit (cached seq=0x{:016x})",
            seq_existing.get()
        );
        return StorageBootstrapLoopControl::Continue;
    }
    let seq = match storage_client::identify_start(namespace, token) {
        Ok(seq) => {
            crate::serial_println!(
                "[FSDBG] identify_start seq_acquired seq=0x{:016x}",
                seq.get()
            );
            crate::serial_println!("[IDENTDBG] identify_start returned seq=0x{:016x}", seq);
            crate::serial_println!("[FSDBG] identify_start ok seq=0x{:016x}", seq);
            seq
        }
        Err(err) => {
            crate::serial_println!("[BOOTDBG] identify_start err err={:?}", err);
            crate::serial_println!("[FSDBG] identify_start err={:?}", err);
            storage_bootstrap_log_ctx_state("identify_start_err");
            if matches!(err, crate::Error::IOError) {
                if let Some(seq_recovered) =
                    storage_identify_try_recover_pending_seq("identify_start_err_recover_seq")
                {
                    storage_bootstrap_update_pending(false, "identify_start_err_recovered_seq");
                    return StorageBootstrapLoopControl::Continue;
                }
                let force = storage_identify_force_consume(
                    "identify_start_err_consume",
                    IDENTIFY_FORCE_CONSUME_LIMIT,
                );
                if force.finished || force.advanced {
                    storage_bootstrap_update_pending(false, "identify_start_err_recovered");
                    return StorageBootstrapLoopControl::Return(force.finished);
                }
            }
            let done = storage_handle_identify_error(err);
            return StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
                done,
                "identify_start_err",
            ));
        }
    };

    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        phase_set_identify_wait(&mut ctx, seq);
        crate::serial_println!("[IDENTDBG] ctx pending_seq stored=0x{:016x}", seq.get());
        storage_bootstrap_log_phase_first(
            "identify_queue",
            ctx.phase,
            ctx_pending_seq(&ctx),
            ctx.wait_attempts,
        );
        storage_bootstrap_log_pending_seq(
            "identify_queue",
            ctx_pending_seq(&ctx),
            ctx.phase,
            ctx.wait_attempts,
        );
    }

    let msg = format!("[storage] identify pending seq=0x{:x}\n", seq.get());
    storage_status_print(&msg);
    storage_bootstrap_log_ctx_state("identify_set_pending");
    storage_bootstrap_update_pending(false, "identify_pending");
    // 同期的に completion を集中的にポーリングし、メインループがまだ駆動していなくても
    // Identify 完了を確実に拾う。queue alias が遅延しても毎回再確認する。
    let sync_start_ms = orchestrator::monotonic_ms();
    for attempt in 0..256 {
        // 完了済み/別フェーズへ遷移済みなら同期ループを早期終了して UI 停滞を避ける。
        if storage_bootstrap_done() {
            return StorageBootstrapLoopControl::Return(true);
        }
        if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
            if !matches!(
                ctx.phase,
                StorageBootstrapPhase::Identify { .. }
                    | StorageBootstrapPhase::IdentifyWait { .. }
                    | StorageBootstrapPhase::IdentifyBackoff { .. }
            ) {
                return StorageBootstrapLoopControl::Return(storage_bootstrap_done());
            }
        }
        let elapsed_ms = orchestrator::monotonic_ms().wrapping_sub(sync_start_ms);
        if elapsed_ms >= IDENTIFY_SYNC_BUDGET_MS {
            crate::serial_println!(
                "[FSDBG] identify_sync budget exceeded attempt={} elapsed_ms={}",
                attempt,
                elapsed_ms
            );
            break;
        }
        let _ = ensure_queue_alias_mapped();
        storage_client::resume_dispatch();
        match storage_client::identify_try_finish(seq.get()) {
            Ok(Some(entry)) => {
                crate::serial_println!(
                    "[IDENTDBG] identify_sync_complete attempt={} seq=0x{:016x}",
                    attempt,
                    entry.seq_no
                );
                storage_handle_identify_completion(entry);
                return StorageBootstrapLoopControl::Return(true);
            }
            Ok(None) => {
                // 軽く StorageOS に CPU を配分
                let pid = kagiroi_rt::storage::storage_pid_cached();
                if pid != 0 && storage_pid_alive(pid) {
                    let _ = storage_request_progress(
                        pid,
                        IDENTIFY_SYNC_RUN_TICKS,
                        IDENTIFY_SYNC_MIN_INTERVAL_MS,
                        "identify_sync",
                        "identify_sync",
                    );
                }
            }
            Err(err) => {
                crate::serial_println!(
                    "[IDENTDBG] identify_sync_complete err attempt={} err={:?}",
                    attempt,
                    err
                );
                let done = storage_handle_identify_error(err);
                return StorageBootstrapLoopControl::Return(done);
            }
        }
    }
    StorageBootstrapLoopControl::Continue
}

pub(crate) fn storage_bootstrap_identify_wait() -> StorageBootstrapLoopControl {
    crate::serial_println!("[BOOTDBG] identify_wait enter");
    let (pending, wait_attempts) = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        match ctx.phase {
            StorageBootstrapPhase::IdentifyWait { pending }
            | StorageBootstrapPhase::Identify { pending }
            | StorageBootstrapPhase::IdentifyBackoff { pending } => (pending, ctx.wait_attempts),
            _ => {
                storage_bootstrap_log_ctx_state("identify_wait_unexpected_phase");
                return StorageBootstrapLoopControl::Continue;
            }
        }
    };
    let ident_elapsed = {
        let start_ms = IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire);
        (start_ms != 0).then(|| orchestrator::monotonic_ms().wrapping_sub(start_ms))
    };
    if let Some(elapsed_ms) = ident_elapsed {
        if elapsed_ms >= FORCE_IDENT_TIMEOUT_MS {
            let guard_stats = storage_client::wait_guard_stats_snapshot();
            let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
            let cache_peek = storage_client::completion_cache_peek_seq().unwrap_or(0);
            let last_seq = STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
            let decision = storage_identify_single_flight_decision_with_snapshot(
                Some(pending),
                last_seq,
                alias_seq,
                guard_stats.wait_seq,
                guard_stats.wait_active,
                Some(elapsed_ms),
                FORCE_IDENT_TIMEOUT_MS,
            );
            if last_seq == 0 && cache_peek == 0 && !decision.suppress_regrant_backoff {
                let done = storage_bootstrap_mark_no_device_done(
                    orchestrator::monotonic_ms(),
                    "storage_device_missing_timeout",
                );
                return StorageBootstrapLoopControl::Return(done);
            }
            crate::serial_println!(
                "[FSDBG] identify_watchdog continue_wait elapsed_ms={} pending=0x{:016x} live={} suppress={} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} last_seq=0x{:016x} cache_peek=0x{:016x}",
                elapsed_ms,
                pending.get(),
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
    }
    storage_bootstrap_log_ctx_state("identify_wait_begin");
    let _ = ensure_queue_alias_mapped();
    storage_client::resume_dispatch();
    crate::serial_println!(
        "[FSDBG] storage identify wait check seq=0x{:016x} wait_attempts={}",
        pending.get(),
        wait_attempts
    );
    // IdentifyWait 直前でも resume_dispatch は呼ばず、poll 側で処理する。
    crate::serial_println!(
        "[IDENTDBG] identify_wait try seq=0x{:016x} attempts={}",
        pending.get(),
        wait_attempts
    );
    let wait_result = storage_client::identify_try_finish(pending.get());
    log_identify_try_finish_result("identify_wait", &wait_result);
    match wait_result {
        Ok(Some(entry)) => {
            crate::serial_println!(
                "[IDENTDBG] identify_wait completion seq=0x{:016x}",
                entry.seq_no
            );
            storage_handle_identify_completion(entry);
            storage_bootstrap_log_identify_counters("return_some");
            storage_bootstrap_log_ctx_state("identify_wait_complete");
            crate::serial_println!("[FS] storage phase -> Mount (identify ok)");
            log_storage_phase_transition("identify_ok", StorageBootstrapPhase::Mount);
            unlock_shell_commands("identify_wait_complete");
            StorageBootstrapLoopControl::Return(true)
        }
        Ok(None) => {
            crate::serial_println!(
                "[IDENTDBG] identify_wait pending seq=0x{:016x} attempts={}",
                pending.get(),
                wait_attempts
            );
            match storage_identify_try_force_drain_pending(
                "identify_wait_force_drain",
                InFlightSeq(pending),
            ) {
                Ok(Some(entry)) => {
                    crate::serial_println!(
                        "[IDENTDBG] identify_wait force_drain completion seq=0x{:016x} status=0x{:04x}",
                        entry.seq_no,
                        entry.status
                    );
                    storage_handle_identify_completion(entry);
                    storage_bootstrap_log_identify_counters("force_drain_some");
                    storage_bootstrap_log_ctx_state("identify_wait_force_drain");
                    crate::serial_println!("[FS] storage phase -> Mount (identify force drain)");
                    log_storage_phase_transition(
                        "identify_force_drain",
                        StorageBootstrapPhase::Mount,
                    );
                    unlock_shell_commands("identify_force_drain");
                    return StorageBootstrapLoopControl::Return(true);
                }
                Ok(None) => {}
                Err(err) => {
                    crate::serial_println!(
                        "[IDENTDBG] identify_wait force_drain err={:?}",
                        err
                    );
                    storage_bootstrap_log_ctx_state("identify_wait_force_drain_error");
                    let done = storage_handle_identify_error(err);
                    return StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
                        done,
                        "identify_wait_force_drain_error",
                    ));
                }
            }
            if let Some(front) = CacheOps::peek() {
                crate::serial_println!(
                    "[FSDBG] storage identify wait retry cache seq=0x{:016x} len={}",
                    front.get(),
                    CacheOps::len()
                );
            } else {
                crate::serial_println!(
                    "[FSDBG] storage identify wait retry cache empty len={}",
                    CacheOps::len()
                );
            }
            // StorageOS を短時間 handoff で駆動し、completion を促す。失敗時のみヒントにフォールバック。
            let mut storage_pid = storage_client::storage_pid_live();
            if storage_pid == 0 {
                let cached = storage_client::storage_pid_cached();
                if cached != 0 && storage_pid_alive(cached) {
                    storage_pid = cached;
                }
            }
            if storage_pid != 0 && storage_pid_alive(storage_pid) {
                let interactive_shell = crate::runtime::tasks::interactive_ready();
                if interactive_shell {
                    const IDENTIFY_WAIT_INTERACTIVE_QUANTUM: u32 = 4;
                    let outcome = storage_request_progress(
                        storage_pid,
                        IDENTIFY_WAIT_INTERACTIVE_QUANTUM,
                        IDENTIFY_WAIT_MIN_INTERVAL_MS,
                        "identify_wait",
                        "identify_wait_interactive",
                    );
                    if outcome.is_some_and(|res| res.ran()) {
                        if wait_attempts <= 4 || wait_attempts.is_power_of_two() {
                            crate::serial_println!(
                                "[FSDBG] identify_wait interactive_supply storage_pid={} quantum={} attempts={} outcome={:?}",
                                storage_pid,
                                IDENTIFY_WAIT_INTERACTIVE_QUANTUM,
                                wait_attempts,
                                outcome
                            );
                        }
                    } else {
                        crate::runtime::progress::request_deferred_progress(
                            crate::runtime::progress::ProgressTarget::Service(
                                crate::runtime::progress::ServiceId::Storage,
                            ),
                            crate::runtime::progress::ProgressAction::StorageBootstrap {
                                budget: 1,
                            },
                            IDENTIFY_WAIT_MIN_INTERVAL_MS,
                            crate::runtime::progress::ProgressReason::StorageIdentify,
                        );
                        let _ = sys_sched_set_next(0, storage_pid);
                        let _ = sys_sched_set_next(1, storage_pid);
                        crate::drivers::virtio_input::pump();
                        crate::serial_println!(
                            "[FSDBG] identify_wait interactive_supply_fallback storage_pid={} attempts={} outcome={:?}",
                            storage_pid,
                            wait_attempts,
                            outcome
                        );
                    }
                } else {
                    const Q: u32 = 8;
                    let outcome = storage_request_progress(
                        storage_pid,
                        Q,
                        IDENTIFY_WAIT_MIN_INTERVAL_MS,
                        "identify_wait",
                        "identify_wait",
                    );
                    if !outcome.is_some_and(|res| res.ran()) {
                        let _ = sys_sched_set_next(0, storage_pid);
                        let _ = sys_sched_set_next(1, storage_pid);
                        crate::serial_println!(
                            "[FSDBG] identify_wait handoff fallback sched storage_pid={} outcome={:?}",
                            storage_pid,
                            outcome
                        );
                    }
                }
            }
            {
                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                ctx.wait_attempts = ctx.wait_attempts.saturating_add(1);
                storage_bootstrap_log_identify_wait(
                    "retry",
                    ctx_pending_seq_u64(&ctx),
                    ctx.wait_attempts,
                );
                if !cfg!(target_arch = "aarch64") {
                    const IDENTIFY_NO_DEVICE_WAIT_COUNT: u32 = 6;
                    let total_wait =
                        STORAGE_BOOTSTRAP_IDENTIFY_WAIT_COUNT.load(AtomicOrdering::Relaxed);
                    if total_wait >= IDENTIFY_NO_DEVICE_WAIT_COUNT {
                        let last_seq =
                            STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
                        let cache_peek = storage_client::completion_cache_peek_seq().unwrap_or(0);
                        let decision =
                            storage_identify_single_flight_decision(Some(pending), ident_elapsed);
                        if last_seq == 0 && cache_peek == 0 && !decision.suppress_regrant_backoff {
                            drop(ctx);
                            let done = storage_bootstrap_mark_no_device_done(
                                orchestrator::monotonic_ms(),
                                "storage_device_missing_wait",
                            );
                            return StorageBootstrapLoopControl::Return(done);
                        }
                    }
                }
                const IDENTIFY_WAIT_REGRANT_THRESHOLD: usize = 4;
                if ctx.wait_attempts >= IDENTIFY_WAIT_REGRANT_THRESHOLD {
                    let guard_stats = storage_client::wait_guard_stats_snapshot();
                    let cache_empty = guard_stats.cache_len == 0;
                    if cache_empty {
                        let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
                        let last_seq =
                            STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
                        let decision = storage_identify_single_flight_decision_with_snapshot(
                            Some(pending),
                            last_seq,
                            alias_seq,
                            guard_stats.wait_seq,
                            guard_stats.wait_active,
                            ident_elapsed,
                            FORCE_IDENT_TIMEOUT_MS,
                        );
                        if decision.suppress_regrant_backoff {
                            crate::serial_println!(
                                "[FSDBG] identify_regrant suppressed pending=0x{:016x} attempts={} live={} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} last_seq=0x{:016x}",
                                pending.get(),
                                ctx.wait_attempts,
                                decision.pending_live as u8,
                                alias_seq,
                                guard_stats.wait_seq,
                                guard_stats.wait_active as u8,
                                last_seq
                            );
                            ctx.wait_attempts = 0;
                        } else {
                            crate::serial_println!(
                                "[FS] storage identify re-grant due to empty completion queue attempts={}",
                                ctx.wait_attempts
                            );
                            drop(ctx);
                            let _ = storage_client::completion_cache_clear("identify_regrant");
                            {
                                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                                ctx.phase = StorageBootstrapPhase::Grant;
                                ctx.wait_attempts = 0;
                                set_status(StorageBootstrapStatus::GrantQueues);
                                storage_bootstrap_log_pending_seq(
                                    "identify_regrant",
                                    None,
                                    ctx.phase,
                                    ctx.wait_attempts,
                                );
                            }
                            STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
                            log_storage_phase_transition(
                                "identify_regrant",
                                StorageBootstrapPhase::Grant,
                            );
                            return StorageBootstrapLoopControl::Return(
                                storage_bootstrap_update_pending(false, "identify_regrant"),
                            );
                        }
                    }
                }
                const IDENTIFY_WAIT_ABORT_THRESHOLD: usize = 8;
                if ctx.wait_attempts >= IDENTIFY_WAIT_ABORT_THRESHOLD {
                    let guard_stats = storage_client::wait_guard_stats_snapshot();
                    let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
                    let last_seq =
                        STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
                    let decision = storage_identify_single_flight_decision_with_snapshot(
                        Some(pending),
                        last_seq,
                        alias_seq,
                        guard_stats.wait_seq,
                        guard_stats.wait_active,
                        ident_elapsed,
                        FORCE_IDENT_TIMEOUT_MS,
                    );
                    if decision.suppress_regrant_backoff {
                        crate::serial_println!(
                            "[FSDBG] identify_backoff suppressed pending=0x{:016x} attempts={} live={} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} last_seq=0x{:016x}",
                            pending.get(),
                            ctx.wait_attempts,
                            decision.pending_live as u8,
                            alias_seq,
                            guard_stats.wait_seq,
                            guard_stats.wait_active as u8,
                            last_seq
                        );
                        ctx.wait_attempts = 0;
                    } else {
                        crate::serial_println!(
                            "[FS] storage identify backoff: no completion seq=0x{:016x} attempts={}",
                            ctx_pending_seq_u64(&ctx),
                            ctx.wait_attempts
                        );
                        drop(ctx);
                        let force = storage_identify_force_consume(
                            "identify_wait_abort_consume",
                            IDENTIFY_FORCE_CONSUME_LIMIT,
                        );
                        if force.finished || force.advanced {
                            storage_bootstrap_update_pending(
                                false,
                                "identify_wait_abort_recovered",
                            );
                            return StorageBootstrapLoopControl::Return(force.finished);
                        }
                        if force.consumed > 0 {
                            return StorageBootstrapLoopControl::Return(
                                storage_bootstrap_update_pending(
                                    false,
                                    "identify_wait_abort_retry",
                                ),
                            );
                        }
                        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                        ctx.phase = StorageBootstrapPhase::IdentifyBackoff { pending };
                        ctx.wait_attempts = 0;
                        drop(ctx);
                        crate::serial_println!(
                            "[FS] storage phase -> IdentifyBackoff (identify abort)"
                        );
                        log_storage_phase_transition(
                            "identify_abort_backoff",
                            StorageBootstrapPhase::IdentifyBackoff { pending },
                        );
                        storage_bootstrap_log_ctx_state("identify_wait_backoff");
                        return StorageBootstrapLoopControl::Return(
                            storage_bootstrap_update_pending(false, "identify_wait_backoff"),
                        );
                    }
                }
                let resume_dispatch_attempts = ctx.wait_attempts;
                let should_resume_dispatch = resume_dispatch_attempts.is_multiple_of(64);
                drop(ctx);
                if should_resume_dispatch {
                    let guard_stats = storage_client::wait_guard_stats_snapshot();
                    crate::serial_println!(
                        "[FSDBG] identify_wait resume_dispatch attempts={} wait_seq=0x{:016x} wait_active={} cache_len={}",
                        resume_dispatch_attempts,
                        guard_stats.wait_seq,
                        guard_stats.wait_active as u8,
                        guard_stats.cache_len
                    );
                    resume_dispatch_and_drain_with_pending(
                        "identify_wait_resume_dispatch",
                        Some(pending),
                    );
                    storage_client::wait_guard_stats_log("identify_wait_resume_dispatch");
                    if let Some(front_seq) = storage_client::completion_cache_peek_seq() {
                        crate::serial_println!(
                            "[FSDBG] identify_wait cache_peek_after seq=0x{:016x}",
                            front_seq
                        );
                    } else {
                        crate::serial_println!("[FSDBG] identify_wait cache_peek_after empty");
                    }
                }
            }
            storage_bootstrap_log_identify_counters("return_none");
            storage_bootstrap_log_ctx_state("identify_wait_retry");
            if let Some(front_seq) = CacheOps::peek().map(|s| s.get()) {
                crate::serial_println!(
                    "[FSDBG] storage identify wait pending seq=0x{:016x} cache_peek=0x{:016x}",
                    pending.get(),
                    front_seq
                );
            } else {
                crate::serial_println!(
                    "[FSDBG] storage identify wait pending seq=0x{:016x} cache empty",
                    pending.get()
                );
            }
            log_storage_bootstrap_state(
                "identify_wait_pending",
                crate::STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
            );
            const IDENTIFY_WAIT_FORCE_POLL_INTERVAL: usize = 2;
            if wait_attempts >= IDENTIFY_WAIT_FORCE_POLL_INTERVAL
                && wait_attempts % IDENTIFY_WAIT_FORCE_POLL_INTERVAL == 0
            {
                if let Some(front_seq) = CacheOps::peek().map(|s| s.get()) {
                    if front_seq != pending.get() {
                        crate::serial_println!(
                        "[FSDBG] identify_wait force cache_mismatch target=0x{:016x} cache=0x{:016x}",
                        pending.get(),
                        front_seq
                    );
                        match CacheOps::pop_any("identify_wait_force_cache_pop") {
                            Ok(Some(entry)) => {
                                crate::serial_println!(
                                "[IDENTDBG] identify_wait force cache_pop seq=0x{:016x} status=0x{:04x}",
                                entry.seq_no,
                                entry.status
                            );
                                storage_handle_identify_completion(entry);
                                storage_bootstrap_log_identify_counters("force_wait_cache_pop");
                                storage_bootstrap_log_ctx_state("identify_wait_force_cache_pop");
                                crate::serial_println!(
                                    "[FS] storage phase -> Mount (identify force cache_pop)"
                                );
                                log_storage_phase_transition(
                                    "identify_force_cache_pop",
                                    StorageBootstrapPhase::Mount,
                                );
                                unlock_shell_commands("identify_force_cache_pop");
                                return StorageBootstrapLoopControl::Return(true);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                crate::serial_println!(
                                    "[IDENTDBG] identify_wait force cache_pop err={:?}",
                                    err
                                );
                                storage_bootstrap_log_ctx_state("identify_wait_force_cache_error");
                                let done = storage_handle_identify_error(err);
                                return StorageBootstrapLoopControl::Return(
                                    storage_bootstrap_update_pending(
                                        done,
                                        "identify_wait_force_cache_error",
                                    ),
                                );
                            }
                        }
                    }
                }
                crate::serial_println!(
                    "[FSDBG] identify_wait force wait_for_completion attempts={} seq=0x{:016x}",
                    wait_attempts,
                    pending.get()
                );
                resume_dispatch_and_drain("identify_wait_force_wait");
                let result = if storage_bootstrap_allow_blocking() {
                    storage_client::wait_for_completion(pending.get()).map(Some)
                } else {
                    storage_client::poll_completion_for_seq(pending.get())
                };
                match result {
                    Ok(Some(entry)) => {
                        crate::serial_println!(
                            "[IDENTDBG] identify_wait force completion seq=0x{:016x} status=0x{:04x}",
                            entry.seq_no,
                            entry.status
                        );
                        storage_handle_identify_completion(entry);
                        storage_bootstrap_log_identify_counters("force_wait_some");
                        storage_bootstrap_log_ctx_state("identify_wait_force_complete");
                        crate::serial_println!("[FS] storage phase -> Mount (identify force wait)");
                        log_storage_phase_transition(
                            "identify_force_wait",
                            StorageBootstrapPhase::Mount,
                        );
                        unlock_shell_commands("identify_force_wait");
                        return StorageBootstrapLoopControl::Return(true);
                    }
                    Ok(None) | Err(crate::Error::NotFound) => {
                        crate::serial_println!(
                            "[IDENTDBG] identify_wait force wait_for_completion notfound seq=0x{:016x}",
                            pending.get()
                        );
                    }
                    Err(err) => {
                        crate::serial_println!(
                            "[IDENTDBG] identify_wait force wait_for_completion err={:?}",
                            err
                        );
                        storage_bootstrap_log_ctx_state("identify_wait_force_error");
                        let done = storage_handle_identify_error(err);
                        return StorageBootstrapLoopControl::Return(
                            storage_bootstrap_update_pending(done, "identify_wait_force_error"),
                        );
                    }
                }
            }
            let storage_pid = storage_client::storage_pid_live();
            if storage_pid != 0 {
                let _ = sys_sched_set_next(0, storage_pid);
                let _ = sys_sched_set_next(1, storage_pid);
                // Identify 完了が返らずに早期 abort する退行を防ぐため、
                // スケジューラヒントだけで StorageOS にCPUを配分する。
            }
            storage_bootstrap_update_pending(false, "identify_wait_pending");
            StorageBootstrapLoopControl::Continue
        }
        Err(err) => {
            storage_bootstrap_log_identify_counters("return_err");
            storage_bootstrap_log_ctx_state("identify_wait_error");
            if matches!(err, crate::Error::IOError) {
                let force = storage_identify_force_consume(
                    "identify_wait_err_consume",
                    IDENTIFY_FORCE_CONSUME_LIMIT,
                );
                if force.finished || force.advanced {
                    storage_bootstrap_update_pending(false, "identify_wait_err_recovered");
                    return StorageBootstrapLoopControl::Return(force.finished);
                }
            }
            let done = storage_handle_identify_error(err);
            StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
                done,
                "identify_wait_error",
            ))
        }
    }
}

pub(crate) fn storage_bootstrap_drive_identify_phase(
    phase: StorageBootstrapPhase,
) -> Option<StorageBootstrapLoopControl> {
    match phase {
        StorageBootstrapPhase::Identify { .. } => Some(storage_bootstrap_identify_start()),
        StorageBootstrapPhase::IdentifyWait { .. } => Some(storage_bootstrap_identify_wait()),
        StorageBootstrapPhase::IdentifyBackoff { .. } => Some(storage_bootstrap_identify_backoff()),
        _ => None,
    }
}

pub(crate) fn storage_bootstrap_identify_backoff() -> StorageBootstrapLoopControl {
    const IDENTIFY_BACKOFF_LIMIT: usize = 64;
    const IDENTIFY_BACKOFF_LOG_INTERVAL: usize = 8;

    // まず completion キューを強制的に掘り起こし、Identify が既に完了している場合に即抜けする
    if let Some(seq) = CacheOps::peek() {
        match CacheOps::pop_target(seq, "identify_backoff_drain") {
            Ok(Some(entry)) if entry.seq_no == seq.get() => {
                storage_handle_identify_completion(entry);
                storage_bootstrap_log_identify_counters("backoff_drain_hit");
                storage_bootstrap_log_ctx_state("identify_backoff_drain_hit");
                crate::serial_println!(
                    "[FSDBG] identify_backoff drain hit seq=0x{:016x} -> Mount",
                    seq.get()
                );
                let done = storage_bootstrap_update_pending(true, "identify_backoff_drain_hit");
                return StorageBootstrapLoopControl::Return(done);
            }
            Ok(Some(entry)) => {
                crate::serial_println!(
                    "[FSDBG] identify_backoff drain other seq=0x{:016x} status=0x{:04x}",
                    entry.seq_no,
                    entry.status
                );
            }
            Ok(None) => {}
            Err(err) => {
                crate::serial_println!(
                    "[FSDBG] identify_backoff drain wait_for_completion err={:?}",
                    err
                );
            }
        }
    } else if CacheOps::len() > 0 {
        // peek が 0 でも cache_len>0 の場合はとにかく 1 件 pop して前進を試みる
        if let Ok(Some(entry)) = CacheOps::pop_any("identify_backoff_drain_any") {
            storage_handle_identify_completion(entry);
            let done = storage_bootstrap_update_pending(true, "identify_backoff_drain_any");
            return StorageBootstrapLoopControl::Return(done);
        }
    }

    let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
    let attempts = ctx.wait_attempts;
    let pending = ctx.phase.pending_seq();
    let ident_elapsed = {
        let start_ms = IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire);
        (start_ms != 0).then(|| orchestrator::monotonic_ms().wrapping_sub(start_ms))
    };
    if attempts == 0 {
        crate::serial_println!("[FS] storage identify backoff start");
    } else if attempts.is_multiple_of(IDENTIFY_BACKOFF_LOG_INTERVAL) {
        crate::serial_println!("[FS] storage identify backoff wait attempts={}", attempts);
    }
    if attempts + 1 >= IDENTIFY_BACKOFF_LIMIT {
        let guard_stats = storage_client::wait_guard_stats_snapshot();
        let alias_seq = storage_queue_alias_last_seq().unwrap_or(0);
        let last_seq = STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire);
        let decision = storage_identify_single_flight_decision_with_snapshot(
            pending,
            last_seq,
            alias_seq,
            guard_stats.wait_seq,
            guard_stats.wait_active,
            ident_elapsed,
            FORCE_IDENT_TIMEOUT_MS,
        );
        if decision.suppress_regrant_backoff {
            crate::serial_println!(
                "[FSDBG] identify_backoff resume suppressed pending=0x{:016x} attempts={} live={} alias_seq=0x{:016x} wait_seq=0x{:016x} wait_active={} last_seq=0x{:016x}",
                pending.map(NonZeroU64::get).unwrap_or(0),
                attempts + 1,
                decision.pending_live as u8,
                alias_seq,
                guard_stats.wait_seq,
                guard_stats.wait_active as u8,
                last_seq
            );
            ctx.wait_attempts = 0;
            drop(ctx);
            return StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
                false,
                "identify_backoff_resume_suppressed",
            ));
        }
        crate::serial_println!(
            "[FS] storage identify backoff resume attempts={}",
            attempts + 1
        );
        drop(ctx);
        let force =
            storage_identify_force_consume("identify_backoff_resume", IDENTIFY_FORCE_CONSUME_LIMIT);
        if force.finished || force.advanced {
            storage_bootstrap_update_pending(false, "identify_backoff_resume_recovered");
            return StorageBootstrapLoopControl::Return(force.finished);
        }
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::Identify {
            pending: NonZeroU64::new(1).unwrap(),
        };
        ctx.wait_attempts = 0;
        crate::serial_println!("[FS] storage phase -> Identify (backoff done)");
        log_storage_phase_transition(
            "backoff_done",
            StorageBootstrapPhase::Identify {
                pending: NonZeroU64::new(1).unwrap(),
            },
        );
        drop(ctx);
        if force.consumed > 0 {
            storage_bootstrap_update_pending(false, "identify_backoff_resume_consumed");
            return StorageBootstrapLoopControl::Continue;
        }
        if storage_identify_try_recover_pending_seq("identify_backoff_resume_recover").is_some() {
            storage_bootstrap_update_pending(false, "identify_backoff_resume_recover");
            return StorageBootstrapLoopControl::Continue;
        }
        StorageBootstrapLoopControl::Continue
    } else {
        ctx.wait_attempts = attempts + 1;
        drop(ctx);
        StorageBootstrapLoopControl::Return(storage_bootstrap_update_pending(
            false,
            "identify_backoff_wait",
        ))
    }
}

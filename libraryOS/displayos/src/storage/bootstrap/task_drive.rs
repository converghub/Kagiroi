pub(crate) fn storage_bootstrap_track_phase(phase: StorageBootstrapPhase, now_ms: u64) {
    let prev = STORAGE_BOOTSTRAP_LAST_PHASE.swap(storage_phase_tag(phase), AtomicOrdering::AcqRel);
    if prev != storage_phase_tag(phase)
        || STORAGE_BOOTSTRAP_PHASE_STAMP_MS.load(AtomicOrdering::Relaxed) == 0
    {
        STORAGE_BOOTSTRAP_PHASE_STAMP_MS.store(now_ms, AtomicOrdering::Release);
    }
}

#[inline]
fn storage_bootstrap_stalled_with_snapshot(
    now_ms: u64,
    phase: StorageBootstrapPhase,
    phase_stamp_ms: u64,
    ident_elapsed_ms: Option<u64>,
    alias_seq: u64,
    last_complete_seq: u64,
    wait_guard_stats: storage_client::WaitGuardStatsSnapshot,
) -> bool {
    let pending_seq = match phase {
        StorageBootstrapPhase::Identify { pending }
        | StorageBootstrapPhase::IdentifyWait { pending }
        | StorageBootstrapPhase::IdentifyBackoff { pending } => Some(pending),
        StorageBootstrapPhase::Idle
        | StorageBootstrapPhase::WaitNamespace
        | StorageBootstrapPhase::Grant
        | StorageBootstrapPhase::Mount => None,
    };
    if storage_identify_pending_seq_single_flight_live_with_snapshot(
        pending_seq,
        ident_elapsed_ms,
        FORCE_IDENT_TIMEOUT_MS,
        alias_seq,
        last_complete_seq,
        wait_guard_stats,
    ) {
        return false;
    }
    phase_stamp_ms != 0
        && now_ms.wrapping_sub(phase_stamp_ms) > STORAGE_BOOTSTRAP_STALL_TIMEOUT_MS
        && !matches!(
            phase,
            StorageBootstrapPhase::Idle | StorageBootstrapPhase::Mount
        )
}

pub(crate) fn storage_bootstrap_stalled(now_ms: u64, phase: StorageBootstrapPhase) -> bool {
    let phase_stamp_ms = STORAGE_BOOTSTRAP_PHASE_STAMP_MS.load(AtomicOrdering::Acquire);
    let ident_elapsed_ms = {
        let start = IDENT_FORCE_START_MS.load(AtomicOrdering::Acquire);
        (start != 0).then(|| now_ms.wrapping_sub(start))
    };
    storage_bootstrap_stalled_with_snapshot(
        now_ms,
        phase,
        phase_stamp_ms,
        ident_elapsed_ms,
        storage_queue_alias_last_seq().unwrap_or(0),
        STORAGE_BOOTSTRAP_LAST_COMPLETE_SEQ.load(AtomicOrdering::Acquire),
        storage_client::wait_guard_stats_snapshot(),
    )
}

#[derive(Default)]
pub(crate) struct StorageBootstrapTaskCtx;

#[derive(Default)]
pub(crate) struct StorageBootstrapTask {
    drive_budget: usize,
}

impl StorageBootstrapTask {
    pub(crate) fn with_budget(budget: usize) -> Self {
        Self {
            drive_budget: budget,
        }
    }
}

fn storage_bootstrap_span(
    label: &'static str,
    span_id: u64,
    op: &'static str,
    result: &'static str,
    wait: WaitSet,
) {
    let pending = storage_bootstrap_flag();
    let ts_ms = orchestrator::monotonic_ms();
    let epochs = orchestrator::orch_epoch_snapshot();
    shell_storage_log("storage_bootstrap_span", |log| {
        log.hex("trace", epochs.trace_epoch);
        log.hex("gate_epoch", epochs.gate_epoch);
        log.hex("cap_epoch", epochs.cap_epoch);
        log.note("label", label);
        log.dec("id", span_id);
        log.note("op", op);
        log.note("result", result);
        log.dec("wait", wait.bits());
        log.dec("ts_ms", ts_ms);
        log.bool_flag("pending", pending);
    });
    crate::serial_println!(
        "[FSDBG] [SPAN] storage_bootstrap lane={} id={} op={} result={} trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x} wait=0x{:016x} pending={}",
        label,
        span_id,
        op,
        result,
        epochs.trace_epoch,
        epochs.gate_epoch,
        epochs.cap_epoch,
        wait.bits(),
        pending as u8
    );
}

impl<R: TaskRuntime> Task<StorageBootstrapTaskCtx, (), R> for StorageBootstrapTask {
    fn step(
        &mut self,
        _ctx: &mut StorageBootstrapTaskCtx,
        rt: &mut R,
    ) -> TaskPoll<TaskStepResult<()>> {
        let label = "storage_bootstrap";
        let span_id = STORAGE_BOOTSTRAP_TASK_ID.fetch_add(1, AtomicOrdering::Relaxed);
        if storage_bootstrap_sync_terminal_state(label) {
            let wait = WaitSet::TIMER0;
            rt.arm_timer(rt.now_ms().saturating_add(STORAGE_BOOTSTRAP_TICK_MS));
            storage_bootstrap_span(label, span_id, "done_sync", "idle_guard", wait);
            return TaskPoll::Pending(wait);
        }
        let ctx_phase = {
            if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                ctx.phase
            } else {
                crate::serial_println!("[FSDBG] storage_task.step ctx lock busy -> use Idle");
                StorageBootstrapPhase::Idle
            }
        };
        let device_missing = STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed);
        if device_missing {
            {
                let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
                if !matches!(ctx.phase, StorageBootstrapPhase::Idle) {
                    ctx.phase = StorageBootstrapPhase::Idle;
                    ctx.wait_attempts = 0;
                }
            }
            STORAGE_BOOTSTRAP_PENDING.store(false, AtomicOrdering::SeqCst);
            let wait = WaitSet::TIMER0;
            let arm = rt.now_ms().saturating_add(STORAGE_BOOTSTRAP_TICK_MS);
            rt.arm_timer(arm);
            storage_bootstrap_span(label, span_id, "device_missing", "idle_guard", wait);
            log_storage_bootstrap_state(
                "device_missing_guard",
                STORAGE_SWAPTEST_PENDING.load(AtomicOrdering::SeqCst),
            );
            return TaskPoll::Pending(wait);
        }
        let pending = storage_bootstrap_flag() || {
            // フェーズが進行中の場合はフラグが落ちていても継続的にドライブする
            !matches!(ctx_phase, StorageBootstrapPhase::Idle)
        };
        if !pending {
            let wait = WaitSet::IPC_STOR | WaitSet::TIMER0;
            let delta = if matches!(ctx_phase, StorageBootstrapPhase::WaitNamespace) {
                STORAGE_NS_WAIT_RETRY_MS
            } else {
                10
            };
            rt.arm_timer(rt.now_ms().saturating_add(delta));
            storage_bootstrap_span(label, span_id, "idle", "pending_false", wait);
            return TaskPoll::Pending(wait);
        }

        storage_bootstrap_span(label, span_id, "drive", "begin", WaitSet::NONE);
        // storage_cmd_bootstrap は 1 フェーズだけ進め、結果を StepOutcome で返す。
        let outcome = storage_cmd_bootstrap();
        crate::serial_println!(
            "[FSDBG] storage_task outcome finished={} pending={} arm_ms={}",
            outcome.finished as u8,
            outcome.pending as u8,
            outcome.arm_ms.map(|v| v as i64).unwrap_or(-1)
        );
        if outcome.finished {
            if !storage_bootstrap_done() {
                // 予期せず finished が返っても bootstrap が未完なら再駆動する
                let wait = WaitSet::IPC_STOR | WaitSet::TIMER0;
                rt.arm_timer(rt.now_ms().saturating_add(STORAGE_BOOTSTRAP_TICK_MS));
                crate::serial_println!(
                    "[FSDBG] storage_task finished early but bootstrap_done=0 phase={:?}; re-arm",
                    ctx_phase
                );
                storage_bootstrap_span(label, span_id, "drive", "finished_but_pending", wait);
                STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
                return TaskPoll::Pending(wait);
            }
            storage_bootstrap_span(label, span_id, "drive", "ready", WaitSet::NONE);
            return TaskPoll::Ready(Ok(()));
        }
        let wait = WaitSet::IPC_STOR | WaitSet::TIMER0;
        let next_phase = {
            if let Some(ctx) = STORAGE_BOOTSTRAP_CTX.try_lock() {
                ctx.phase
            } else {
                ctx_phase
            }
        };
        let base_delta = if matches!(next_phase, StorageBootstrapPhase::WaitNamespace) {
            STORAGE_NS_WAIT_RETRY_MS
        } else {
            STORAGE_BOOTSTRAP_TICK_MS
        };
        let delta = outcome.arm_ms.unwrap_or(base_delta);
        rt.arm_timer(rt.now_ms().saturating_add(delta));
        let result_span = if outcome.pending { "pending" } else { "idle" };
        storage_bootstrap_span(label, span_id, "drive", result_span, wait);
        TaskPoll::Pending(wait)
    }
}

pub(crate) fn storage_bootstrap_drive_once(label: &'static str) -> StepOutcome {
    if storage_bootstrap_disable_if_missing(label) {
        return StepOutcome::finished();
    }
    if storage_bootstrap_sync_terminal_state(label) {
        return StepOutcome::finished();
    }
    static DRIVE_LOG_COUNT: AtomicU64 = AtomicU64::new(0);
    let drive_sample = DRIVE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let log_this = drive_sample < 32 || drive_sample.is_power_of_two();
    if log_this {
        crate::serial_println!(
            "[FSDBG] storage_bootstrap_drive_once label={} flag={} sample={}",
            label,
            storage_bootstrap_flag() as u8,
            drive_sample
        );
    }
    let mut done = false;
    let mut last_outcome = StepOutcome::pending(Some(STORAGE_BOOTSTRAP_TICK_MS));
    let drive_limit = if crate::runtime::tasks::interactive_ready() {
        1
    } else {
        STORAGE_BOOTSTRAP_DRIVE_LIMIT
    };
    for _ in 0..drive_limit {
        last_outcome = storage_cmd_bootstrap();
        if last_outcome.finished {
            done = true;
            break;
        }
        if !last_outcome.pending {
            break;
        }
    }
    // Identify submit/complete が短時間で終わる場合に備えてここで強制 drain。
    resume_dispatch_and_drain("drive_once_post");
    if log_this {
        crate::serial_println!(
            "[FSDBG] storage_bootstrap_drive_once exit label={} done={} flag={} sample={}",
            label,
            done as u8,
            storage_bootstrap_flag() as u8,
            drive_sample
        );
    }
    if done {
        StepOutcome::finished()
    } else if last_outcome.pending {
        storage_bootstrap_request("drive_once_pending");
        last_outcome
    } else {
        last_outcome
    }
}

static STORAGE_MARK_SPAWNED_PUBLISHED: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

fn publish_storage_spawned_if_missing(pid: u32, reason: &'static str) -> bool {
    if STORAGE_MARK_SPAWNED_PUBLISHED
        .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
        .is_err()
    {
        return false;
    }
    let published = crate::orchestrator::spawn::spawn_enqueue_control_mark_spawned(
        ORCH_NODE_STORAGE,
        pid,
        reason,
    );
    if !published {
        STORAGE_MARK_SPAWNED_PUBLISHED.store(false, AtomicOrdering::Release);
        return false;
    }
    shell_storage_log("orch_mark_spawned", |log| {
        log.note("node", ORCH_NODE_STORAGE);
        log.dec("pid", pid as u64);
        log.note("reason", reason);
    });
    true
}

fn spawn_storage_inner(reason: &'static str, respect_contains: bool) -> bool {
    if storage_bootstrap_disable_if_missing(reason) {
        return false;
    }
    let already = crate::namespace_registry::contains_flavor(LibOsFlavor::Storage);
    let pending = orch_spawn::spawn_pending_storage();
    crate::serial_println!(
        "[FS] storage spawn enter reason={} already={} pending={} transport=orchestrator_v2",
        reason,
        already as u8,
        pending as u8
    );
    if respect_contains && already {
        crate::serial_println!(
            "[FS] storage spawn skip (already present) reason={}",
            reason
        );
        let _ = publish_storage_spawned_if_missing(0, "storage_namespace_present");
        return false;
    }
    if storage_pid_alive(crate::namespace_registry::STORAGEOS_RESERVED_PID) {
        register_storage_namespace_if_alive(
            crate::namespace_registry::STORAGEOS_RESERVED_PID,
            "spawn_pid_alive",
        );
        crate::serial_println!(
            "[FS] storage spawn skip (pid alive) reason={} pid={}",
            reason,
            crate::namespace_registry::STORAGEOS_RESERVED_PID
        );
        let _ = publish_storage_spawned_if_missing(
            crate::namespace_registry::STORAGEOS_RESERVED_PID,
            "storage_pid_alive",
        );
        return false;
    }
    if pending {
        crate::serial_println!(
            "[FS] storage spawn pending launch exists (reason={})",
            reason
        );
        return false;
    }
    if STORAGE_SPAWN_INFLIGHT.swap(true, AtomicOrdering::AcqRel) {
        crate::serial_println!("[FS] storage spawn skip (inflight) reason={}", reason);
        return false;
    }
    let _spawn_guard = SpawnInflightGuard;
    storage_status_print("[storage] starting StorageOS...\n");
    crate::serial_println!("[FS] storage spawn StorageOS");
    shell_storage_log("storage_spawn", |log| {
        log.note("reason", reason);
    });
    {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::WaitNamespace;
        ctx.wait_attempts = 0;
        set_status(StorageBootstrapStatus::WaitNamespace);
        shell_storage_log("storage_phase_transition", |log| {
            log.note("reason", reason);
            log.phase("wait_namespace");
        });
    }
    let now_ms = orchestrator::monotonic_ms();
    STORAGE_NS_WAIT_START_MS.store(now_ms, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_START_MS.store(now_ms, AtomicOrdering::Release);
    STORAGE_BOOTSTRAP_PENDING.store(true, AtomicOrdering::SeqCst);
    let spawned = orch_spawn::spawn_enqueue_request(LibOsFlavor::Storage, reason, None);
    crate::serial_println!(
        "[FS] storage spawn enqueue result queued={} reason={} transport=orchestrator_v2",
        spawned as u8,
        reason
    );
    if spawned {
        let _ = storage_request_progress(
            crate::namespace_registry::STORAGEOS_RESERVED_PID,
            STORAGE_PROGRESS_QUANTUM,
            STORAGE_PROGRESS_INTERVAL_MS,
            "storage_spawn",
            "storage_spawn",
        );
    }
    crate::serial_println!(
        "[FSDBG] storage spawn before bootstrap_finish reason={} pending_pre={}",
        reason,
        STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::SeqCst) as u8
    );
    let _ = storage_bootstrap_update_pending(false, reason);
    crate::serial_println!(
        "[FSDBG] storage spawn after bootstrap_finish reason={} pending_post={}",
        reason,
        STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::SeqCst) as u8
    );
    spawned
}

fn storage_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut tasks: [ioos::sched::TaskInfo; 16] = [ioos::sched::TaskInfo {
        pid: 0,
        nice: 0,
        alive: false,
    }; 16];
    let count = sched::collect_tasks(&mut tasks);
    if tasks
        .iter()
        .take(count)
        .any(|entry| entry.pid == pid && entry.alive)
    {
        return true;
    }
    let live_pid = crate::storage_client::storage_pid_live();
    if live_pid != 0 && crate::storage_client::storage_pid_cache_confirmed() {
        return pid == live_pid;
    }
    let mut raw: [libos_common::proc::ProcStatEntryV1; 16] =
        [libos_common::proc::ProcStatEntryV1::default(); 16];
    if let Some((_meta, count)) = sched::proc_stats(&mut raw) {
        if raw.iter().take(count).any(|entry| entry.pid == pid) {
            return true;
        }
        if crate::storage_client::storage_pid_cache_confirmed() {
            // Some builds hide service PIDs from proc_stats; trust confirmed cache as a fallback.
            let cached = crate::storage_client::storage_pid_cached();
            return pid != 0 && pid == cached;
        }
        return false;
    }
    // Fallback when proc_stats is unavailable: trust the confirmed cached PID.
    if crate::storage_client::storage_pid_cache_confirmed() {
        let cached = crate::storage_client::storage_pid_cached();
        return pid == cached;
    }
    false
}

fn register_storage_namespace_if_alive(_pid: u32, reason: &'static str) {
    if crate::namespace_registry::contains_flavor(LibOsFlavor::Storage) {
        return;
    }
    let live_pid = crate::storage_client::storage_pid_live();
    let cached_pid = if crate::storage_client::storage_pid_cache_confirmed() {
        crate::storage_client::storage_pid_cached()
    } else {
        0
    };
    let pid = if live_pid != 0 {
        live_pid
    } else if cached_pid != 0 {
        cached_pid
    } else {
        0
    };
    // Pending launch や reserved pid 引数だけでは namespace を確定しない。
    if pid == 0 || !storage_pid_alive(pid) {
        return;
    }
    let plan = crate::namespace_registry::build_plan(LibOsFlavor::Storage);
    crate::namespace_registry::register(pid, plan.namespace_config(), &plan, LibOsFlavor::Storage);
    crate::storage_client::update_storage_pid_cache(pid);
    let _ = publish_storage_spawned_if_missing(pid, "storage_namespace_alive");
    orch_spawn::spawn_pending_reset(orch_spawn::SpawnServiceKind::Storage);
    crate::serial_println!(
        "[FS] storage namespace register (pid alive) pid={} reason={} live_pid={} cached_pid={}",
        pid,
        reason,
        live_pid,
        cached_pid
    );
}

pub(crate) fn spawn_storage_if_needed(reason: &'static str) -> bool {
    spawn_storage_inner(reason, true)
}

pub(crate) fn spawn_storage_force(reason: &'static str) -> bool {
    spawn_storage_inner(reason, false)
}

pub(crate) fn storage_bootstrap_probe_namespace(reason: &'static str) -> bool {
    if crate::namespace_registry::contains_flavor(LibOsFlavor::Storage) {
        return true;
    }
    register_storage_namespace_if_alive(crate::namespace_registry::STORAGEOS_RESERVED_PID, reason);
    if crate::namespace_registry::contains_flavor(LibOsFlavor::Storage) {
        storage_bootstrap_request(reason);
        return true;
    }
    false
}

pub(crate) fn set_queue_alias_state(info: &storage::StorageQueueDmaInfo, page_count: usize) {
    let mut guard = STORAGE_QUEUE_ALIAS_STATE.lock();
    *guard = Some(StorageQueueAliasState {
        base_pfn: info.base_pfn,
        page_count,
        kernel_hint: info.kernel_vaddr,
    });
}

pub(crate) fn log_storage_bootstrap_state(label: &str, swap_pending: bool) {
    let bootstrap_pending = STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::SeqCst);
    let ctx = STORAGE_BOOTSTRAP_CTX.lock();
    let pending_seq = ctx_pending_seq_u64(&ctx);
    crate::serial_println!(
        "[FSDBG] storage bootstrap state label={} phase={:?} wait_attempts={} pending_seq=0x{:016x} bootstrap_pending={} swap_pending={}",
        label,
        ctx.phase,
        ctx.wait_attempts,
        pending_seq,
        bootstrap_pending as u8,
        swap_pending as u8
    );
    shell_storage_log("storage_bootstrap_state", |log| {
        log.note("label", label);
        log.phase(storage_bootstrap_phase_label(ctx.phase));
        log.seq(pending_seq);
        log.dec("wait_attempts", ctx.wait_attempts as u64);
        log.bool_flag("bootstrap_pending", bootstrap_pending);
        log.bool_flag("swap_pending", swap_pending);
    });
}

pub(crate) fn storage_bootstrap_log_phase_first(
    label: &str,
    phase: StorageBootstrapPhase,
    pending_seq: Option<NonZeroU64>,
    wait_attempts: usize,
) {
    let bit = 1u8 << storage_phase_tag(phase);
    let pending_seq = pending_seq.map(NonZeroU64::get).unwrap_or(0);
    let prev = STORAGE_BOOTSTRAP_PHASE_SEEN.fetch_or(bit, AtomicOrdering::AcqRel);
    if prev & bit == 0 {
        crate::serial_println!(
            "[SHELL] storage bootstrap phase first label={} phase={:?} pending_seq=0x{:016x} wait_attempts={}",
            label,
            phase,
            pending_seq,
            wait_attempts
        );
        shell_storage_log("storage_bootstrap_phase_first", |log| {
            log.note("label", label);
            log.phase(storage_bootstrap_phase_label(phase));
            log.seq(pending_seq);
            log.dec("wait_attempts", wait_attempts as u64);
        });
    }
}

pub(crate) fn storage_bootstrap_log_identify_wait(
    label: &str,
    pending_seq: u64,
    wait_attempts: usize,
) {
    let count = STORAGE_BOOTSTRAP_IDENTIFY_WAIT_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if count <= 32 || count.is_power_of_two() {
        crate::serial_println!(
            "[FSDBG] storage identify wait label={} count={} pending_seq=0x{:016x} wait_attempts={}",
            label,
            count,
            pending_seq,
            wait_attempts
        );
        shell_storage_log("storage_identify_wait", |log| {
            log.note("label", label);
            log.seq(pending_seq);
            log.dec("wait_attempts", wait_attempts as u64);
            log.dec("count", count as u64);
        });
    }
}

pub(crate) fn log_storage_phase_transition(reason: &'static str, phase: StorageBootstrapPhase) {
    crate::orchestrator::record_storage_phase_transition(reason, phase);
    shell_storage_log("storage_phase_transition", |log| {
        log.note("reason", reason);
        log.phase(storage_bootstrap_phase_label(phase));
    });
}

/// Identify/Mount 直列パスで扱う「存在する seq 」の証明付き型。
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
struct InFlightSeq(NonZeroU64);

impl InFlightSeq {
    #[inline]
    fn get(self) -> u64 {
        self.0.get()
    }
}

/// completion cache を型付きで扱う軽量ラッパ。
struct CacheOps;

impl CacheOps {
    #[inline]
    fn peek() -> Option<InFlightSeq> {
        storage_client::completion_cache_peek_seq()
            .and_then(NonZeroU64::new)
            .map(InFlightSeq)
    }

    #[inline]
    fn len() -> usize {
        storage_client::wait_guard_stats_snapshot().cache_len
    }

    fn pop_target(
        seq: InFlightSeq,
        label: &str,
    ) -> Result<Option<abi::storage::StorageCompletion>, crate::Error> {
        // target seq を最優先で消費。無ければ None。
        let result = if storage_bootstrap_allow_blocking() {
            storage_client::wait_for_completion(seq.get()).map(Some)
        } else {
            storage_client::poll_completion_for_seq(seq.get())
        };
        match result {
            Ok(Some(entry)) => {
                storage_queue_guard::record_used(entry.seq_no);
                if entry.seq_no == seq.get() {
                    return Ok(Some(entry));
                }
                // 異なる場合は cache に残っている可能性があるので push 戻しはせずログのみ。
                crate::serial_println!(
                    "[FSDBG] cache_pop_target mismatch label={} target=0x{:016x} got=0x{:016x}",
                    label,
                    seq.get(),
                    entry.seq_no
                );
                Ok(Some(entry))
            }
            Ok(None) => Ok(None),
            Err(crate::Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn pop_any(label: &str) -> Result<Option<abi::storage::StorageCompletion>, crate::Error> {
        let result = if storage_bootstrap_allow_blocking() {
            storage_client::wait_for_completion(0).map(Some)
        } else {
            storage_client::poll_completion_for_seq(0)
        };
        match result {
            Ok(Some(entry)) => {
                storage_queue_guard::record_used(entry.seq_no);
                crate::serial_println!(
                    "[FSDBG] cache_pop_any label={} seq=0x{:016x} status=0x{:04x}",
                    label,
                    entry.seq_no,
                    entry.status
                );
                Ok(Some(entry))
            }
            Ok(None) => Ok(None),
            Err(crate::Error::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn drain_all(label: &'static str, limit: usize) -> usize {
        let mut drained = 0;
        for _ in 0..limit {
            match Self::pop_any(label) {
                Ok(Some(_)) => drained += 1,
                Ok(None) => break,
                Err(_) => break,
            }
        }
        drained
    }
}

pub(crate) fn resume_dispatch_and_drain(label: &str) {
    let pending = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx_pending_seq(&ctx)
    };
    resume_dispatch_and_drain_with_pending(label, pending);
}

pub(crate) fn resume_dispatch_and_drain_with_pending(label: &str, pending: Option<NonZeroU64>) {
    let now_ms = crate::orchestrator::monotonic_ms();
    static NO_PENDING_OUTPUT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let emit_normal = pending.is_some()
        || libos_common::diagnostic_text::ordinary_sample(&NO_PENDING_OUTPUT).is_some();
    if emit_normal {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_stage label={} stage=record_irq_enter",
            label
        );
    }
    let rate = storage_queue_guard::record_irq(now_ms);
    let emit_normal = emit_normal || !rate.allowed;
    if emit_normal {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_stage label={} stage=record_irq_exit allowed={} masked_until={}ms",
            label,
            rate.allowed,
            rate.masked_until_ms
        );
    }
    if !rate.allowed {
        crate::serial_println!(
            "[FSDBG] storage_irq_rate_limit label={} masked_until={}ms",
            label,
            rate.masked_until_ms
        );
    }
    if emit_normal {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_stage label={} stage=resume_dispatch_enter",
            label
        );
    }
    storage_client::resume_dispatch();
    if emit_normal {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_stage label={} stage=resume_dispatch_exit",
            label
        );
    }
    let stats = storage_client::wait_guard_stats_snapshot();
    let cache_peek = CacheOps::peek().map(InFlightSeq::get).unwrap_or(0);
    if emit_normal {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_drain label={} cache_len={} wait_seq=0x{:016x} pending=0x{:016x} cache_peek=0x{:016x}",
            label,
            stats.cache_len,
            stats.wait_seq,
            pending.map(NonZeroU64::get).unwrap_or(0),
            cache_peek
        );
    }
    let Some(pending) = pending else {
        if emit_normal {
            crate::serial_println!(
                "[FSDBG] resume_dispatch_drain skip label={} reason=no_identify_pending",
                label
            );
        }
        return;
    };
    if stats.cache_len == 0 {
        crate::serial_println!(
            "[FSDBG] resume_dispatch_drain label={} cache_len=0 target=0x{:016x} poll_once=1",
            label,
            pending.get()
        );
    }
    let mut drained = 0usize;
    crate::serial_println!(
        "[FSDBG] resume_dispatch_stage label={} stage=pop_target_enter target=0x{:016x}",
        label,
        pending.get()
    );
    match CacheOps::pop_target(InFlightSeq(pending), label) {
        Ok(Some(entry)) => {
            drained = 1;
            storage_handle_identify_completion(entry);
        }
        Ok(None) => {
            crate::serial_println!(
                "[FSDBG] resume_dispatch_drain miss label={} target=0x{:016x}",
                label,
                pending.get()
            );
        }
        Err(err) => {
            crate::serial_println!(
                "[FSDBG] resume_dispatch_drain err label={} target=0x{:016x} err={:?}",
                label,
                pending.get(),
                err
            );
        }
    }
    crate::serial_println!(
        "[FSDBG] resume_dispatch_drain exit label={} drained={}",
        label,
        drained
    );
}

#[inline]
fn ctx_pending_seq(ctx: &StorageBootstrapContext) -> Option<NonZeroU64> {
    ctx.phase.pending_seq()
}

#[inline]
fn ctx_pending_seq_u64(ctx: &StorageBootstrapContext) -> u64 {
    ctx_pending_seq(ctx).map(NonZeroU64::get).unwrap_or(0)
}

#[inline]
fn phase_set_identify_wait(ctx: &mut StorageBootstrapContext, seq: NonZeroU64) {
    ctx.phase = StorageBootstrapPhase::IdentifyWait { pending: seq };
    set_status(StorageBootstrapStatus::DetectDevice);
}

pub(crate) fn storage_bootstrap_request(reason: &'static str) -> bool {
    if storage_bootstrap_disable_if_missing(reason) {
        return false;
    }
    if storage_bootstrap_done() {
        if storage_bootstrap_reason_allows_reenter(reason) {
            STORAGE_BOOTSTRAP_FORCE.store(true, AtomicOrdering::SeqCst);
        } else {
            let status = storage_bootstrap_status();
            shell_storage_log("storage_bootstrap_flag", |log| {
                log.note("op", "ignore");
                log.note("reason", reason);
                log.note("status", storage_bootstrap_status_label(status));
            });
            crate::serial_println!(
                "[FSDBG] storage bootstrap request ignored (ready) reason={}",
                reason
            );
            return false;
        }
    }
    let prev = STORAGE_BOOTSTRAP_PENDING.swap(true, AtomicOrdering::SeqCst);
    shell_storage_log("storage_bootstrap_flag", |log| {
        log.note("op", "request");
        log.note("reason", reason);
        log.bool_flag("prev", prev);
    });
    if !prev {
        crate::serial_println!(
            "[FSDBG] storage bootstrap pending set reason={} prev=0",
            reason
        );
    }
    prev
}

pub(crate) fn storage_bootstrap_clear(label: &'static str) -> bool {
    let prev = STORAGE_BOOTSTRAP_PENDING.swap(false, AtomicOrdering::SeqCst);
    shell_storage_log("storage_bootstrap_flag", |log| {
        log.note("op", "clear");
        log.note("reason", label);
        log.bool_flag("prev", prev);
    });
    if prev {
        crate::serial_println!(
            "[FSDBG] storage bootstrap pending cleared label={} prev=1",
            label
        );
    }
    prev
}

#[inline]
pub(crate) fn storage_bootstrap_flag() -> bool {
    STORAGE_BOOTSTRAP_PENDING.load(AtomicOrdering::Acquire)
}

#[inline]
pub(crate) fn storage_bootstrap_done() -> bool {
    STORAGE_BOOTSTRAP_DONE.load(AtomicOrdering::Acquire)
}

#[inline]
fn storage_bootstrap_reason_allows_reenter(reason: &str) -> bool {
    matches!(reason, "shell_storage_bootstrap" | "swaptest_schedule")
}

#[inline]
pub(crate) fn storage_bootstrap_terminal_guard_active_with_snapshot(
    bootstrap_done: bool,
    bootstrap_force: bool,
    queue_present: bool,
    device_missing: bool,
) -> bool {
    bootstrap_done && !bootstrap_force && (device_missing || queue_present)
}

/// After mount/no-device completion, keep bootstrap in a terminal state and avoid
/// re-entering WaitNamespace due to stale cache/pending. Returns true if it fixed state.
pub(crate) fn storage_bootstrap_sync_terminal_state(label: &'static str) -> bool {
    let device_missing = STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed);
    let queue_present = storage_queue_guard::is_present();
    if !storage_bootstrap_terminal_guard_active_with_snapshot(
        storage_bootstrap_done(),
        STORAGE_BOOTSTRAP_FORCE.load(AtomicOrdering::Acquire),
        queue_present,
        device_missing,
    ) {
        // Allow re-bootstrap if the queue vanished after completion.
        return false;
    }
    let phase = {
        let ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase
    };
    let mut changed = false;
    if !matches!(phase, StorageBootstrapPhase::Idle) {
        let mut ctx = STORAGE_BOOTSTRAP_CTX.lock();
        ctx.phase = StorageBootstrapPhase::Idle;
        ctx.wait_attempts = 0;
        changed = true;
    }
    let prev_pending = STORAGE_BOOTSTRAP_PENDING.swap(false, AtomicOrdering::SeqCst);
    if prev_pending {
        changed = true;
    }
    let status = storage_bootstrap_status();
    let terminal = matches!(
        status,
        StorageBootstrapStatus::Ready
            | StorageBootstrapStatus::NoDevice
            | StorageBootstrapStatus::Degraded(_)
    );
    if !terminal {
        if device_missing || storage_bootstrap_disabled() {
            set_status(StorageBootstrapStatus::NoDevice);
        } else {
            set_status(StorageBootstrapStatus::Ready);
        }
        changed = true;
    }
    if changed {
        static SYNC_LOG: AtomicU32 = AtomicU32::new(0);
        let n = SYNC_LOG.fetch_add(1, AtomicOrdering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[FSDBG] storage bootstrap terminal sync label={} pending_prev={} status={:?}",
                label,
                prev_pending as u8,
                status
            );
        }
    }
    changed
}

#[inline]
pub(crate) fn storage_bootstrap_continue_step_with_snapshot(
    bootstrap_done: bool,
    bootstrap_force: bool,
    queue_present: bool,
    device_missing: bool,
    arm_ms: Option<u64>,
) -> StepOutcome {
    if storage_bootstrap_terminal_guard_active_with_snapshot(
        bootstrap_done,
        bootstrap_force,
        queue_present,
        device_missing,
    ) {
        StepOutcome::finished()
    } else {
        StepOutcome::pending(arm_ms)
    }
}

pub(crate) fn storage_bootstrap_continue_step(
    label: &'static str,
    arm_ms: Option<u64>,
) -> StepOutcome {
    let outcome = storage_bootstrap_continue_step_with_snapshot(
        storage_bootstrap_done(),
        STORAGE_BOOTSTRAP_FORCE.load(AtomicOrdering::Acquire),
        storage_queue_guard::is_present(),
        STORAGE_DEVICE_MISSING.load(AtomicOrdering::Relaxed),
        arm_ms,
    );
    if outcome.finished {
        let _ = storage_bootstrap_sync_terminal_state(label);
        return outcome;
    }
    let done = storage_bootstrap_update_pending(false, label);
    StepOutcome::from_done(done, arm_ms)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StorageBootstrapLoopControl {
    Continue,
    Return(bool),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StepOutcome {
    pub(crate) finished: bool,
    pub(crate) pending: bool,
    pub(crate) arm_ms: Option<u64>,
}

impl StepOutcome {
    #[inline]
    pub(crate) const fn finished() -> Self {
        StepOutcome {
            finished: true,
            pending: false,
            arm_ms: None,
        }
    }

    #[inline]
    pub(crate) const fn pending(arm_ms: Option<u64>) -> Self {
        StepOutcome {
            finished: false,
            pending: true,
            arm_ms,
        }
    }

    #[inline]
    pub(crate) const fn idle(arm_ms: Option<u64>) -> Self {
        StepOutcome {
            finished: false,
            pending: false,
            arm_ms,
        }
    }

    #[inline]
    pub(crate) const fn from_done(done: bool, arm_ms: Option<u64>) -> Self {
        StepOutcome {
            finished: done,
            pending: !done,
            arm_ms,
        }
    }
}

pub(crate) const STORAGE_QUEUE_ALIAS_BASE: usize = crate::arch::STORAGE_QUEUE_ALIAS_BASE;
pub(crate) const STORAGE_QUEUE_ALIAS_MAX_PAGES: usize = 16;

pub(crate) static STORAGE_QUEUE_ALIAS_MAPPED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
pub(crate) struct StorageQueueAliasState {
    pub(crate) base_pfn: u32,
    pub(crate) page_count: usize,
    pub(crate) kernel_hint: u64,
}

pub(crate) static STORAGE_QUEUE_ALIAS_STATE: Mutex<Option<StorageQueueAliasState>> =
    Mutex::new(None);

pub(crate) const STORAGE_BOOTSTRAP_DRIVE_LIMIT: usize = 4;
pub(crate) const STORAGE_BOOTSTRAP_POST_MOUNT_INTERVAL: u32 = 8;
static STORAGE_BOOTSTRAP_POST_MOUNT_SKIP: AtomicU32 = AtomicU32::new(0);
pub(crate) const KEY_INPUT_BACKLOG_PAUSE: usize = 4;
pub(crate) static KEY_BACKLOG_PAUSE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static STORAGE_BOOTSTRAP_PHASE_STAMP_MS: AtomicU64 = AtomicU64::new(0);
static STORAGE_BOOTSTRAP_LAST_PHASE: AtomicU8 =
    AtomicU8::new(storage_phase_tag(StorageBootstrapPhase::Idle));
const STORAGE_BOOTSTRAP_STALL_TIMEOUT_MS: u64 = 1_500;
const STORAGE_NS_WAIT_TIMEOUT_MS: u64 = 1_500;
const STORAGE_NS_WAIT_RETRY_MS: u64 = 50;
pub(crate) const STORAGE_BOOTSTRAP_TICK_MS: u64 = 10;
const IDENTIFY_FORCE_CONSUME_LIMIT: usize = 8;
const IDENTIFY_SYNC_RUN_TICKS: u32 = 32;
const IDENTIFY_SYNC_MIN_INTERVAL_MS: u64 = 5;
const IDENTIFY_SYNC_BUDGET_MS: u64 = 8;
const IDENTIFY_WAIT_MIN_INTERVAL_MS: u64 = 5;

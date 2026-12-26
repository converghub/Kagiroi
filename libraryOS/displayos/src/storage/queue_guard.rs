use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicU64, Ordering};
use libos_common::storage_queue_fsm::{
    Missing as MissingW, Present as PresentW, RateOutcome, StorageQueueMachine, Witness,
};
use libos_common::task::WaitSet;

static QUEUE_MACHINE: Mutex<StorageQueueMachine> = Mutex::new(StorageQueueMachine::new());
static LAST_EVENT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_BUSY_LOG_MS: AtomicU64 = AtomicU64::new(0);
const LOCK_BUSY_LOG_INTERVAL_MS: u64 = 250;

#[inline]
fn log_lock_busy(op: &'static str, now_ms: u64) {
    let last = LAST_BUSY_LOG_MS.load(Ordering::Relaxed);
    if now_ms.wrapping_sub(last) < LOCK_BUSY_LOG_INTERVAL_MS {
        return;
    }
    if LAST_BUSY_LOG_MS
        .compare_exchange(last, now_ms, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok()
    {
        crate::serial_println!(
            "[FSDBG] storage_queue_guard lock_busy op={} last_event_ms={}",
            op,
            LAST_EVENT_MS.load(Ordering::Relaxed)
        );
    }
}

/// 現在の状態に応じた待ちヒントを返す（空集合にならないことを保証）。
pub(crate) fn wait_hint(now_ms: u64) -> WaitSet {
    if let Some(m) = QUEUE_MACHINE.try_lock() {
        m.wait_hint(now_ms)
    } else {
        log_lock_busy("wait_hint", now_ms);
        WaitSet::IPC_STOR | WaitSet::TIMER0
    }
}

pub(crate) fn is_present() -> bool {
    let now_ms = crate::orchestrator::monotonic_ms();
    if let Some(m) = QUEUE_MACHINE.try_lock() {
        m.present_witness().is_some()
    } else {
        log_lock_busy("is_present", now_ms);
        true
    }
}

/// Queue が Ready になったことを登録。
pub(crate) fn mark_ready(now_ms: u64) -> Witness<PresentW> {
    let mut m = QUEUE_MACHINE.lock();
    let w = m.mark_present(now_ms);
    LAST_EVENT_MS.store(now_ms, Ordering::Relaxed);
    w
}

/// Queue が Missing になったことを登録。
pub(crate) fn mark_missing(now_ms: u64, reason: &'static str) -> Witness<MissingW> {
    let mut m = QUEUE_MACHINE.lock();
    let w = m.mark_missing(now_ms);
    LAST_EVENT_MS.store(now_ms, Ordering::Relaxed);
    drop(m);
    static DMA_WAIT_TEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if reason != "queue_dma_info_missing"
        || libos_common::diagnostic_text::ordinary_sample(&DMA_WAIT_TEXT).is_some()
    {
        crate::serial_println!(
            "[FSDBG] storage_queue_missing reason={} since={}ms",
            reason,
            now_ms
        );
    }
    w
}

/// IRQ/ポーリング発火を記録し、レートリミット結果を返す。
pub(crate) fn record_irq(now_ms: u64) -> RateOutcome {
    LAST_EVENT_MS.store(now_ms, Ordering::Relaxed);
    if let Some(mut m) = QUEUE_MACHINE.try_lock() {
        m.record_irq(now_ms)
    } else {
        log_lock_busy("record_irq", now_ms);
        RateOutcome {
            allowed: true,
            masked_until_ms: now_ms,
        }
    }
}

/// completion が観測された際の進捗記録。Missing 状態では no-op。
pub(crate) fn record_used(seq: u64) {
    let now_ms = crate::orchestrator::monotonic_ms();
    LAST_EVENT_MS.store(now_ms, Ordering::Relaxed);
    if let Some(mut m) = QUEUE_MACHINE.try_lock() {
        if let Some(w) = m.present_witness() {
            m.record_used(w, seq);
        }
    } else {
        log_lock_busy("record_used", now_ms);
    }
}

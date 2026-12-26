use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::sched::arch;

static HANDOFF_CALLS: AtomicU64 = AtomicU64::new(0);
static WAITSET_CALLS: AtomicU64 = AtomicU64::new(0);
static WAITSET_SLEEP_TICKS: AtomicU64 = AtomicU64::new(0);
static WAITSET_WAKE_IRQ: AtomicU64 = AtomicU64::new(0);
static WAITSET_WAKE_TIMER: AtomicU64 = AtomicU64::new(0);
static WAITSET_WAKE_LEASE: AtomicU64 = AtomicU64::new(0);
static WAITSET_WAKE_IPC: AtomicU64 = AtomicU64::new(0);
static WAITSET_WAKE_RECLAIM: AtomicU64 = AtomicU64::new(0);
static RES_THROTTLE_COUNT: AtomicU64 = AtomicU64::new(0);
static RES_RUN_TICKS: AtomicU64 = AtomicU64::new(0);
static HANDOFF_EAGAIN_RESERVATION: AtomicU64 = AtomicU64::new(0);
static HANDOFF_EAGAIN_WAITSET: AtomicU64 = AtomicU64::new(0);
static HANDOFF_EAGAIN_RATE_LIMIT: AtomicU64 = AtomicU64::new(0);
static WAITSET_FIRST_LOGGED: AtomicBool = AtomicBool::new(false);

const fn parse_env_u64(raw: Option<&'static str>, fallback: u64) -> u64 {
    match raw {
        Some(s) => {
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return fallback;
            }
            let mut acc: u64 = 0;
            let mut i = 0;
            while i < bytes.len() {
                let b = bytes[i];
                if b < b'0' || b > b'9' {
                    return fallback;
                }
                acc = acc.saturating_mul(10).saturating_add((b - b'0') as u64);
                i += 1;
            }
            if acc == 0 { fallback } else { acc }
        }
        None => fallback,
    }
}

const PERF_LOG_TICKS: u64 = parse_env_u64(option_env!("KAGIROI_PERF_LOG_TICKS"), 0);

static LAST_SNAPSHOT_TICK: AtomicU64 = AtomicU64::new(0);
static LAST_HANDOFF_CALLS: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_CALLS: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_SLEEP_TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_WAKE_IRQ: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_WAKE_TIMER: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_WAKE_LEASE: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_WAKE_IPC: AtomicU64 = AtomicU64::new(0);
static LAST_WAITSET_WAKE_RECLAIM: AtomicU64 = AtomicU64::new(0);
static LAST_RES_THROTTLE_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_RES_RUN_TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_HANDOFF_EAGAIN_RESERVATION: AtomicU64 = AtomicU64::new(0);
static LAST_HANDOFF_EAGAIN_WAITSET: AtomicU64 = AtomicU64::new(0);
static LAST_HANDOFF_EAGAIN_RATE_LIMIT: AtomicU64 = AtomicU64::new(0);

pub fn record_handoff() {
    HANDOFF_CALLS.fetch_add(1, Ordering::Relaxed);
}

pub fn record_handoff_eagain_reservation() {
    HANDOFF_EAGAIN_RESERVATION.fetch_add(1, Ordering::Relaxed);
}

pub fn record_handoff_eagain_waitset() {
    HANDOFF_EAGAIN_WAITSET.fetch_add(1, Ordering::Relaxed);
}

pub fn record_handoff_eagain_rate_limit() {
    HANDOFF_EAGAIN_RATE_LIMIT.fetch_add(1, Ordering::Relaxed);
}

pub fn record_wait_call() {
    let prev = WAITSET_CALLS.fetch_add(1, Ordering::Relaxed);
    if prev == 0 && !WAITSET_FIRST_LOGGED.swap(true, Ordering::AcqRel) {
        crate::serial_println!("[PERF] wait_calls_first");
    }
}

pub fn record_wait_sleep_ticks(delta: u64) {
    if delta != 0 {
        WAITSET_SLEEP_TICKS.fetch_add(delta, Ordering::Relaxed);
    }
}

pub fn record_wait_wakeup(mask: u64) {
    use abi::waitset::{
        WAITSET_IPC_STOR, WAITSET_IRQ_KBD, WAITSET_IRQ_MOUSE, WAITSET_IRQ_OTHER, WAITSET_LEASE,
        WAITSET_RECLAIM, WAITSET_TIMER0,
    };
    if (mask & (WAITSET_IRQ_KBD | WAITSET_IRQ_MOUSE | WAITSET_IRQ_OTHER)) != 0 {
        WAITSET_WAKE_IRQ.fetch_add(1, Ordering::Relaxed);
    }
    if (mask & WAITSET_TIMER0) != 0 {
        WAITSET_WAKE_TIMER.fetch_add(1, Ordering::Relaxed);
    }
    if (mask & WAITSET_LEASE) != 0 {
        WAITSET_WAKE_LEASE.fetch_add(1, Ordering::Relaxed);
    }
    if (mask & WAITSET_IPC_STOR) != 0 {
        WAITSET_WAKE_IPC.fetch_add(1, Ordering::Relaxed);
    }
    if (mask & WAITSET_RECLAIM) != 0 {
        WAITSET_WAKE_RECLAIM.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn record_reservation_throttle() {
    RES_THROTTLE_COUNT.fetch_add(1, Ordering::Relaxed);
}

pub fn record_reservation_run_ticks(delta: u64) {
    if delta != 0 {
        RES_RUN_TICKS.fetch_add(delta, Ordering::Relaxed);
    }
}

pub fn on_tick(core_id: usize, now_tick: u64) {
    if core_id != 0 {
        return;
    }
    let hz = arch::tick_hz();
    if hz == 0 {
        return;
    }
    let interval = if PERF_LOG_TICKS == 0 {
        hz
    } else {
        PERF_LOG_TICKS
    };
    if interval == 0 {
        return;
    }
    if !now_tick.is_multiple_of(interval) {
        return;
    }

    let last_tick = LAST_SNAPSHOT_TICK.swap(now_tick, Ordering::AcqRel);
    if last_tick != 0 && now_tick <= last_tick {
        return;
    }

    let handoff = HANDOFF_CALLS.load(Ordering::Acquire);
    let wait_calls = WAITSET_CALLS.load(Ordering::Acquire);
    let sleep_ticks = WAITSET_SLEEP_TICKS.load(Ordering::Acquire);
    let wake_irq = WAITSET_WAKE_IRQ.load(Ordering::Acquire);
    let wake_timer = WAITSET_WAKE_TIMER.load(Ordering::Acquire);
    let wake_lease = WAITSET_WAKE_LEASE.load(Ordering::Acquire);
    let wake_ipc = WAITSET_WAKE_IPC.load(Ordering::Acquire);
    let wake_reclaim = WAITSET_WAKE_RECLAIM.load(Ordering::Acquire);
    let res_throttle = RES_THROTTLE_COUNT.load(Ordering::Acquire);
    let res_run_ticks = RES_RUN_TICKS.load(Ordering::Acquire);
    let handoff_eagain_reservation = HANDOFF_EAGAIN_RESERVATION.load(Ordering::Acquire);
    let handoff_eagain_waitset = HANDOFF_EAGAIN_WAITSET.load(Ordering::Acquire);
    let handoff_eagain_rate_limit = HANDOFF_EAGAIN_RATE_LIMIT.load(Ordering::Acquire);

    let handoff_delta = handoff.saturating_sub(LAST_HANDOFF_CALLS.swap(handoff, Ordering::AcqRel));
    let wait_delta =
        wait_calls.saturating_sub(LAST_WAITSET_CALLS.swap(wait_calls, Ordering::AcqRel));
    let sleep_delta =
        sleep_ticks.saturating_sub(LAST_WAITSET_SLEEP_TICKS.swap(sleep_ticks, Ordering::AcqRel));
    let wake_irq_delta =
        wake_irq.saturating_sub(LAST_WAITSET_WAKE_IRQ.swap(wake_irq, Ordering::AcqRel));
    let wake_timer_delta =
        wake_timer.saturating_sub(LAST_WAITSET_WAKE_TIMER.swap(wake_timer, Ordering::AcqRel));
    let wake_lease_delta =
        wake_lease.saturating_sub(LAST_WAITSET_WAKE_LEASE.swap(wake_lease, Ordering::AcqRel));
    let wake_ipc_delta =
        wake_ipc.saturating_sub(LAST_WAITSET_WAKE_IPC.swap(wake_ipc, Ordering::AcqRel));
    let wake_reclaim_delta =
        wake_reclaim.saturating_sub(LAST_WAITSET_WAKE_RECLAIM.swap(wake_reclaim, Ordering::AcqRel));
    let res_throttle_delta =
        res_throttle.saturating_sub(LAST_RES_THROTTLE_COUNT.swap(res_throttle, Ordering::AcqRel));
    let res_run_delta =
        res_run_ticks.saturating_sub(LAST_RES_RUN_TICKS.swap(res_run_ticks, Ordering::AcqRel));
    let handoff_eagain_reservation_delta = handoff_eagain_reservation.saturating_sub(
        LAST_HANDOFF_EAGAIN_RESERVATION.swap(handoff_eagain_reservation, Ordering::AcqRel),
    );
    let handoff_eagain_waitset_delta = handoff_eagain_waitset
        .saturating_sub(LAST_HANDOFF_EAGAIN_WAITSET.swap(handoff_eagain_waitset, Ordering::AcqRel));
    let handoff_eagain_rate_limit_delta = handoff_eagain_rate_limit.saturating_sub(
        LAST_HANDOFF_EAGAIN_RATE_LIMIT.swap(handoff_eagain_rate_limit, Ordering::AcqRel),
    );

    let sleep_ratio_mperm = sleep_delta
        .saturating_mul(1000)
        .checked_div(interval)
        .unwrap_or(0);
    let ns_per_tick = 1_000_000_000u64.checked_div(hz).unwrap_or(0);
    let res_run_ns = res_run_delta.saturating_mul(ns_per_tick);

    if option_env!("KAGIROI_GPU_PERF_MODE").is_none() {
        crate::serial_println!(
            "[PERF] tick={} handoff_calls={} wait_calls={} sleep_ticks={} sleep_ratio_mperm={} wake_irq={} wake_timer={} wake_lease={} wake_ipc={} wake_reclaim={} res_throttle={} res_run_ns={} handoff_eagain_reservation={} handoff_eagain_waitset={} handoff_eagain_rate_limit={} max_preempt_off_ns=0",
            now_tick,
            handoff_delta,
            wait_delta,
            sleep_delta,
            sleep_ratio_mperm,
            wake_irq_delta,
            wake_timer_delta,
            wake_lease_delta,
            wake_ipc_delta,
            wake_reclaim_delta,
            res_throttle_delta,
            res_run_ns,
            handoff_eagain_reservation_delta,
            handoff_eagain_waitset_delta,
            handoff_eagain_rate_limit_delta
        );
    }
}

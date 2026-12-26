use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::arch::x86_64::syscall::handoff_debug_snapshot;
use crate::proc::{FIRST_USER_PID_INDEX, is_reserved_pid, pid_index};
use crate::sched::config;

// per-core tick counters
pub(super) static CORE_TICKS: [AtomicU64; crate::arch::x86_64::cpu::MAX_CORE] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; crate::arch::x86_64::cpu::MAX_CORE]
};

// per-pid cumulative ticks（簡易集計）
static PID_TICKS: [AtomicU64; crate::proc::MAX_ENVS] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; crate::proc::MAX_ENVS]
};

// per-pid 最終実行 tick（per-core tick を流用）
static PID_LAST_RUN_TICK: [AtomicU64; crate::proc::MAX_ENVS] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; crate::proc::MAX_ENVS]
};

// tracks the most recent generation-tagged pid observed for each slot
static PID_SNAPSHOT: [AtomicU32; crate::proc::MAX_ENVS] = {
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; crate::proc::MAX_ENVS]
};

// Minimal per-core reschedule flag set by timer ISR.
static NEED_RESCHED: [AtomicBool; crate::arch::x86_64::cpu::MAX_CORE] = {
    const F: AtomicBool = AtomicBool::new(false);
    [F; crate::arch::x86_64::cpu::MAX_CORE]
};

// デフォルト量子関連の tracking
pub(crate) const DEFAULT_TIME_SLICE_TICKS: u32 = 3;

pub fn max_core() -> usize {
    crate::arch::x86_64::cpu::MAX_CORE
}

pub fn tick_hz() -> u64 {
    100
}

pub fn tick_count() -> u64 {
    crate::arch::x86_64::syscall::SCHED_TICK_COUNT.load(Ordering::Acquire)
}

pub fn online_cpu_bitmap() -> u64 {
    crate::arch::x86_64::cpu::online_cpu_topology_snapshot().bitmap
}

static CORE_ACTIVE_PID: [AtomicU32; crate::arch::x86_64::cpu::MAX_CORE] = {
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; crate::arch::x86_64::cpu::MAX_CORE]
};

static CORE_SLICE_TICKS: [AtomicU32; crate::arch::x86_64::cpu::MAX_CORE] = {
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; crate::arch::x86_64::cpu::MAX_CORE]
};

static SHOULD_RESCHED_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static SHOULD_RESCHED_CLEAR_LOG_COUNT: AtomicU32 = AtomicU32::new(0);

const SHOULD_RESCHED_TRACE: bool = false;

#[inline]
fn bounded_core_index(core_id: usize) -> Option<usize> {
    (core_id < crate::arch::x86_64::cpu::MAX_CORE).then_some(core_id)
}

#[inline]
fn required_core_index(core_id: usize) -> usize {
    bounded_core_index(core_id).expect("scheduler core must be a logical topology slot")
}

fn update_default_timeslice(core_id: usize, pid: u32) {
    if pid_index(pid) < FIRST_USER_PID_INDEX {
        return;
    }
    // DisplayOS は親イベントループとして動かすため、デフォルト量子ではプリエンプトしない
    if is_reserved_pid(pid) && pid == crate::storage::DISPLAYOS_PID {
        return;
    }
    let idx = required_core_index(core_id);
    let prev = CORE_ACTIVE_PID[idx].swap(pid, Ordering::AcqRel);
    if prev != pid {
        CORE_SLICE_TICKS[idx].store(1, Ordering::Release);
        return;
    }

    let slice = config::base_timeslice_ticks(pid).max(1);
    let ticks = CORE_SLICE_TICKS[idx].fetch_add(1, Ordering::AcqRel) + 1;
    if ticks < slice {
        return;
    }

    CORE_SLICE_TICKS[idx].store(0, Ordering::Release);
    let preempt_armed = crate::arch::x86_64::syscall::request_quantum_expired(core_id, pid);
    if preempt_armed
        && crate::arch::x86_64::syscall::handoff_log_should_emit(
            crate::arch::x86_64::syscall::HandoffLogKind::Preempt,
            ((pid as u64) << 32) | (core_id as u64),
        )
    {
        crate::serial_println!(
            "[SCHED][HANDOFF] default quantum expired core={} pid={}",
            core_id,
            pid
        );
    }
}

#[inline]
pub fn request_resched(core_id: usize, _reason: &str) {
    // This path runs in a timer IRQ, including while its interrupted owner
    // holds PROC_TABLE. Publishing the pending tick needs no process lookup.
    NEED_RESCHED[required_core_index(core_id)].store(true, Ordering::Release);
}

#[inline]
pub fn should_resched_and_clear(core_id: usize) -> bool {
    let idx = required_core_index(core_id);
    let flag = NEED_RESCHED[idx].swap(false, Ordering::AcqRel);
    if !SHOULD_RESCHED_TRACE {
        return flag;
    }
    let hint = crate::sched::hint::peek_next(core_id);
    let storage_pid = crate::storage::storage_pid();
    let display_pid = crate::storage::display_pid();
    if SHOULD_RESCHED_TRACE && (storage_pid == Some(hint) || display_pid == Some(hint)) {
        let ticket = SHOULD_RESCHED_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if ticket < 256 || ticket.is_power_of_two() {
            let current = crate::proc::current_pid_for_core(idx).unwrap_or(0);
            crate::serial_println!(
                "[SCHED][DBG] should_resched core={} flag={} hint={} current={}",
                core_id,
                flag as u32,
                hint,
                current
            );
        }
    }
    let current_snapshot = crate::proc::current_pid_for_core(idx).unwrap_or(0);
    if SHOULD_RESCHED_TRACE
        && !flag
        && (storage_pid == Some(hint)
            || display_pid == Some(hint)
            || storage_pid == Some(current_snapshot)
            || display_pid == Some(current_snapshot))
    {
        let ticket = SHOULD_RESCHED_CLEAR_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if ticket < 512 || ticket.is_power_of_two() {
            let detail = if storage_pid == Some(hint) {
                "hint->storage"
            } else if display_pid == Some(hint) {
                "hint->display"
            } else if storage_pid == Some(current_snapshot) {
                "current=storage"
            } else if display_pid == Some(current_snapshot) {
                "current=display"
            } else {
                "other"
            };
            crate::serial_println!(
                "[SCHED][DBG] should_resched cleared core={} hint={} current={} detail={} storage_pid={:?} display_pid={:?}",
                core_id,
                hint,
                current_snapshot,
                detail,
                storage_pid,
                display_pid
            );
        }
    }
    flag
}

#[inline]
pub fn wake_pid(pid: u32) {
    let core = crate::arch::x86_64::cpu::current_core_id();
    let current_before = crate::proc::current_pid();
    let storage_pid_match = crate::storage::storage_pid()
        .map(|s| s == pid)
        .unwrap_or(false);
    let interesting = storage_pid_match || pid == crate::storage::DISPLAYOS_PID;
    if interesting {
        crate::serial_println!(
            "[SCHED] wake begin pid={} core={} current_before={:?}",
            pid,
            core,
            current_before
        );
    }

    let _ = crate::sched::hint::set_next(core, pid);
    if interesting {
        let mailbox = crate::sched::hint::peek_next(core);
        crate::serial_println!("[SCHED] wake mailbox core={} value={}", core, mailbox);
    }

    request_resched(core, "wake");
    if interesting {
        crate::serial_println!("[SCHED] wake resched pid={} core={}", pid, core);
        debug_log_pid_state("wake", pid);
    }
}

/// タイマ割込みの度に呼ばれる軽量会計処理
/// - 現在のCR3→PID を逆引きし、そのPIDの tick を加算
/// - starvation ガード: 一定期間実行されていないPIDを検出し、スケジューラへのヒントを出す
pub fn on_timer_tick(core_id: usize) {
    let ci = required_core_index(core_id);
    let ct = CORE_TICKS[ci].fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1;
    crate::arch::x86_64::syscall::SCHED_TICK_COUNT.fetch_add(1, Ordering::Relaxed);
    let current_pid = crate::proc::current_pid_for_core(ci);
    crate::sched::reservation::on_tick(ci, ct, current_pid);
    crate::sched::perf::on_tick(ci, ct);

    // IRQ rate-limit のクールダウン解除（PIC マスクを自動解除）
    crate::arch::x86_64::interrupts::irq_rate_on_tick();

    // Doorbell(EventTx) token-bucket refill/coalesce (v0: core0 only)
    if ci == 0 {
        crate::event::tx::on_tick(ct);
        crate::cap::lease::on_tick(ct);
    }

    if let Some(pid) = current_pid {
        let idx = crate::proc::pid_index(pid);
        if idx < PID_TICKS.len() {
            PID_SNAPSHOT[idx].store(pid, core::sync::atomic::Ordering::Release);
            PID_TICKS[idx].fetch_add(1, core::sync::atomic::Ordering::Relaxed);
            PID_LAST_RUN_TICK[idx].store(ct, core::sync::atomic::Ordering::Release);
            if ct % 100 == 0 {
                crate::serial_println!(
                    "[SCHED][core{}] cpu pid={} ticks_total={}",
                    ci,
                    pid,
                    PID_TICKS[idx].load(core::sync::atomic::Ordering::Relaxed)
                );
            }
            update_default_timeslice(ci, pid);
        }
    }

    // starvation ガード（簡易）: 200tick ごとに全PIDを走査し、長期未実行のものにヒント
    if ct % 200 == 0 {
        const STARVATION_TICKS: u64 = 500;
        for slot in crate::proc::FIRST_USER_PID_INDEX..PID_LAST_RUN_TICK.len() {
            let last = PID_LAST_RUN_TICK[slot].load(core::sync::atomic::Ordering::Acquire);
            if last == 0 {
                continue;
            }
            if ct.saturating_sub(last) > STARVATION_TICKS {
                let pid = PID_SNAPSHOT[slot].load(core::sync::atomic::Ordering::Acquire);
                if pid != 0 {
                    let _ = crate::sched::hint::set_next(ci, pid);
                    crate::serial_println!(
                        "[SCHED] starvation guard: hint pid={} on core{} (slot={} last_run_tick={})",
                        pid,
                        ci,
                        slot,
                        last
                    );
                }
            }
        }
    }
}

pub fn clear_pid_stats(pid: u32) {
    let idx = crate::proc::pid_index(pid);
    if idx < PID_TICKS.len() {
        PID_TICKS[idx].store(0, core::sync::atomic::Ordering::Relaxed);
        PID_LAST_RUN_TICK[idx].store(0, core::sync::atomic::Ordering::Relaxed);
        PID_SNAPSHOT[idx].store(0, core::sync::atomic::Ordering::Relaxed);
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcRuntimeStats {
    pub ticks_total: u64,
    pub last_run_tick: u64,
}

pub fn pid_runtime_stats(pid: u32) -> Option<ProcRuntimeStats> {
    let idx = crate::proc::pid_index(pid);
    if idx >= PID_TICKS.len() {
        return None;
    }
    if PID_SNAPSHOT[idx].load(Ordering::Acquire) != pid {
        return None;
    }
    let ticks_total = PID_TICKS[idx].load(Ordering::Relaxed);
    let last_run_tick = PID_LAST_RUN_TICK[idx].load(Ordering::Acquire);
    Some(ProcRuntimeStats {
        ticks_total,
        last_run_tick,
    })
}

pub fn debug_log_pid_state(label: &str, pid: u32) {
    let storage_pid = crate::storage::storage_pid();
    let display_pid = crate::storage::display_pid();
    crate::serial_println!(
        "[SCHED][DBG] trace label={} pid={} storage_pid={:?} display_pid={:?}",
        label,
        pid,
        storage_pid,
        display_pid
    );
    let interesting = storage_pid == Some(pid) || display_pid == Some(pid);
    if !interesting {
        return;
    }

    let mut running_core: Option<usize> = None;
    for core in 0..crate::arch::x86_64::cpu::MAX_CORE {
        if let Some(cur) = crate::proc::current_pid_for_core(core) {
            if cur == pid {
                running_core = Some(core);
                break;
            }
        }
    }

    let (entry_opt, idx) = {
        let tbl = crate::proc::PROC_TABLE.lock();
        (tbl.get_opt(pid), crate::proc::pid_index(pid))
    };
    let runnable = entry_opt.map(|entry| entry.cr3_phys != 0).unwrap_or(false);
    let cr3 = entry_opt.map(|entry| entry.cr3_phys).unwrap_or(0);
    let entry_point = entry_opt.map(|entry| entry.entry).unwrap_or(0);
    let stats = pid_runtime_stats(pid).unwrap_or_default();
    let running_core_val = running_core.map(|c| c as i32).unwrap_or(-1);

    let mailbox_hint = crate::sched::hint::peek_next(crate::arch::x86_64::cpu::current_core_id());

    crate::serial_println!(
        "[SCHED][DBG] {} pid={} idx={} runnable={} running_core={} ticks={} last_tick={} cr3=0x{:x} entry=0x{:x} mailbox_core={} hint={}",
        label,
        pid,
        idx,
        runnable,
        running_core_val,
        stats.ticks_total,
        stats.last_run_tick,
        cr3,
        entry_point,
        crate::arch::x86_64::cpu::current_core_id(),
        mailbox_hint
    );

    for core in 0..crate::arch::x86_64::cpu::MAX_CORE {
        let hint = crate::sched::hint::peek_next(core);
        if hint != 0 {
            crate::serial_println!("[SCHED][DBG] mailbox core={} pending_pid={}", core, hint);
        }
        let snapshot = handoff_debug_snapshot(core);
        if snapshot.target_pid == pid || snapshot.parent_pid == pid || snapshot.armed {
            crate::serial_println!(
                "[SCHED][HANDOFF][DBG] core={} armed={} resume_req={} target={} parent={} ticks={}",
                core,
                snapshot.armed,
                snapshot.resume_requested,
                snapshot.target_pid,
                snapshot.parent_pid,
                snapshot.pending_ticks
            );
        }
    }
}

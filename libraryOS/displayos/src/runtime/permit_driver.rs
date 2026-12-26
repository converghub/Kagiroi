#![allow(dead_code)]
//! Permit Runner 用の DisplayOS 向け Driver / Runner ヘルパ。

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use kagiroi_rt::permit::{Continue, Driver, Hooks, Pending, WaitBoundary};
use kagiroi_rt::wait::{cooperate, cooperate_nohang};
use kagiroi_rt::{WaitSet, waitset_without_cancel};

/// Monotonic identity of each registered pid0 wait handed to the Kernel.
static REGISTERED_WAIT_SEQ: AtomicU64 = AtomicU64::new(0);
/// A resume this late after its registration is always reported, whatever
/// the sampling, so a stalled register/park/wake/resume edge stays visible.
const REGISTERED_WAIT_LATE_RESUME_MS: u64 = 250;

#[inline]
fn registered_wait_sampled(seq: u64) -> bool {
    seq <= 512 || seq.is_power_of_two()
}

/// Wait-boundary counters read by the bounded idle window: registered
/// resumes, event-bit resumes, TIMER0-only resumes, nohang boundaries and
/// hinted cooperate waits.
static WAIT_BOUNDARY_COUNTERS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
const COUNT_REGISTERED: usize = 0;
const COUNT_EVENT_WAKE: usize = 1;
const COUNT_TIMER_WAKE: usize = 2;
const COUNT_NOHANG: usize = 3;
const COUNT_COOPERATE: usize = 4;
const COUNT_REGISTERED_WAIT_MS: usize = 5;
const COUNT_DEADLINE_WAITS: usize = 6;
const COUNT_DEADLINE_MS: usize = 7;

pub(crate) fn wait_boundary_counters() -> [u64; 8] {
    core::array::from_fn(|i| WAIT_BOUNDARY_COUNTERS[i].load(Ordering::Relaxed))
}

fn count(index: usize) {
    add(index, 1);
}

fn add(index: usize, value: u64) {
    WAIT_BOUNDARY_COUNTERS[index].fetch_add(value, Ordering::Relaxed);
}

/// Marker carried by the registration edge (`target_entity_id`).
const WAIT_MARK_NORMAL: u32 = 0;
const WAIT_MARK_CANCEL_PROBE: u32 = 1;
const WAIT_MARK_REREGISTER_PROBE: u32 = 2;

/// One blocking registered wait: register -> park -> wake -> resume is a
/// single Kernel operation; its completion bits and status come back here.
fn registered_wait(ws: WaitSet, timeout_ms: Option<u64>) {
    registered_wait_marked(ws, WAIT_MARK_NORMAL, timeout_ms);
}

fn registered_wait_marked(ws: WaitSet, mark: u32, timeout_ms: Option<u64>) -> WaitSet {
    let seq = REGISTERED_WAIT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let sampled = registered_wait_sampled(seq) || mark != WAIT_MARK_NORMAL;
    let start_ms = crate::orchestrator::monotonic_ms();
    if sampled {
        crate::trace::klog2::emit_registered_wait_armed(seq, ws.bits(), mark);
    }
    let result = kagiroi_rt::wait::try_wait_completion_timeout(ws, timeout_ms);
    let elapsed_ms = crate::orchestrator::monotonic_ms().saturating_sub(start_ms);
    let (errno, completion) = match result {
        Ok(completion) => (0u32, completion.bits()),
        Err(status) => (status.errno.unsigned_abs(), 0),
    };
    count(COUNT_REGISTERED);
    add(COUNT_REGISTERED_WAIT_MS, elapsed_ms);
    if let Some(deadline_ms) = timeout_ms {
        count(COUNT_DEADLINE_WAITS);
        add(COUNT_DEADLINE_MS, deadline_ms);
    }
    let not_event = WaitSet::TIMER0.bits() | WaitSet::CANCEL.bits();
    if completion & !not_event != 0 {
        count(COUNT_EVENT_WAKE);
    } else if completion & WaitSet::TIMER0.bits() != 0 {
        count(COUNT_TIMER_WAKE);
    }
    if sampled || errno != 0 || elapsed_ms >= REGISTERED_WAIT_LATE_RESUME_MS {
        crate::trace::klog2::emit_registered_wait_resumed(
            seq,
            ws.bits(),
            errno,
            elapsed_ms,
            completion,
        );
    }
    WaitSet::from_bits_retain(completion)
}

/// Exercise the cancel edge once on the real guest, before the shell loop:
/// a wait that already holds a cancellation resumes with CANCEL and does not
/// park; the next wait registers again and completes from the Kernel. Both
/// pairs of KLog2 edges are always emitted with their probe marker.
pub(crate) fn run_wait_cancel_probe_once() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = registered_wait_marked(
        WaitSet::IPC_STOR | WaitSet::CANCEL,
        WAIT_MARK_CANCEL_PROBE,
        None,
    );
    let _ = registered_wait_marked(
        WaitSet::IPC_STOR | WaitSet::TIMER0,
        WAIT_MARK_REREGISTER_PROBE,
        None,
    );
}

#[inline]
fn normalize_waitset_for_wait(pending: WaitSet) -> WaitSet {
    // CANCEL is kept: the runtime resumes a cancelled wait without parking.
    if pending.contains(WaitSet::CANCEL) || !waitset_without_cancel(pending).is_empty() {
        pending
    } else {
        WaitSet::TIMER0
    }
}

/// カーネル共有フラグページ（任意）。未設定なら境界は強制しない。
#[repr(C)]
pub struct SchedShared {
    pub need_resched: u32,
    pub handoff_armed: u32,
    pub epoch: u64,
}

impl SchedShared {
    #[inline]
    fn need_resched(&self) -> bool {
        unsafe { core::ptr::read_volatile(&self.need_resched) != 0 }
    }

    #[inline]
    fn handoff_armed(&self) -> bool {
        unsafe { core::ptr::read_volatile(&self.handoff_armed) != 0 }
    }
}

/// DisplayOS 用の最小 Driver 実装。wait_hint 未実装環境では set_next+wait にフォールバック。
pub struct BasicDriver {
    pending_next: Option<u32>,
    pending_nohang: bool,
    shared: Option<&'static SchedShared>,
}

impl BasicDriver {
    pub const fn new() -> Self {
        Self {
            pending_next: None,
            pending_nohang: false,
            shared: None,
        }
    }

    pub const fn with_shared(shared: &'static SchedShared) -> Self {
        Self {
            pending_next: None,
            pending_nohang: false,
            shared: Some(shared),
        }
    }

    #[inline]
    fn take_next(&mut self) -> Option<u32> {
        self.pending_next.take()
    }

    #[inline]
    fn take_nohang(&mut self) -> bool {
        let hint = self.pending_nohang;
        self.pending_nohang = false;
        hint
    }

    #[inline]
    fn should_resched(&self) -> bool {
        if let Some(s) = self.shared {
            s.need_resched() && s.handoff_armed()
        } else {
            false
        }
    }
}

impl Driver for BasicDriver {
    fn start(&mut self) {
        // no-op
    }

    fn cont(&mut self, _c: Continue) {
        self.pending_nohang = false;
        // ノンブロッキング継続: スケジューラヒントのみ送出する
        if let Some(pid) = self.take_next() {
            let _ = kagiroi_rt::process::sched_set_next(0, pid);
            let _ = kagiroi_rt::process::sched_set_next(1, pid);
        }
    }

    fn wait(&mut self, p: Pending) {
        // ユーザ空間で busy spin しないよう、必ずカーネル境界を踏む
        // （exokernel の wait は resume_quick を経由し、親へ戻る）。
        let ws = normalize_waitset_for_wait(p.waitset());
        let next = self.take_next();
        let nohang = self.take_nohang();
        {
            static WAIT_LOG: AtomicU32 = AtomicU32::new(0);
            let n = WAIT_LOG.fetch_add(1, Ordering::Relaxed);
            if crate::SHELL_TRACE_ENABLED
                && !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 32 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] permit_wait arm seq={} wait=0x{:x} next={} shared_resched={} nohang={}",
                    n + 1,
                    ws.bits(),
                    next.unwrap_or(0),
                    self.should_resched() as u8,
                    nohang as u8
                );
            }
        }
        crate::runtime::idle_window::drive();
        match WaitBoundary::select(nohang, next) {
            WaitBoundary::Nohang => {
                count(COUNT_NOHANG);
                cooperate_nohang(next, ws)
            }
            WaitBoundary::Cooperate => {
                count(COUNT_COOPERATE);
                cooperate(next, ws)
            }
            WaitBoundary::Registered => registered_wait(ws, p.timeout_ms()),
        }
        {
            static WAIT_RESUME_LOG: AtomicU32 = AtomicU32::new(0);
            let n = WAIT_RESUME_LOG.fetch_add(1, Ordering::Relaxed);
            if crate::SHELL_TRACE_ENABLED
                && !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 32 || n.is_power_of_two())
            {
                crate::serial_println!(
                    "[FSDBG] permit_wait resume seq={} wait=0x{:x}",
                    n + 1,
                    ws.bits()
                );
            }
        }
    }

    fn hooks(&mut self) -> Hooks<'_> {
        Hooks::new(&mut self.pending_next, &mut self.pending_nohang)
    }
}

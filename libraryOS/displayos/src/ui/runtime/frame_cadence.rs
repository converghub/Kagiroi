//! Single clock admission for UI rendering. Unavailable/regressed monotonic
//! time cannot admit a frame; queued work stays pending until a valid budget.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
pub struct FramePacer {
    budget_tsc: AtomicU64,
    last_frame_tsc: AtomicU64,
    budget_ms: AtomicU64,
    last_frame_ms: AtomicU64,
    tsc_marked: AtomicBool,
    ms_marked: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CadenceClockV1 {
    ReliableTsc,
    MonotonicMs,
    Unavailable,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CadenceAdmissionV1 {
    pub clock: CadenceClockV1,
    pub ready: bool,
}
impl CadenceAdmissionV1 {
    pub fn allows_work(self, pending: bool, dirty: bool) -> bool {
        self.ready && (pending || dirty)
    }
}

impl FramePacer {
    pub const fn new() -> Self {
        Self {
            budget_tsc: AtomicU64::new(0),
            last_frame_tsc: AtomicU64::new(0),
            budget_ms: AtomicU64::new(0),
            last_frame_ms: AtomicU64::new(0),
            tsc_marked: AtomicBool::new(false),
            ms_marked: AtomicBool::new(false),
        }
    }

    pub fn set_target_hz(&self, tsc_hz: u64, hz: u64) {
        if hz == 0 {
            return;
        }
        let step = if tsc_hz != 0 && tsc_hz >= hz {
            tsc_hz / hz
        } else {
            0
        };
        self.budget_tsc.store(step, Ordering::Relaxed);
        let ms = 1_000u64.div_ceil(hz).max(1);
        self.budget_ms.store(ms, Ordering::Relaxed);
    }

    pub fn ready(&self, now_tsc: u64) -> bool {
        let last = self.last_frame_tsc.load(Ordering::Relaxed);
        let budget = self.budget_tsc.load(Ordering::Relaxed);
        budget != 0
            && (!self.tsc_marked.load(Ordering::Relaxed)
                || now_tsc
                    .checked_sub(last)
                    .is_some_and(|delta| delta >= budget))
    }

    fn mark(&self, now_tsc: u64) {
        if !self.tsc_marked.load(Ordering::Relaxed)
            || now_tsc >= self.last_frame_tsc.load(Ordering::Relaxed)
        {
            self.last_frame_tsc.store(now_tsc, Ordering::Relaxed);
            self.tsc_marked.store(true, Ordering::Relaxed);
        }
    }

    pub fn ready_ms(&self, now_ms: u64) -> bool {
        let last = self.last_frame_ms.load(Ordering::Relaxed);
        let budget = self.budget_ms.load(Ordering::Relaxed).max(1);
        !self.ms_marked.load(Ordering::Relaxed)
            || now_ms
                .checked_sub(last)
                .is_some_and(|delta| delta >= budget)
    }

    fn mark_ms(&self, now_ms: u64) {
        if !self.ms_marked.load(Ordering::Relaxed)
            || now_ms >= self.last_frame_ms.load(Ordering::Relaxed)
        {
            self.last_frame_ms.store(now_ms, Ordering::Relaxed);
            self.ms_marked.store(true, Ordering::Relaxed);
        }
    }

    pub fn admission(
        &self,
        tsc_reliable: bool,
        now_tsc: u64,
        now_ms: Option<u64>,
    ) -> CadenceAdmissionV1 {
        if tsc_reliable && self.budget_tsc.load(Ordering::Relaxed) != 0 {
            CadenceAdmissionV1 {
                clock: CadenceClockV1::ReliableTsc,
                ready: self.ready(now_tsc),
            }
        } else if let Some(now_ms) = now_ms {
            CadenceAdmissionV1 {
                clock: CadenceClockV1::MonotonicMs,
                ready: self.ready_ms(now_ms),
            }
        } else {
            CadenceAdmissionV1 {
                clock: CadenceClockV1::Unavailable,
                ready: false,
            }
        }
    }
    /// Both clock lanes bind actual completion. Zero is a valid timestamp;
    /// unavailable clocks are represented separately and regression keeps marks.
    pub(super) fn mark_completed(&self, now_tsc: u64, now_ms: Option<u64>) {
        if self.budget_tsc.load(Ordering::Relaxed) != 0 {
            self.mark(now_tsc);
        }
        if let Some(now_ms) = now_ms {
            self.mark_ms(now_ms);
        }
    }
    pub fn budget_ms(&self) -> u64 {
        self.budget_ms.load(Ordering::Relaxed).max(1)
    }
    pub fn last_frame_ms(&self) -> u64 {
        self.last_frame_ms.load(Ordering::Relaxed)
    }

    /// Diagnostics: current budget (tsc) and last mark.
    pub fn budget_tsc(&self) -> u64 {
        self.budget_tsc.load(Ordering::Relaxed)
    }

    pub fn last_frame_tsc(&self) -> u64 {
        self.last_frame_tsc.load(Ordering::Relaxed)
    }
}

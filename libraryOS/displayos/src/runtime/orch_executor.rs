//! Task/Poll/WaitSet を用いた Orchestrator 周辺の軽量評価器。
//! DisplayOS メインループ内で呼び出し、健康チェックや auto-fail/ping を非ブロッキングに駆動する。

use kagiroi_rt::task::{StepErr, StepResult, TaskRuntime, WaitSet};

use crate::orchestrator;
use crate::runtime::progress;
use crate::ui;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

static FLOW_STEP_SPAN_ID: AtomicU64 = AtomicU64::new(0);
static FLOW_STEP_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

fn log_flow_step(now_ms: u64, wait: WaitSet) {
    let id = FLOW_STEP_SPAN_ID
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    let ticket = FLOW_STEP_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket < 8 || ticket.is_power_of_two() {
        let epochs = orchestrator::orch_epoch_snapshot();
        crate::serial_println!(
            "[FSDBG] [SPAN] flow_step lane=orch id={} op=flow_step result=tick trace=0x{:016x} gate_epoch=0x{:016x} cap_epoch=0x{:016x} wait=0x{:016x} now_ms={}",
            id,
            epochs.trace_epoch,
            epochs.gate_epoch,
            epochs.cap_epoch,
            wait.bits(),
            now_ms
        );
    }
}

/// DisplayOS 向けの TaskRuntime 実装。
#[derive(Default)]
pub struct DisplayRuntime {
    next_deadline_ms: u64,
}

impl TaskRuntime for DisplayRuntime {
    fn now_ms(&self) -> u64 {
        orchestrator::monotonic_ms()
    }

    #[track_caller]
    fn arm_timer(&mut self, deadline_ms: u64) {
        #[cfg(feature = "task-permit-runner")]
        crate::runtime::idle_window::note_site_caller(
            crate::runtime::idle_window_core::SITE_TIMER_ARM,
            core::panic::Location::caller(),
        );
        // 最小の期限を保持（複数 arm が来ても最短を優先）
        self.next_deadline_ms = match self.next_deadline_ms {
            0 => deadline_ms,
            current => current.min(deadline_ms),
        };
    }

    fn yield_now(&mut self) {
        ui::runtime::yield_once();
    }

    fn sched_handoff_to(&mut self, pid: u64, budget: u32) -> StepResult<()> {
        progress::try_progress_now_result(
            progress::ProgressTarget::RawPid(pid as u32),
            progress::ProgressAction::Handoff { budget },
            2,
            progress::ProgressReason::from_legacy("orch_executor"),
            "orch_executor",
        )
        .map_err(|e| StepErr::Io(-(e as i32)))
    }
}

impl DisplayRuntime {
    pub fn take_deadline_ms(&mut self) -> Option<u64> {
        if self.next_deadline_ms == 0 {
            None
        } else {
            let d = self.next_deadline_ms;
            self.next_deadline_ms = 0;
            Some(d)
        }
    }

    /// Earliest armed deadline without consuming it.
    pub fn peek_deadline_ms(&self) -> Option<u64> {
        (self.next_deadline_ms != 0).then_some(self.next_deadline_ms)
    }

    pub fn debug_deadline(&self, label: &'static str) {
        if self.next_deadline_ms != 0 {
            crate::serial_println!(
                "[FSDBG] orch_rt deadline label={} next_deadline_ms={}",
                label,
                self.next_deadline_ms
            );
        } else {
            crate::serial_println!("[FSDBG] orch_rt deadline label={} none", label);
        }
    }
}

/// What one shell sub-step asks of the shell's single wait boundary.
///
/// Sub-steps run inside the shell's Permit task. They neither wait nor own a
/// task contract of their own: they report whether they did work, the events
/// that should end the shell's wait, and their own next deadline (absolute
/// ms). The shell's Permit task alone turns these into its one Pending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubStep {
    pub progressed: bool,
    pub wait: WaitSet,
    pub due_ms: Option<u64>,
}

/// Period of the DisplayOS-side Orchestrator health tick. Its duties keep
/// their own intervals and none is shorter than this: network heartbeat poll
/// (250 ms), Linux forward control tick (250 ms), Wayland stall detection
/// (2 s / 3 s) and the verify-only auto-fail / recovery deadlines.
pub const ORCH_HEALTH_TICK_MS: u64 = 250;

/// オーケストレータ系の周期処理をまとめた sub-step。
pub struct OrchPeriodicTask {
    tick_interval_ms: u64,
    last_tick_ms: u64,
}

impl OrchPeriodicTask {
    pub fn new(interval_ms: u64) -> Self {
        Self {
            tick_interval_ms: interval_ms,
            last_tick_ms: 0,
        }
    }
}

impl Default for OrchPeriodicTask {
    fn default() -> Self {
        Self::new(ORCH_HEALTH_TICK_MS)
    }
}

impl OrchPeriodicTask {
    pub fn step(&mut self, now: u64) -> SubStep {
        let due =
            self.last_tick_ms == 0 || now.wrapping_sub(self.last_tick_ms) >= self.tick_interval_ms;
        if due {
            self.last_tick_ms = now;
            orchestrator::orchestrator_health_beat_display(now);
            orchestrator::orchestrator_health_tick(now);
            // 0.5.0 mainline では recovery/gate/auto-fail authority は
            // standalone OrchestratorOS に寄せ、DisplayOS periodic loop では駆動しない。
            log_flow_step(now, WaitSet::TIMER0);
        }
        // The true next deadline: one period after the last tick, not one
        // period after whatever pass happened to run this step.
        SubStep {
            progressed: due,
            wait: if due { WaitSet::NONE } else { WaitSet::TIMER0 },
            due_ms: Some(self.last_tick_ms.saturating_add(self.tick_interval_ms)),
        }
    }
}

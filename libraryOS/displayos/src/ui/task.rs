//! UI 入力・描画まわりの shell sub-step。

use core::sync::atomic::{AtomicU64, Ordering};
use kagiroi_rt::task::WaitSet;

use crate::runtime::orch_executor::SubStep;

use crate::drivers::{framebuffer, keyboard, mouse};
use crate::ui::runtime::{self, RenderRequest};

/// Input poll period while no input is recent. Input on this path can arrive
/// without a wake (virtio-input pointer frames injected by HMP/QMP on HVF,
/// the unbound scancode fallback), so polling it is a real duty (#163).
pub const INPUT_POLL_IDLE_MS: u64 = 16;

/// 入力をポーリングして queue へ積む sub-step。
/// Ready/Pending に関わらず、別途メインループで必ず drain する前提。
pub struct InputPollTask {
    batch_limit: usize,
}

impl InputPollTask {
    pub fn new(batch_limit: usize) -> Self {
        Self { batch_limit }
    }
}

impl Default for InputPollTask {
    fn default() -> Self {
        Self::new(64)
    }
}

impl InputPollTask {
    pub fn step(&mut self) -> SubStep {
        let mut processed = 0usize;
        for _ in 0..self.batch_limit {
            if let Some(ev) = keyboard::poll_event() {
                runtime::record_input(runtime::UiInput::Key(ev));
                processed += 1;
            } else {
                break;
            }
        }
        let backlog = keyboard::ring_backlog_snapshot();
        if backlog.bound && backlog.pending > 0 && processed == 0 {
            static BACKLOG_LOG_MS: AtomicU64 = AtomicU64::new(0);
            let now_ms = crate::orchestrator::monotonic_ms();
            let last_ms = BACKLOG_LOG_MS.load(Ordering::Relaxed);
            if last_ms == 0 || now_ms.wrapping_sub(last_ms) >= 250 {
                BACKLOG_LOG_MS.store(now_ms, Ordering::Relaxed);
                crate::serial_println!(
                    "[FSDBG] input_task backlog pending={} read=0x{:08x} write=0x{:08x}",
                    backlog.pending,
                    backlog.read,
                    backlog.write
                );
            }
        }
        let before = framebuffer::cursor_bbox_px();
        if before.is_none() {
            framebuffer::cursor_init();
        }
        // マウスは IRQ ベースでなくても動くように定期チェックする
        mouse::pump_and_render_cursor();
        let mouse_moved = mouse::flush_coalesced();
        let mouse_pending = mouse::take_event_pending();
        let after = framebuffer::cursor_bbox_px();
        let cursor_changed = before != after;
        let mouse_moved = mouse_moved || mouse_pending || cursor_changed;
        let (mx, my) = framebuffer::cursor_xy_px();
        let buttons = mouse::buttons_state();
        runtime::record_pointer_if_changed(mx as i32, my as i32, buttons, mouse_moved);
        if mouse_moved {
            processed += 1;
            // The frame damages the cursor's boxes itself
            // (`track_cursor_damage`), so a bare move can take the cursor-only
            // present.
            runtime::request_render(RenderRequest::dirty("cursor-move"));
            crate::drain_render_pending_once("input-task-cursor");
        }

        let wait = WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::TIMER0;
        let now_ms = crate::orchestrator::monotonic_ms();
        let interval_ms = if crate::runtime::tasks::gpu_perf_visual_quiet_mode() {
            1
        } else if runtime::input_recent(now_ms, 120) {
            8
        } else {
            INPUT_POLL_IDLE_MS
        };
        // 直前に入力を処理していてもタイマを必ず arm し、ポーリング経路の停止を防ぐ
        let due_ms = Some(now_ms.saturating_add(interval_ms));
        // 入力が無くても pending が滞留していればここで回収する
        if runtime::render_pending() {
            let age = runtime::render_pending_age_ms(now_ms);
            if age >= 200 {
                crate::drain_render_pending_once("input-task");
            }
        }
        SubStep {
            progressed: processed > 0,
            wait,
            due_ms,
        }
    }
}

/// 描画要求を 1 フレームに畳み込む sub-step。
pub struct RenderTask {
    force_dirty: bool,
    frame_interval_ms: u64,
}

impl Default for RenderTask {
    fn default() -> Self {
        Self {
            force_dirty: false,
            frame_interval_ms: runtime::target_frame_interval_ms(),
        }
    }
}

impl RenderTask {}

impl RenderTask {
    pub fn step(&mut self) -> SubStep {
        use crate::ui::compositor;

        let render_pending = runtime::render_pending();
        let dirty = compositor::is_dirty() || self.force_dirty;

        if dirty {
            // ensure compositor stays marked untilメインループが描画する
            compositor::mark_dirty();
            self.force_dirty = false;
        }

        if render_pending || dirty {
            // renderq が詰まり気味のときに RenderTask が走っているかを観測
            if render_pending {
                let now_ms = crate::orchestrator::monotonic_ms();
                let age = runtime::render_pending_age_ms(now_ms);
                if age >= 200 {
                    static RENDER_TASK_LOG: core::sync::atomic::AtomicU32 =
                        core::sync::atomic::AtomicU32::new(0);
                    let n = RENDER_TASK_LOG.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                    if n < 8 || n.is_power_of_two() {
                        let qlen = runtime::snapshot().render_len;
                        crate::serial_println!(
                            "[GUI][renderq] render_task ready age_ms={} qlen={} dirty={} pending=1",
                            age,
                            qlen,
                            dirty as u8
                        );
                    }
                }
                // render_pending が長時間残留している場合はここで確実にドレインする
                if age >= 200 {
                    crate::drain_render_pending_once("render-task-stall");
                }
            }
            // 描画はメインループ側でのみ行い、二重描画とフリッカを防ぐ
            SubStep {
                progressed: true,
                wait: WaitSet::NONE,
                due_ms: None,
            }
        } else {
            // 入力割り込みでも即復帰できるように IRQ_KBD/IRQ_MOUSE を待機対象に含める
            self.frame_interval_ms = if crate::runtime::tasks::gpu_perf_visual_quiet_mode() {
                1
            } else {
                runtime::target_frame_interval_ms()
            };
            // Nothing to draw: no frame deadline. The next damage, render
            // request or input event ends the shell's wait; frame pacing
            // applies only while there is something to present.
            SubStep {
                progressed: false,
                wait: WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE,
                due_ms: None,
            }
        }
    }
}

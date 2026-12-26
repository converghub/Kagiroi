//! Real queue drain, cadence adapter and wait entry; only clock/renderer ports
//! are supplied by the host harness. No guest/input/display proof is granted.
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

#[path = "../src/ui/runtime/frame_cadence.rs"]
mod cadence;

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {{ let _ = format_args!($($arg)*); }};
}

mod orchestrator {
    use super::*;
    pub static AVAILABLE: AtomicBool = AtomicBool::new(false);
    pub static MS: AtomicU64 = AtomicU64::new(0);
    pub static TSC: AtomicU64 = AtomicU64::new(0);
    pub static FINISH_MS: AtomicU64 = AtomicU64::new(0);
    pub fn frame_clock_ms() -> Option<u64> {
        AVAILABLE
            .load(Ordering::Relaxed)
            .then(|| MS.load(Ordering::Relaxed))
    }
    pub fn at(ms: u64) {
        AVAILABLE.store(true, Ordering::Relaxed);
        MS.store(ms, Ordering::Relaxed);
        TSC.store(ms * 24_000, Ordering::Relaxed);
    }
}
mod runtime {
    pub mod tasks {
        pub fn hud_tsc_reliable() -> bool {
            false
        }
    }
}
mod ui_runtime {
    use super::*;
    pub use cadence::FramePacer;
    use heapless::spsc::Queue;
    use spin::Mutex;
    #[derive(Clone, Copy)]
    pub struct RenderRequest {
        pub reason: &'static str,
        pub force_full: bool,
    }
    impl RenderRequest {
        pub fn dirty(reason: &'static str) -> Self {
            Self {
                reason,
                force_full: false,
            }
        }
    }
    pub fn request_render(req: RenderRequest) {
        enqueue(req.reason);
    }
    struct Queues {
        render: Queue<RenderRequest, 32>,
    }
    static QUEUES: Mutex<Queues> = Mutex::new(Queues {
        render: Queue::new(),
    });
    static RENDER_PENDING: AtomicBool = AtomicBool::new(false);
    static RENDER_PENDING_SINCE_MS: AtomicU64 = AtomicU64::new(0);
    static RENDER_DRAIN: AtomicU64 = AtomicU64::new(0);
    static CURRENT_REASON: Mutex<&'static str> = Mutex::new("idle");
    static PACER: FramePacer = FramePacer::new();
    pub fn frame_pacer() -> &'static FramePacer {
        &PACER
    }
    pub fn rdtsc() -> u64 {
        orchestrator::TSC.load(Ordering::Relaxed)
    }
    fn set_current_render_reason(next: &'static str) -> &'static str {
        let mut current = CURRENT_REASON.lock();
        let old = *current;
        *current = next;
        old
    }
    fn restore_current_render_reason(previous: &'static str) {
        *CURRENT_REASON.lock() = previous;
    }
    pub fn enqueue(reason: &'static str) {
        QUEUES
            .lock()
            .render
            .enqueue(RenderRequest {
                reason,
                force_full: false,
            })
            .unwrap_or_else(|_| panic!("fixture queue full"));
        RENDER_PENDING.store(true, Ordering::Release);
    }
    pub fn render_pending() -> bool {
        RENDER_PENDING.load(Ordering::Acquire)
    }
    pub struct Snapshot {
        pub render_pending: bool,
        pub render_len: u32,
    }
    pub fn snapshot() -> Snapshot {
        Snapshot {
            render_pending: render_pending(),
            render_len: QUEUES.lock().render.len() as u32,
        }
    }
    pub fn log_render_pending_stall(_: &'static str) {}
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/ui/runtime/render_queue_drain.rs"
    ));
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/ui/runtime/render_admission.rs"
    ));
}
mod ui {
    pub mod compositor {
        pub fn mark_dirty_tag(_: &str) {}
        use super::super::*;
        pub static DRAWS: AtomicU32 = AtomicU32::new(0);
        pub fn draw_admitted() {
            DRAWS.fetch_add(1, Ordering::Relaxed);
            orchestrator::at(orchestrator::FINISH_MS.load(Ordering::Relaxed));
        }
        pub fn force_full_next_tag(_: &'static str) {
            panic!("unexpected full render")
        }
        pub fn draw_call_count() -> u32 {
            DRAWS.load(Ordering::Relaxed)
        }
        pub fn present_count() -> u32 {
            draw_call_count()
        }
    }
}
mod drivers {
    pub mod virtio_gpu {
        use super::super::*;
        pub static PENDING: AtomicBool = AtomicBool::new(false);
        pub fn dawn_frame_in_flight() -> bool {
            PENDING.load(Ordering::Relaxed)
        }
        pub fn dawn_boot_active() -> bool {
            true
        }
        pub fn poll_dawn_desktop() -> bool {
            false
        }
    }

    pub mod framebuffer {
        pub fn hud_render() {}
    }
}
mod wait_entry {
    use super::{drivers, ui, ui_runtime};
    use core::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
    fn gpu_perf_visual_quiet_mode() -> bool {
        true
    }
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/runtime/tasks/render_pending.rs"
    ));
}

#[test]
fn main_and_wait_entries_share_real_queue_admission_and_completion_marks() {
    let pacer = ui_runtime::frame_pacer();
    pacer.set_target_hz(24_000_000, 160);
    assert_eq!(pacer.budget_ms(), 7);
    assert_eq!(pacer.budget_tsc(), 150_000);
    // Neither entry consumes a job without an actual clock sample.
    ui_runtime::enqueue("first");
    ui_runtime::enqueue("second");
    assert_eq!(
        ui_runtime::drain_render_admitted(|_| panic!("unavailable main")),
        0
    );
    wait_entry::drain_render_pending_once("unavailable wait");
    assert_eq!(ui_runtime::snapshot().render_len, 2);
    assert!(ui_runtime::render_pending());
    assert_eq!(ui::compositor::draw_call_count(), 0);

    // A valid zero admits the first wait job. Its long frame finishes at 1000,
    // and the main entry uses that same completion rather than its start zero.
    orchestrator::at(0);
    orchestrator::FINISH_MS.store(1000, Ordering::Relaxed);
    wait_entry::drain_render_pending_once("zero wait");
    assert_eq!(pacer.last_frame_ms(), 1000);
    assert_eq!(pacer.last_frame_tsc(), 24_000_000);
    assert_eq!(ui_runtime::snapshot().render_len, 1);
    orchestrator::at(1006);
    assert_eq!(
        ui_runtime::drain_render_admitted(|_| panic!("main budget")),
        0
    );
    wait_entry::drain_render_pending_once("wait budget");
    assert_eq!(ui_runtime::snapshot().render_len, 1);
    assert_eq!(ui::compositor::draw_call_count(), 1);

    orchestrator::at(1007);
    orchestrator::FINISH_MS.store(2000, Ordering::Relaxed);
    assert_eq!(
        ui_runtime::drain_render_admitted(|req| {
            assert_eq!(req.reason, "second");
            ui::compositor::draw_admitted();
        }),
        1
    );
    assert!(!ui_runtime::render_pending());
    assert_eq!(pacer.last_frame_ms(), 2000);

    ui_runtime::enqueue("third");
    orchestrator::at(1999);
    wait_entry::drain_render_pending_once("regressed wait");
    assert_eq!(
        ui_runtime::drain_render_admitted(|_| panic!("regressed main")),
        0
    );
    assert!(ui_runtime::render_pending());
    assert_eq!(ui_runtime::snapshot().render_len, 1);
    assert_eq!(pacer.last_frame_ms(), 2000);
    orchestrator::at(2007);
    orchestrator::FINISH_MS.store(2008, Ordering::Relaxed);
    wait_entry::drain_render_pending_once("third wait");
    assert_eq!(ui::compositor::draw_call_count(), 3);
    assert_eq!(pacer.last_frame_ms(), 2008);
    orchestrator::at(3000);
    assert_eq!(
        ui_runtime::drain_render_admitted(|_| panic!("empty queue")),
        0
    );
    assert_eq!(pacer.last_frame_ms(), 2008);
    drivers::virtio_gpu::PENDING.store(true, Ordering::Relaxed);
    ui_runtime::enqueue("gpu waits for device");
    wait_entry::service_dawn_boot_frame();
    assert_eq!(ui_runtime::snapshot().render_len, 1);
    assert_eq!(
        ui_runtime::drain_render_admitted(|_| panic!("pending device")),
        0
    );
    assert_eq!(pacer.last_frame_ms(), 2008);
    drivers::virtio_gpu::PENDING.store(false, Ordering::Relaxed);
    orchestrator::FINISH_MS.store(3001, Ordering::Relaxed);
    wait_entry::service_dawn_boot_frame();
    assert_eq!(ui_runtime::snapshot().render_len, 0);
    assert_eq!(pacer.last_frame_ms(), 3001);
}

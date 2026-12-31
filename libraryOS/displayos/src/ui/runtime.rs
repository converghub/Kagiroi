#![allow(dead_code)]

use crate::drivers::keyboard::KeyEvent;
use crate::orchestrator;
pub use crate::ui::input::pending::UiInput;
use crate::ui::input::pending::{Captured, Delivery, InputQueue};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use heapless::{Vec as HVec, spsc::Queue};
use kagiroi_rt::WaitSet;
use kagiroi_rt::wait;

#[path = "runtime/frame_pacer.rs"]
pub mod frame_pacer;

// Rusty-lite runtime for decoupling input capture and render scheduling.
// Current use is single-threaded; queues and counters allow moving to
// dedicated threads without changing callers.

const INPUT_QUEUE_CAP: usize = 512;
const RENDER_QUEUE_CAP: usize = 32;
const TARGET_FRAME_HZ_DEFAULT: u64 = 160;
const TARGET_FRAME_HZ_MIN: u64 = 30;
const TARGET_FRAME_HZ_MAX: u64 = 240;
const INPUT_BURST_HZ_DEFAULT: u64 = 200;
const INPUT_BURST_HZ_MAX: u64 = 240;
const INPUT_BURST_MS_DEFAULT: u64 = 250;

static TARGET_FRAME_HZ: AtomicU64 = AtomicU64::new(0);
static INPUT_BURST_HZ: AtomicU64 = AtomicU64::new(0);
static INPUT_BURST_MS: AtomicU64 = AtomicU64::new(0);

/// 描画要求の可換モノイド（複数の dirty 要因を順不同で畳み込む）
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DirtySet(u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirtyReason {
    Mark = 1,
    Force = 1 << 1,
    Prompt = 1 << 2,
    RenderHeartbeat = 1 << 3,
}

impl DirtySet {
    pub const fn empty() -> Self {
        Self(0)
    }

    pub const fn singleton(reason: DirtyReason) -> Self {
        Self(reason as u8)
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn is_dirty(self) -> bool {
        self.0 != 0
    }
}

impl core::ops::BitOr for DirtySet {
    type Output = DirtySet;
    fn bitor(self, rhs: DirtySet) -> DirtySet {
        self.union(rhs)
    }
}

impl core::ops::BitOrAssign for DirtySet {
    fn bitor_assign(&mut self, rhs: DirtySet) {
        *self = self.union(rhs);
    }
}

#[derive(Clone, Copy, Debug)]
pub struct RenderRequest {
    pub reason: &'static str,
    pub force_full: bool,
}

impl RenderRequest {
    pub const fn dirty(reason: &'static str) -> Self {
        Self {
            reason,
            force_full: false,
        }
    }

    pub const fn force_full(reason: &'static str) -> Self {
        Self {
            reason,
            force_full: true,
        }
    }
}

struct Queues {
    input: InputQueue<INPUT_QUEUE_CAP>,
    render: Queue<RenderRequest, RENDER_QUEUE_CAP>,
}

static QUEUES: Mutex<Queues> = Mutex::new(Queues {
    input: InputQueue::new(),
    render: Queue::new(),
});
static PENDING_POINTER: Mutex<Option<UiInput>> = Mutex::new(None);
static INPUT_ENQ: AtomicU64 = AtomicU64::new(0);
static INPUT_COALESCE: AtomicU64 = AtomicU64::new(0);
static INPUT_DROP: AtomicU64 = AtomicU64::new(0);
static INPUT_DRAIN: AtomicU64 = AtomicU64::new(0);
static RENDER_ENQ: AtomicU64 = AtomicU64::new(0);
static RENDER_COALESCE: AtomicU64 = AtomicU64::new(0);
static RENDER_DROP: AtomicU64 = AtomicU64::new(0);
static RENDER_DRAIN: AtomicU64 = AtomicU64::new(0);
static LAST_POINTER_PACK: AtomicU64 = AtomicU64::new(0);
static LAST_POINTER_MS: AtomicU64 = AtomicU64::new(0);
static LAST_POINTER_SEEN: AtomicBool = AtomicBool::new(false);
/// Set once the cursor has taken its initial place (the first change of
/// the pointer's position that this module records).
static LAST_POINTER_PLACED: AtomicBool = AtomicBool::new(false);
static LAST_INPUT_TAG: Mutex<Option<UiInput>> = Mutex::new(None);
static LAST_RENDER_TAG: Mutex<&'static str> = Mutex::new("init");
static CURRENT_RENDER_REASON: Mutex<&'static str> = Mutex::new("idle");
static RENDER_PENDING: AtomicBool = AtomicBool::new(false);
static RENDER_PENDING_SINCE_MS: AtomicU64 = AtomicU64::new(0);
static LOGGED_KEY_INPUT: AtomicBool = AtomicBool::new(false);
/// The key taken last was typed over the serial line of a desk.
static KEY_OF_LINE: AtomicBool = AtomicBool::new(false);
static KEY_WITH_SHIFT: AtomicBool = AtomicBool::new(false);
static LOGGED_MOUSE_INPUT: AtomicBool = AtomicBool::new(false);
static LAST_INPUT_MS: AtomicU64 = AtomicU64::new(0);
static LAST_INPUT_TSC: AtomicU64 = AtomicU64::new(0);
static LAST_INPUT_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_INPUT_LATENCY_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_TOTAL_US: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_UPLOAD_US: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_PRESENT_US: AtomicU64 = AtomicU64::new(0);
static LAST_FRAME_P95_US: AtomicU32 = AtomicU32::new(0);
static LAST_FRAME_P99_US: AtomicU32 = AtomicU32::new(0);
static FRAME_SAMPLE_TOTAL: AtomicU64 = AtomicU64::new(0);
const INPUT_LATENCY_WINDOW: usize = 128;
const FRAME_LATENCY_WINDOW: usize = 256;
const FRAME_LATENCY_WARMUP_SAMPLES: u64 = 8;

struct InputLatencyStats {
    samples: [u32; INPUT_LATENCY_WINDOW],
    len: usize,
    next: usize,
    total_samples: u64,
    p95_us: u32,
    p99_us: u32,
    max_us: u32,
}

impl InputLatencyStats {
    const fn new() -> Self {
        Self {
            samples: [0; INPUT_LATENCY_WINDOW],
            len: 0,
            next: 0,
            total_samples: 0,
            p95_us: 0,
            p99_us: 0,
            max_us: 0,
        }
    }

    fn push(&mut self, v: u32) {
        self.samples[self.next] = v;
        self.next = (self.next + 1) % INPUT_LATENCY_WINDOW;
        if self.len < INPUT_LATENCY_WINDOW {
            self.len += 1;
        }
        self.total_samples = self.total_samples.saturating_add(1);
    }

    fn snapshot_sorted(&self, out: &mut [u32; INPUT_LATENCY_WINDOW]) -> usize {
        let n = self.len.min(INPUT_LATENCY_WINDOW);
        if n == 0 {
            return 0;
        }
        if self.len < INPUT_LATENCY_WINDOW {
            out[..n].copy_from_slice(&self.samples[..n]);
        } else {
            for (i, slot) in out.iter_mut().take(n).enumerate() {
                *slot = self.samples[(self.next + i) % INPUT_LATENCY_WINDOW];
            }
        }
        out[..n].sort_unstable();
        n
    }
}

static INPUT_LATENCY_STATS: Mutex<InputLatencyStats> = Mutex::new(InputLatencyStats::new());

struct FrameLatencyStats {
    samples: [u32; FRAME_LATENCY_WINDOW],
    len: usize,
    next: usize,
    total_samples: u64,
    p95_us: u32,
    p99_us: u32,
}

impl FrameLatencyStats {
    const fn new() -> Self {
        Self {
            samples: [0; FRAME_LATENCY_WINDOW],
            len: 0,
            next: 0,
            total_samples: 0,
            p95_us: 0,
            p99_us: 0,
        }
    }

    fn push(&mut self, v: u32) {
        self.samples[self.next] = v;
        self.next = (self.next + 1) % FRAME_LATENCY_WINDOW;
        if self.len < FRAME_LATENCY_WINDOW {
            self.len += 1;
        }
        self.total_samples = self.total_samples.saturating_add(1);
    }

    fn snapshot_sorted(&self, out: &mut [u32; FRAME_LATENCY_WINDOW]) -> usize {
        let n = self.len.min(FRAME_LATENCY_WINDOW);
        if n == 0 {
            return 0;
        }
        if self.len < FRAME_LATENCY_WINDOW {
            out[..n].copy_from_slice(&self.samples[..n]);
        } else {
            for (i, slot) in out.iter_mut().take(n).enumerate() {
                *slot = self.samples[(self.next + i) % FRAME_LATENCY_WINDOW];
            }
        }
        out[..n].sort_unstable();
        n
    }
}

static FRAME_LATENCY_STATS: Mutex<FrameLatencyStats> = Mutex::new(FrameLatencyStats::new());

fn percentile_nearest_rank_index(len: usize, percentile: usize) -> usize {
    if len == 0 {
        return 0;
    }
    let pct = percentile.clamp(1, 100);
    let rank = len.saturating_mul(pct).saturating_add(99) / 100;
    rank.saturating_sub(1).min(len.saturating_sub(1))
}

#[inline]
fn is_cursor_reason(reason: &str) -> bool {
    matches!(
        reason,
        "cursor" | "cursor-move" | "cursor-move-wait" | "cursor-init"
    )
}

#[inline]
fn is_input_priority_reason(reason: &str) -> bool {
    is_cursor_reason(reason)
        || (crate::runtime::tasks::gpu_perf_visual_quiet_mode()
            && matches!(reason, "redraw-line" | "key-input" | "key-wait"))
}

#[inline]
fn is_low_priority_reason(reason: &str) -> bool {
    if crate::runtime::tasks::gpu_perf_visual_quiet_mode() && reason == "redraw-line" {
        return false;
    }
    matches!(
        reason,
        "idle-tick"
            | "fps-floor"
            | "wait-keepalive"
            | "hud-tick"
            | "storage-status"
            | "storage-status-print"
            | "redraw-line"
    )
}

fn set_current_render_reason(reason: &'static str) -> &'static str {
    let mut current = CURRENT_RENDER_REASON.lock();
    let prev = *current;
    *current = reason;
    prev
}

fn restore_current_render_reason(reason: &'static str) {
    *CURRENT_RENDER_REASON.lock() = reason;
}

fn current_render_reason() -> &'static str {
    *CURRENT_RENDER_REASON.lock()
}

fn exclude_frame_latency_sample_for_reason(reason: &'static str) -> bool {
    crate::runtime::tasks::gpu_perf_visual_quiet_mode() && reason == "redraw-line"
}

fn prune_render_queue<F>(label: &'static str, mut drop_if: F) -> usize
where
    F: FnMut(&RenderRequest) -> bool,
{
    let mut qs = QUEUES.lock();
    let mut kept: HVec<RenderRequest, RENDER_QUEUE_CAP> = HVec::new();
    let mut dropped = 0usize;
    while let Some(req) = qs.render.dequeue() {
        if drop_if(&req) {
            dropped += 1;
        } else {
            let _ = kept.push(req);
        }
    }
    for req in kept.into_iter() {
        let _ = qs.render.enqueue(req);
    }
    if dropped > 0 {
        crate::serial_println!(
            "[GUI][renderq] prune label={} dropped={} kept={}",
            label,
            dropped,
            qs.render.len()
        );
    }
    dropped
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeSnapshot {
    pub input_enq: u64,
    pub input_coalesce: u64,
    pub input_drop: u64,
    pub input_drain: u64,
    pub input_len: u32,
    pub pending_pointer: bool,
    pub render_enq: u64,
    pub render_coalesce: u64,
    pub render_drop: u64,
    pub render_drain: u64,
    pub render_len: u32,
    pub render_pending: bool,
    pub last_pointer_pack: u64,
    pub last_pointer_seen: bool,
    pub last_render_reason: &'static str,
    pub last_input_ms: u64,
}

pub fn record_input(ev: UiInput) {
    let line = matches!(ev, UiInput::Key(_))
        && crate::drivers::keyboard::take_of_line()
        && crate::ui::shell::shell_ui().desk;
    LAST_INPUT_MS.store(orchestrator::monotonic_ms(), Ordering::Relaxed);
    LAST_INPUT_TSC.store(rdtsc(), Ordering::Relaxed);
    LAST_INPUT_SEQ.fetch_add(1, Ordering::Relaxed);
    if matches!(ev, UiInput::Key(_)) {
        LAST_KEY_MS.store(orchestrator::monotonic_ms(), Ordering::Relaxed);
    }
    // Whatever has the keyboard, the picture is of what is shown now.
    if let UiInput::Key(KeyEvent::PrintScreen { window }) = ev {
        crate::runtime::picture::take(window, 0);
        return;
    }
    let captured = match ev {
        UiInput::Key(key) if line => Captured::of_line(key),
        _ => {
            // The UI tasks run serially. Never hold QUEUES across input
            // routing: taking a Memo key can request a render and lock
            // QUEUES again.
            let pending = matches!(ev, UiInput::Key(_)) && QUEUES.lock().input.switch_pending();
            let Some(captured) = Captured::record(ev, pending) else {
                return;
            };
            captured
        }
    };
    if let UiInput::Key(key) = ev {
        if !LOGGED_KEY_INPUT.swap(true, Ordering::AcqRel) {
            crate::serial_println!("[GUI] input key first={:?}", key);
        }
    }
    INPUT_ENQ.fetch_add(1, Ordering::Relaxed);
    if matches!(ev, UiInput::Pointer { .. }) {
        *PENDING_POINTER.lock() = Some(ev);
        INPUT_COALESCE.fetch_add(1, Ordering::Relaxed);
        request_render(RenderRequest::dirty("cursor-move"));
        return;
    }
    let (enqueued, evicted_non_key) = QUEUES.lock().input.push(captured);
    if evicted_non_key {
        static EVICT_LOG: AtomicU32 = AtomicU32::new(0);
        let n = EVICT_LOG.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            let reason = if matches!(ev, UiInput::Key(_)) {
                "key_priority"
            } else {
                "coalesce_low"
            };
            crate::serial_println!("[GUI][input] evict_non_key reason={}", reason);
        }
    }
    if !enqueued {
        INPUT_DROP.fetch_add(1, Ordering::Relaxed);
        static DROP_LOG: AtomicU32 = AtomicU32::new(0);
        let n = DROP_LOG.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            let reason = if matches!(ev, UiInput::Key(_)) {
                "queue_full_key_only"
            } else {
                "queue_full"
            };
            crate::serial_println!("[GUI][input] drop reason={}", reason);
        }
        return;
    }
    // ポインタイベントは "input" ではなく cursor 系理由で要求し、待機中でも優先排出しやすくする。
    match ev {
        UiInput::Key(_) => request_render(RenderRequest::dirty("input")),
        UiInput::Pointer { .. } => request_render(RenderRequest::dirty("cursor-move")),
        UiInput::Tick(_) => request_render(RenderRequest::dirty("idle-tick")),
    }
}

pub fn record_pointer_if_changed(x: i32, y: i32, buttons: u8, moved: bool) {
    // Pack into 0x XXYYBB for cheap change detection (all fields are small).
    let packed = ((x as u64 & 0xFFFF_FFFF) << 32) | ((y as u64 & 0xFFFF) << 16) | buttons as u64;
    let prev = LAST_POINTER_PACK.swap(packed, Ordering::Relaxed);
    LAST_POINTER_SEEN.store(true, Ordering::Relaxed);
    if prev == packed && !moved {
        return;
    }
    // The first change is the cursor taking its place when it is first
    // drawn (`cursor_guard_init` puts it at a safe spot on the screen), not
    // a person moving it. It is routed like any other position, but it is
    // not pointer input (`pointer_recent`, `input_kind_since`): counting it
    // made every boot look as if the pointer had been touched during it.
    if LAST_POINTER_PLACED.swap(true, Ordering::Relaxed) {
        LAST_POINTER_MS.store(orchestrator::monotonic_ms(), Ordering::Relaxed);
    }
    if !LOGGED_MOUSE_INPUT.swap(true, Ordering::AcqRel) {
        crate::serial_println!(
            "[GUI] input mouse first x={} y={} buttons=0x{:x} moved={}",
            x,
            y,
            buttons,
            moved as u8
        );
    }
    let _ = crate::ui::input::route_pointer_event(x, y, buttons, moved);
    record_input(UiInput::Pointer {
        x,
        y,
        buttons,
        moved,
    });
}

pub fn pointer_recent(now_ms: u64, window_ms: u64) -> bool {
    let last = LAST_POINTER_MS
        .load(Ordering::Relaxed)
        .max(crate::drivers::virtio_input::last_pointer_ms());
    last != 0 && now_ms.wrapping_sub(last) <= window_ms
}

pub fn last_input_ms() -> u64 {
    LAST_INPUT_MS.load(Ordering::Relaxed)
}

pub fn last_input_ms_any() -> u64 {
    let ui_last = LAST_INPUT_MS.load(Ordering::Relaxed);
    let vinput_last = crate::drivers::virtio_input::last_event_ms();
    let vinput_ptr = crate::drivers::virtio_input::last_pointer_ms();
    ui_last.max(vinput_last).max(vinput_ptr)
}

/// When the last key press was recorded; key releases and the pointer do
/// not count.
static LAST_KEY_MS: AtomicU64 = AtomicU64::new(0);

/// True when a key was pressed after `since_ms`.
pub fn key_input_since(since_ms: u64) -> bool {
    LAST_KEY_MS.load(Ordering::Relaxed) > since_ms
}

/// A kind of input, the most deliberate first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiInputKind {
    /// A key was pressed.
    Key,
    /// The pointer moved or one of its buttons changed.
    Pointer,
    /// Something else the UI recorded as input.
    Other,
    /// Only an event of an input device that the UI turned into none of
    /// the above (a key release, a device announcing itself).
    Device,
}

impl UiInputKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Key => "key",
            Self::Pointer => "pointer",
            Self::Other => "other",
            Self::Device => "device",
        }
    }

    /// True for what a person does on purpose: a key press or the pointer.
    pub const fn deliberate(self) -> bool {
        matches!(self, Self::Key | Self::Pointer)
    }
}

/// The most deliberate kind of input that arrived after `since_ms`; `None`
/// when nothing did.
pub fn input_kind_since(since_ms: u64) -> Option<UiInputKind> {
    if LAST_KEY_MS.load(Ordering::Relaxed) > since_ms {
        Some(UiInputKind::Key)
    } else if LAST_POINTER_MS.load(Ordering::Relaxed) > since_ms {
        Some(UiInputKind::Pointer)
    } else if LAST_INPUT_MS.load(Ordering::Relaxed) > since_ms {
        Some(UiInputKind::Other)
    } else if crate::drivers::virtio_input::last_event_ms() > since_ms {
        Some(UiInputKind::Device)
    } else {
        None
    }
}

/// True when a key was pressed or the pointer was used after `since_ms`.
pub fn deliberate_input_since(since_ms: u64) -> bool {
    input_kind_since(since_ms).is_some_and(UiInputKind::deliberate)
}

pub fn input_recent(now_ms: u64, window_ms: u64) -> bool {
    let last = last_input_ms_any();
    if last == 0 {
        // fall through to tsc check
    } else if now_ms.wrapping_sub(last) <= window_ms {
        return true;
    }
    let last_tsc = LAST_INPUT_TSC.load(Ordering::Relaxed);
    if last_tsc == 0 {
        return false;
    }
    let tsc_hz = crate::drivers::framebuffer::hud_tsc_hz();
    if tsc_hz == 0 {
        return false;
    }
    let now_tsc = rdtsc();
    let delta_ms = ((now_tsc.wrapping_sub(last_tsc) as u128)
        .saturating_mul(1000u128)
        .saturating_div(tsc_hz as u128)) as u64;
    delta_ms <= window_ms
}

/// How long after the last input a janky latency history may still hold back
/// background work.
pub const INPUT_JANK_GUARD_DECAY_MS: u64 = 5_000;

pub fn input_jank_guard_active(
    now_ms: u64,
    quiet_window_ms: u64,
    p95_budget_us: u32,
    max_budget_us: u32,
    min_sample_count: u64,
) -> bool {
    if input_recent(now_ms, quiet_window_ms) {
        return true;
    }
    // Latency statistics and drop counters are cumulative, so on their own
    // they would keep the guard (and every background refresh it gates) on
    // forever after one janky burst. The guard only protects interaction that
    // is still plausibly ongoing.
    if !input_recent(now_ms, INPUT_JANK_GUARD_DECAY_MS.max(quiet_window_ms)) {
        return false;
    }
    let stats = INPUT_LATENCY_STATS.lock();
    let samples_ready = stats.total_samples >= min_sample_count;
    let p95_over_budget = stats.p95_us > 0 && stats.p95_us > p95_budget_us;
    let max_over_budget = stats.max_us > 0 && stats.max_us > max_budget_us;
    drop(stats);
    let drops_observed =
        INPUT_DROP.load(Ordering::Relaxed) > 0 || RENDER_DROP.load(Ordering::Relaxed) > 0;
    (samples_ready && (p95_over_budget || max_over_budget)) || drops_observed
}

pub fn drain_inputs_to_stats() {
    if let Some(ev) = PENDING_POINTER.lock().take() {
        INPUT_DRAIN.fetch_add(1, Ordering::Relaxed);
        *LAST_INPUT_TAG.lock() = Some(ev);
    }
    QUEUES.lock().input.drain_non_keys(|ev| {
        INPUT_DRAIN.fetch_add(1, Ordering::Relaxed);
        *LAST_INPUT_TAG.lock() = Some(ev);
    });
}

#[track_caller]
pub fn request_render(req: RenderRequest) {
    #[cfg(feature = "task-permit-runner")]
    crate::runtime::idle_window::note_site_text(
        crate::runtime::idle_window_core::SITE_RENDER_REQUEST,
        req.reason,
        core::panic::Location::caller().line(),
    );
    let now_ms = crate::orchestrator::monotonic_ms();
    if is_low_priority_reason(req.reason) && (render_pending() || input_recent(now_ms, 120)) {
        static LOW_SKIP_LOG: AtomicU32 = AtomicU32::new(0);
        let n = LOW_SKIP_LOG.fetch_add(1, Ordering::Relaxed);
        if !crate::runtime::tasks::gpu_perf_visual_quiet_mode() && (n < 8 || n.is_power_of_two()) {
            crate::serial_println!(
                "[GUI][renderq] skip_low reason={} pending={} input_hot={}",
                req.reason,
                render_pending() as u8,
                input_recent(now_ms, 120) as u8
            );
        }
        return;
    }
    // pending が残留している場合に備えて、空キューなら先に解放する
    if RENDER_PENDING.load(Ordering::Acquire) {
        let _ = clear_render_pending_if_empty("renderq-pre");
    }
    // 同じ reason が既にキューにある場合は重複を避ける（過剰キュー防止）
    {
        let qs = QUEUES.lock();
        if qs.render.iter().any(|r| r.reason == req.reason) {
            drop(qs);
            RENDER_COALESCE.fetch_add(1, Ordering::Relaxed);
            *LAST_RENDER_TAG.lock() = req.reason;
            if is_input_priority_reason(req.reason) {
                let _ = prune_render_queue("input-prio-latest", |r| r.reason == req.reason);
            } else {
                static DUP_LOG: AtomicU32 = AtomicU32::new(0);
                let n = DUP_LOG.fetch_add(1, Ordering::Relaxed);
                if n < 8 || n.is_power_of_two() {
                    crate::serial_println!("[GUI][renderq] skip_dup reason={}", req.reason);
                }
                return;
            }
        }
    }
    if is_input_priority_reason(req.reason) {
        let _ = prune_render_queue("input-prio-preempt", |r| {
            is_low_priority_reason(r.reason) || r.reason == "stdout-ready"
        });
    }
    RENDER_ENQ.fetch_add(1, Ordering::Relaxed);
    // Only keep one outstanding render request to avoid flooding.
    // pending が不整合で残っている場合は一度だけ回収して再トライする。
    loop {
        if !RENDER_PENDING.swap(true, Ordering::AcqRel) {
            RENDER_PENDING_SINCE_MS.store(now_ms, Ordering::Relaxed);
            break;
        }
        // cursor は描画可視性が重要なため、pending 中でも可能なら追加する
        if is_input_priority_reason(req.reason) {
            let _ = prune_render_queue("input-prio", |r| {
                is_low_priority_reason(r.reason) || r.reason == "stdout-ready"
            });
            let mut qs = QUEUES.lock();
            match qs.render.enqueue(req) {
                Ok(()) => {
                    *LAST_RENDER_TAG.lock() = req.reason;
                    return;
                }
                Err(_) => {
                    RENDER_DROP.fetch_add(1, Ordering::Relaxed);
                    static DROP_LOG: AtomicU32 = AtomicU32::new(0);
                    let n = DROP_LOG.fetch_add(1, Ordering::Relaxed);
                    if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                        && (n < 8 || n.is_power_of_two())
                    {
                        crate::serial_println!(
                            "[GUI][renderq] drop_pending reason={} (cursor enqueue failed)",
                            req.reason
                        );
                    }
                    return;
                }
            }
        }
        if clear_render_pending_if_empty("renderq-retry") {
            continue;
        }
        // 軽量ロギング: pending 中に追加リクエストをドロップした回数を把握
        static SKIP_LOG: AtomicU32 = AtomicU32::new(0);
        let n = SKIP_LOG.fetch_add(1, Ordering::Relaxed);
        if !crate::runtime::tasks::gpu_perf_visual_quiet_mode() && (n < 8 || n.is_power_of_two()) {
            *LAST_RENDER_TAG.lock() = req.reason;
            let age = render_pending_age_ms(now_ms);
            let qlen = {
                let qs = QUEUES.lock();
                qs.render.len()
            };
            crate::serial_println!(
                "[GUI][renderq] skip reason={} pending=1 age_ms={} qlen={}",
                req.reason,
                age,
                qlen
            );
        }
        return;
    }
    let mut qs = QUEUES.lock();
    match qs.render.enqueue(req) {
        Ok(()) => {
            *LAST_RENDER_TAG.lock() = req.reason;
            static ENQ_LOG: AtomicU32 = AtomicU32::new(0);
            let n = ENQ_LOG.fetch_add(1, Ordering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!("[GUI][renderq] enqueue reason={}", req.reason);
            }
        }
        Err(_) => {
            RENDER_DROP.fetch_add(1, Ordering::Relaxed);
            RENDER_PENDING.store(false, Ordering::Release);
            static DROP_LOG: AtomicU32 = AtomicU32::new(0);
            let n = DROP_LOG.fetch_add(1, Ordering::Relaxed);
            if !crate::runtime::tasks::gpu_perf_visual_quiet_mode()
                && (n < 8 || n.is_power_of_two())
            {
                crate::serial_println!("[GUI][renderq] drop_pending reason={}", req.reason);
            }
        }
    }
}

include!("runtime/render_queue_drain.rs");
include!("runtime/render_admission.rs");

/// Whether the key taken last was typed over the serial line of a desk: it
/// is the terminal's, and nothing on the desk answers it.
pub fn key_is_of_line() -> bool {
    KEY_OF_LINE.load(Ordering::Relaxed)
}

/// Whether the key taken last was pressed with Shift. The keyboard itself
/// says how Shift is now, and a whole batch of keys has come in since.
pub fn key_with_shift() -> bool {
    KEY_WITH_SHIFT.load(Ordering::Relaxed)
}

/// キーイベントのみ取り出し、他の入力はその場で捨てずに戻す。
pub fn pop_input_key() -> Option<KeyEvent> {
    KEY_OF_LINE.store(false, Ordering::Relaxed);
    KEY_WITH_SHIFT.store(false, Ordering::Relaxed);
    loop {
        let captured = QUEUES.lock().input.pop()?;
        INPUT_DRAIN.fetch_add(1, Ordering::Relaxed);
        *LAST_INPUT_TAG.lock() = Some(captured.event);
        // The previous shell key has now run. Focus and rendering must be
        // queried only after the queue lock has been released.
        match captured.deliver() {
            Delivery::Shell(key) => {
                KEY_OF_LINE.store(captured.is_of_line(), Ordering::Relaxed);
                KEY_WITH_SHIFT.store(captured.with_shift(), Ordering::Relaxed);
                return Some(key);
            }
            Delivery::Consumed => {}
            Delivery::Cancelled => {
                INPUT_DROP.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// 軽量な一時 yield。UI 側で busy-loop を避けたい場所でのみ使用する。
pub fn yield_once() {
    // busy spin を避け、kernel boundary を踏む（WaitSet は将来の wait-any のヒント）。
    wait::wait(WaitSet::TIMER0);
}

pub fn snapshot() -> RuntimeSnapshot {
    let pending_pointer = PENDING_POINTER.lock().is_some();
    let (input_len, render_len) = {
        let qs = QUEUES.lock();
        (qs.input.len() as u32, qs.render.len() as u32)
    };
    RuntimeSnapshot {
        input_enq: INPUT_ENQ.load(Ordering::Relaxed),
        input_coalesce: INPUT_COALESCE.load(Ordering::Relaxed),
        input_drop: INPUT_DROP.load(Ordering::Relaxed),
        input_drain: INPUT_DRAIN.load(Ordering::Relaxed),
        input_len,
        pending_pointer,
        render_enq: RENDER_ENQ.load(Ordering::Relaxed),
        render_coalesce: RENDER_COALESCE.load(Ordering::Relaxed),
        render_drop: RENDER_DROP.load(Ordering::Relaxed),
        render_drain: RENDER_DRAIN.load(Ordering::Relaxed),
        render_len,
        render_pending: RENDER_PENDING.load(Ordering::Acquire),
        last_pointer_pack: LAST_POINTER_PACK.load(Ordering::Relaxed),
        last_pointer_seen: LAST_POINTER_SEEN.load(Ordering::Relaxed),
        last_render_reason: *LAST_RENDER_TAG.lock(),
        last_input_ms: last_input_ms_any(),
    }
}

pub fn render_pending() -> bool {
    RENDER_PENDING.load(Ordering::Acquire)
}

pub fn render_pending_age_ms(now_ms: u64) -> u64 {
    let since = RENDER_PENDING_SINCE_MS.load(Ordering::Relaxed);
    if since == 0 {
        0
    } else {
        now_ms.saturating_sub(since)
    }
}

pub fn log_render_pending_stall(label: &'static str) {
    if !render_pending() {
        return;
    }
    let now_ms = crate::orchestrator::monotonic_ms();
    let age = render_pending_age_ms(now_ms);
    if age < 200 {
        return;
    }
    static STALL_LOG: AtomicU32 = AtomicU32::new(0);
    let n = STALL_LOG.fetch_add(1, Ordering::Relaxed);
    if n < 8 || n.is_power_of_two() {
        let qlen = {
            let qs = QUEUES.lock();
            qs.render.len()
        };
        let (last, head0, head1) = {
            let qs = QUEUES.lock();
            let last = *LAST_RENDER_TAG.lock();
            let mut it = qs.render.iter();
            let head0 = it.next().map(|r| r.reason);
            let head1 = it.next().map(|r| r.reason);
            (last, head0, head1)
        };
        let last_input = LAST_INPUT_MS.load(Ordering::Relaxed);
        let input_age = if last_input == 0 {
            0
        } else {
            now_ms.saturating_sub(last_input)
        };
        let vin = crate::drivers::virtio_input::debug_snapshot();
        let vin_age = if vin.last_event_ms == 0 {
            0
        } else {
            now_ms.wrapping_sub(vin.last_event_ms)
        };
        crate::serial_println!(
            "[GUI][renderq] pending_stall label={} age_ms={} qlen={} last={} head0={:?} head1={:?} input_age_ms={} vin_age_ms={}",
            label,
            age,
            qlen,
            last,
            head0,
            head1,
            input_age,
            vin_age
        );
        if (head0.map(is_low_priority_reason).unwrap_or(false)
            || head1.map(is_low_priority_reason).unwrap_or(false))
            && input_age <= 200
        {
            let _ = prune_render_queue("stall_low", |r| is_low_priority_reason(r.reason));
        }
    }
}

/// render_pending フラグだけが残り、render queue が空のまま進まない場合に安全に解除する。
/// 戻り値: 実際に pending→0 へ遷移させた場合のみ true。
pub fn clear_render_pending_if_empty(label: &'static str) -> bool {
    let mut qs = QUEUES.lock();
    if qs.render.is_empty() && RENDER_PENDING.swap(false, Ordering::AcqRel) {
        RENDER_PENDING_SINCE_MS.store(0, Ordering::Relaxed);
        static CLEAR_LOG: AtomicU32 = AtomicU32::new(0);
        let n = CLEAR_LOG.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[GUI][renderq] pending_clear label={} len={} drain={} drop={}",
                label,
                qs.render.len(),
                RENDER_DRAIN.load(Ordering::Relaxed),
                RENDER_DROP.load(Ordering::Relaxed)
            );
        }
        return true;
    }
    false
}

/// 直近に観測したポインタ状態のパック値（入力証人用）
pub fn last_pointer_pack() -> u64 {
    LAST_POINTER_PACK.load(Ordering::Relaxed)
}

fn clamp_target_frame_hz(hz: u64) -> u64 {
    let mut v = hz.max(1);
    v.clamp(TARGET_FRAME_HZ_MIN, TARGET_FRAME_HZ_MAX)
}

fn parse_target_hz_env() -> Option<u64> {
    let raw = option_env!("KAGIROI_UI_TARGET_HZ")?;
    if raw.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for b in raw.as_bytes() {
        if *b < b'0' || *b > b'9' {
            return None;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
    }
    if v == 0 { None } else { Some(v) }
}

fn parse_input_burst_hz_env() -> Option<u64> {
    let raw = option_env!("KAGIROI_UI_INPUT_BURST_HZ")?;
    if raw.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for b in raw.as_bytes() {
        if *b < b'0' || *b > b'9' {
            return None;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
    }
    if v == 0 { None } else { Some(v) }
}

fn parse_input_burst_ms_env() -> Option<u64> {
    let raw = option_env!("KAGIROI_UI_INPUT_BURST_MS")?;
    if raw.is_empty() {
        return None;
    }
    let mut v: u64 = 0;
    for b in raw.as_bytes() {
        if *b < b'0' || *b > b'9' {
            return None;
        }
        v = v.saturating_mul(10).saturating_add((b - b'0') as u64);
    }
    if v == 0 { None } else { Some(v) }
}

pub fn target_frame_hz_bounds() -> (u64, u64) {
    (TARGET_FRAME_HZ_MIN, TARGET_FRAME_HZ_MAX)
}

pub fn target_frame_hz() -> u64 {
    let cur = TARGET_FRAME_HZ.load(Ordering::Relaxed);
    if cur != 0 {
        return cur;
    }
    let init = parse_target_hz_env().unwrap_or(TARGET_FRAME_HZ_DEFAULT);
    let init = clamp_target_frame_hz(init);
    TARGET_FRAME_HZ.store(init, Ordering::Relaxed);
    init
}

pub fn set_target_frame_hz(hz: u64) -> u64 {
    let next = clamp_target_frame_hz(hz);
    TARGET_FRAME_HZ.store(next, Ordering::Relaxed);
    next
}

pub fn reset_target_frame_hz() -> u64 {
    let init = parse_target_hz_env().unwrap_or(TARGET_FRAME_HZ_DEFAULT);
    let init = clamp_target_frame_hz(init);
    TARGET_FRAME_HZ.store(init, Ordering::Relaxed);
    init
}

pub fn target_frame_interval_ms() -> u64 {
    let hz = target_frame_hz();
    let ms = 1_000u64 / hz.max(1);
    ms.max(1)
}

pub fn input_burst_hz() -> u64 {
    let cur = INPUT_BURST_HZ.load(Ordering::Relaxed);
    if cur != 0 {
        return cur;
    }
    let init = parse_input_burst_hz_env().unwrap_or(INPUT_BURST_HZ_DEFAULT);
    let init = init.clamp(1, INPUT_BURST_HZ_MAX);
    INPUT_BURST_HZ.store(init, Ordering::Relaxed);
    init
}

pub fn input_burst_ms() -> u64 {
    let cur = INPUT_BURST_MS.load(Ordering::Relaxed);
    if cur != 0 {
        return cur;
    }
    let init = parse_input_burst_ms_env().unwrap_or(INPUT_BURST_MS_DEFAULT);
    let init = init.clamp(1, 1000);
    INPUT_BURST_MS.store(init, Ordering::Relaxed);
    init
}

static COMPOSE_US: AtomicU64 = AtomicU64::new(0);
static PRESENT_CALL_US: AtomicU64 = AtomicU64::new(0);

pub fn compositor_time_totals() -> (u64, u64) {
    (
        COMPOSE_US.load(Ordering::Relaxed),
        PRESENT_CALL_US.load(Ordering::Relaxed),
    )
}

pub fn record_frame_us(total: u64, upload: u64, present: u64) {
    #[cfg(target_os = "none")]
    crate::ui::terminal::tuning::presented(total);
    COMPOSE_US.fetch_add(upload, Ordering::Relaxed);
    PRESENT_CALL_US.fetch_add(present, Ordering::Relaxed);
    LAST_FRAME_TOTAL_US.store(total, Ordering::Relaxed);
    LAST_FRAME_UPLOAD_US.store(upload, Ordering::Relaxed);
    LAST_FRAME_PRESENT_US.store(present, Ordering::Relaxed);
    let render_reason = current_render_reason();
    if exclude_frame_latency_sample_for_reason(render_reason) {
        static EXCLUDED_LOGS: AtomicU32 = AtomicU32::new(0);
        let n = EXCLUDED_LOGS.fetch_add(1, Ordering::Relaxed);
        if n < 8 || n.is_power_of_two() {
            crate::serial_println!(
                "[PERF][GUI] frame_sample_excluded reason={} total={} upload={} present={}",
                render_reason,
                total,
                upload,
                present
            );
        }
        return;
    }
    let total_u32 = total.min(u32::MAX as u64) as u32;
    if total_u32 > 0 {
        let observed_sample = FRAME_SAMPLE_TOTAL
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        if observed_sample <= FRAME_LATENCY_WARMUP_SAMPLES {
            if observed_sample <= 4 || observed_sample == FRAME_LATENCY_WARMUP_SAMPLES {
                crate::serial_println!(
                    "[PERF][GUI] frame_warmup_us={} sample={} excluded_from_steady_p95=1",
                    total_u32,
                    observed_sample
                );
            }
        } else {
            let mut frame_stats = FRAME_LATENCY_STATS.lock();
            frame_stats.push(total_u32);
            let mut sorted = [0u32; FRAME_LATENCY_WINDOW];
            let n = frame_stats.snapshot_sorted(&mut sorted);
            if n > 0 {
                let p95 = sorted[percentile_nearest_rank_index(n, 95)];
                let p99 = sorted[percentile_nearest_rank_index(n, 99)];
                frame_stats.p95_us = p95;
                frame_stats.p99_us = p99;
                LAST_FRAME_P95_US.store(p95, Ordering::Relaxed);
                LAST_FRAME_P99_US.store(p99, Ordering::Relaxed);
                let sample_no = frame_stats.total_samples;
                // 毎フレーム出力は serial 負荷が大きいため、通常時は粗い間隔で記録する。
                let periodic =
                    sample_no <= 8 || sample_no.is_power_of_two() || (sample_no & 0x3f) == 0;
                let slow_due = if p95 >= 40_000 {
                    static LAST_SLOW_LOG_MS: AtomicU64 = AtomicU64::new(0);
                    let now_ms = orchestrator::monotonic_ms();
                    let last_ms = LAST_SLOW_LOG_MS.load(Ordering::Relaxed);
                    if last_ms == 0 || now_ms.wrapping_sub(last_ms) >= 1000 {
                        LAST_SLOW_LOG_MS.store(now_ms, Ordering::Relaxed);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                let should_log = periodic || slow_due;
                if should_log {
                    crate::serial_println!(
                        "[PERF][GUI] frame_p95_us={} frame_p99_us={} samples={} warmup_excluded={}",
                        p95,
                        p99,
                        sample_no,
                        FRAME_LATENCY_WARMUP_SAMPLES
                    );
                }
            }
        }
    }

    let tsc_hz = crate::drivers::framebuffer::hud_tsc_hz();
    let now_tsc = rdtsc();
    if tsc_hz == 0 {
        return;
    }
    let now_ms = orchestrator::monotonic_ms();
    if !input_recent(now_ms, 120) {
        return;
    }
    let last_input_seq = LAST_INPUT_SEQ.load(Ordering::Relaxed);
    if last_input_seq == 0 {
        return;
    }
    let prev_input_seq = LAST_INPUT_LATENCY_SEQ.swap(last_input_seq, Ordering::AcqRel);
    if prev_input_seq == last_input_seq {
        return;
    }
    let last_input_tsc = LAST_INPUT_TSC.load(Ordering::Relaxed);
    if last_input_tsc == 0 {
        return;
    }
    let latency_us = ((now_tsc.wrapping_sub(last_input_tsc) as u128)
        .saturating_mul(1_000_000u128)
        .saturating_div(tsc_hz as u128))
    .min(u32::MAX as u128) as u32;
    let mut stats = INPUT_LATENCY_STATS.lock();
    stats.push(latency_us);

    let mut sorted = [0u32; INPUT_LATENCY_WINDOW];
    let n = stats.snapshot_sorted(&mut sorted);
    if n == 0 {
        return;
    }
    let p95 = sorted[percentile_nearest_rank_index(n, 95)];
    let p99 = sorted[percentile_nearest_rank_index(n, 99)];
    let max = sorted[n - 1];
    stats.p95_us = p95;
    stats.p99_us = p99;
    stats.max_us = max;

    let sample_no = stats.total_samples;
    let should_log = latency_us >= 20_000 || sample_no <= 64 || sample_no.is_power_of_two();
    if should_log {
        crate::serial_println!(
            "[PERF][INPUT] latency_us={} p95_us={} p99_us={} max_us={} samples={}",
            latency_us,
            p95,
            p99,
            max,
            sample_no
        );
    }
}

pub fn last_frame_us() -> (u64, u64, u64) {
    (
        LAST_FRAME_TOTAL_US.load(Ordering::Relaxed),
        LAST_FRAME_UPLOAD_US.load(Ordering::Relaxed),
        LAST_FRAME_PRESENT_US.load(Ordering::Relaxed),
    )
}

/// How long the last inputs took to show: the 95th percentile and the worst
/// of the measurements kept, and how many those are. Each one runs from the
/// newest input before a frame to the end of that frame (`record_frame_us`).
pub fn input_latency_window() -> (u32, u32, usize) {
    let stats = INPUT_LATENCY_STATS.lock();
    (
        stats.p95_us,
        stats.max_us,
        stats.len.min(INPUT_LATENCY_WINDOW),
    )
}

pub fn frame_latency_p95_p99_us() -> (u32, u32) {
    (
        LAST_FRAME_P95_US.load(Ordering::Relaxed),
        LAST_FRAME_P99_US.load(Ordering::Relaxed),
    )
}

pub fn reset_frame_latency_window(reason: &'static str) {
    FRAME_SAMPLE_TOTAL.store(0, Ordering::Relaxed);
    {
        let mut stats = FRAME_LATENCY_STATS.lock();
        *stats = FrameLatencyStats::new();
    }
    LAST_FRAME_P95_US.store(0, Ordering::Relaxed);
    LAST_FRAME_P99_US.store(0, Ordering::Relaxed);
    crate::serial_println!("[PERF][GUI] frame_latency_reset reason={}", reason);
}

pub fn reset_input_latency_window(reason: &'static str) {
    {
        let mut stats = INPUT_LATENCY_STATS.lock();
        *stats = InputLatencyStats::new();
    }
    LAST_INPUT_LATENCY_SEQ.store(LAST_INPUT_SEQ.load(Ordering::Relaxed), Ordering::Relaxed);
    crate::serial_println!("[PERF][INPUT] latency_reset reason={}", reason);
}

pub fn latency_green_budget_us(present_budget_us: u64) -> u64 {
    frame_pacer::latency_green_budget_us(present_budget_us)
}

pub mod frame_cadence;
pub use frame_cadence::FramePacer;

static FRAME_PACER: FramePacer = FramePacer::new();
static LAST_TSC: AtomicU64 = AtomicU64::new(0);

pub fn frame_pacer() -> &'static FramePacer {
    &FRAME_PACER
}

pub fn frame_pacer_receipt_snapshot() -> frame_pacer::FramePacerReceiptV1 {
    let target_hz = target_frame_hz();
    let runtime_frame_p95_us = LAST_FRAME_P95_US.load(Ordering::Relaxed);
    let runtime_frame_p99_us = LAST_FRAME_P99_US.load(Ordering::Relaxed);
    let input_stats = INPUT_LATENCY_STATS.lock();
    let input_p95_us = input_stats.p95_us;
    let input_p99_us = input_stats.p99_us;
    let input_max_us = input_stats.max_us;
    let input_sample_count = input_stats.total_samples;
    drop(input_stats);
    let (frame_p95_us, frame_p99_us, measurement_source) = if runtime_frame_p95_us > 0 {
        (
            runtime_frame_p95_us,
            runtime_frame_p99_us,
            "runtime_latency_window",
        )
    } else {
        let wl = crate::runtime::tasks::wayland_runtime_snapshot();
        if wl.frame_p95_us > 0 {
            (wl.frame_p95_us, wl.frame_p99_us, "wayland_runtime_snapshot")
        } else {
            (0, 0, "runtime_latency_window")
        }
    };
    frame_pacer::frame_pacer_receipt(frame_pacer::FramePacerInputV1 {
        target_hz,
        burst_hz: input_burst_hz(),
        input_boost_window_ms: input_burst_ms(),
        animation_active: render_pending(),
        idle_heartbeat_ms: target_frame_interval_ms(),
        present_budget_us: frame_pacer::present_budget_us(target_hz),
        frame_p95_us,
        frame_p99_us,
        input_p95_us,
        input_p99_us,
        input_max_us,
        input_sample_count,
        render_drop_count: RENDER_DROP.load(Ordering::Relaxed),
        input_drop_count: INPUT_DROP.load(Ordering::Relaxed),
        measurement_source,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

#[inline(always)]
pub fn rdtsc() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let mut hi: u32;
        let mut lo: u32;
        unsafe {
            core::arch::asm!(
                "rdtsc",
                out("edx") hi,
                out("eax") lo,
                options(nomem, nostack, preserves_flags)
            );
        }
        return ((hi as u64) << 32) | (lo as u64);
    }

    #[cfg(target_arch = "aarch64")]
    {
        let cntv: u64;
        unsafe {
            core::arch::asm!(
                "mrs {val}, cntvct_el0",
                val = out(reg) cntv,
                options(nomem, nostack)
            );
        }
        // A physical counter read leaves the guest under a hypervisor. It is
        // read only where the kernel does not publish the EL0 virtual clock.
        let cntp: u64 = if kagiroi_rt::aarch64_el0_features()
            & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_VIRTUAL_CLOCK
            != 0
        {
            0
        } else {
            let value: u64;
            unsafe {
                core::arch::asm!(
                    "mrs {val}, cntpct_el0",
                    val = out(reg) value,
                    options(nomem, nostack)
                );
            }
            value
        };
        let last = LAST_TSC.load(Ordering::Relaxed);
        let mut candidate = cntp;
        if (cntp == 0 || cntp <= last) && cntv > last {
            candidate = cntv;
        }
        let next = if candidate > last { candidate } else { last };
        LAST_TSC.store(next, Ordering::Relaxed);
        next
    }

    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        0
    }
}

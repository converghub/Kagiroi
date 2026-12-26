//! Runtime side of the bounded idle window (state in `idle_window_core`).
//! The completion gate runs inside the KLog2 ring and only flips state; the
//! snapshot, proc-stats query and emission run from the shell wait boundary.

use super::idle_window_core::{
    IDLE_WINDOW_SERVICE_PIDS, IdlePhase, IdleSnapshot, IdleWindow, SHELL_STATE_DIRTY,
    SHELL_STATE_RENDER_PENDING, SHELL_STATE_SURFV2, SHELL_STATE_WAYLAND_ACTIVE,
    SHELL_STATE_WAYLAND_LISTENER, ShellWork, SiteTable, site_key,
};
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static WINDOW: Mutex<IdleWindow> = Mutex::new(IdleWindow::new());
static SITES: Mutex<SiteTable> = Mutex::new(SiteTable::new());
/// True only while the window observes; outside it a site costs one load.
static RECORDING: AtomicBool = AtomicBool::new(false);
/// Site notes dropped because the table was busy (re-entry).
static SITE_BUSY: AtomicU32 = AtomicU32::new(0);

/// Stream-completion gate (inside the ring): starts the window on the first
/// call and allows completion only after the window has been reported.
pub(crate) fn completion_allowed() -> bool {
    WINDOW.lock().completion_allowed()
}

/// Shell wait boundary: start the window, or finish and report it.
pub(crate) fn drive() {
    if !WINDOW.lock().wants_snapshot() {
        return;
    }
    let snapshot = snapshot();
    let mut window = WINDOW.lock();
    let starting = window.phase() == IdlePhase::Requested;
    let result = window.drive(snapshot);
    drop(window);
    if starting {
        *SITES.lock() = SiteTable::new();
        SITE_BUSY.store(0, Ordering::Relaxed);
        RECORDING.store(true, Ordering::Release);
    }
    if let Some(result) = result {
        RECORDING.store(false, Ordering::Release);
        let sites = *SITES.lock();
        let busy = SITE_BUSY.load(Ordering::Relaxed);
        crate::trace::klog2::emit_idle_window(&result, &sites, busy);
    }
}

/// Record a call site by its reason / tag text (render requests, dirty tags).
#[inline]
pub(crate) fn note_site_text(kind: u32, text: &str, line: u32) {
    if RECORDING.load(Ordering::Acquire) {
        note(kind, site_key(text), line);
    }
}

/// Record a call site by its caller location (`#[track_caller]` functions).
#[inline]
pub(crate) fn note_site_caller(kind: u32, caller: &core::panic::Location<'_>) {
    if RECORDING.load(Ordering::Acquire) {
        note(kind, site_key(caller.file()), caller.line());
    }
}

fn note(kind: u32, key: u32, line: u32) {
    match SITES.try_lock() {
        Some(mut sites) => sites.note(kind, key, line),
        None => {
            SITE_BUSY.fetch_add(1, Ordering::Relaxed);
        }
    }
}

fn snapshot() -> IdleSnapshot {
    let counters = crate::permit_driver::wait_boundary_counters();
    let mut service_ticks = [u64::MAX; 5];
    let mut scheduler_ticks = 0;
    let mut raw = [libos_common::proc::ProcStatEntryV1::default(); 64];
    if let Some((meta, count)) = ioos::sched::proc_stats(&mut raw) {
        scheduler_ticks = meta.scheduler_ticks;
        for entry in raw.iter().take(count) {
            if let Some(i) = IDLE_WINDOW_SERVICE_PIDS
                .iter()
                .position(|pid| *pid == entry.pid)
            {
                service_ticks[i] = entry.total_ticks;
            }
        }
    }
    IdleSnapshot {
        now_ms: crate::orchestrator::monotonic_ms(),
        scheduler_ticks,
        registered: counters[0],
        event_wakes: counters[1],
        timer_wakes: counters[2],
        nohang: counters[3],
        cooperate: counters[4],
        service_ticks,
        work: ShellWork {
            registered_wait_ms: counters[5],
            deadline_waits: counters[6],
            deadline_ms_sum: counters[7],
            presents: u64::from(crate::ui::compositor::present_count()),
            draws: u64::from(crate::ui::compositor::draw_call_count()),
            state: shell_state(),
        },
    }
}

fn shell_state() -> u32 {
    let wayland = crate::runtime::tasks::wayland_runtime_snapshot();
    [
        (crate::ui::compositor::is_dirty(), SHELL_STATE_DIRTY),
        (
            crate::ui::runtime::render_pending(),
            SHELL_STATE_RENDER_PENDING,
        ),
        (wayland.listener_ready, SHELL_STATE_WAYLAND_LISTENER),
        (
            wayland.runtime_count > 0 || wayland.total_clients > 0,
            SHELL_STATE_WAYLAND_ACTIVE,
        ),
        (crate::ui::surfv2::is_active(), SHELL_STATE_SURFV2),
    ]
    .iter()
    .filter(|(on, _)| *on)
    .fold(0, |bits, (_, bit)| bits | bit)
}

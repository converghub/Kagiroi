#[allow(dead_code)]
#[path = "../src/runtime/idle_window_core.rs"]
mod core_window;
#[path = "support/cpu_usage_tests.rs"]
mod cpu_usage_tests;
use core_window::{
    IDLE_SITE_SLOTS, IDLE_WINDOW_MS, IDLE_WINDOW_SERVICE_PIDS, IdlePhase, IdleSnapshot, IdleWindow,
    SHELL_STATE_WAYLAND_LISTENER, SITE_DRAW_ALL, SITE_RENDER_REQUEST, SITE_TIMER_ARM, ShellWork,
    SiteCount, SiteTable, site_key,
};

fn snap(now_ms: u64, registered: u64, nohang: u64, ticks: [u64; 5]) -> IdleSnapshot {
    IdleSnapshot {
        now_ms,
        scheduler_ticks: now_ms,
        registered,
        event_wakes: registered / 4,
        timer_wakes: registered - registered / 4,
        nohang,
        cooperate: 0,
        service_ticks: ticks,
        work: ShellWork {
            registered_wait_ms: now_ms / 10,
            deadline_waits: registered,
            deadline_ms_sum: registered * 2,
            presents: nohang,
            draws: nohang * 3,
            state: (now_ms as u32) & SHELL_STATE_WAYLAND_LISTENER,
        },
    }
}

#[test]
fn completion_waits_for_the_whole_window_and_reports_once() {
    let mut window = IdleWindow::new();
    assert!(!window.wants_snapshot());
    // The first completion request starts the window; it never completes early.
    assert!(!window.completion_allowed());
    assert_eq!(window.phase(), IdlePhase::Requested);
    assert!(window.drive(snap(100, 10, 5, [1, 2, 3, 4, 5])).is_none());
    assert!(!window.completion_allowed());
    assert!(
        window
            .drive(snap(100 + IDLE_WINDOW_MS - 1, 50, 9, [1, 2, 3, 4, 5]))
            .is_none()
    );
    assert!(!window.completion_allowed());
    let result = window
        .drive(snap(100 + IDLE_WINDOW_MS, 2010, 25, [1, 9, 3, u64::MAX, 6]))
        .expect("window result");
    assert_eq!(result.window_ms, IDLE_WINDOW_MS);
    assert_eq!(result.registered, 2000);
    assert_eq!(result.nohang, 20);
    assert_eq!(result.service_ticks, [0, 7, 0, u64::MAX, 1]);
    assert_eq!(result.boundary_crossings_per_second(), 1010);
    // Shell work: counter deltas, and the state at the end of the window.
    assert_eq!(
        result.work.registered_wait_ms,
        (100 + IDLE_WINDOW_MS) / 10 - 10
    );
    assert_eq!(result.work.deadline_waits, 2000);
    assert_eq!(result.work.deadline_ms_sum, 4000);
    assert_eq!(result.work.presents, 20);
    assert_eq!(result.work.draws, 60);
    assert_eq!(
        result.work.state,
        ((100 + IDLE_WINDOW_MS) as u32) & SHELL_STATE_WAYLAND_LISTENER
    );
    assert!(window.completion_allowed());
    // Reported exactly once.
    assert!(!window.wants_snapshot());
    assert!(
        window
            .drive(snap(100 + 2 * IDLE_WINDOW_MS, 4000, 30, [0; 5]))
            .is_none()
    );
}

#[test]
fn a_parked_shell_reports_few_crossings_per_second() {
    let mut window = IdleWindow::new();
    let _ = window.completion_allowed();
    let _ = window.drive(snap(0, 0, 0, [0; 5]));
    let result = window.drive(snap(IDLE_WINDOW_MS, 20, 0, [0; 5])).unwrap();
    assert_eq!(result.boundary_crossings_per_second(), 10);
    // Orchestrator, DisplayOS, StorageOS, NetworkOS and DiagnosticsOS.
    assert_eq!(IDLE_WINDOW_SERVICE_PIDS, [1, 2, 3, 4, 5]);
}

#[test]
fn site_table_counts_each_call_site_and_overflows_past_its_slots() {
    let mut table = SiteTable::new();
    let draw = site_key("libraryOS/displayos/src/runtime/loop/shell_task_impl/step_render.rs");
    for _ in 0..3 {
        table.note(SITE_DRAW_ALL, draw, 666);
    }
    table.note(SITE_RENDER_REQUEST, site_key("main-loop"), 642);
    table.note(SITE_DRAW_ALL, draw, 34);
    assert_eq!(
        table.entries(),
        &[
            SiteCount {
                kind: SITE_DRAW_ALL,
                key: draw,
                line: 666,
                count: 3
            },
            SiteCount {
                kind: SITE_RENDER_REQUEST,
                key: site_key("main-loop"),
                line: 642,
                count: 1
            },
            SiteCount {
                kind: SITE_DRAW_ALL,
                key: draw,
                line: 34,
                count: 1
            },
        ]
    );
    for line in 0..IDLE_SITE_SLOTS as u32 {
        table.note(SITE_TIMER_ARM, site_key("orch_executor.rs"), 1000 + line);
    }
    assert_eq!(table.entries().len(), IDLE_SITE_SLOTS);
    assert_eq!(table.overflow(), 3);
    // An existing site still counts after the table is full.
    table.note(SITE_DRAW_ALL, draw, 666);
    assert_eq!(table.entries()[0].count, 4);
    assert_eq!(table.overflow(), 3);
}

#[test]
fn site_keys_are_fnv1a_of_the_base_name() {
    // Published FNV-1a 32-bit vectors; the host maps keys with the same rule.
    assert_eq!(site_key(""), 0x811c_9dc5);
    assert_eq!(site_key("a"), 0xe40c_292c);
    assert_eq!(site_key("foobar"), 0xbf9c_f968);
    // The build's path prefix does not change a file key.
    assert_eq!(
        site_key("/build/libraryOS/displayos/src/ui/runtime.rs"),
        site_key("runtime.rs")
    );
}

//! Host tests of the workbench shell: layout, rendering and the incremental
//! refresh. They run the production renderer on plain buffers; they are not
//! a guest scanout or input witness. Included by `dawn_zero_contract_tests`,
//! which provides `crate::ui::text`.

#[allow(unused_imports)] // the tests do not use every re-export
#[path = "../../src/ui/shell/mod.rs"]
pub mod shell;

#[path = "shell_app_dock_tests.rs"]
mod shell_app_dock_tests;
#[path = "shell_bar_tests.rs"]
mod shell_bar_tests;
#[path = "shell_dock_tests.rs"]
mod shell_dock_tests;
#[path = "shell_fit_tests.rs"]
mod shell_fit_tests;
#[path = "shell_home_tests.rs"]
mod shell_home_tests;
#[path = "shell_key_sheet_tests.rs"]
mod shell_key_sheet_tests;
#[path = "shell_mac_tests.rs"]
mod shell_mac_tests;
#[path = "shell_overview_tests.rs"]
mod shell_overview_tests;
#[path = "shell_parts_tests.rs"]
mod shell_parts_tests;
#[path = "shell_polish_tests.rs"]
mod shell_polish_tests;
#[path = "shell_rise_tests.rs"]
mod shell_rise_tests;
#[path = "shell_scale_tests.rs"]
mod shell_scale_tests;
#[path = "shell_search_tests.rs"]
mod shell_search_tests;
#[path = "shell_settings_tests.rs"]
mod shell_settings_tests;
#[path = "shell_sign_tests.rs"]
mod shell_sign_tests;
#[path = "shell_spatial_tests.rs"]
mod shell_spatial_tests;
#[path = "shell_system_tests.rs"]
mod shell_system_tests;
#[path = "shell_toast_tests.rs"]
mod shell_toast_tests;
#[path = "shell_trial_tests.rs"]
mod shell_trial_tests;
#[path = "shell_updates_tests.rs"]
mod shell_updates_tests;
#[path = "shell_welcome_tests.rs"]
mod shell_welcome_tests;

use shell::{
    SHELL_BOOT_ASSEMBLE_MS, SHELL_HISTORY_LEN, SHELL_REGION_COUNT, ShellBootFrameV1, ShellConfigV1,
    ShellEventV1, ShellHitV1, ShellLayoutV1, ShellLightV1, ShellLinuxV1, ShellNetV1,
    ShellPanelKindV1, ShellPulseV1, ShellRect, ShellSideV1, ShellSnapshotV1, ShellStartupV1,
    ShellTermLinesV1, ShellThemePresetV1, ShellThemeTokenV1, ShellThemeV1, ShellThemeValueV1,
    ShellToolV1, ShellUiV1, ShellWindowV1,
};

#[test]
fn composition_command_refuses_invalid_saved_text_before_applying_it() {
    #[derive(Default)]
    struct Console {
        output: String,
        refreshed: bool,
    }

    impl shell::CompositionIo for Console {
        fn write(&mut self, text: &str) {
            self.output.push_str(text);
        }

        fn unplaced(&mut self, _: &ShellConfigV1, _: &ShellConfigV1) {
            panic!("invalid data must not be displayed as a new composition");
        }

        fn refresh(&mut self) {
            self.refreshed = true;
        }

        fn save(&mut self, _: &ShellConfigV1) -> &'static str {
            panic!("loading must not overwrite the saved data");
        }

        fn load(&mut self) -> Result<Vec<u8>, ()> {
            Ok(vec![0xff])
        }
    }

    let mut console = Console::default();
    let command = ['s', 'h', 'e', 'l', 'l'];
    let load = ['l', 'o', 'a', 'd'];
    shell::shell_composition_command(&mut console, &[&command, &load], 2);
    assert_eq!(console.output, "shell: 保存した構成が文字ではありません\n");
    assert!(!console.refreshed);
}

/// The composition with the panels that measure the system in the column.
/// The default shows none of them; they are what the panels' tests are about,
/// and most of what moves.
const MEASURING: ShellConfigV1 = {
    let mut cfg = ShellConfigV1::DEFAULT;
    use shell::ShellPanelSlotV1 as Slot;
    const fn slot(kind: ShellPanelKindV1, enabled: bool) -> Slot {
        Slot { kind, enabled }
    }
    cfg.panels = [
        slot(ShellPanelKindV1::Frame, true),
        slot(ShellPanelKindV1::Services, true),
        slot(ShellPanelKindV1::Leases, true),
        slot(ShellPanelKindV1::Windows, true),
        slot(ShellPanelKindV1::Counters, true),
        slot(ShellPanelKindV1::Start, false),
        slot(ShellPanelKindV1::Keys, false),
        slot(ShellPanelKindV1::Startup, false),
        slot(ShellPanelKindV1::Custom(0), false),
        slot(ShellPanelKindV1::Custom(1), false),
        slot(ShellPanelKindV1::Custom(2), false),
    ];
    cfg
};

/// A 9x16 text cell for the terminal grid.
const CELL: (usize, usize) = (9, 16);
/// Screen sizes the shell is designed for.
const SIZES: [(usize, usize); 3] = [(1024, 768), (1280, 720), (1920, 1080)];

const REGION_STATE: usize = 0;
const REGION_CLOCK: usize = 1;
const REGION_STATUS: usize = 2;
const REGION_TOOLS: usize = 3;
const REGION_RAIL: usize = 4;
const REGION_TABS: usize = 5;
const REGION_VIEW: usize = 6;
const REGION_MARK: usize = 7;
const REGION_TERMINAL: usize = 8;
const REGION_SCROLL: usize = 9;
const REGION_SEA: usize = 11;

fn panel_region(kind: ShellPanelKindV1) -> usize {
    12 + kind.index()
}

fn layout_with(w: usize, h: usize, cfg: &ShellConfigV1, console: bool) -> Option<ShellLayoutV1> {
    shell::shell_layout(w, h, cfg, console, CELL.0, CELL.1)
}

fn layout(w: usize, h: usize) -> ShellLayoutV1 {
    layout_with(w, h, &MEASURING, true).expect("shell must fit")
}

fn sample_snapshot() -> ShellSnapshotV1 {
    let mut snap = ShellSnapshotV1::EMPTY;
    snap.live = true;
    snap.uptime_ms = 754_000;
    // 2026-09-26T09:41:27Z
    snap.wall_clock_s = 1_790_415_687;
    snap.orch_label = "run";
    snap.storage_label = "mounted";
    snap.gate_open = true;
    snap.orch_age_ms = Some(400);
    snap.net = ShellNetV1::Running;
    snap.diagnostics = ShellPulseV1::Heard(600);
    snap.linux = ShellLinuxV1::Bound;
    snap.fps = 60;
    snap.frame_us = 3_800;
    snap.gpu_active = true;
    snap.input_devices = 2;
    snap.refresh_us = 840;
    snap.refresh_permille = 83;
    snap.history_len = SHELL_HISTORY_LEN as u8;
    for i in 0..SHELL_HISTORY_LEN {
        let t = i as u16;
        snap.faults_per_s[i] = 20 + (t * 13) % 45;
        snap.frame_us_hist[i] = 3_000 + (t * 211) % 1_700;
        snap.doorbells_per_s[i] = 180 + (t * 7) % 60;
    }
    snap.page_faults = 18_340;
    snap.process_count = 14;
    snap.input_latency = shell::ShellInputLatencyV1 {
        p95_us: 9_400,
        worst_us: 31_000,
        window: 128,
    };
    snap.caps_total = 212;
    snap.lease_known = true;
    snap.lease_active = 9;
    snap.lease_revoking = 1;
    snap.doorbell_total = 48_211;
    snap.wayland_listener_ready = true;
    snap.wayland_clients = 1;
    snap.wayland_surfaces = 1;
    snap.wayland_toplevels = 1;
    snap.window_count = 1;
    snap.windows[0] = ShellWindowV1 {
        id: 360,
        title: "wayland probe",
        focused: true,
        visible: true,
        external: true,
        tiled: false,
    };
    snap.event_count = 4;
    for (slot, (label, at_ms)) in snap.events.iter_mut().zip([
        ("desktop", 2_310),
        ("wayland", 2_870),
        ("client", 45_200),
        ("toplevel", 45_900),
    ]) {
        *slot = ShellEventV1 { label, at_ms };
    }
    snap.startup = startup(7);
    snap
}

/// Step times of a real boot (ms since power on), cut to the first `reached`.
fn startup(reached: usize) -> ShellStartupV1 {
    let all = [1_662, 1_664, 2_027, 2_076, 2_129, 2_180, 2_181];
    ShellStartupV1 {
        at_ms: core::array::from_fn(|i| if i < reached { all[i] } else { 0 }),
    }
}

fn boot_frame(now_ms: u64, reached: usize) -> ShellBootFrameV1 {
    ShellBootFrameV1 {
        now_ms,
        startup: startup(reached),
    }
}

fn render_boot(w: usize, h: usize, frame: &ShellBootFrameV1) -> Vec<u32> {
    let mut buf = vec![0u32; w * h];
    shell::render_shell_boot_frame(&mut buf, w, h, frame, true);
    buf
}

fn render(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<u32> {
    let mut buf = vec![0u32; (layout.w * layout.h) as usize];
    shell::render_shell_base(&mut buf, layout);
    shell::render_shell_values(&mut buf, layout, snap);
    buf
}

fn base(layout: &ShellLayoutV1) -> Vec<u32> {
    let mut buf = vec![0u32; (layout.w * layout.h) as usize];
    shell::render_shell_base(&mut buf, layout);
    buf
}

fn fnv1a64(pixels: &[u32]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for px in pixels {
        for b in px.to_le_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    hash
}

fn inside(outer: ShellRect, inner: ShellRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

fn grid_pixels(buf: &[u32], layout: &ShellLayoutV1) -> Vec<u32> {
    let grid = layout.term.expect("terminal grid");
    let mut out = Vec::new();
    for y in grid.y..grid.bottom() {
        let row = (y * layout.w) as usize;
        out.extend_from_slice(&buf[row + grid.x as usize..row + grid.right() as usize]);
    }
    out
}

/// Stands in for terminal text: the terminal draws straight to the surface
/// and has no backing store to repaint from.
fn write_terminal_text(buf: &mut [u32], layout: &ShellLayoutV1) {
    let grid = layout.term.expect("terminal grid");
    for y in grid.y..grid.bottom() {
        for x in grid.x..grid.right() {
            buf[(y * layout.w + x) as usize] =
                0xFF00_0000 | ((x * 7 + y * 13) as u32 & 0x00FF_FFFF);
        }
    }
}

#[test]
fn layout_gives_the_work_area_to_the_terminal_and_keeps_parts_apart() {
    for (w, h) in SIZES {
        let l = layout(w, h);
        let surface = ShellRect {
            x: 0,
            y: 0,
            w: w as i32,
            h: h as i32,
        };
        let grid = l.term.expect("console shown");
        assert!(
            inside(l.main, grid),
            "{w}x{h}: grid must sit in the work area"
        );
        assert_eq!(grid.y % CELL.1 as i32, 0, "{w}x{h}: grid top on a cell row");
        assert_eq!(grid.w % CELL.0 as i32, 0);
        assert_eq!(grid.h % CELL.1 as i32, 0);
        assert!(
            grid.w * grid.h * 2 > w as i32 * h as i32,
            "{w}x{h}: the terminal should get more than half the screen, got {grid:?}"
        );
        let placed: Vec<_> = l.panels.iter().flatten().collect();
        assert!(placed.len() >= 4, "{w}x{h}: placed {}", placed.len());
        for (i, a) in placed.iter().enumerate() {
            assert!(inside(surface, a.rect));
            assert!(
                !a.rect.intersects(l.main),
                "{:?} overlaps the work area",
                a.kind
            );
            assert!(!a.rect.intersects(l.top) && !a.rect.intersects(l.status));
            for b in &placed[i + 1..] {
                assert!(
                    !a.rect.intersects(b.rect),
                    "{:?} overlaps {:?}",
                    a.kind,
                    b.kind
                );
            }
        }
        for region in 0..SHELL_REGION_COUNT {
            let r = shell::shell_region_rect(&l, region);
            assert!(
                r.is_empty() || inside(surface, r),
                "region {region} off surface"
            );
            assert!(
                !r.intersects(grid),
                "{w}x{h}: region {region} must never reach the terminal grid"
            );
        }
    }
}

#[test]
fn layout_follows_the_composition() {
    let (w, h) = (1280, 720);
    let default = layout(w, h);
    let order: Vec<_> = default.panels.iter().flatten().map(|p| p.kind).collect();
    assert_eq!(
        order,
        [
            ShellPanelKindV1::Frame,
            ShellPanelKindV1::Services,
            ShellPanelKindV1::Leases,
            ShellPanelKindV1::Windows
        ],
        "the default column at 1280x720; panels that do not fit are skipped"
    );

    let mut swapped = MEASURING;
    swapped.panels.swap(0, 1);
    assert!(swapped.is_valid());
    let l = layout_with(w, h, &swapped, true).unwrap();
    let frame = l.panel_rect(ShellPanelKindV1::Frame).unwrap();
    let services = l.panel_rect(ShellPanelKindV1::Services).unwrap();
    assert!(
        services.y < frame.y,
        "reordering the composition reorders the column"
    );

    let mut without_services = MEASURING;
    without_services.panels[1].enabled = false;
    let l = layout_with(w, h, &without_services, true).unwrap();
    assert!(l.panel_rect(ShellPanelKindV1::Services).is_none());
    assert!(
        l.panel_rect(ShellPanelKindV1::Counters).is_some(),
        "room freed by a disabled panel goes to the next one"
    );

    let mut left = MEASURING;
    left.side = ShellSideV1::Left;
    let l = layout_with(w, h, &left, true).unwrap();
    assert!(l.panel_rect(ShellPanelKindV1::Frame).unwrap().right() < l.main.x);

    let mut hidden = MEASURING;
    hidden.side = ShellSideV1::Hidden;
    let l = layout_with(w, h, &hidden, true).unwrap();
    assert!(l.panels.iter().all(Option::is_none));
    assert!(
        l.main.w > default.main.w,
        "a hidden column widens the work area"
    );

    let mut twice = MEASURING;
    twice.panels[1].kind = ShellPanelKindV1::Frame;
    assert!(!twice.is_valid());

    assert!(layout_with(w, h, &MEASURING, false).unwrap().term.is_none());
    assert!(layout_with(640, 360, &MEASURING, true).is_none());
}

#[test]
fn render_paints_the_whole_surface_and_shows_live_values() {
    let l = layout(1280, 720);
    let sentinel = 0x00AB_CDEFu32;
    let mut buf = vec![sentinel; 1280 * 720];
    shell::render_shell_base(&mut buf, &l);
    assert!(
        buf.iter().all(|px| *px != sentinel),
        "the base covers every pixel"
    );

    let live = render(&l, &sample_snapshot());
    let placeholder = render(&l, &ShellSnapshotV1::EMPTY);
    let differing = live
        .iter()
        .zip(&placeholder)
        .filter(|(a, b)| a != b)
        .count();
    assert!(
        differing >= 4_000,
        "live values must visibly change the shell, got {differing} pixels"
    );
    assert_eq!(
        grid_pixels(&live, &l),
        grid_pixels(&base(&l), &l),
        "value layers never draw into the terminal grid"
    );
}

/// Snapshot edits with the regions that must redraw for each.
fn edits() -> Vec<(&'static str, Vec<usize>, ShellSnapshotV1)> {
    use ShellPanelKindV1::*;
    let base = sample_snapshot();
    let last = SHELL_HISTORY_LEN - 1;
    let mut out = Vec::new();
    let mut push = |name, regions: Vec<usize>, edit: &dyn Fn(&mut ShellSnapshotV1)| {
        let mut s = base;
        edit(&mut s);
        out.push((name, regions, s));
    };
    push("wall_clock_s", vec![REGION_CLOCK], &|s| {
        s.wall_clock_s += 60
    });
    push("uptime_ms", vec![REGION_STATUS], &|s| s.uptime_ms += 1_000);
    push(
        "gate_open",
        vec![
            REGION_STATE,
            REGION_STATUS,
            panel_region(Services),
            panel_region(Start),
        ],
        &|s| s.gate_open = false,
    );
    push("orch_age_ms", vec![panel_region(Services)], &|s| {
        s.orch_age_ms = Some(4_000)
    });
    push("linux", vec![REGION_STATUS, panel_region(Services)], &|s| {
        s.linux = ShellLinuxV1::Unbound
    });
    push("net", vec![REGION_STATUS, panel_region(Services)], &|s| {
        s.net = ShellNetV1::NoCard
    });
    push("frame_us_hist", vec![panel_region(Frame)], &|s| {
        s.frame_us_hist[last] += 700
    });
    push("input_latency", vec![panel_region(Frame)], &|s| {
        s.input_latency.p95_us += 2_000
    });
    push("faults_per_s", vec![], &|s| s.faults_per_s[last] += 50);
    push("refresh_us", vec![panel_region(Frame)], &|s| {
        s.refresh_us += 900
    });
    push("lease_revoking", vec![panel_region(Leases)], &|s| {
        s.lease_revoking += 1
    });
    push("lease_known", vec![panel_region(Leases)], &|s| {
        s.lease_known = false
    });
    push("windows", vec![REGION_TABS, panel_region(Windows)], &|s| {
        s.windows[0].title = "renamed"
    });
    push("wayland_clients", vec![panel_region(Services)], &|s| {
        s.wayland_clients += 1
    });
    push("page_faults", vec![panel_region(Counters)], &|s| {
        s.page_faults += 1_000
    });
    push(
        "fps",
        vec![panel_region(Frame), panel_region(Services)],
        &|s| s.fps = 12,
    );
    push("event_count", vec![panel_region(Startup)], &|s| {
        s.event_count -= 1
    });
    push("notices", vec![REGION_STATUS], &|s| {
        s.notices = s.notices.pushed(shell::ShellNoticeV1::new(
            shell::ShellNoticeKindV1::Ok,
            "build finished",
            s.uptime_ms,
        ))
    });
    push("startup", vec![panel_region(Startup)], &|s| {
        s.startup.at_ms[6] += 40
    });
    push(
        "diagnostics silent",
        vec![
            REGION_STATE,
            REGION_STATUS,
            panel_region(Services),
            panel_region(Start),
        ],
        &|s| {
            s.diagnostics = ShellPulseV1::Heard(7_200);
        },
    );
    out
}

#[test]
fn a_changed_field_redraws_only_the_regions_that_read_it() {
    let base = sample_snapshot();
    let l = layout(1280, 720);
    assert_eq!(
        shell::shell_region_changes(&l, &base, &base),
        [false; SHELL_REGION_COUNT]
    );
    for (field, regions, edited) in edits() {
        let changed = shell::shell_region_changes(&l, &base, &edited);
        let flagged: Vec<usize> = (0..SHELL_REGION_COUNT).filter(|i| changed[*i]).collect();
        assert_eq!(flagged, regions, "{field}");
    }
    let mut dead = base;
    dead.live = false;
    assert_eq!(
        shell::shell_region_changes(&l, &base, &dead),
        [true; SHELL_REGION_COUNT]
    );
}

#[test]
fn a_missing_service_is_starting_during_boot_and_needs_attention_after() {
    let mut booting = sample_snapshot();
    booting.input_devices = 0;
    booting.uptime_ms = 3_000;
    let mut later = booting;
    later.uptime_ms = 30_000;
    let l = layout(1280, 720);
    let (a, b) = (render(&l, &booting), render(&l, &later));
    let differs_in = |region: usize| {
        let r = shell::shell_region_rect(&l, region);
        (r.y..r.bottom()).any(|y| {
            let row = (y * l.w) as usize;
            a[row + r.x as usize..row + r.right() as usize]
                != b[row + r.x as usize..row + r.right() as usize]
        })
    };
    assert!(differs_in(REGION_STATE), "the top bar tag changes class");
    assert!(differs_in(panel_region(ShellPanelKindV1::Services)));
    let changed = shell::shell_region_changes(&l, &booting, &later);
    assert!(changed[REGION_STATE] && changed[panel_region(ShellPanelKindV1::Services)]);
}

/// A restart in place keeps the clock running. What the shell says about this
/// boot, the uptime and whether a service may still be starting, begins anew.
#[test]
fn a_restart_begins_the_uptime_and_the_boot_grace_again() {
    let l = layout(1280, 720);
    let mut first = sample_snapshot();
    first.input_devices = 0;
    first.uptime_ms = 3_000;
    let mut restarted = first;
    restarted.uptime_ms = 903_000;
    restarted.boot_ms = 900_000;
    assert_eq!(render(&l, &first), render(&l, &restarted));
    let mut without = restarted;
    without.boot_ms = 0;
    let changed = shell::shell_region_changes(&l, &restarted, &without);
    assert!(changed[REGION_STATE] && changed[panel_region(ShellPanelKindV1::Services)]);
}

#[test]
fn the_display_fallback_uses_its_first_tick_even_on_an_early_restart() {
    use crate::startup_phase::first_display_tick;
    assert_eq!(first_display_tick(&[0; 4]), 0);
    assert_eq!(first_display_tick(&[0, 1_790, 1_400, 0]), 1_400);
    assert_eq!(first_display_tick(&[40_360, 0, 40_100, 55_000]), 40_100);
}

#[test]
fn an_orchestrator_that_does_not_run_is_starting_only_during_boot() {
    // The top bar tag of two snapshots is the same exactly when the state
    // region does not change between them (same class and same tag).
    let l = layout(1280, 720);
    let same_tag = |a: &ShellSnapshotV1, b: &ShellSnapshotV1| {
        !shell::shell_region_changes(&l, a, b)[REGION_STATE]
    };
    let ready = sample_snapshot();
    let orch = |label: &'static str, uptime_ms: u64| {
        let mut s = ready;
        s.orch_label = label;
        s.uptime_ms = uptime_ms;
        s
    };
    // The reference: one other service missing, during and after the boot.
    let no_input = |uptime_ms: u64| {
        let mut s = ready;
        s.input_devices = 0;
        s.uptime_ms = uptime_ms;
        s
    };
    let (booting, later) = (3_000, 82_000);
    assert!(
        same_tag(&orch("run", booting), &ready),
        "a running orchestrator is ready"
    );
    // Up and answering while its boot waits for storage, or for the answer
    // to its runtime report: the orchestrator itself is ready, during the
    // boot and after it; storage has its row.
    for label in ["waits for storage", "waiting"] {
        for uptime in [booting, later] {
            assert!(
                same_tag(&orch(label, uptime), &ready),
                "{label} at {uptime} ms"
            );
        }
    }
    for label in ["no answer", "cold", "identify", "mount", "recovery"] {
        assert!(
            same_tag(&orch(label, booting), &no_input(booting)),
            "{label}: starting during the boot"
        );
        assert!(!same_tag(&orch(label, booting), &ready), "{label}");
        assert!(
            same_tag(&orch(label, later), &no_input(later)),
            "{label}: needs attention after the boot"
        );
    }
    for label in ["refused", "degraded"] {
        assert!(
            same_tag(&orch(label, booting), &no_input(later)),
            "{label}: needs attention at once"
        );
    }
}

#[test]
fn region_refresh_matches_a_full_render_and_spares_the_terminal() {
    let largest_text = fonted(shell::ShellFontV1::Inter, 120);
    for l in [
        layout(1024, 768),
        layout(1920, 1080),
        layout_with(1280, 720, &largest_text, true).unwrap(),
    ] {
        let (w, h) = (l.w as usize, l.h as usize);
        let prev = sample_snapshot();
        let base = base(&l);
        let shown = render(&l, &prev);
        for (field, _, next) in edits() {
            // The scratch frame holds `prev`; the surface additionally holds
            // terminal text that exists nowhere else.
            let mut screen = shown.clone();
            write_terminal_text(&mut screen, &l);
            let terminal = grid_pixels(&screen, &l);
            let mut scratch = shown.clone();
            let changed = shell::shell_region_changes(&l, &prev, &next);
            let redrawn = shell::shell_redraw_regions(&mut scratch, &base, &l, &next, &changed);
            let (rects, count, dirty_px) =
                shell::shell_commit_regions(&mut screen, &scratch, &l, &changed);

            assert_eq!(grid_pixels(&screen, &l), terminal, "{field} at {w}x{h}");
            let mut expected = render(&l, &next);
            write_terminal_text(&mut expected, &l);
            assert!(
                screen == expected,
                "region refresh for {field} at {w}x{h} diverged from a full render"
            );
            let placed = (0..SHELL_REGION_COUNT)
                .filter(|i| changed[*i] && !shell::shell_region_rect(&l, *i).is_empty())
                .count();
            assert_eq!(redrawn, placed, "{field} at {w}x{h}");
            if placed > 0 {
                assert!(
                    count >= 1 && dirty_px > 0,
                    "{field} at {w}x{h} reported no damage"
                );
            }
            for r in &rects[..count] {
                assert!(!r.intersects(l.term.unwrap()));
            }
            assert!(
                dirty_px < (w * h) / 8,
                "{field} at {w}x{h} rewrote {dirty_px} px for a one-field change"
            );
        }
    }
}

#[test]
fn a_framed_terminal_pane_keeps_its_text_when_its_frame_is_drawn_again() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let pair = ShellPanesV1::pair(Pane::Terminal, window_pane(360), Side::Right);
    let l = layout(1280, 720)
        .with_chrome(sample_chrome())
        .with_panes(Some(pair));
    // Split, the terminal's pane is framed and the frame's region spans
    // the grid.
    let frame = shell::shell_region_rect(&l, REGION_TERMINAL);
    let grid = l.term.unwrap();
    assert!(inside(frame, grid) && frame != grid);
    let snap = sample_snapshot();
    let base = base(&l);
    let mut screen = render(&l, &snap);
    write_terminal_text(&mut screen, &l);
    let terminal = grid_pixels(&screen, &l);
    // After a full render every region is drawn again from the base, the
    // frame among them; the text is on the screen only.
    let mut scratch = base.clone();
    let all = [true; SHELL_REGION_COUNT];
    let _ = shell::shell_redraw_regions(&mut scratch, &base, &l, &snap, &all);
    let _ = shell::shell_commit_regions(&mut screen, &scratch, &l, &all);
    assert_eq!(grid_pixels(&screen, &l), terminal);
    // Around the grid the frame is what was drawn off screen.
    for y in frame.y..frame.bottom() {
        for x in frame.x..frame.right() {
            if !grid.contains(x, y) {
                let at = (y * l.w + x) as usize;
                assert_eq!(screen[at], scratch[at], "({x}, {y})");
            }
        }
    }
}

#[test]
fn only_the_visible_terminal_grid_can_claim_the_primary_pointer() {
    let l = layout(1280, 720);
    let grid = l.term.unwrap();
    let (x, y) = (grid.x, grid.y);
    let cols = grid.w as usize / CELL.0;
    assert_eq!(l.terminal_cell_at(x, y), Some((0, 0, cols)));
    assert_eq!(
        l.terminal_cell_at(grid.right() - 1, grid.bottom() - 1),
        Some((grid.h as usize / CELL.1 - 1, cols - 1, cols))
    );
    for point in [
        (x - 1, y),
        (x, y - 1),
        (grid.right(), y),
        (x, grid.bottom()),
    ] {
        assert_eq!(l.terminal_cell_at(point.0, point.1), None);
    }
    let px = grid.x + 3;
    let py = grid.bottom() - 3;
    for view in [
        ShellViewV1::System,
        ShellViewV1::Processes,
        ShellViewV1::Windows,
        ShellViewV1::Settings,
        ShellViewV1::Updates,
        ShellViewV1::Parts,
        ShellViewV1::Task,
        ShellViewV1::Tile,
    ] {
        let hidden = l.with_view(view);
        assert_eq!(hidden.terminal_cell_at(px, py), None);
        let mut stale = hidden;
        stale.term = Some(grid);
        assert_eq!(stale.terminal_cell_at(px, py), None);
    }
}

#[test]
fn restoring_the_base_never_writes_the_terminal_grid() {
    let l = layout(1280, 720);
    let base = base(&l);
    let mut screen = vec![0u32; 1280 * 720];
    write_terminal_text(&mut screen, &l);
    let terminal = grid_pixels(&screen, &l);
    shell::shell_copy_outside_terminal(&mut screen, &base, &l);
    assert_eq!(grid_pixels(&screen, &l), terminal);
    let mut expected = base.clone();
    write_terminal_text(&mut expected, &l);
    assert!(screen == expected);
}

fn config_text(cfg: &ShellConfigV1) -> String {
    let mut out = String::new();
    shell::write_shell_config(cfg, &mut out).unwrap();
    out
}

#[test]
fn a_composition_survives_its_text_form() {
    assert_eq!(
        config_text(&MEASURING),
        "side = right\nlight = dawn\nmotion = on\npanels = frame, services, leases, windows, counters\n"
    );
    let mut cfg = MEASURING;
    cfg.side = ShellSideV1::Left;
    cfg.light = ShellLightV1::Aurora;
    cfg.motion = false;
    cfg = cfg
        .with_panel_enabled(ShellPanelKindV1::Services, false)
        .with_panel_enabled(ShellPanelKindV1::Startup, true)
        .with_panel_moved(ShellPanelKindV1::Windows, -1);
    assert!(cfg.is_valid());
    let parsed = shell::parse_shell_config(&config_text(&cfg)).unwrap();
    // The text lists what is shown, in order; hidden panels are not in it.
    assert_eq!(config_text(&parsed), config_text(&cfg));
    assert_eq!(parsed.side, cfg.side);
    assert_eq!(parsed.light, cfg.light);
    assert_eq!(parsed.motion, cfg.motion);
    let shown = |c: &ShellConfigV1| -> Vec<ShellPanelKindV1> {
        c.panels
            .iter()
            .filter(|s| s.enabled)
            .map(|s| s.kind)
            .collect()
    };
    assert_eq!(shown(&parsed), shown(&cfg));
    assert!(parsed.is_valid());

    // Comments, blank lines and missing settings are fine.
    let partial = shell::parse_shell_config("# mine\n\nlight = ember  # warm\n").unwrap();
    assert_eq!(partial.light, ShellLightV1::Ember);
    assert_eq!(partial.side, ShellConfigV1::DEFAULT.side);
    assert_eq!(partial.panels, ShellConfigV1::DEFAULT.panels);
    // Moving past either end keeps the order.
    let top = MEASURING.with_panel_moved(ShellPanelKindV1::Frame, -1);
    assert_eq!(top, MEASURING);
    let last = MEASURING.with_panel_moved(ShellPanelKindV1::Counters, 1);
    assert_eq!(last, MEASURING);
    // A move passes the next panel that is shown, not a hidden one.
    let moved = MEASURING
        .with_panel_enabled(ShellPanelKindV1::Services, false)
        .with_panel_moved(ShellPanelKindV1::Leases, -1);
    assert_eq!(
        config_text(&moved),
        "side = right\nlight = dawn\nmotion = on\npanels = leases, frame, windows, counters\n"
    );
}

const CUSTOM_TEXT: &str = "side = right\nlight = dawn\nmotion = on\n\
custom.memory = Memory | Faults: page_faults | Caps: caps | Procs: processes | chart: doorbell_rate | tag: windows open\n\
panels = frame, memory, leases\n";

fn custom_config() -> ShellConfigV1 {
    shell::parse_shell_config(CUSTOM_TEXT).expect("custom composition")
}

fn shown_panels(cfg: &ShellConfigV1) -> Vec<&str> {
    cfg.panels
        .iter()
        .filter(|slot| slot.enabled)
        .map(|slot| cfg.panel_name(slot.kind))
        .collect()
}

#[test]
fn a_custom_panel_survives_its_text_form_and_takes_its_place() {
    let cfg = custom_config();
    assert!(cfg.is_valid());
    assert_eq!(config_text(&cfg), CUSTOM_TEXT);
    let memory = cfg.panel_by_name("memory").unwrap();
    assert_eq!(memory, ShellPanelKindV1::Custom(0));
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let frame = l.panel_rect(ShellPanelKindV1::Frame).unwrap();
    let card = l.panel_rect(memory).unwrap();
    let leases = l.panel_rect(ShellPanelKindV1::Leases).unwrap();
    assert!(frame.bottom() < card.y && card.bottom() < leases.y);
    assert_eq!(card.h, 36 + 50 + 58, "header, one row of values, a chart");
    assert_eq!(shell::shell_region_rect(&l, panel_region(memory)), card);

    // The definition may stand after the line that places it, and without a
    // `panels` line a defined panel follows the default ones.
    let late = "panels = net, frame\ncustom.net = Net | Clients: wayland_clients\n";
    assert_eq!(
        shown_panels(&shell::parse_shell_config(late).unwrap()),
        ["net", "frame"]
    );
    let appended =
        shell::parse_shell_config("custom.net = Net | Clients: wayland_clients\n").unwrap();
    assert_eq!(shown_panels(&appended), ["start-here", "windows", "net"]);

    // Eight values take two rows of four; a chart alone takes no row.
    let wide = shell::parse_shell_custom_panel(
        "wide",
        "Wide|A:fps|B:caps|C:running|D:windows|E:uptime|F:doorbells|G:frame_time|H:preempt_rate",
    )
    .unwrap();
    assert_eq!(wide.values().len(), 8);
    let with_wide = cfg.with_custom(wide).unwrap();
    let l2 = layout_with(1920, 1080, &with_wide, true).unwrap();
    assert_eq!(
        l2.panel_rect(with_wide.panel_by_name("wide").unwrap())
            .unwrap()
            .h,
        36 + 2 * 50
    );
    let chart_only = shell::parse_shell_custom_panel("pulse", "Pulse | chart: frame_time").unwrap();
    let with_chart = with_wide.with_custom(chart_only).unwrap();
    assert_eq!(
        layout_with(1920, 1080, &with_chart, true)
            .unwrap()
            .panel_rect(with_chart.panel_by_name("pulse").unwrap())
            .unwrap()
            .h,
        36 + 58
    );
    assert!(with_chart.is_valid());
    let again = shell::parse_shell_config(&config_text(&with_chart)).unwrap();
    assert_eq!(config_text(&again), config_text(&with_chart));
    assert_eq!(again.custom, with_chart.custom);

    // A new definition of an id replaces the panel where it stands; a
    // fourth panel has no slot; a built-in name is not an id.
    let renamed = shell::parse_shell_custom_panel("memory", "Mem | Caps: caps").unwrap();
    let replaced = with_chart.with_custom(renamed).unwrap();
    assert_eq!(shown_panels(&replaced), shown_panels(&with_chart));
    assert_eq!(
        replaced
            .custom_panel(ShellPanelKindV1::Custom(0))
            .unwrap()
            .title
            .as_str(),
        "Mem"
    );
    let fourth = shell::parse_shell_custom_panel("more", "More | Caps: caps").unwrap();
    assert!(with_chart.with_custom(fourth).is_none());
    assert!(shell::parse_shell_custom_panel("frame", "Mine | Caps: caps").is_ok());
    let stolen = shell::parse_shell_custom_panel("frame", "Mine | Caps: caps").unwrap();
    assert!(cfg.with_custom(stolen).is_none());

    // Removing a panel frees its slot and takes it off the column.
    let removed = with_chart.without_custom("wide").unwrap();
    assert!(removed.is_valid());
    assert_eq!(
        shown_panels(&removed),
        ["frame", "memory", "leases", "pulse"]
    );
    assert!(removed.panel_by_name("wide").is_none());
    assert!(removed.without_custom("wide").is_none());
    assert!(removed.with_custom(fourth).is_some());
    // A free slot cannot be shown.
    let ghost = MEASURING.with_panel_enabled(ShellPanelKindV1::Custom(1), true);
    assert!(!ghost.is_valid());
}

#[test]
fn a_custom_panel_text_that_cannot_be_read_is_refused_whole() {
    let nine = "custom.m = M|A:fps|B:fps|C:fps|D:fps|E:fps|F:fps|G:fps|H:fps|I:fps\n";
    for (text, line) in [
        ("custom.Memory = Memory | Faults: page_faults\n", 1),
        ("custom.frame = Mine | Faults: page_faults\n", 1),
        ("custom.m = Memory\n", 1),
        ("custom.m = | Faults: page_faults\n", 1),
        ("custom.m = Memory | Faults: bogus\n", 1),
        ("custom.m = Memory | Faults page_faults\n", 1),
        ("custom.m = Memory | chart: page_faults\n", 1),
        ("custom.m = Memory | chart: fps | chart: fps\n", 1),
        ("custom.m = Memory | Caps: caps | tag: fps | tag: fps\n", 1),
        ("custom.m = Memory | A label far too long: caps\n", 1),
        (nine, 1),
        (
            "light = off\ncustom.a = A | X: fps\ncustom.a = B | X: fps\n",
            3,
        ),
        (
            "custom.a = A|X:fps\ncustom.b = B|X:fps\ncustom.c = C|X:fps\ncustom.d = D|X:fps\n",
            4,
        ),
        ("panels = frame, memory\n", 1),
    ] {
        let error = shell::parse_shell_config(text).unwrap_err();
        assert_eq!(error.line, line, "{text:?}: {}", error.reason);
    }
}

#[test]
fn a_custom_panel_shows_the_outputs_of_its_program() {
    use shell::{ShellProgramStateV1 as State, ShellProgramV1, ShellValueSourceV1 as Source};
    let text = "side = right\nlight = dawn\nmotion = on\n\
custom.load = Load | program: ratio.hex | Faults/proc: out0 | Running %: out1 | tag: out1 % running\n\
panels = frame, load\n";
    let cfg = shell::parse_shell_config(text).unwrap();
    assert!(cfg.is_valid());
    assert_eq!(config_text(&cfg), text);
    let load = cfg.panel_by_name("load").unwrap();
    let panel = cfg.custom_panel(load).unwrap();
    assert_eq!(panel.program.as_str(), "ratio.hex");
    assert_eq!(
        panel.wanted_outputs(),
        [true, true, false, false, false, false, false, false]
    );
    let region = panel_region(load);
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let base_pixels = base(&l);

    // Until the program has run, its values read "--".
    let waiting = sample_snapshot();
    let with = |state: State, values: [i64; 8]| {
        let mut s = waiting;
        s.programs[0] = ShellProgramV1 { state, values };
        s
    };
    let ok = with(State::Ok, [1_310, 14, 0, 0, 0, 0, 0, 0]);
    let next = with(State::Ok, [1_410, 14, 0, 0, 0, 0, 0, 0]);
    let negative = with(State::Ok, [-48_200, 14, 0, 0, 0, 0, 0, 0]);
    for (what, a, b) in [
        ("first outputs", &waiting, &ok),
        ("an output changed", &ok, &next),
        ("a negative output", &ok, &negative),
    ] {
        let changed = shell::shell_region_changes(&l, a, b);
        assert!(changed[region], "{what}");
        let mut frame = render(&l, a);
        let _ = shell::shell_redraw_regions(&mut frame, &base_pixels, &l, b, &changed);
        assert!(frame == render(&l, b), "{what}");
        assert!(
            motion_frame(&l, &base_pixels, a, b, 1000) == render(&l, b),
            "{what}"
        );
    }
    // An output the panel does not show, and another panel's program, change
    // nothing here.
    let unused = with(State::Ok, [1_310, 14, 99, 0, 0, 0, 0, 0]);
    assert!(!shell::shell_region_changes(&l, &ok, &unused)[region]);
    let mut other = ok;
    other.programs[1] = ShellProgramV1 {
        state: State::Failed,
        values: [7; 8],
    };
    assert!(!shell::shell_region_changes(&l, &ok, &other)[region]);

    // A program that is not running says why, each state in its own words.
    let mut frames = vec![render(&l, &ok)];
    for state in [
        State::Missing,
        State::Refused,
        State::Failed,
        State::Unavailable,
    ] {
        let stopped = with(state, [1_310, 14, 0, 0, 0, 0, 0, 0]);
        assert!(shell::shell_region_changes(&l, &ok, &stopped)[region]);
        let frame = render(&l, &stopped);
        assert!(
            frames.iter().all(|seen| *seen != frame),
            "{state:?} must be told apart"
        );
        frames.push(frame);
    }

    // What a program reads: plain numbers, by ids that keep their meaning.
    assert_eq!(Source::ALL[5], Source::PageFaults);
    assert_eq!(Source::ALL[6], Source::Processes);
    assert_eq!(Source::ALL[7], Source::Running);
    assert_eq!(Source::PageFaults.raw(&waiting), 18_340);
    assert_eq!(Source::Uptime.raw(&waiting), 754_000);
    assert_eq!(Source::FrameTime.raw(&waiting), 3_800);
    assert_eq!(
        Source::DoorbellRate.raw(&waiting),
        i64::from(waiting.doorbells_per_s[SHELL_HISTORY_LEN - 1])
    );
    // What nothing measures keeps its id and reads nothing.
    assert_eq!(Source::ALL[17], Source::SchedulerRate);
    assert_eq!(Source::ALL[18], Source::PreemptRate);
    for nothing in [Source::Running, Source::SchedulerRate, Source::PreemptRate] {
        assert_eq!(nothing.raw(&waiting), 0);
    }
    assert_eq!(Source::Program(0).raw(&ok), 0);

    // A definition that cannot work is refused.
    for bad in [
        "Load | Faults/proc: out0",
        "Load | program: a.hex | program: b.hex | X: out0",
        "Load | program: ../secret | X: out0",
        "Load | program: | X: out0",
        "Load | program: a.hex | X: out8",
    ] {
        assert!(
            shell::parse_shell_custom_panel("load", bad).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_program_file_is_a_module_or_its_hex_text() {
    let hex = "0061736d0100000001060160017f017e020f01057368656c6c0576616c7565000003020100070f010b70616e656c5f76616c756500010a42014001017e200045047e41051000410610002201420120014200551b7f052000410146047e4107100042e4007e410610002201420120014200551b7f0542000b0b0b";
    let module = shell::shell_program_module(hex.as_bytes()).expect("hex text");
    assert_eq!(module.len(), hex.len() / 2);
    assert!(module.starts_with(b"\0asm"));
    // The binary itself, and hex broken over lines, give the same module.
    assert_eq!(shell::shell_program_module(&module).as_ref(), Some(&module));
    let (head, tail) = hex.split_at(40);
    let wrapped = format!("{head}\n  {tail}\n");
    assert_eq!(
        shell::shell_program_module(wrapped.as_bytes()).as_ref(),
        Some(&module)
    );
    for bad in [
        "", "0061736",  // half a byte
        "0061736g", // not a hex digit
        "6d736100", // hex, but not a module
        "hello",
    ] {
        assert!(
            shell::shell_program_module(bad.as_bytes()).is_none(),
            "{bad:?}"
        );
    }
}

#[test]
fn panels_without_room_are_named() {
    let cfg = MEASURING;
    let small = layout(1280, 720);
    assert_eq!(
        shell::shell_unplaced_panels(&small, &cfg).collect::<Vec<_>>(),
        ["counters"]
    );
    let large = layout(1920, 1080);
    assert_eq!(shell::shell_unplaced_panels(&large, &cfg).count(), 0);
    let custom = custom_config()
        .with_panel_enabled(ShellPanelKindV1::Services, true)
        .with_panel_enabled(ShellPanelKindV1::Windows, true);
    let l = layout_with(1024, 768, &custom, true).unwrap();
    let unplaced: Vec<_> = shell::shell_unplaced_panels(&l, &custom).collect();
    assert!(!unplaced.is_empty());
    for name in unplaced {
        assert!(l.panel_rect(custom.panel_by_name(name).unwrap()).is_none());
    }
}

#[test]
fn a_change_names_only_the_panels_it_left_without_room() {
    let newly = |before: &ShellConfigV1, after: &ShellConfigV1| -> Vec<String> {
        shell::shell_newly_unplaced_panels((1280, 720), true, CELL, before, after)
            .map(str::to_owned)
            .collect()
    };
    let cfg = MEASURING;
    // The default never fits its counters at this size: a change of the
    // light does not say so again and again.
    let lit = cfg.with_light(ShellLightV1::Aurora);
    assert!(newly(&cfg, &lit).is_empty());
    // Turning a panel on that has no room says so.
    let startup = cfg.with_panel_enabled(ShellPanelKindV1::Startup, true);
    assert_eq!(newly(&cfg, &startup), ["startup"]);
    // So does turning one on again that had none before it was off.
    let off = cfg.with_panel_enabled(ShellPanelKindV1::Counters, false);
    assert!(newly(&cfg, &off).is_empty());
    assert_eq!(newly(&off, &cfg), ["counters"]);
    // A panel that loses its place to another one is named.
    let services_off = cfg.with_panel_enabled(ShellPanelKindV1::Services, false);
    assert!(newly(&cfg, &services_off).is_empty());
    assert_eq!(newly(&services_off, &cfg), ["counters"]);
}

#[test]
fn a_composition_text_that_cannot_be_read_is_refused_whole() {
    for (text, line) in [
        ("side = up\n", 1),
        ("light = dawn\nmotion = maybe\n", 2),
        ("panels = frame, clock\n", 1),
        ("panels = frame, frame\n", 1),
        ("colour = red\n", 1),
        ("side right\n", 1),
    ] {
        let error = shell::parse_shell_config(text).unwrap_err();
        assert_eq!(error.line, line, "{text:?}: {}", error.reason);
    }
    let mut twice = MEASURING;
    twice.panels[1].kind = ShellPanelKindV1::Frame;
    let _alone = IN_EFFECT.lock().unwrap();
    let before = shell::shell_config();
    assert!(
        !shell::set_shell_config(twice),
        "an invalid composition changes nothing"
    );
    assert_eq!(shell::shell_config(), before);
}

#[test]
fn moving_the_grid_carries_the_terminal_text_along() {
    let (w, h) = (1280usize, 720usize);
    let right = layout(w, h);
    let mut cfg = MEASURING;
    cfg.side = ShellSideV1::Left;
    let left = layout_with(w, h, &cfg, true).unwrap();
    cfg.side = ShellSideV1::Hidden;
    let wide = layout_with(w, h, &cfg, true).unwrap();
    let (from, to, bigger) = (right.term.unwrap(), left.term.unwrap(), wide.term.unwrap());
    assert!(from != to && from.w == to.w && bigger.w > from.w);

    let mut screen = render(&right, &sample_snapshot());
    write_terminal_text(&mut screen, &right);
    let text = grid_pixels(&screen, &right);
    assert!(shell::shell_move_terminal_grid(
        &mut screen,
        w,
        h,
        from,
        to,
        ShellThemeV1::MIDNIGHT.tile
    ));
    assert_eq!(
        grid_pixels(&screen, &left),
        text,
        "same size: the text arrives whole"
    );

    // Into a wider grid the text keeps its place at the top left and the
    // new columns are empty.
    assert!(shell::shell_move_terminal_grid(
        &mut screen,
        w,
        h,
        to,
        bigger,
        ShellThemeV1::MIDNIGHT.tile
    ));
    let empty = 0xFF00_0000
        | u32::from(ShellThemeV1::MIDNIGHT.tile[0]) << 16
        | u32::from(ShellThemeV1::MIDNIGHT.tile[1]) << 8
        | u32::from(ShellThemeV1::MIDNIGHT.tile[2]);
    for row in 0..bigger.h as usize {
        let at = (bigger.y as usize + row) * w + bigger.x as usize;
        let line = &screen[at..at + bigger.w as usize];
        assert_eq!(
            line[..from.w as usize],
            text[row * from.w as usize..(row + 1) * from.w as usize]
        );
        assert!(line[from.w as usize..].iter().all(|px| *px == empty));
    }
    // A grid that does not lie on the surface moves nothing.
    let before = screen.clone();
    let off_surface = ShellRect {
        x: 1200,
        y: 64,
        w: 200,
        h: 64,
    };
    assert!(!shell::shell_move_terminal_grid(
        &mut screen,
        w,
        h,
        bigger,
        off_surface,
        [0; 3]
    ));
    assert!(screen == before);
}

/// One frame of the change from `prev` to `next`, on a frame showing `prev`.
fn motion_frame(
    l: &ShellLayoutV1,
    base: &[u32],
    prev: &ShellSnapshotV1,
    next: &ShellSnapshotV1,
    permille: u32,
) -> Vec<u32> {
    let mut frame = render(l, prev);
    let changed = shell::shell_region_changes(l, prev, next);
    let _ = shell::shell_redraw_regions_in_motion(
        &mut frame,
        base,
        l,
        Some(prev),
        next,
        &changed,
        permille,
    );
    frame
}

#[test]
fn a_motion_ends_exactly_at_the_new_state() {
    let l = layout(1280, 720);
    let base = base(&l);
    let prev = sample_snapshot();
    for (field, _, next) in edits() {
        assert!(
            motion_frame(&l, &base, &prev, &next, 1000) == render(&l, &next),
            "{field}: the last frame of a motion must be the plain render"
        );
    }
}

#[test]
fn changed_values_move_through_frames_between_the_two_states() {
    let l = layout(1280, 720);
    let base = base(&l);
    let prev = sample_snapshot();
    // One second later: every history moved on by one sample.
    let mut next = prev;
    next.frame_us = 4_600;
    for series in [
        &mut next.faults_per_s,
        &mut next.frame_us_hist,
        &mut next.doorbells_per_s,
    ] {
        series.copy_within(1.., 0);
        series[SHELL_HISTORY_LEN - 1] = series[SHELL_HISTORY_LEN - 2] + 7;
    }
    let (start, end) = (render(&l, &prev), render(&l, &next));
    let frames: Vec<Vec<u32>> = [0, 250, 500, 750, 1000]
        .iter()
        .map(|permille| motion_frame(&l, &base, &prev, &next, *permille))
        .collect();
    assert!(frames[4] == end);
    for pair in frames.windows(2) {
        assert!(
            pair[0] != pair[1],
            "every step of the motion draws a new frame"
        );
    }
    // The first frame is the old state: nothing jumps when a motion starts.
    // (The curve is computed along a shifted axis, which rounds a couple of
    // edge pixels differently by a few levels out of 255.)
    let worst = frames[0]
        .iter()
        .zip(&start)
        .flat_map(|(a, b)| {
            (0..3).map(move |c| ((a >> (c * 8)) & 0xFF).abs_diff((b >> (c * 8)) & 0xFF))
        })
        .max()
        .unwrap();
    if worst > 8 {
        for region in 0..SHELL_REGION_COUNT {
            let r = shell::shell_region_rect(&l, region);
            let mut n = 0;
            let mut first = None;
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    let i = (y * l.w + x) as usize;
                    if frames[0][i] != start[i] {
                        n += 1;
                        first.get_or_insert((x - r.x, y - r.y));
                    }
                }
            }
            println!("region {region}: {n} differing pixels, first at {first:?}");
        }
    }
    assert!(
        worst <= 8,
        "first motion frame differs from the old state by {worst}"
    );
    // Only animating regions are in motion; everything else is final at once.
    let moving: Vec<ShellRect> = (0..SHELL_REGION_COUNT)
        .filter(|region| shell::shell_region_animates(*region))
        .map(|region| shell::shell_region_rect(&l, region))
        .collect();
    for y in 0..l.h {
        for x in 0..l.w {
            let inside = moving
                .iter()
                .any(|r| x >= r.x && x < r.right() && y >= r.y && y < r.bottom());
            let i = (y * l.w + x) as usize;
            if !inside {
                assert_eq!(
                    frames[2][i], end[i],
                    "pixel ({x},{y}) outside a moving region"
                );
            }
        }
    }
}

#[test]
fn the_storage_row_says_what_storageos_answered_about_the_desktop_disk() {
    use shell::{ShellDiskV1 as Disk, shell_storage_label as label};
    // With the named-file channel the row follows StorageOS's answers,
    // whatever the legacy root file system bootstrap reached meanwhile.
    for legacy in ["no_device", "wait_ns", "ready"] {
        assert_eq!(label(Disk::Present, legacy), "mounted");
        assert_eq!(label(Disk::Absent, legacy), "no disk");
        assert_eq!(label(Disk::Full, legacy), "full");
        assert_eq!(label(Disk::Failed, legacy), "error");
        assert_eq!(label(Disk::Attached, legacy), "waiting");
        assert_eq!(label(Disk::Unattached, legacy), "starting");
    }
    // A boot without the channel keeps the legacy bootstrap as its storage.
    assert_eq!(label(Disk::NoChannel, "no_device"), "no disk");
    assert_eq!(label(Disk::NoChannel, "ready"), "mounted");
    assert_eq!(label(Disk::NoChannel, "wait_ns"), "wait_ns");

    let l = layout(1280, 720);
    let same_tag = |a: &ShellSnapshotV1, b: &ShellSnapshotV1| {
        !shell::shell_region_changes(&l, a, b)[REGION_STATE]
    };
    let same_services = |a: &ShellSnapshotV1, b: &ShellSnapshotV1| {
        !shell::shell_region_changes(&l, a, b)[panel_region(ShellPanelKindV1::Services)]
    };
    let ready = sample_snapshot();
    let with = |disk: Disk, uptime_ms: u64| {
        let mut s = ready;
        s.storage_label = label(disk, "no_device");
        s.uptime_ms = uptime_ms;
        s
    };
    let no_input = |uptime_ms: u64| {
        let mut s = ready;
        s.input_devices = 0;
        s.uptime_ms = uptime_ms;
        s
    };
    let (booting, later) = (3_000, 82_000);
    // A disk, and a run without one, are no alarm during the boot or after.
    for disk in [Disk::Present, Disk::Absent] {
        for uptime in [booting, later] {
            assert!(same_tag(&with(disk, uptime), &ready), "{disk:?} {uptime}");
        }
    }
    assert!(!same_services(
        &with(Disk::Present, later),
        &with(Disk::Absent, later)
    ));
    // A full or failed disk needs attention at once.
    for disk in [Disk::Full, Disk::Failed] {
        assert!(
            same_tag(&with(disk, booting), &no_input(later)),
            "{disk:?}: attention"
        );
    }
    // On its way it is starting during the boot.
    for disk in [Disk::Unattached, Disk::Attached] {
        assert!(
            same_tag(&with(disk, booting), &no_input(booting)),
            "{disk:?}: starting"
        );
    }
    // After the boot a channel StorageOS never attached needs attention, and
    // the row says so; an attached one still waiting for its first answer
    // is idle.
    assert!(same_tag(&with(Disk::Unattached, later), &no_input(later)));
    assert!(!same_services(
        &with(Disk::Unattached, later),
        &with(Disk::Failed, later)
    ));
    assert!(same_tag(&with(Disk::Attached, later), &ready));
}

#[test]
fn boot_frame_repaints_only_its_band() {
    let (w, h) = (1280usize, 720usize);
    let band = shell::shell_boot_band(w, h);
    let early = render_boot(w, h, &boot_frame(1_700, 2));
    let late_frame = boot_frame(2_150, 5);
    let late = render_boot(w, h, &late_frame);
    // A later frame drawn over an earlier one, band only, is the later frame.
    let mut stepped = early.clone();
    shell::render_shell_boot_frame(&mut stepped, w, h, &late_frame, false);
    assert!(stepped == late);
    for y in 0..h as i32 {
        if y >= band.y && y < band.bottom() {
            continue;
        }
        let row = y as usize * w;
        assert!(
            early[row..row + w] == late[row..row + w],
            "row {y} outside the band changed"
        );
    }
    assert!(early != late);
}

// ---- the terminal's card ---------------------------------------------------------

#[test]
fn terminal_cells_are_set_in_the_monospace_face_inside_their_cell() {
    use crate::ui::text::vector::draw_terminal_cell;
    let (w, h) = CELL;
    let stride = w * 3;
    const AROUND: u32 = 0xff12_3456;
    for ch in ['M', 'g', 'j', '|', '_', 'W', '@', '{', '\u{2502}'] {
        let mut buf = vec![AROUND; stride * h];
        assert!(draw_terminal_cell(
            &mut buf,
            stride,
            (w, 0),
            (w, h),
            [255; 3],
            [0; 3],
            ch
        ));
        for y in 0..h {
            for x in (0..w).chain(2 * w..3 * w) {
                assert_eq!(buf[y * stride + x], AROUND, "{ch:?} reached ({x}, {y})");
            }
        }
        let inked = (0..h)
            .flat_map(|y| (w..2 * w).map(move |x| (x, y)))
            .filter(|(x, y)| buf[y * stride + x] & 0xff != 0)
            .count();
        assert!(inked > 0, "{ch:?} has ink");
    }
    // A capital is as tall as one of the UI's 13 px text: 9 or 10 rows.
    let mut buf = vec![0u32; w * h];
    draw_terminal_cell(&mut buf, w, (0, 0), (w, h), [255; 3], [0; 3], 'H');
    let rows = (0..h)
        .filter(|y| buf[y * w..][..w].iter().any(|p| p & 0xff > 127))
        .count();
    assert!((9..=10).contains(&rows), "{rows} rows");
    // What the face does not have is left to the bitmap face, untouched.
    let mut buf = vec![AROUND; w * h];
    assert!(!draw_terminal_cell(
        &mut buf,
        w,
        (0, 0),
        (w, h),
        [255; 3],
        [0; 3],
        '漢'
    ));
    assert!(buf.iter().all(|p| *p == AROUND));
    // A cell that does not fit draws nothing and asks for nothing else.
    let mut buf = vec![AROUND; w * h];
    assert!(draw_terminal_cell(
        &mut buf,
        w,
        (1, 0),
        (w, h),
        [255; 3],
        [0; 3],
        'M'
    ));
    assert!(buf.iter().all(|p| *p == AROUND));
}

#[test]
fn the_terminals_scrollbar_stands_beside_its_text_while_lines_are_kept() {
    let l = layout(1280, 720);
    let grid = l.term.expect("terminal grid");
    let track = l.term_scroll();
    // In the margin right of the text, as tall as the text, inside the card.
    assert_eq!((track.x, track.y, track.h), (grid.right(), grid.y, grid.h));
    assert!(track.w >= 6 && track.right() < l.main.right());
    assert!(!track.intersects(grid));
    assert_eq!(shell::shell_region_rect(&l, REGION_SCROLL), track);
    // Other views have no terminal and no scrollbar.
    let (windows, _) = viewing(l, ShellViewV1::Windows);
    assert_eq!(windows.term_scroll(), ShellRect::EMPTY);

    // Nothing kept: nothing drawn, nothing to press.
    let none = sample_snapshot();
    let bare = render(&l, &none);
    let column = |buf: &[u32]| -> Vec<u32> {
        (track.y..track.bottom())
            .flat_map(|y| (track.x..track.right()).map(move |x| (x, y)))
            .map(|(x, y)| buf[(y * l.w + x) as usize])
            .collect()
    };
    let card = l.theme.card;
    let ground = u32::from_be_bytes([0, card[0], card[1], card[2]]);
    assert!(column(&bare).iter().all(|p| p & 0x00ff_ffff == ground));
    let mid = (track.x + track.w / 2, track.y + track.h / 2);
    assert_eq!(shell::shell_hit(&l, &none, mid.0, mid.1), ShellHitV1::None);

    // Lines kept: the column shows, and moves when the view does.
    let mut at_end = none;
    at_end.term_lines = ShellTermLinesV1::new(90, 0);
    let mut scrolled = at_end;
    scrolled.term_lines.back = 60;
    let (end_px, back_px) = (column(&render(&l, &at_end)), column(&render(&l, &scrolled)));
    assert!(end_px.iter().any(|p| p & 0x00ff_ffff != ground));
    assert_ne!(end_px, back_px);
    assert!(shell::shell_region_changes(&l, &at_end, &scrolled)[REGION_SCROLL]);
    // Only the scrollbar is drawn again for that.
    let changed = shell::shell_region_changes(&l, &at_end, &scrolled);
    assert_eq!(
        (0..SHELL_REGION_COUNT)
            .filter(|r| changed[*r])
            .collect::<Vec<_>>(),
        vec![REGION_SCROLL]
    );
    // The lit dots stand beside the lines in view: low at the end, higher
    // when scrolled back.
    let lit_center = |px: &[u32]| {
        let w = track.w as usize;
        let rows: Vec<usize> = (0..track.h as usize)
            .filter(|row| px[row * w..][..w].iter().any(|p| (p >> 8 & 0xff) > 0x60))
            .collect();
        rows.iter().sum::<usize>() / rows.len().max(1)
    };
    assert!(lit_center(&back_px) < lit_center(&end_px));

    // Pressed, it answers for the height; held, it follows the pointer
    // anywhere, centering the lines in view on it.
    assert_eq!(
        shell::shell_hit(&l, &at_end, mid.0, mid.1),
        ShellHitV1::Scroll
    );
    let mut held = at_end;
    held.ui.pressed = ShellHitV1::Scroll;
    let rows = l.term_rows();
    assert_eq!(
        shell::shell_hit(&l, &held, 10, track.y),
        ShellHitV1::ScrollTo(90)
    );
    assert_eq!(
        shell::shell_hit(&l, &held, 10, track.bottom() + 40),
        ShellHitV1::ScrollTo(0)
    );
    let total = 90 + rows;
    let middle = shell::scroll_back_at(&l, held.term_lines, track.y + track.h / 2);
    assert_eq!(i32::from(middle), 90 - (total / 2 - rows / 2));
    // While held the bar shows where it is held, before the terminal moves.
    let mut there = held;
    there.ui.hover = ShellHitV1::ScrollTo(60);
    assert_eq!(
        column(&render(&l, &there))[..],
        {
            let mut moved = scrolled;
            moved.ui = there.ui;
            column(&render(&l, &moved))
        }[..]
    );
    // Letting go changes nothing else.
    let out = shell::shell_release(MEASURING, there.ui, ShellHitV1::ScrollTo(60));
    assert_eq!(out.ui.pressed, ShellHitV1::None);
    assert_eq!(out.ui.panes, there.ui.panes);
}

/// Writes PPM previews for design review:
/// `KAGIROI_SHELL_PREVIEW_OUT=<prefix> cargo test ... --test dawn_zero_contract_tests -- --ignored shell_preview_dump`
/// produces `<prefix>_1280x720.ppm` and so on, plus variants.
#[test]
#[ignore = "writes preview images for review; set KAGIROI_SHELL_PREVIEW_OUT"]
fn shell_preview_dump() {
    let Ok(prefix) = std::env::var("KAGIROI_SHELL_PREVIEW_OUT") else {
        return;
    };
    let write = |name: &str, l: &ShellLayoutV1, snap: &ShellSnapshotV1| {
        let buf = render(l, snap);
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    let snap = sample_snapshot();
    for (w, h) in SIZES {
        write(&format!("{w}x{h}"), &layout(w, h), &snap);
    }
    let l = layout(1280, 720);
    write("first_frame", &l, &ShellSnapshotV1::EMPTY);
    let mut stale = snap;
    stale.diagnostics = ShellPulseV1::Heard(7_200);
    stale.gpu_active = false;
    write("attention", &l, &stale);
    let mut left = MEASURING;
    left.side = ShellSideV1::Left;
    left.panels[1].enabled = false;
    left = left.with_panel_enabled(ShellPanelKindV1::Startup, true);
    write("left", &layout_with(1280, 720, &left, true).unwrap(), &snap);
    for font in shell::ShellFontV1::ALL {
        write(
            &format!("font_{}", font.name()),
            &layout_with(1280, 720, &fonted(font, 100), true).unwrap(),
            &snap,
        );
    }
    write(
        "font_inter_120",
        &layout_with(1280, 720, &fonted(shell::ShellFontV1::Inter, 120), true).unwrap(),
        &snap,
    );
    for preset in ShellThemePresetV1::ALL {
        write(
            &format!("theme_{}", preset.name()),
            &layout_with(1280, 720, &themed(preset), true).unwrap(),
            &colorful_snapshot(),
        );
    }
    let mut editing = snap;
    editing.ui = ShellUiV1 {
        hover: ShellHitV1::Hide(ShellPanelKindV1::Services),
        pressed: ShellHitV1::None,
        edit: true,
        ..ShellUiV1::REST
    };
    let mut hidden = MEASURING;
    hidden.panels[2].enabled = false;
    write(
        "editing",
        &layout_with(1280, 720, &hidden, true).unwrap(),
        &editing,
    );
    let mut carrying = snap;
    carrying.ui = ShellUiV1 {
        hover: ShellHitV1::Card(ShellPanelKindV1::Services),
        pressed: ShellHitV1::Header(ShellPanelKindV1::Frame),
        edit: false,
        ..ShellUiV1::REST
    };
    write("carrying", &l, &carrying);
    let mut pointing = snap;
    pointing.ui.hover = ShellHitV1::Tool(ShellToolV1::Light);
    write("tool_hover", &l, &pointing);
    for view in [
        ShellViewV1::System,
        ShellViewV1::Windows,
        ShellViewV1::Processes,
    ] {
        let (view_layout, mut view_snap) = viewing(l, view);
        view_snap.window_count = 3;
        for (at, window) in view_snap.windows.iter_mut().take(3).enumerate() {
            *window = ShellWindowV1 {
                id: 20 + at as u16,
                title: ["editor", "browser", "hello_world"][at],
                focused: at == 1,
                visible: true,
                external: true,
                tiled: false,
            };
        }
        write(&format!("view_{}", view.name()), &view_layout, &view_snap);
    }
    let write_palette = |name: &str, cfg: ShellConfigV1, query: &str| {
        let l = layout_with(1280, 720, &cfg, true).unwrap();
        let mut s = snap;
        s.ui =
            shell::shell_palette_key(cfg, typed(cfg, palette_open(cfg, false), query), Key::Down)
                .ui;
        let buf = render_with_palette(&l, &s);
        let mut out = format!("P6\n{} {}\n255\n", l.w, l.h).into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    };
    write_palette("palette", MEASURING, "");
    write_palette("palette_typed", MEASURING, "pan");
    write_palette("palette_paper", themed(ShellThemePresetV1::Paper), "the");
    let custom = custom_config();
    write(
        "custom",
        &layout_with(1280, 720, &custom, true).unwrap(),
        &snap,
    );

    for (name, frame) in [
        ("boot_0_first_paint", boot_frame(1_670, 2)),
        ("boot_1_shell", boot_frame(2_060, 3)),
        ("boot_2_gpu", boot_frame(2_170, 5)),
        ("boot_3_ready", boot_frame(2_420, 7)),
    ] {
        let buf = render_boot(1280, 720, &frame);
        let mut out = format!("P6\n1280 720\n255\n").into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8]);
        }
        std::fs::write(format!("{prefix}_{name}.ppm"), out).expect("write preview");
    }
}

#[test]
fn drag_moves_one_enabled_panel_past_its_drop_target() {
    use shell::ShellPanelKindV1 as P;
    let cfg = MEASURING;
    let result = cfg.with_panel_dropped(P::Frame, P::Services);
    assert_eq!(result, cfg.with_panel_moved(P::Frame, 1));
    assert_eq!(result.with_panel_dropped(P::Frame, P::Frame), result);
}

// ---- pointer ------------------------------------------------------------------

/// The distinct parts the pointer finds along one row of the surface, left
/// to right, with the first x of each.
fn parts_along(l: &ShellLayoutV1, edit: bool, y: i32) -> Vec<(ShellHitV1, i32)> {
    let mut out: Vec<(ShellHitV1, i32)> = Vec::new();
    for x in 0..l.w {
        let hit = hit_at(l, edit, x, y);
        if hit != ShellHitV1::None && out.last().map(|(last, _)| *last) != Some(hit) {
            out.push((hit, x));
        }
    }
    out
}

fn ui(hover: ShellHitV1, pressed: ShellHitV1, edit: bool) -> ShellUiV1 {
    ShellUiV1 {
        hover,
        pressed,
        edit,
        ..ShellUiV1::REST
    }
}

/// The part at a point when the surface shows the sample snapshot in the
/// pointer state `state`.
fn hit_ui(l: &ShellLayoutV1, state: &ShellUiV1, x: i32, y: i32) -> ShellHitV1 {
    let mut snap = sample_snapshot();
    snap.ui = *state;
    shell::shell_hit(l, &snap, x, y)
}

/// The part at a point with nothing open, editing or not.
fn hit_at(l: &ShellLayoutV1, edit: bool, x: i32, y: i32) -> ShellHitV1 {
    hit_ui(l, &ui(ShellHitV1::None, ShellHitV1::None, edit), x, y)
}

/// Everything the palette offers, editing or not.
fn palette_entries(cfg: &ShellConfigV1, edit: bool) -> Vec<(shell::ShellActionV1, String)> {
    shell::shell_palette_entries(cfg, &ui(ShellHitV1::None, ShellHitV1::None, edit))
}

/// What a release does to the composition and the edit state.
fn release(
    cfg: ShellConfigV1,
    edit: bool,
    pressed: ShellHitV1,
    hit: ShellHitV1,
) -> (ShellConfigV1, bool) {
    let outcome = shell::shell_release(cfg, ui(ShellHitV1::None, pressed, edit), hit);
    assert_eq!(outcome.ui.pressed, ShellHitV1::None);
    assert_eq!(outcome.io, None);
    (outcome.cfg, outcome.ui.edit)
}

#[test]
fn the_pointer_finds_the_tools_the_cards_and_the_edit_buttons() {
    use ShellPanelKindV1::*;
    for (w, h) in [(1024, 768)] {
        let l = layout(w, h);
        let tools = shell::shell_region_rect(&l, REGION_TOOLS);
        assert!(inside(l.top, tools), "{w}x{h}");
        for region in [REGION_STATE, REGION_CLOCK] {
            assert!(!tools.intersects(shell::shell_region_rect(&l, region)));
        }
        let row = tools.y + tools.h / 2;
        let found: Vec<ShellHitV1> = parts_along(&l, false, row)
            .into_iter()
            .map(|(hit, _)| hit)
            .filter(|hit| matches!(hit, ShellHitV1::Tool(_)))
            .collect();
        assert_eq!(
            found,
            MEASURING
                .tools
                .into_iter()
                .flatten()
                .map(ShellHitV1::Tool)
                .collect::<Vec<_>>(),
            "{w}x{h}"
        );
        // Every point that answers to a tool is inside the region that
        // draws the tools.
        for y in 0..l.top.h {
            for x in 0..l.w {
                if matches!(hit_at(&l, true, x, y), ShellHitV1::Tool(_)) {
                    assert!(tools.contains(x, y), "{w}x{h} at {x},{y}");
                }
            }
        }

        for placement in l.panels.iter().flatten() {
            let (kind, card) = (placement.kind, placement.rect);
            // (The rail's buttons lie on the same rows; they are not the
            // card's.)
            let header: Vec<ShellHitV1> = parts_along(&l, false, card.y + 12)
                .into_iter()
                .map(|(hit, _)| hit)
                .filter(|hit| hit.panel().is_some())
                .collect();
            assert_eq!(header, vec![ShellHitV1::Header(kind)], "{w}x{h}");
            assert_eq!(
                hit_at(&l, false, card.x + 20, card.bottom() - 6),
                ShellHitV1::Card(kind)
            );
            // While editing, the right end of the header is the hide button.
            let editing: Vec<(ShellHitV1, i32)> = parts_along(&l, true, card.y + 18)
                .into_iter()
                .filter(|(hit, _)| hit.panel().is_some())
                .collect();
            assert_eq!(
                editing.iter().map(|(hit, _)| *hit).collect::<Vec<_>>(),
                vec![
                    ShellHitV1::Header(kind),
                    ShellHitV1::Hide(kind),
                    ShellHitV1::Header(kind)
                ],
                "{w}x{h}"
            );
            assert!(editing[1].1 > card.x + card.w / 2);
        }

        // What the composition hides waits in the tray, and only while
        // editing; otherwise the bar leads to the System view and to the
        // messages.
        let status_row = l.status.y + l.status.h / 2;
        assert_eq!(l.tray[..3], [Some(Start), Some(Keys), Some(Startup)]);
        let bar: Vec<ShellHitV1> = parts_along(&l, false, status_row)
            .into_iter()
            .map(|(hit, _)| hit)
            .collect();
        assert_eq!(
            bar,
            [ShellHitV1::View(ShellViewV1::System), ShellHitV1::Notices],
            "{w}x{h}"
        );
        let tray = parts_along(&l, true, status_row);
        assert_eq!(tray.len(), 3, "{w}x{h}");
        assert_eq!(tray[0].0, ShellHitV1::Show(Start));

        // Nothing in the work area answers to the pointer.
        let grid = l.term.unwrap();
        for (x, y) in [
            (grid.x, grid.y),
            (grid.x + grid.w / 2, grid.y + grid.h / 2),
            (grid.right() - 1, grid.bottom() - 1),
        ] {
            assert_eq!(hit_at(&l, true, x, y), ShellHitV1::None);
        }
    }
}

#[test]
fn the_tray_lists_what_the_composition_hides() {
    use ShellPanelKindV1::*;
    let cfg = custom_config()
        .with_panel_enabled(Leases, false)
        .with_panel_enabled(Frame, false);
    let l = layout_with(1280, 720, &cfg, true).unwrap();
    let hidden: Vec<ShellPanelKindV1> = l.tray.into_iter().flatten().collect();
    // Composition order; a free custom slot is not a panel to bring back.
    let expected: Vec<ShellPanelKindV1> = cfg
        .panels
        .iter()
        .filter(|slot| {
            !slot.enabled
                && cfg.custom_panel(slot.kind).is_some() == slot.kind.custom_slot().is_some()
        })
        .map(|slot| slot.kind)
        .collect();
    assert_eq!(hidden, expected);
    assert!(hidden.contains(&Frame) && hidden.contains(&Leases) && hidden.contains(&Startup));
    assert!(hidden.iter().all(|kind| l.panel_rect(*kind).is_none()));
    let status_row = l.status.y + l.status.h / 2;
    let shown: Vec<ShellHitV1> = parts_along(&l, true, status_row)
        .into_iter()
        .map(|(hit, _)| hit)
        .collect();
    assert_eq!(
        shown,
        hidden
            .iter()
            .map(|kind| ShellHitV1::Show(*kind))
            .collect::<Vec<_>>()
    );
}

#[test]
fn a_click_does_what_its_button_shows() {
    use ShellPanelKindV1::*;
    let start = MEASURING;

    // The light tool visits every light and comes back.
    let mut cfg = start;
    let mut seen = Vec::new();
    for _ in 0..ShellLightV1::ALL.len() {
        let (next, edit) = shell::shell_click(cfg, false, ShellHitV1::Tool(ShellToolV1::Light));
        assert!(!edit);
        assert_eq!(next.with_light(cfg.light), cfg, "only the light changes");
        cfg = next;
        seen.push(cfg.light);
    }
    assert_eq!(cfg, start);
    for light in ShellLightV1::ALL {
        assert!(seen.contains(&light));
    }

    // The side tool: right, left, hidden and back.
    let mut cfg = start;
    let mut sides = Vec::new();
    for _ in 0..3 {
        cfg = shell::shell_click(cfg, false, ShellHitV1::Tool(ShellToolV1::Side)).0;
        sides.push(cfg.side);
    }
    assert_eq!(
        sides,
        vec![ShellSideV1::Left, ShellSideV1::Hidden, ShellSideV1::Right]
    );
    assert_eq!(cfg, start);

    // The edit tool changes the screen's state and not the composition.
    let tool = ShellHitV1::Tool(ShellToolV1::Edit);
    assert_eq!(shell::shell_click(start, false, tool), (start, true));
    assert_eq!(shell::shell_click(start, true, tool), (start, false));

    // Hiding a panel takes it out of the column and into the tray; the tray
    // brings it back to where it stood.
    let (hidden, edit) = shell::shell_click(start, true, ShellHitV1::Hide(Services));
    assert!(edit && hidden.is_valid());
    let l = layout_with(1280, 720, &hidden, true).unwrap();
    assert!(l.panel_rect(Services).is_none());
    assert!(l.tray.contains(&Some(Services)));
    let (back, _) = shell::shell_click(hidden, true, ShellHitV1::Show(Services));
    assert_eq!(back, start);

    // Parts that are not buttons do nothing.
    for hit in [
        ShellHitV1::None,
        ShellHitV1::Header(Frame),
        ShellHitV1::Card(Frame),
    ] {
        assert_eq!(shell::shell_click(start, false, hit), (start, false));
    }
}

#[test]
fn a_release_acts_only_where_the_press_began_or_drops_a_carried_panel() {
    use ShellPanelKindV1::*;
    let start = MEASURING;
    let light = ShellHitV1::Tool(ShellToolV1::Light);
    let side = ShellHitV1::Tool(ShellToolV1::Side);
    assert_eq!(
        release(start, false, light, light),
        shell::shell_click(start, false, light)
    );
    // Pressed on one button and released on another, or on nothing: no act.
    for hit in [side, ShellHitV1::None, ShellHitV1::Card(Frame)] {
        assert_eq!(release(start, false, light, hit), (start, false));
    }
    // Released without a press of the shell's own: nothing.
    assert_eq!(
        release(start, false, ShellHitV1::None, light),
        (start, false)
    );
    // A carried panel takes the place of the panel it is released over,
    // wherever on that card, including its hide button.
    let dropped = start.with_panel_dropped(Frame, Leases);
    assert_ne!(dropped, start);
    for hit in [
        ShellHitV1::Header(Leases),
        ShellHitV1::Card(Leases),
        ShellHitV1::Hide(Leases),
    ] {
        assert_eq!(
            release(start, true, ShellHitV1::Header(Frame), hit),
            (dropped, true)
        );
    }
    // Put down where it was picked up, or outside the column: it stays.
    for hit in [ShellHitV1::Header(Frame), ShellHitV1::None, light] {
        assert_eq!(
            release(start, false, ShellHitV1::Header(Frame), hit),
            (start, false)
        );
    }
}

/// Pointer states with the one they follow and the regions that must redraw.
fn touches() -> Vec<(&'static str, ShellUiV1, ShellUiV1, Vec<usize>)> {
    use ShellPanelKindV1::*;
    let none = ShellHitV1::None;
    let light = ShellHitV1::Tool(ShellToolV1::Light);
    let edit_tool = ShellHitV1::Tool(ShellToolV1::Edit);
    let rest = ShellUiV1::REST;
    let editing = ui(none, none, true);
    let every_panel = ShellPanelKindV1::ALL.map(panel_region);
    vec![
        (
            "hover a tool",
            rest,
            ui(light, none, false),
            vec![REGION_TOOLS],
        ),
        (
            "press a tool",
            ui(light, none, false),
            ui(light, light, false),
            vec![REGION_TOOLS],
        ),
        (
            "hover a header",
            rest,
            ui(ShellHitV1::Header(Frame), none, false),
            vec![panel_region(Frame)],
        ),
        (
            "hover a card body",
            rest,
            ui(ShellHitV1::Card(Frame), none, false),
            vec![],
        ),
        (
            "pick a panel up",
            ui(ShellHitV1::Header(Frame), none, false),
            ui(ShellHitV1::Header(Frame), ShellHitV1::Header(Frame), false),
            vec![panel_region(Frame)],
        ),
        (
            "carry it over another",
            ui(ShellHitV1::Header(Frame), ShellHitV1::Header(Frame), false),
            ui(ShellHitV1::Card(Services), ShellHitV1::Header(Frame), false),
            vec![panel_region(Services)],
        ),
        (
            "start editing",
            ui(edit_tool, none, false),
            ui(edit_tool, none, true),
            // The rail's customize button shows it too.
            [
                vec![REGION_STATUS, REGION_TOOLS, REGION_RAIL],
                every_panel.to_vec(),
            ]
            .concat(),
        ),
        (
            "hover a hide button",
            editing,
            ui(ShellHitV1::Hide(Leases), none, true),
            vec![panel_region(Leases)],
        ),
        (
            "hover a tray entry",
            editing,
            ui(ShellHitV1::Show(Startup), none, true),
            vec![REGION_STATUS],
        ),
        (
            "press a tray entry",
            ui(ShellHitV1::Show(Startup), none, true),
            ui(ShellHitV1::Show(Startup), ShellHitV1::Show(Startup), true),
            vec![REGION_STATUS],
        ),
    ]
}

#[test]
fn what_the_pointer_touches_redraws_only_the_regions_that_show_it() {
    let l = layout(1280, 720);
    for (name, before, after, regions) in touches() {
        let (mut prev, mut next) = (sample_snapshot(), sample_snapshot());
        prev.ui = before;
        next.ui = after;
        let changed = shell::shell_region_changes(&l, &prev, &next);
        let flagged: Vec<usize> = (0..SHELL_REGION_COUNT).filter(|i| changed[*i]).collect();
        assert_eq!(flagged, regions, "{name}");
    }
}

#[test]
fn a_pointer_refresh_matches_a_full_render_and_spares_the_terminal() {
    for (w, h) in [(1024, 768)] {
        let l = layout(w, h);
        let base = base(&l);
        for (name, before, after, regions) in touches() {
            let (mut prev, mut next) = (sample_snapshot(), sample_snapshot());
            prev.ui = before;
            next.ui = after;
            let shown = render(&l, &prev);
            let mut screen = shown.clone();
            write_terminal_text(&mut screen, &l);
            let terminal = grid_pixels(&screen, &l);
            let mut scratch = shown.clone();
            let changed = shell::shell_region_changes(&l, &prev, &next);
            let _ = shell::shell_redraw_regions(&mut scratch, &base, &l, &next, &changed);
            let (rects, count, dirty_px) =
                shell::shell_commit_regions(&mut screen, &scratch, &l, &changed);

            assert_eq!(grid_pixels(&screen, &l), terminal, "{name} at {w}x{h}");
            let mut expected = render(&l, &next);
            write_terminal_text(&mut expected, &l);
            assert!(
                screen == expected,
                "pointer refresh for {name} at {w}x{h} diverged from a full render"
            );
            // Every state that flags a placed region is visible there.
            let placed = regions
                .iter()
                .filter(|i| !shell::shell_region_rect(&l, **i).is_empty())
                .count();
            assert_eq!(count, placed, "{name} at {w}x{h}");
            assert_eq!(dirty_px > 0, placed > 0, "{name} at {w}x{h}");
            for r in &rects[..count] {
                assert!(!r.intersects(l.term.unwrap()));
            }
            assert!(dirty_px < (w * h) / 8, "{name} at {w}x{h}: {dirty_px} px");
        }
    }
}

// ---- look ---------------------------------------------------------------------

/// A snapshot in which every color of the look is on screen: a service that
/// needs attention, one that is idle and one that is still starting.
fn colorful_snapshot() -> ShellSnapshotV1 {
    let mut snap = sample_snapshot();
    snap.diagnostics = ShellPulseV1::Heard(7_200);
    snap.gpu_active = false;
    snap.uptime_ms = 3_000;
    snap.wayland_listener_ready = false;
    snap
}

fn themed(preset: ShellThemePresetV1) -> ShellConfigV1 {
    MEASURING.with_theme(preset)
}

#[test]
fn a_look_survives_its_text_form() {
    // The default look adds nothing to the text: a saved composition from
    // before there were looks reads and writes as it did.
    assert!(!config_text(&MEASURING).contains("theme"));
    assert_eq!(MEASURING.theme, ShellThemeV1::MIDNIGHT);

    let cfg = themed(ShellThemePresetV1::Paper)
        .with_theme_token(
            ShellThemeTokenV1::card,
            ShellThemeValueV1::Color([0xFA, 0xF0, 0xE6]),
        )
        .and_then(|cfg| {
            cfg.with_theme_token(ShellThemeTokenV1::radius, ShellThemeValueV1::Number(9))
        })
        .and_then(|cfg| cfg.with_theme_token(ShellThemeTokenV1::accent, ShellThemeValueV1::Auto))
        .unwrap()
        .with_light_part(shell::ShellLightPartV1::High, [0x10, 0x80, 0xF0]);
    assert_eq!(cfg.light, ShellLightV1::Custom);
    let text = config_text(&cfg);
    for line in [
        "light = custom\n",
        "light.high = 1080f0\n",
        "theme = paper\n",
        "theme.card = faf0e6\n",
        "theme.accent = auto\n",
        "theme.radius = 9\n",
    ] {
        assert!(text.contains(line), "{line:?} missing from\n{text}");
    }
    // Only what differs from the preset is written.
    assert_eq!(text.matches("theme.").count(), 3, "{text}");
    assert_eq!(text.matches("light.").count(), 1, "{text}");
    let parsed = shell::parse_shell_config(&text).unwrap();
    assert_eq!(parsed, cfg);
    assert_eq!(config_text(&parsed), text);

    // Overrides apply to the preset wherever the lines stand, and a color
    // may carry a `#` where the text form does not read it as a comment.
    let reordered = shell::parse_shell_config("theme.radius = 9\ntheme = contrast\n").unwrap();
    assert_eq!(reordered.theme.preset, ShellThemePresetV1::Contrast);
    assert_eq!(reordered.theme.radius, 9);
    assert_eq!(reordered.theme.card, ShellThemeV1::CONTRAST.card);
    assert_eq!(
        shell::parse_shell_color("#FAF0E6"),
        Some([0xFA, 0xF0, 0xE6])
    );

    // The colors of the custom light are kept while another light is used.
    let stepped = shell::shell_click(cfg, false, ShellHitV1::Tool(ShellToolV1::Light)).0;
    assert_eq!(stepped.light, ShellLightV1::Dawn);
    assert_eq!(stepped.light_custom, cfg.light_custom);
    let kept = shell::parse_shell_config(&config_text(&stepped)).unwrap();
    assert_eq!(kept, stepped);
    assert_eq!(kept.with_light(ShellLightV1::Custom).glows(), cfg.glows());
}

#[test]
fn a_look_that_cannot_be_read_is_refused_whole() {
    for (text, line) in [
        ("theme = neon\n", 1),
        ("theme = paper\ntheme = contrast\n", 2),
        ("side = left\ntheme.glow = ffffff\n", 2),
        ("theme.card = white\n", 1),
        ("theme.card = fff\n", 1),
        // `#` starts a comment, so nothing is left of this value.
        ("theme.card = #ffffff\n", 1),
        ("theme.card = auto\n", 1),
        ("theme.radius = 21\n", 1),
        ("theme.radius = round\n", 1),
        ("theme.side_percent = 10\n", 1),
        ("theme.accent = on\n", 1),
        ("light.middle = ffffff\n", 1),
        ("light.low = red\n", 1),
        ("light = neon\n", 1),
    ] {
        let err = shell::parse_shell_config(text).expect_err(text);
        assert_eq!(err.line, line, "{text:?}: {}", err.reason);
    }
    // A value of the wrong kind for its token changes nothing.
    assert!(
        MEASURING
            .with_theme_token(ShellThemeTokenV1::radius, ShellThemeValueV1::Number(21))
            .is_none()
    );
    assert!(
        MEASURING
            .with_theme_token(ShellThemeTokenV1::card, ShellThemeValueV1::Auto)
            .is_none()
    );
    // Every token reads back what it writes.
    for preset in ShellThemePresetV1::ALL {
        let theme = preset.theme();
        assert_eq!(theme.preset, preset);
        assert_eq!(theme.overrides().count(), 0);
        for token in ShellThemeTokenV1::ALL {
            let value = token.get(&theme);
            assert_eq!(
                token.parse(&format!("{value}")),
                Some(value),
                "{}",
                token.name()
            );
            assert_eq!(ShellThemeTokenV1::from_name(token.name()), Some(*token));
        }
    }
}

#[test]
fn the_top_bar_shows_the_tools_the_composition_lists() {
    use ShellToolV1::*;
    let tools =
        |cfg: &ShellConfigV1| -> Vec<ShellToolV1> { cfg.tools.into_iter().flatten().collect() };
    assert_eq!(tools(&MEASURING), vec![Light, Side, Edit]);
    // The default list adds nothing to the text.
    assert!(!config_text(&MEASURING).contains("tools"));

    let cfg = MEASURING
        .with_tool(Side, false)
        .and_then(|cfg| cfg.with_tool(Theme, true))
        .and_then(|cfg| cfg.with_tool(Motion, true))
        .unwrap();
    assert_eq!(tools(&cfg), vec![Light, Edit, Theme, Motion]);
    assert!(cfg.is_valid());
    let text = config_text(&cfg);
    assert!(
        text.contains("tools = light, edit, theme, motion\n"),
        "{text}"
    );
    assert_eq!(shell::parse_shell_config(&text).unwrap(), cfg);
    // Showing a tool that is shown moves it to the end; the bar holds six.
    assert_eq!(
        tools(&cfg.with_tool(Light, true).unwrap()),
        vec![Edit, Theme, Motion, Light]
    );
    let full = MEASURING
        .with_tool(Motion, true)
        .and_then(|cfg| cfg.with_tool(Theme, true))
        .and_then(|cfg| cfg.with_tool(Palette, true))
        .unwrap();
    assert!(
        full.with_tool(Light, true).is_some(),
        "a shown tool only moves"
    );
    assert_eq!(tools(&full).len(), ShellToolV1::ALL.len());
    // No tools at all is a composition too.
    let none = shell::parse_shell_config("tools =\n").unwrap();
    assert_eq!(tools(&none), vec![]);
    assert_eq!(
        shell::parse_shell_config(&config_text(&none)).unwrap(),
        none
    );
    for text in ["tools = light, light\n", "tools = light, lamp\n"] {
        assert!(shell::parse_shell_config(text).is_err(), "{text}");
    }

    // The bar draws and answers for exactly the listed tools, in order, and
    // the state tag and the clock make room.
    for (w, h) in SIZES {
        for cfg in [cfg, full, none] {
            let l = layout_with(w, h, &cfg, true).unwrap();
            let strip = shell::shell_region_rect(&l, REGION_TOOLS);
            let found: Vec<ShellToolV1> = parts_along(&l, false, 20)
                .into_iter()
                .filter_map(|(hit, _)| match hit {
                    ShellHitV1::Tool(tool) => Some(tool),
                    _ => None,
                })
                .collect();
            assert_eq!(found, tools(&cfg), "{w}x{h}");
            for region in [REGION_STATE, REGION_CLOCK] {
                let r = shell::shell_region_rect(&l, region);
                assert!(!r.intersects(strip) && r.right() <= l.w - 14, "{w}x{h}");
            }
        }
    }

    // What the new tools do.
    let start = MEASURING;
    let (still, _) = shell::shell_click(start, false, ShellHitV1::Tool(Motion));
    assert!(!still.motion);
    assert_eq!(
        shell::shell_click(still, false, ShellHitV1::Tool(Motion)).0,
        start
    );
    // The look tool visits every look and keeps what the user overrode.
    let mine = start
        .with_theme_token(ShellThemeTokenV1::radius, ShellThemeValueV1::Number(3))
        .unwrap();
    let mut cfg = mine;
    let mut seen = Vec::new();
    for _ in 0..ShellThemePresetV1::ALL.len() {
        cfg = shell::shell_click(cfg, false, ShellHitV1::Tool(Theme)).0;
        assert_eq!(cfg.theme.radius, 3);
        seen.push(cfg.theme.preset);
    }
    assert_eq!(cfg, mine);
    for preset in ShellThemePresetV1::ALL {
        assert!(seen.contains(&preset));
    }
    // Each tool's sign follows the state it changes.
    let l = layout_with(1280, 720, &full, true).unwrap();
    let moving = render(&l, &sample_snapshot());
    let resting = render(
        &layout_with(1280, 720, &full.with_motion(false), true).unwrap(),
        &sample_snapshot(),
    );
    assert!(moving != resting);
}

// ---- typeface -----------------------------------------------------------------

fn fonted(font: shell::ShellFontV1, scale: u8) -> ShellConfigV1 {
    MEASURING
        .with_theme_token(ShellThemeTokenV1::font, ShellThemeValueV1::Font(font))
        .and_then(|cfg| {
            cfg.with_theme_token(
                ShellThemeTokenV1::font_scale,
                ShellThemeValueV1::Number(scale),
            )
        })
        .unwrap()
}

// ---- palette ------------------------------------------------------------------

use shell::{ShellActionV1, ShellIoV1, ShellPaletteKeyV1 as Key};

fn palette_open(cfg: ShellConfigV1, edit: bool) -> ShellUiV1 {
    let opened = shell::shell_palette_toggled(cfg, ui(ShellHitV1::None, ShellHitV1::None, edit));
    assert_eq!(opened.cfg, cfg);
    assert!(opened.ui.palette.is_some());
    opened.ui
}

fn typed(cfg: ShellConfigV1, mut state: ShellUiV1, text: &str) -> ShellUiV1 {
    for ch in text.chars() {
        let outcome = shell::shell_palette_key(cfg, state, Key::Char(ch));
        assert_eq!(outcome.cfg, cfg, "typing changes nothing but the palette");
        state = outcome.ui;
    }
    state
}

fn titles(state: &ShellUiV1) -> Vec<String> {
    state
        .palette
        .unwrap()
        .rows
        .iter()
        .flatten()
        .map(|row| row.title().to_string())
        .collect()
}

fn render_with_palette(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<u32> {
    let mut buf = render(l, snap);
    shell::render_shell_palette(&mut buf, l, snap);
    buf
}

#[test]
fn the_palette_offers_what_the_system_has_to_start_after_the_person_s_own() {
    let offer = |title, line: &str| {
        shell::ShellOfferV1::new(title, shell::ShellCommandV1::new(line).unwrap()).unwrap()
    };
    let offers: &'static [shell::ShellOfferV1] = Box::leak(Box::new([
        offer("GTK Demo", "open gtk4-demo"),
        offer("Python", "run python3.11 -q"),
    ]));
    let cfg = ShellConfigV1::DEFAULT;
    let opened = |cfg: ShellConfigV1| {
        let mut state = palette_open(cfg, false);
        state.palette = state
            .palette
            .map(|palette| palette.with_programs(&cfg, &state, offers));
        state
    };
    let state = opened(cfg);
    assert_eq!(titles(&state)[..2], ["開く: GTK Demo", "開く: Python"]);
    // Nothing is started: the line is handed back, for the terminal.
    let gtk = typed(cfg, state, "gtk");
    assert_eq!(titles(&gtk), ["開く: GTK Demo"]);
    let outcome = shell::shell_palette_key(cfg, gtk, Key::Enter);
    assert_eq!(outcome.run.unwrap().as_str(), "open gtk4-demo");
    assert_eq!(outcome.ui.palette, None);
    assert_eq!(outcome.focus, Some(shell::ShellFocusV1::Terminal));
    // A slot the list does not have starts nothing.
    let gone = shell::shell_act(cfg, opened(cfg), shell::ShellActionV1::Program(9));
    assert_eq!((gone.run, gone.focus), (None, None));
    // The person's own entry for the same line comes first and alone.
    let mut own = cfg;
    own.apps[0] = shell::parse_shell_app("demo", "My demo | open gtk4-demo").unwrap();
    assert_eq!(titles(&opened(own))[..2], ["開く: My demo", "開く: Python"]);
    // A title that cannot be shown is not offered.
    let line = shell::ShellCommandV1::new("open x").unwrap();
    assert!(shell::ShellOfferV1::new("a|b", line).is_none());
    assert!(shell::ShellOfferV1::new("", line).is_none());
}

#[test]
fn what_is_typed_can_be_looked_for_among_the_files() {
    let offer = |title, line: &str| {
        shell::ShellOfferV1::new(title, shell::ShellCommandV1::new(line).unwrap()).unwrap()
    };
    let offers: &'static [shell::ShellOfferV1] =
        Box::leak(Box::new([offer("ファイル", "pkg run files")]));
    let cfg = ShellConfigV1::DEFAULT;
    let opened = |offers| {
        let mut state = palette_open(cfg, false);
        state.palette = state
            .palette
            .map(|palette| palette.with_programs(&cfg, &state, offers));
        state
    };
    let look = "ファイルから探す: ";
    let all = |state: &shell::ShellUiV1| titles(state).iter().any(|t| t.starts_with(look));
    assert!(!all(&opened(offers)), "nothing is typed");
    // It stands behind what the words mean here, and alone when they mean nothing.
    let many = titles(&typed(cfg, opened(offers), "graphite"));
    assert!(many.len() > 1 && many.last().unwrap() == &format!("{look}graphite"));
    let trip = typed(cfg, opened(offers), "it's a trip");
    assert_eq!(titles(&trip), [format!("{look}it's a trip")]);
    let outcome = shell::shell_palette_key(cfg, trip, Key::Enter);
    let Some(ShellIoV1::FindFiles(search)) = outcome.io else {
        panic!("expected a Files search");
    };
    assert_eq!(shell::ShellFileSearchV1::PROGRAM, "pkg run files");
    assert_eq!(search.args(), ["--find", "it's a trip"]);
    assert_eq!((outcome.run, outcome.focus), (None, None));
    assert!(!outcome.open);
    assert_eq!(outcome.ui.palette, None);
    // The window of the files stands for the program, and before the files.
    let found = titles(&typed(cfg, opened(offers), "files"));
    assert_eq!(found, ["ファイル".to_string(), format!("{look}files")]);
    // Not a line of its own, not without the program.
    assert!(!all(&typed(cfg, opened(offers), ">ls")));
    assert!(!all(&typed(cfg, opened(&[]), "zzz")));
    for state in [
        typed(cfg, opened(offers), "   "),
        typed(cfg, opened(offers), ">ls"),
        typed(cfg, opened(&[]), "zzz"),
    ] {
        let stale = shell::shell_act(cfg, state, ShellActionV1::FindFiles);
        assert_eq!((stale.io, stale.run, stale.focus), (None, None, None));
    }
}

#[test]
fn the_palette_lists_what_can_change_and_narrows_as_one_types() {
    let cfg = ShellConfigV1::DEFAULT;
    let open = palette_open(cfg, false);
    let palette = open.palette.unwrap();
    assert_eq!(palette.query(), "");
    assert_eq!(palette.total as usize, palette_entries(&cfg, false).len());
    assert!(palette.total as usize > shell::SHELL_PALETTE_ROWS);
    assert_eq!(titles(&open).len(), shell::SHELL_PALETTE_ROWS);
    assert_eq!(titles(&open)[0], "新しい端末");
    // What is already so is not offered.
    let all: Vec<String> = palette_entries(&cfg, false)
        .into_iter()
        .map(|(_, title)| title)
        .collect();
    for absent in [
        "見た目: 夜",
        "光: 夜明け",
        "書体: Cantarell",
        "パネル: 右に置く",
    ] {
        assert!(!all.iter().any(|t| t == absent), "{absent}");
    }
    assert!(
        !all.iter().any(|t| t.starts_with("はじめの設定に戻す")),
        "nothing to reset yet"
    );
    assert!(all.iter().any(|t| t == "パネルを出す: 起動時間"));
    assert!(all.iter().any(|t| t == "パネルを隠す: 窓"));
    assert!(all.iter().any(|t| t == "パネルを出す: サービス"));
    // No two entries read the same.
    let mut sorted = all.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), all.len());

    // A title that starts with what was typed comes first; case is ignored.
    let themes = typed(cfg, open, "THEME");
    assert_eq!(
        titles(&themes),
        vec![
            "見た目: 墨",
            "見た目: 紙",
            "見た目: くっきり",
            "上のバー: 見た目のボタンを足す"
        ]
    );
    // Every word has to match, in any order.
    assert_eq!(
        titles(&typed(cfg, open, "窓 hide")),
        vec!["パネルを隠す: 窓"]
    );
    // Erasing widens the list again.
    let erased = shell::shell_palette_key(cfg, typed(cfg, open, "themex"), Key::Backspace).ui;
    assert_eq!(titles(&erased), titles(&typed(cfg, open, "theme")));
    // Nothing matches: the list is empty and Enter does nothing.
    let none = typed(cfg, open, "zzz");
    assert_eq!(none.palette.unwrap().total, 0);
    assert_eq!(shell::shell_palette_key(cfg, none, Key::Enter).ui, none);

    // Up and Down move the choice and wrap around.
    let down = shell::shell_palette_key(cfg, themes, Key::Down).ui;
    assert_eq!(down.palette.unwrap().selected, 1);
    let up = shell::shell_palette_key(cfg, themes, Key::Up).ui;
    assert_eq!(up.palette.unwrap().selected, 3);
    // Enter runs the choice and closes the palette.
    let ran = shell::shell_palette_key(cfg, down, Key::Enter);
    assert_eq!(ran.cfg.theme.preset, ShellThemePresetV1::Paper);
    assert_eq!(ran.ui.palette, None);
    assert_eq!(ran.io, None);
    // Esc closes it and changes nothing.
    let closed = shell::shell_palette_key(cfg, down, Key::Esc);
    assert_eq!((closed.cfg, closed.ui.palette), (cfg, None));
    // A key without an open palette does nothing.
    let rest = ui(ShellHitV1::None, ShellHitV1::None, false);
    assert_eq!(shell::shell_palette_key(cfg, rest, Key::Enter).ui, rest);
    // The query stops at its capacity instead of growing without end.
    let long = typed(cfg, open, &"a".repeat(200));
    assert!(long.palette.unwrap().query().len() <= 96);
}

#[test]
fn every_palette_entry_does_something_and_leaves_a_valid_composition() {
    let mine = custom_config()
        .with_theme(ShellThemePresetV1::Paper)
        .with_panel_enabled(ShellPanelKindV1::Leases, false)
        .with_light(ShellLightV1::Aurora);
    for (cfg, edit) in [(MEASURING, false), (MEASURING, true), (mine, false)] {
        let state = palette_open(cfg, edit);
        for (action, title) in palette_entries(&cfg, edit) {
            let outcome = shell::shell_act(cfg, state, action);
            let sheet = outcome.ui.palette.map(|open| open.sheet());
            let expected = match action {
                ShellActionV1::ShutDown | ShellActionV1::Restart => {
                    Some(shell::ShellSheetV1::Power {
                        restart: action == ShellActionV1::Restart,
                    })
                }
                ShellActionV1::Mac => Some(shell::ShellSheetV1::Mac),
                ShellActionV1::Keys => Some(shell::ShellSheetV1::Keys),
                ShellActionV1::Messages => Some(shell::ShellSheetV1::Messages),
                _ => None,
            };
            assert_eq!(sheet, expected, "{title}");
            assert!(outcome.cfg.is_valid(), "{title}");
            let changed = outcome.cfg != cfg
                || outcome.ui.edit != edit
                || outcome.ui.view != state.view
                || outcome.ui.palette.is_some()
                || outcome.io.is_some()
                || outcome.run.is_some()
                || outcome.open
                || sheet.is_some();
            assert!(changed, "{title} changes nothing");
            match action {
                ShellActionV1::Save => assert_eq!(outcome.io, Some(ShellIoV1::Save)),
                ShellActionV1::Load => assert_eq!(outcome.io, Some(ShellIoV1::Load)),
                ShellActionV1::Reset => assert_eq!(outcome.cfg, ShellConfigV1::DEFAULT),
                ShellActionV1::Picture(window) => {
                    assert_eq!(outcome.io, Some(ShellIoV1::Picture(window)));
                }
                ShellActionV1::Files => assert_eq!(outcome.io, Some(ShellIoV1::Files)),
                _ => assert_eq!(outcome.io, None, "{title}"),
            }
        }
    }
    // A custom panel is offered by its title, and a look keeps what the
    // user overrode in it.
    let entries = palette_entries(&mine, false);
    assert!(
        entries.iter().any(|(_, t)| t == "パネルを隠す: Memory"),
        "{entries:?}"
    );
    assert!(entries.iter().any(|(_, t)| t == "はじめの設定に戻す"));
    let rounded = MEASURING
        .with_theme_token(ShellThemeTokenV1::radius, ShellThemeValueV1::Number(3))
        .unwrap();
    let state = palette_open(rounded, false);
    let paper = shell::shell_act(
        rounded,
        state,
        ShellActionV1::Theme(ShellThemePresetV1::Paper),
    );
    assert_eq!(paper.cfg.theme.preset, ShellThemePresetV1::Paper);
    assert_eq!(paper.cfg.theme.radius, 3);
    // Text size steps inside its range and comes back to normal.
    let larger = shell::shell_act(rounded, state, ShellActionV1::TextSize(5)).cfg;
    assert_eq!(larger.theme.font_scale, 105);
    assert_eq!(
        shell::shell_act(larger, state, ShellActionV1::TextSize(0))
            .cfg
            .theme
            .font_scale,
        100
    );
}

#[test]
fn short_palette_keeps_keyboard_selection_visible_and_clickable() {
    let cfg = MEASURING;
    let layout = layout_with(1280, 400, &cfg, true).unwrap();
    let mut open = palette_open(cfg, false);
    for _ in 0..7 {
        open = shell::shell_palette_key(cfg, open, Key::Down).ui;
    }
    let sheet = shell::shell_palette_sheet(&layout);
    let x = sheet.x + sheet.w / 2;
    let selected = open.palette.unwrap().selected;
    assert_eq!(selected, 7);
    let hit = ShellHitV1::PaletteRow(selected);
    assert!((sheet.y..sheet.bottom()).any(|y| hit_ui(&layout, &open, x, y) == hit));
    let keyboard = shell::shell_palette_key(cfg, open, Key::Enter);
    open.pressed = hit;
    let pointer = shell::shell_release(cfg, open, hit);
    assert_eq!(
        (pointer.cfg, pointer.run, pointer.io),
        (keyboard.cfg, keyboard.run, keyboard.io)
    );
}

#[test]
fn the_open_palette_takes_the_pointer() {
    let cfg = MEASURING.with_tool(ShellToolV1::Palette, true).unwrap();
    for (w, h) in SIZES {
        let l = layout_with(w, h, &cfg, true).unwrap();
        let rest = ui(ShellHitV1::None, ShellHitV1::None, false);
        // The palette tool opens it.
        let (tool_x, _) = parts_along(&l, false, 20)
            .into_iter()
            .find_map(|(hit, x)| {
                (hit == ShellHitV1::Tool(ShellToolV1::Palette)).then_some((x, hit))
            })
            .expect("palette tool");
        let tool = ShellHitV1::Tool(ShellToolV1::Palette);
        assert_eq!(hit_ui(&l, &rest, tool_x + 4, 20), tool);
        let mut pressed = rest;
        pressed.pressed = tool;
        let opened = shell::shell_release(cfg, pressed, tool);
        assert!(opened.ui.palette.is_some() && opened.cfg == cfg);
        let open = opened.ui;

        // Now only the palette answers: its entries, its sheet, and
        // everything else as one part that closes it.
        let sheet = shell::shell_palette_sheet(&l);
        assert!(
            inside(l.main, sheet),
            "{w}x{h}: the sheet stays in the work area"
        );
        let mut rows = Vec::new();
        for y in 0..l.h {
            for x in (0..l.w).step_by(7) {
                match hit_ui(&l, &open, x, y) {
                    ShellHitV1::PaletteRow(row) => {
                        assert!(sheet.contains(x, y));
                        if !rows.contains(&row) {
                            rows.push(row);
                        }
                    }
                    ShellHitV1::Sheet => assert!(sheet.contains(x, y)),
                    ShellHitV1::Scrim => {}
                    other => panic!("{other:?} answers under the open palette at {x},{y}"),
                }
            }
        }
        assert!(
            !rows.is_empty() && rows.len() <= shell::SHELL_PALETTE_ROWS,
            "{w}x{h}"
        );
        assert_eq!(rows, (0..rows.len() as u8).collect::<Vec<_>>());
        assert_eq!(hit_ui(&l, &open, tool_x + 4, 20), ShellHitV1::Scrim);

        // An entry runs when the button goes down and up on it.
        let row = ShellHitV1::PaletteRow(1);
        let mut on_row = open;
        on_row.pressed = row;
        let ran = shell::shell_release(cfg, on_row, row);
        assert_eq!(ran.ui.palette, None);
        let expected = open.palette.unwrap().rows[1].unwrap().action;
        assert_eq!(ran, shell::shell_act(cfg, open, expected));
        // Dragged off the entry, or onto another one: nothing runs.
        for hit in [
            ShellHitV1::PaletteRow(2),
            ShellHitV1::Sheet,
            ShellHitV1::Scrim,
        ] {
            let outcome = shell::shell_release(cfg, on_row, hit);
            assert_eq!((outcome.cfg, outcome.ui.palette), (cfg, open.palette));
        }
        // A click outside closes it; a click on the sheet does not.
        let mut outside = open;
        outside.pressed = ShellHitV1::Scrim;
        assert_eq!(
            shell::shell_release(cfg, outside, ShellHitV1::Scrim)
                .ui
                .palette,
            None
        );
        let mut on_sheet = open;
        on_sheet.pressed = ShellHitV1::Sheet;
        assert_eq!(
            shell::shell_release(cfg, on_sheet, ShellHitV1::Sheet)
                .ui
                .palette,
            open.palette
        );
    }
}

// ---- moves --------------------------------------------------------------------

// ---- rail, tabs and views -----------------------------------------------------

use shell::{ShellFocusV1, ShellViewV1};

fn viewing(l: ShellLayoutV1, view: ShellViewV1) -> (ShellLayoutV1, ShellSnapshotV1) {
    let mut snap = sample_snapshot();
    snap.ui.view = view;
    (l.with_view(view), snap)
}

#[test]
fn the_rail_takes_its_width_from_the_left_and_can_be_left_out() {
    assert!(MEASURING.rail);
    assert!(!config_text(&MEASURING).contains("rail"));
    let without = MEASURING.with_rail(false);
    assert!(config_text(&without).contains("rail = off\n"));
    assert_eq!(
        shell::parse_shell_config(&config_text(&without)).unwrap(),
        without
    );
    assert!(shell::parse_shell_config("rail = maybe\n").is_err());
    for side in [ShellSideV1::Right, ShellSideV1::Left, ShellSideV1::Hidden] {
        for (w, h) in SIZES {
            let with = layout_with(w, h, &MEASURING.with_side(side), true).unwrap();
            let bare = layout_with(w, h, &without.with_side(side), true).unwrap();
            assert!(bare.rail.is_empty());
            let rail = with.rail;
            assert_eq!(
                (rail.x, rail.y, rail.bottom()),
                (0, with.top.bottom(), with.status.y)
            );
            // Everything else stands to the right of it.
            assert!(with.main.x >= rail.right() && !with.main.intersects(rail));
            assert!(with.side.is_empty() || !with.side.intersects(rail));
            // Without it the work area keeps the distance to the edge that
            // it has on the other side.
            let edge = i32::from(MEASURING.theme.pad);
            let wider = rail.w - edge;
            assert_eq!(with.main.w, bare.main.w - wider, "{side:?} at {w}x{h}");
            assert_eq!(with.main.right(), bare.main.right(), "{side:?} at {w}x{h}");
            for placement in with.panels.iter().flatten() {
                assert!(!placement.rect.intersects(rail));
            }
        }
    }
    // The rail's buttons, top to bottom, and what they do.
    let l = layout(1280, 720);
    let mut found = Vec::new();
    for y in l.rail.y..l.rail.bottom() {
        let hit = hit_at(&l, false, l.rail.w / 2, y);
        if hit != ShellHitV1::None && found.last() != Some(&hit) {
            found.push(hit);
        }
    }
    assert_eq!(
        found,
        vec![
            ShellHitV1::View(ShellViewV1::Terminal),
            ShellHitV1::View(ShellViewV1::Windows),
            ShellHitV1::View(ShellViewV1::System),
            ShellHitV1::View(ShellViewV1::Processes),
            ShellHitV1::View(ShellViewV1::Updates),
            ShellHitV1::View(ShellViewV1::Settings),
            ShellHitV1::View(ShellViewV1::City),
            ShellHitV1::Customize
        ]
    );
    let cfg = MEASURING;
    let press = |state: ShellUiV1, hit: ShellHitV1| {
        let mut pressed = state;
        pressed.pressed = hit;
        shell::shell_release(cfg, pressed, hit)
    };
    let rest = ShellUiV1::REST;
    let system = press(rest, ShellHitV1::View(ShellViewV1::System));
    assert_eq!(
        (system.cfg, system.ui.view, system.focus),
        (cfg, ShellViewV1::System, None)
    );
    let back = press(system.ui, ShellHitV1::View(ShellViewV1::Terminal));
    assert_eq!(back.ui.view, ShellViewV1::Terminal);
    assert_eq!(back.focus, Some(ShellFocusV1::Terminal));
    // What the pointer does on the rail redraws the rail and nothing else,
    // and the rail's region lies inside the rail.
    assert!(inside(l.rail, shell::shell_region_rect(&l, REGION_RAIL)));
    let (mut over, mut down) = (sample_snapshot(), sample_snapshot());
    over.ui.hover = ShellHitV1::View(ShellViewV1::System);
    down.ui = over.ui;
    down.ui.pressed = over.ui.hover;
    for (before, after) in [(sample_snapshot(), over), (over, down)] {
        let changed = shell::shell_region_changes(&l, &before, &after);
        let flagged: Vec<usize> = (0..SHELL_REGION_COUNT).filter(|i| changed[*i]).collect();
        assert_eq!(flagged, vec![REGION_RAIL]);
        assert!(render(&l, &before) != render(&l, &after));
    }
    let custom = press(rest, ShellHitV1::Customize);
    assert!(custom.ui.edit && custom.cfg == cfg);
    assert!(!press(custom.ui, ShellHitV1::Customize).ui.edit);
}

#[test]
fn another_view_takes_the_work_area_and_only_the_work_area() {
    for (w, h) in [(1024, 768)] {
        let plain = layout(w, h);
        // In the terminal view the region of the views is empty: no
        // refresh can ever restore the base over the terminal's text.
        assert!(shell::shell_region_rect(&plain, REGION_VIEW).is_empty());
        let (term_l, term_snap) = viewing(plain, ShellViewV1::Terminal);
        assert!(term_l == plain);
        let terminal = render(&term_l, &term_snap);
        for view in [
            ShellViewV1::Windows,
            ShellViewV1::System,
            ShellViewV1::Processes,
        ] {
            let (l, snap) = viewing(plain, view);
            assert_eq!(l.term, None, "{view:?}");
            let region = shell::shell_region_rect(&l, REGION_VIEW);
            assert!(inside(l.main, region) && !region.is_empty());
            let drawn = render(&l, &snap);
            // Besides the work area and the rail, the Windows panel says
            // that the terminal is not shown.
            let listed = l
                .panel_rect(ShellPanelKindV1::Windows)
                .unwrap_or(ShellRect::EMPTY);
            let mut differs_in_view = false;
            for y in 0..l.h {
                for x in 0..l.w {
                    let at = (y * l.w + x) as usize;
                    if drawn[at] != terminal[at] {
                        let allowed =
                            l.main.contains(x, y) || l.rail.contains(x, y) || listed.contains(x, y);
                        assert!(allowed, "{view:?} at {w}x{h} changes ({x},{y})");
                        differs_in_view |= region.contains(x, y);
                    }
                }
            }
            assert!(differs_in_view, "{view:?} at {w}x{h} draws nothing");
            // Nothing in the work area starts a gesture of the terminal's.
            let (cx, cy) = (l.main.x + l.main.w / 2, l.main.bottom() - 30);
            assert_eq!(shell::shell_hit(&l, &snap, cx, cy), ShellHitV1::Sheet);
            // A view moves nothing: it is not a layout to slide to.
            assert!(!shell::shell_layout_slides(&plain, &l));
            // The refresh of a changed value matches a full render.
            let base = base(&l);
            for (field, _, mut next) in edits() {
                next.ui.view = view;
                let mut scratch = drawn.clone();
                let changed = shell::shell_region_changes(&l, &snap, &next);
                let _ = shell::shell_redraw_regions(&mut scratch, &base, &l, &next, &changed);
                let mut screen = drawn.clone();
                let _ = shell::shell_commit_regions(&mut screen, &scratch, &l, &changed);
                assert!(
                    screen == render(&l, &next),
                    "{field} in {view:?} at {w}x{h}"
                );
            }
        }
    }
    // The system view follows what it shows.
    let (l, snap) = viewing(layout(1280, 720), ShellViewV1::System);
    let mut later = snap;
    later.frame_us += 900;
    assert!(shell::shell_region_changes(&l, &snap, &later)[REGION_VIEW]);
    let mut renamed = snap;
    renamed.windows[0].title = "renamed";
    assert!(!shell::shell_region_changes(&l, &snap, &renamed)[REGION_VIEW]);
    let (l, snap) = viewing(layout(1280, 720), ShellViewV1::Windows);
    let mut renamed = snap;
    renamed.windows[0].title = "renamed";
    assert!(shell::shell_region_changes(&l, &snap, &renamed)[REGION_VIEW]);
}

#[test]
fn the_tabs_name_the_terminal_and_the_open_windows() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    assert_eq!(snap.window_count, 1);
    let along = |snap: &ShellSnapshotV1, l: &ShellLayoutV1| -> Vec<(ShellHitV1, i32)> {
        let mut out: Vec<(ShellHitV1, i32)> = Vec::new();
        for x in 0..l.w {
            let hit = shell::shell_hit(l, snap, x, 20);
            if matches!(hit, ShellHitV1::Tab(_)) && out.last().map(|(last, _)| *last) != Some(hit) {
                out.push((hit, x));
            }
        }
        out
    };
    let tabs = along(&snap, &l);
    assert_eq!(
        tabs.iter().map(|(hit, _)| *hit).collect::<Vec<_>>(),
        vec![ShellHitV1::Tab(None), ShellHitV1::Tab(Some(360))]
    );
    // The tabs stand between the name and the state tag.
    let strip = shell::shell_region_rect(&l, REGION_TABS);
    assert!(inside(l.top, strip));
    for region in [REGION_STATE, REGION_CLOCK, REGION_TOOLS] {
        assert!(!strip.intersects(shell::shell_region_rect(&l, region)));
    }
    assert!(tabs.iter().all(|(_, x)| strip.contains(*x, 20)));
    // Without windows there is the terminal's tab alone; with many, as many
    // as fit, never past the strip.
    let mut none = snap;
    none.window_count = 0;
    assert_eq!(along(&none, &l).len(), 1);
    let mut many = snap;
    many.window_count = many.windows.len() as u8;
    for (at, window) in many.windows.iter_mut().enumerate() {
        *window = ShellWindowV1 {
            id: 10 + at as u16,
            title: "a window with a rather long title",
            focused: at == 2,
            visible: true,
            external: true,
            tiled: false,
        };
    }
    for (w, h) in SIZES {
        let l = layout(w, h);
        let strip = shell::shell_region_rect(&l, REGION_TABS);
        let shown = along(&many, &l);
        assert!(
            shown.len() >= 2 && shown.len() <= 1 + shell::SHELL_MAX_WINDOWS,
            "{w}x{h}: {}",
            shown.len()
        );
        for x in 0..l.w {
            if matches!(shell::shell_hit(&l, &many, x, 20), ShellHitV1::Tab(_)) {
                assert!(strip.contains(x, 20), "{w}x{h} at {x}");
            }
        }
    }
    // Picking a tab gives the keyboard to what it names and shows the
    // terminal again.
    let cfg = MEASURING;
    let mut state = ShellUiV1::REST;
    state.view = ShellViewV1::System;
    state.pressed = ShellHitV1::Tab(Some(360));
    let window = shell::shell_release(cfg, state, ShellHitV1::Tab(Some(360)));
    assert_eq!(window.focus, Some(ShellFocusV1::WindowId(360)));
    assert_eq!(window.ui.view, ShellViewV1::Terminal);
    state.pressed = ShellHitV1::Tab(None);
    let terminal = shell::shell_release(cfg, state, ShellHitV1::Tab(None));
    assert_eq!(terminal.focus, Some(ShellFocusV1::Terminal));
    // The lit tab follows the keyboard, and only the tabs redraw for it.
    let mut focused = snap;
    focused.windows[0].focused = !snap.windows[0].focused;
    let changed = shell::shell_region_changes(&l, &snap, &focused);
    assert!(changed[REGION_TABS]);
    let (a, b) = (render(&l, &snap), render(&l, &focused));
    let differs = (strip.y..strip.bottom()).any(|y| {
        let row = (y * l.w) as usize;
        a[row + strip.x as usize..row + strip.right() as usize]
            != b[row + strip.x as usize..row + strip.right() as usize]
    });
    assert!(differs);
}

/// The parts of the top bar along the middle of the tabs, left to right.
fn tab_parts(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<(ShellHitV1, i32)> {
    let mut out: Vec<(ShellHitV1, i32)> = Vec::new();
    let strip = shell::shell_region_rect(l, REGION_TABS);
    for x in strip.x..strip.right() {
        let hit = shell::shell_hit(l, snap, x, 20);
        if hit != ShellHitV1::None && out.last().map(|(last, _)| *last) != Some(hit) {
            out.push((hit, x));
        }
    }
    out
}

#[test]
fn a_window_tab_has_a_close_mark_and_the_row_ends_in_a_plus() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    let parts = tab_parts(&l, &snap);
    assert_eq!(
        parts.iter().map(|(hit, _)| *hit).collect::<Vec<_>>(),
        vec![
            ShellHitV1::Tab(None),
            ShellHitV1::Tab(Some(360)),
            ShellHitV1::TabClose(360),
            ShellHitV1::NewTab
        ],
        "the terminal's tab has no close mark"
    );
    // Releasing on the mark asks to close that window, on the plus to open
    // one; neither changes what has the keyboard by itself.
    let cfg = MEASURING;
    let mut state = ShellUiV1::REST;
    state.pressed = ShellHitV1::TabClose(360);
    let closed = shell::shell_release(cfg, state, ShellHitV1::TabClose(360));
    assert_eq!(
        (closed.close, closed.open, closed.focus),
        (Some(360), false, None)
    );
    state.pressed = ShellHitV1::NewTab;
    let opened = shell::shell_release(cfg, state, ShellHitV1::NewTab);
    assert_eq!(
        (opened.close, opened.open, opened.focus),
        (None, true, None)
    );
    // A press on the mark that is let go elsewhere on the tab does nothing.
    state.pressed = ShellHitV1::TabClose(360);
    let slipped = shell::shell_release(cfg, state, ShellHitV1::Tab(Some(360)));
    assert_eq!(
        (slipped.close, slipped.open, slipped.focus),
        (None, false, None)
    );
    // What the pointer touches shows, each part in its own way, and only
    // the tabs redraw for it.
    let rest = render(&l, &snap);
    let mut seen = vec![rest.clone()];
    for hit in [
        ShellHitV1::Tab(Some(360)),
        ShellHitV1::TabClose(360),
        ShellHitV1::NewTab,
    ] {
        let mut touched = snap;
        touched.ui.hover = hit;
        let changed = shell::shell_region_changes(&l, &snap, &touched);
        assert!(changed[REGION_TABS], "{hit:?}");
        assert_eq!(changed.iter().filter(|c| **c).count(), 1, "{hit:?}");
        let frame = render(&l, &touched);
        assert!(!seen.contains(&frame), "{hit:?} looks like another state");
        seen.push(frame);
    }
    // With many windows the plus still has its place inside the strip.
    let mut many = snap;
    many.window_count = many.windows.len() as u8;
    for (at, window) in many.windows.iter_mut().enumerate() {
        *window = ShellWindowV1 {
            id: 10 + at as u16,
            title: "a window with a rather long title",
            focused: false,
            visible: true,
            external: true,
            tiled: false,
        };
    }
    for (w, h) in SIZES {
        let l = layout(w, h);
        let parts = tab_parts(&l, &many);
        assert_eq!(
            parts.last().map(|(hit, _)| *hit),
            Some(ShellHitV1::NewTab),
            "{w}x{h}"
        );
    }
}

#[test]
fn a_carried_tab_takes_the_place_it_is_let_go_on_or_closes_on_the_status_bar() {
    let l = layout(1280, 720);
    let mut snap = sample_snapshot();
    snap.window_count = 3;
    for (at, (id, title)) in [(40u16, "Scratch 1"), (41, "Files"), (42, "Notes")]
        .into_iter()
        .enumerate()
    {
        snap.windows[at] = ShellWindowV1 {
            id,
            title,
            focused: false,
            visible: true,
            external: false,
            tiled: false,
        };
    }
    let tabs_of = |snap: &ShellSnapshotV1| -> Vec<Option<u16>> {
        tab_parts(&l, snap)
            .into_iter()
            .filter_map(|(hit, _)| match hit {
                ShellHitV1::Tab(tab) => Some(tab),
                _ => None,
            })
            .collect()
    };
    assert_eq!(tabs_of(&snap), vec![None, Some(40), Some(41), Some(42)]);
    // The order of the tabs is the snapshot's, not the order the windows
    // are listed in: bringing a window to the front does not move its tab.
    let mut fronted = snap;
    fronted.tab_order = [0; shell::SHELL_MAX_WINDOWS];
    fronted.tab_order[..3].copy_from_slice(&[40, 41, 42]);
    fronted.windows.swap(0, 2);
    assert_eq!(tabs_of(&fronted), vec![None, Some(40), Some(41), Some(42)]);
    // A window the order does not name yet stands after the named ones.
    let mut partly = snap;
    partly.tab_order = [0; shell::SHELL_MAX_WINDOWS];
    partly.tab_order[0] = 42;
    assert_eq!(tabs_of(&partly), vec![None, Some(42), Some(40), Some(41)]);
    // Moved onto another tab it takes that tab's place, from either side;
    // moved onto the plus it goes to the end.
    let order = |tab, before| shell::shell_tab_order_moved(&snap, tab, before)[..3].to_vec();
    assert_eq!(order(40, Some(42)), vec![41, 42, 40]);
    assert_eq!(order(42, Some(40)), vec![42, 40, 41]);
    assert_eq!(order(40, Some(41)), vec![41, 40, 42]);
    assert_eq!(order(40, None), vec![41, 42, 40]);
    assert_eq!(order(41, Some(41)), vec![40, 41, 42]);
    assert_eq!(order(99, Some(41)), vec![40, 41, 42]);
    assert_eq!(order(40, Some(99)), vec![40, 41, 42]);
    // The release says where it went; the terminal's tab cannot be carried
    // and nothing can be put before it.
    let cfg = MEASURING;
    let mut state = ShellUiV1::REST;
    state.pressed = ShellHitV1::Tab(Some(40));
    for (onto, moved) in [
        (ShellHitV1::Tab(Some(42)), Some((40, Some(42)))),
        (ShellHitV1::TabClose(42), Some((40, Some(42)))),
        (ShellHitV1::NewTab, Some((40, None))),
        (ShellHitV1::Tab(None), None),
        (ShellHitV1::None, None),
    ] {
        let out = shell::shell_release(cfg, state, onto);
        assert_eq!(
            (out.reorder, out.close, out.focus),
            (moved, None, None),
            "{onto:?}"
        );
        assert_eq!(out.ui.pressed, ShellHitV1::None);
    }
    state.pressed = ShellHitV1::Tab(None);
    let out = shell::shell_release(cfg, state, ShellHitV1::Tab(Some(42)));
    assert_eq!((out.reorder, out.close), (None, None));
    // While a window's tab is carried the status bar is where it is let go
    // to close its window; otherwise its middle leads to the messages.
    let (sx, sy) = (l.status.x + l.status.w / 2, l.status.y + l.status.h / 2);
    assert_eq!(shell::shell_hit(&l, &snap, sx, sy), ShellHitV1::Notices);
    let mut carrying = snap;
    carrying.ui.pressed = ShellHitV1::Tab(Some(41));
    assert_eq!(
        shell::shell_hit(&l, &carrying, sx, sy),
        ShellHitV1::CloseBand
    );
    let mut terminal = snap;
    terminal.ui.pressed = ShellHitV1::Tab(None);
    assert_eq!(shell::shell_hit(&l, &terminal, sx, sy), ShellHitV1::None);
    state.pressed = ShellHitV1::Tab(Some(41));
    let out = shell::shell_release(cfg, state, ShellHitV1::CloseBand);
    assert_eq!((out.close, out.reorder), (Some(41), None));
    // The bar says so while the tab is carried, and plainly when the tab
    // is over it; the tab it is carried over shows where it would land.
    let held = render(&l, &carrying);
    assert!(shell::shell_region_changes(&l, &snap, &carrying)[REGION_STATUS]);
    assert!(tabs_px(&l, &held) != tabs_px(&l, &render(&l, &snap)));
    let mut over_band = carrying;
    over_band.ui.hover = ShellHitV1::CloseBand;
    assert!(shell::shell_region_changes(&l, &carrying, &over_band)[REGION_STATUS]);
    assert!(render(&l, &over_band) != held);
    let mut over_tab = carrying;
    over_tab.ui.hover = ShellHitV1::Tab(Some(40));
    let left = tabs_px(&l, &render(&l, &over_tab));
    over_tab.ui.hover = ShellHitV1::Tab(Some(42));
    let right = tabs_px(&l, &render(&l, &over_tab));
    assert!(left != tabs_px(&l, &held) && right != tabs_px(&l, &held) && left != right);
    // Once moved, the tabs slide to their new places.
    let mut moved = snap;
    moved.tab_order = shell::shell_tab_order_moved(&snap, 40, Some(42));
    assert_eq!(tabs_of(&moved), vec![None, Some(41), Some(42), Some(40)]);
    let b = base(&l);
    assert_eq!(
        tabs_px(&l, &motion_frame(&l, &b, &snap, &moved, 0)),
        tabs_px(&l, &render(&l, &snap))
    );
    assert_eq!(
        tabs_px(&l, &motion_frame(&l, &b, &snap, &moved, 1000)),
        tabs_px(&l, &render(&l, &moved))
    );
    let mid = tabs_px(&l, &motion_frame(&l, &b, &snap, &moved, 400));
    assert!(mid != tabs_px(&l, &render(&l, &snap)) && mid != tabs_px(&l, &render(&l, &moved)));
}

fn window_pane(id: u16) -> shell::ShellPaneV1 {
    shell::ShellPaneV1::Window(id)
}

/// What the panes show and where, as a layout of the sample surface places them.
fn placed(l: &ShellLayoutV1) -> Vec<(shell::ShellPaneV1, ShellRect)> {
    l.panes
        .iter()
        .flatten()
        .map(|place| (place.shows, place.rect))
        .collect()
}

#[test]
fn panes_are_a_tree_that_is_split_emptied_and_rearranged() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let shown =
        |panes: &ShellPanesV1| -> Vec<Pane> { panes.leaves().into_iter().flatten().collect() };
    // A pair: the new pane on the side that was asked for.
    let pair = ShellPanesV1::pair(Pane::Terminal, window_pane(40), Side::Right);
    assert_eq!(shown(&pair), vec![Pane::Terminal, window_pane(40)]);
    assert_eq!(
        shown(&ShellPanesV1::pair(
            Pane::Terminal,
            window_pane(40),
            Side::Left
        )),
        vec![window_pane(40), Pane::Terminal]
    );
    // Splitting a pane puts the new one beside what it showed; up to four.
    let three = pair.split(1, Side::Bottom, window_pane(41)).unwrap();
    assert_eq!(
        shown(&three),
        vec![Pane::Terminal, window_pane(40), window_pane(41)]
    );
    let four = three.split(0, Side::Top, window_pane(42)).unwrap();
    assert_eq!(
        shown(&four),
        vec![
            window_pane(42),
            Pane::Terminal,
            window_pane(40),
            window_pane(41)
        ]
    );
    assert_eq!(four.count(), shell::SHELL_MAX_PANES);
    assert_eq!(four.split(0, Side::Left, window_pane(43)), None);
    assert_eq!(pair.split(5, Side::Left, window_pane(43)), None);
    // Taking a pane out gives its room to its neighbor; one pane alone is no split.
    assert_eq!(shown(&four.without(0).unwrap()), shown(&three));
    assert_eq!(four.without(0).unwrap(), three);
    assert_eq!(
        shown(&three.without(1).unwrap()),
        vec![Pane::Terminal, window_pane(41)]
    );
    assert_eq!(three.without(2).unwrap(), pair);
    assert_eq!(pair.without(0), None);
    // Showing something in a pane: what was shown elsewhere trades places.
    let swapped = three.showing(0, window_pane(41)).unwrap();
    assert_eq!(
        shown(&swapped),
        vec![window_pane(41), window_pane(40), Pane::Terminal]
    );
    let replaced = three.showing(1, window_pane(50)).unwrap();
    assert_eq!(
        shown(&replaced),
        vec![Pane::Terminal, window_pane(50), window_pane(41)]
    );
    // Moving something to a side of a pane takes it out of where it was.
    let moved = three.moved(0, Side::Left, window_pane(41)).unwrap();
    assert_eq!(
        shown(&moved),
        vec![window_pane(41), Pane::Terminal, window_pane(40)]
    );
    assert_eq!(
        three.moved(1, Side::Left, window_pane(40)),
        None,
        "onto itself"
    );
    let turned = pair.moved(0, Side::Top, window_pane(40)).unwrap();
    assert_eq!(shown(&turned), vec![window_pane(40), Pane::Terminal]);
    assert_ne!(
        turned,
        ShellPanesV1::pair(Pane::Terminal, window_pane(40), Side::Left)
    );
    // The places fill the area exactly, with the gap between the parts.
    let area = ShellRect {
        x: 10,
        y: 20,
        w: 806,
        h: 606,
    };
    let (places, dividers) = four.places(area, 6);
    let rects: Vec<ShellRect> = places.iter().flatten().map(|p| p.rect).collect();
    assert_eq!(rects.len(), 4);
    assert_eq!(dividers.iter().flatten().count(), 3);
    let covered: i64 = rects.iter().map(|r| r.w as i64 * r.h as i64).sum::<i64>()
        + dividers
            .iter()
            .flatten()
            .map(|d| d.rect.w as i64 * d.rect.h as i64)
            .sum::<i64>();
    assert_eq!(covered, area.w as i64 * area.h as i64);
    for (at, r) in rects.iter().enumerate() {
        assert!(inside(area, *r), "{r:?}");
        assert!(rects.iter().skip(at + 1).all(|other| !r.intersects(*other)));
    }
    // A boundary carried somewhere gives its first part that share, within bounds.
    let (_, dividers) = pair.places(area, 6);
    let divider = dividers[0].unwrap();
    assert_eq!(divider.share_at(area.x + 400, 0), 500);
    assert_eq!(divider.share_at(area.x + 600, 0), 750);
    assert_eq!(divider.share_at(area.x, 0), 200);
    assert_eq!(divider.share_at(area.right(), 0), 800);
    let wide = pair.with_share(0, 750).unwrap();
    let (places, _) = wide.places(area, 6);
    assert_eq!(places[0].unwrap().rect.w, 600);
    assert_eq!(pair.with_share(3, 500), None);
}

#[test]
fn the_work_area_is_laid_out_in_panes() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let whole = layout(1280, 720);
    assert!(!whole.paned());
    assert_eq!(whole.tile_rect_of(40), Some(whole.main));
    assert_eq!(whole.work_area(), whole.main);
    for side in Side::ALL {
        let l = whole.with_panes(Some(ShellPanesV1::pair(
            Pane::Terminal,
            window_pane(40),
            side,
        )));
        assert!(l.paned(), "{side:?}");
        assert_eq!(l.work_area(), whole.main);
        // The terminal's pane is `main`, the window's is where it is a tile.
        let tile = l.tile_rect_of(40).expect("a pane for the window");
        assert!(!l.main.intersects(tile), "{side:?}");
        assert!(placed(&l).contains(&(Pane::Terminal, l.main)));
        assert_eq!(l.tile_rect_of(41), None, "a window no pane shows");
        match side {
            Side::Left => assert!(tile.x == whole.main.x && tile.right() < l.main.x),
            Side::Right => assert!(tile.right() == whole.main.right() && l.main.right() < tile.x),
            Side::Top => assert!(tile.y == whole.main.y && tile.bottom() < l.main.y),
            Side::Bottom => {
                assert!(tile.bottom() == whole.main.bottom() && l.main.bottom() < tile.y)
            }
        }
        // The terminal's grid is inside its pane, in whole cells.
        let term = l.term.expect("terminal grid");
        assert!(inside(l.main, term), "{side:?}");
        // The window's pane is a tile of the work area's ground and the
        // terminal's is its card, with a gap between them that is nobody's.
        let frame = base(&l);
        let at =
            |r: ShellRect| frame[((r.y + r.h / 2) * l.w + r.x + r.w / 2) as usize] & 0x00ff_ffff;
        let rgb = |[r, g, b]: [u8; 3]| u32::from_be_bytes([0, r, g, b]);
        assert_eq!(at(tile), rgb(ShellThemeV1::MIDNIGHT.tile), "{side:?}");
        assert_eq!(at(l.main), rgb(ShellThemeV1::MIDNIGHT.card), "{side:?}");
        let gap = l.dividers[0].expect("a boundary").rect;
        assert!(base(&whole) != frame);
        assert!(!gap.intersects(tile) && !gap.intersects(l.main));
        // Going there and back is a move of the layout: its parts slide.
        assert!(shell::shell_layout_slides(&whole, &l));
        assert_eq!(shell::shell_layout_between(&whole, &l, 1.0), l);
    }
    // Windows alone: the terminal has no pane and no grid in the tile view.
    let windows = ShellPanesV1::pair(window_pane(40), window_pane(41), Side::Right);
    let l = whole.with_panes(Some(windows)).with_view(ShellViewV1::Tile);
    assert!(l.paned());
    assert_eq!(l.term, None);
    assert!(l.tile_rect_of(40).is_some() && l.tile_rect_of(41).is_some());
    assert!(
        !l.tile_rect_of(40)
            .unwrap()
            .intersects(l.tile_rect_of(41).unwrap())
    );
    // Four panes on the sample surface.
    let four = ShellPanesV1::pair(Pane::Terminal, window_pane(40), Side::Right)
        .split(1, Side::Bottom, window_pane(41))
        .and_then(|p| p.split(0, Side::Bottom, window_pane(42)))
        .unwrap();
    let l = whole.with_panes(Some(four));
    assert!(l.paned());
    assert_eq!(placed(&l).len(), 4);
    // Another view than the terminal or a tile takes the whole area back,
    // and a surface without room for the panes stays whole.
    let system = whole
        .with_panes(Some(ShellPanesV1::pair(
            Pane::Terminal,
            window_pane(40),
            Side::Right,
        )))
        .with_view(ShellViewV1::System);
    assert!(!system.paned());
    assert_eq!(system.main, whole.main);
    let small = layout(900, 380);
    assert!(
        !small
            .with_panes(Some(ShellPanesV1::pair(
                Pane::Terminal,
                window_pane(40),
                Side::Right
            )))
            .paned()
    );
}

fn sample_chrome() -> shell::ShellChromeV1 {
    shell::ShellChromeV1 {
        title_h: 22,
        title_bg: [[0x14, 0x1B, 0x26], [0x1B, 0x24, 0x33]],
        title_ink: [[0x86, 0x93, 0xA5], [0xE8, 0xEE, 0xF5]],
        hairline: [0x0D, 0x13, 0x1C],
        border: [[0x23, 0x2C, 0x3A], [0x34, 0x42, 0x58]],
    }
}

#[test]
fn the_terminals_pane_is_framed_like_a_window_while_the_work_area_is_split() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let pair = ShellPanesV1::pair(Pane::Terminal, window_pane(360), Side::Right);
    let whole = layout(1280, 720).with_chrome(sample_chrome());
    // One work area has no band: the terminal is the work area itself.
    assert_eq!(whole.terminal_band(), ShellRect::EMPTY);
    assert_eq!(
        shell::shell_region_rect(&whole, REGION_TERMINAL),
        ShellRect::EMPTY
    );
    let l = whole.with_panes(Some(pair));
    // The whole pane is the frame; the band is the strip along its top.
    assert_eq!(l.terminal_frame(), l.main);
    assert_eq!(shell::shell_region_rect(&l, REGION_TERMINAL), l.main);
    let band = l.terminal_band();
    assert_eq!(
        (band.x, band.y, band.w, band.h),
        (l.main.x, l.main.y, l.main.w, 23)
    );
    // The grid starts under the band and stays inside the pane.
    let term = l.term.unwrap();
    assert!(term.y >= band.bottom() && inside(l.main, term));
    // Without a frame handed over, the pane is a plain tile with more room.
    let plain = layout(1280, 720).with_panes(Some(pair));
    assert_eq!(plain.terminal_band(), ShellRect::EMPTY);
    assert!(plain.term.unwrap().h >= term.h);
    // Windows alone: no band, the terminal has no pane.
    let windows = ShellPanesV1::pair(window_pane(360), window_pane(41), Side::Right);
    assert_eq!(
        whole.with_panes(Some(windows)).terminal_band(),
        ShellRect::EMPTY
    );
    // The frame shows who has the keyboard, like a window's, and only it
    // and the tabs are drawn again for that.
    let mut on_terminal = sample_snapshot();
    on_terminal.windows[0].focused = false;
    let mut on_window = on_terminal;
    on_window.windows[0].focused = true;
    let changed = shell::shell_region_changes(&l, &on_terminal, &on_window);
    assert!(changed[REGION_TERMINAL] && changed[REGION_TABS]);
    assert!(!shell::shell_region_changes(&whole, &on_terminal, &on_window)[REGION_TERMINAL]);
    let px = |frame: &[u32], x: i32, y: i32| frame[(y * l.w + x) as usize] & 0x00ff_ffff;
    let (lit, dim) = (render(&l, &on_terminal), render(&l, &on_window));
    let chrome = sample_chrome();
    let rgb = |c: [u8; 3]| (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
    let (bx, by) = (band.x + 8, band.y + 6);
    assert_eq!(px(&lit, bx, by), rgb(chrome.title_bg[1]));
    assert_eq!(px(&dim, bx, by), rgb(chrome.title_bg[0]));
    assert_eq!(px(&lit, bx, band.bottom() - 1), rgb(chrome.hairline));
    // The title is written in the middle of the band.
    let mid = band.x + band.w / 2;
    let written = (band.y + 2..band.bottom() - 2)
        .any(|y| (mid - 30..mid + 30).any(|x| px(&lit, x, y) != rgb(chrome.title_bg[1])));
    assert!(written);
    // The border goes all the way round in the window manager's color for
    // who has the keyboard.
    let (mx, my) = (l.main.x + l.main.w / 2, l.main.y + l.main.h / 2);
    let sides = [
        (mx, l.main.y),
        (mx, l.main.bottom() - 1),
        (l.main.x, my),
        (l.main.right() - 1, my),
        (l.main.x, band.y + 14),
    ];
    for (x, y) in sides {
        assert_eq!(px(&lit, x, y), rgb(chrome.border[1]), "lit at {x},{y}");
        assert_eq!(px(&dim, x, y), rgb(chrome.border[0]), "dim at {x},{y}");
    }
    // The corners are rounded like a window's: outside the arc the ground
    // shows, as it does around a plain tile, and the border follows the arc.
    let tile = render(&plain, &on_terminal);
    let corners = [
        (l.main.x, l.main.y),
        (l.main.right() - 1, l.main.y),
        (l.main.x, l.main.bottom() - 1),
        (l.main.right() - 1, l.main.bottom() - 1),
    ];
    for (x, y) in corners {
        assert_eq!(px(&lit, x, y), px(&tile, x, y), "corner at {x},{y}");
        assert_ne!(px(&lit, x, y), rgb(chrome.border[1]));
    }
    // On the diagonal from a corner lies the arc: at the bottom it is the
    // only thing there that follows the keyboard.
    let x1 = l.main.right() - 3;
    for right in [false, true] {
        let follows = (0..i32::from(l.theme.radius)).any(|by| {
            let x = if right {
                l.main.right() - 1 - by
            } else {
                l.main.x + by
            };
            let y = l.main.bottom() - 1 - by;
            px(&lit, x, y) != px(&dim, x, y)
        });
        assert!(follows, "the arc at the bottom, right: {right}");
    }
    assert_ne!(
        px(&lit, l.main.x + 2, l.main.y + 2),
        rgb(chrome.title_bg[1])
    );
    assert_ne!(px(&lit, x1, l.main.y + 2), rgb(chrome.title_bg[1]));
    // Drawn again and again, the frame stays the same: nothing piles up.
    let mut again = lit.clone();
    let base = base(&l);
    let mut all = [false; shell::SHELL_REGION_COUNT];
    all[REGION_TERMINAL] = true;
    for _ in 0..3 {
        shell::shell_redraw_regions(&mut again, &base, &l, &on_terminal, &all);
    }
    assert!(again == lit);
}

#[test]
fn a_tab_carried_onto_a_pane_goes_into_the_work_area_there() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let l = layout(1280, 720);
    let mut snap = sample_snapshot();
    snap.ui.pressed = ShellHitV1::Tab(Some(360));
    let area = l.work_area();
    let at = |l: &ShellLayoutV1, snap: &ShellSnapshotV1, r: ShellRect, fx: f32, fy: f32| {
        shell::shell_hit(
            l,
            snap,
            r.x + (r.w as f32 * fx) as i32,
            r.y + (r.h as f32 * fy) as i32,
        )
    };
    let zone = |pane, side| ShellHitV1::Zone { pane, side };
    // One work area is pane 0: its edges and its middle.
    assert_eq!(at(&l, &snap, area, 0.05, 0.5), zone(0, Some(Side::Left)));
    assert_eq!(at(&l, &snap, area, 0.95, 0.5), zone(0, Some(Side::Right)));
    assert_eq!(at(&l, &snap, area, 0.5, 0.05), zone(0, Some(Side::Top)));
    assert_eq!(at(&l, &snap, area, 0.5, 0.95), zone(0, Some(Side::Bottom)));
    assert_eq!(at(&l, &snap, area, 0.5, 0.5), zone(0, None));
    // Without a tab in hand the work area is the terminal's, no part of the shell.
    let rest = sample_snapshot();
    assert_eq!(at(&l, &rest, area, 0.5, 0.5), ShellHitV1::None);
    // Onto an edge the window becomes a tile beside the terminal and gets
    // the keyboard; onto the middle it takes the whole area.
    let cfg = MEASURING;
    let mut state = ShellUiV1::REST;
    state.view = ShellViewV1::System;
    state.pressed = ShellHitV1::Tab(Some(360));
    let out = shell::shell_release(cfg, state, zone(0, Some(Side::Right)));
    let pair = ShellPanesV1::pair(Pane::Terminal, window_pane(360), Side::Right);
    assert_eq!(out.tile, Some((360, true)));
    assert_eq!(out.focus, Some(ShellFocusV1::WindowId(360)));
    assert_eq!(out.ui.panes, Some(pair));
    assert_eq!(out.ui.view, ShellViewV1::Terminal);
    assert_eq!((out.close, out.reorder), (None, None));
    let out = shell::shell_release(cfg, state, zone(0, None));
    assert_eq!((out.tile, out.ui.panes), (Some((360, true)), None));
    // Split, each pane has its own zones; another window goes beside the one it is carried to.
    let split = l.with_panes(Some(pair));
    let window_rect = split.tile_rect_of(360).unwrap();
    let mut carrying = snap;
    carrying.ui.panes = Some(pair);
    carrying.ui.pressed = ShellHitV1::Tab(Some(41));
    assert_eq!(
        at(&split, &carrying, window_rect, 0.5, 0.95),
        zone(1, Some(Side::Bottom))
    );
    assert_eq!(at(&split, &carrying, split.main, 0.5, 0.5), zone(0, None));
    state.panes = Some(pair);
    state.pressed = ShellHitV1::Tab(Some(41));
    let out = shell::shell_release(cfg, state, zone(1, Some(Side::Bottom)));
    let three = pair.split(1, Side::Bottom, window_pane(41)).unwrap();
    assert_eq!((out.ui.panes, out.tile), (Some(three), Some((41, true))));
    // Onto the middle of a pane it takes that pane's place: the window
    // that was there has no pane any more.
    let out = shell::shell_release(cfg, state, zone(1, None));
    assert_eq!(
        out.ui.panes,
        Some(ShellPanesV1::pair(
            Pane::Terminal,
            window_pane(41),
            Side::Right
        ))
    );
    // A window that has a pane trades places with the pane it is carried to.
    state.panes = Some(three);
    state.pressed = ShellHitV1::Tab(Some(41));
    let out = shell::shell_release(cfg, state, zone(0, None));
    assert_eq!(out.ui.panes, three.showing(0, window_pane(41)));
    // The terminal's tab can be carried into the panes too, and picking it
    // while it has no pane gives it the whole work area back.
    let windows = ShellPanesV1::pair(window_pane(360), window_pane(41), Side::Right);
    state.panes = Some(windows);
    state.pressed = ShellHitV1::Tab(None);
    let out = shell::shell_release(cfg, state, zone(0, Some(Side::Left)));
    assert_eq!(out.ui.panes, windows.split(0, Side::Left, Pane::Terminal));
    assert_eq!((out.tile, out.focus), (None, Some(ShellFocusV1::Terminal)));
    let out = shell::shell_release(cfg, state, ShellHitV1::Tab(None));
    assert_eq!(
        (out.ui.panes, out.focus),
        (None, Some(ShellFocusV1::Terminal))
    );
    state.panes = None;
    let out = shell::shell_release(cfg, state, zone(0, Some(Side::Left)));
    assert_eq!(
        (out.ui.panes, out.focus),
        (None, None),
        "one work area is the terminal's already"
    );
    // The status bar says what letting go would do, each case in its own words.
    let mut seen = Vec::new();
    for hover in [
        ShellHitV1::None,
        ShellHitV1::CloseBand,
        zone(0, None),
        zone(0, Some(Side::Left)),
        zone(0, Some(Side::Right)),
        zone(0, Some(Side::Top)),
        zone(0, Some(Side::Bottom)),
    ] {
        let mut carrying = snap;
        carrying.ui.hover = hover;
        let frame = render(&l, &carrying);
        assert!(!seen.contains(&frame), "{hover:?} looks like another case");
        seen.push(frame);
    }
    // The palette offers the same, and a way back to one work area.
    let split = shell::shell_act(
        cfg,
        ShellUiV1::REST,
        shell::ShellActionV1::Split(360, Side::Left),
    );
    assert_eq!(split.tile, Some((360, true)));
    assert_eq!(
        split.ui.panes,
        Some(ShellPanesV1::pair(
            Pane::Terminal,
            window_pane(360),
            Side::Left
        ))
    );
    let more = shell::shell_act(cfg, split.ui, shell::ShellActionV1::Split(41, Side::Bottom));
    assert_eq!(more.ui.panes.map(|p| p.count()), Some(3));
    let whole = shell::shell_act(cfg, more.ui, shell::ShellActionV1::Unsplit);
    assert_eq!((whole.ui.panes, whole.tile), (None, None));
}

#[test]
fn a_boundary_between_panes_is_picked_up_and_left_where_it_is_let_go() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let pair = ShellPanesV1::pair(Pane::Terminal, window_pane(360), Side::Right);
    let l = layout(1280, 720).with_panes(Some(pair));
    let mut snap = sample_snapshot();
    snap.ui.panes = Some(pair);
    let gap = l.dividers[0].unwrap().rect;
    let (gx, gy) = (gap.x + gap.w / 2, gap.y + gap.h / 2);
    assert_eq!(shell::shell_hit(&l, &snap, gx, gy), ShellHitV1::Divider(0));
    // Held, it lies wherever the pointer is over the work area.
    snap.ui.pressed = ShellHitV1::Divider(0);
    let area = l.work_area();
    let ShellHitV1::DividerAt(0, share) = shell::shell_hit(&l, &snap, area.x + area.w * 3 / 4, gy)
    else {
        panic!("no place for the boundary");
    };
    assert!((740..=760).contains(&share), "{share}");
    assert_eq!(shell::shell_hit(&l, &snap, 4, 4), ShellHitV1::None);
    // Carried too far it stops where every pane still has room: here the
    // terminal needs its forty columns.
    let ShellHitV1::DividerAt(0, least) = shell::shell_hit(&l, &snap, area.x + 4, gy) else {
        panic!("no place for the boundary");
    };
    assert!(least > 200 && least < 500, "{least}");
    assert!(l.panes_fit(pair.with_share(0, least).unwrap()));
    assert!(!l.panes_fit(pair.with_share(0, least - 20).unwrap()));
    // Let go, the split takes that share and the panes move.
    let cfg = MEASURING;
    let mut state = ShellUiV1::REST;
    state.panes = Some(pair);
    state.pressed = ShellHitV1::Divider(0);
    let out = shell::shell_release(cfg, state, ShellHitV1::DividerAt(0, share));
    assert_eq!(out.ui.panes, pair.with_share(0, share));
    let wider = layout(1280, 720).with_panes(out.ui.panes);
    assert!(wider.main.w > l.main.w);
    assert!(shell::shell_layout_slides(&l, &wider));
    // Let go outside the work area, nothing changes.
    let out = shell::shell_release(cfg, state, ShellHitV1::None);
    assert_eq!(out.ui.panes, Some(pair));
    // The status bar says where it would lie.
    let held = render(&l, &snap);
    let mut over = snap;
    over.ui.hover = ShellHitV1::DividerAt(0, share);
    assert!(shell::shell_region_changes(&l, &snap, &over)[REGION_STATUS]);
    assert!(render(&l, &over) != held);
    // It says the share in whole percent and is drawn again only when that
    // number changes, not for every pixel the boundary is carried.
    let at = |share: u16| {
        let mut s = snap;
        s.ui.hover = ShellHitV1::DividerAt(0, share);
        s
    };
    assert!(!shell::shell_region_changes(&l, &at(501), &at(503))[REGION_STATUS]);
    assert!(shell::shell_region_changes(&l, &at(501), &at(512))[REGION_STATUS]);
}

/// The pixels of the tabs' region in a frame.
fn tabs_px(l: &ShellLayoutV1, frame: &[u32]) -> Vec<u32> {
    let r = shell::shell_region_rect(l, REGION_TABS);
    (r.y..r.bottom())
        .flat_map(|y| {
            let row = (y * l.w) as usize;
            frame[row + r.x as usize..row + r.right() as usize].to_vec()
        })
        .collect()
}

#[test]
fn the_windows_view_lists_the_windows_to_pick_one() {
    let (l, mut snap) = viewing(layout(1280, 720), ShellViewV1::Windows);
    snap.window_count = 3;
    for (at, window) in snap.windows.iter_mut().take(3).enumerate() {
        *window = ShellWindowV1 {
            id: 20 + at as u16,
            title: ["editor", "browser", "hello_world"][at],
            focused: at == 1,
            visible: true,
            external: true,
            tiled: false,
        };
    }
    let mut cards = Vec::new();
    for y in (l.main.y..l.main.bottom()).step_by(3) {
        for x in (l.main.x..l.main.right()).step_by(3) {
            if let ShellHitV1::WindowCard(at) = shell::shell_hit(&l, &snap, x, y) {
                if !cards.contains(&at) {
                    cards.push(at);
                }
            }
        }
    }
    // The terminal first, as in the row of tabs.
    assert_eq!(cards, vec![None, Some(20), Some(21), Some(22)]);
    let card = |id| ShellHitV1::WindowCard(Some(id));
    let mut state = snap.ui;
    state.pressed = card(22);
    let picked = shell::shell_release(MEASURING, state, card(22));
    assert_eq!(picked.focus, Some(ShellFocusV1::WindowId(22)));
    assert_eq!(picked.ui.view, ShellViewV1::Terminal);
    // The terminal's card brings the terminal back, with the whole work
    // area when the panes have none for it.
    let terminal = ShellHitV1::WindowCard(None);
    state.pressed = terminal;
    let back = shell::shell_release(MEASURING, state, terminal);
    assert_eq!(back.focus, Some(ShellFocusV1::Terminal));
    assert_eq!(back.ui.view, ShellViewV1::Terminal);
    let mut paned = state;
    paned.panes = Some(shell::ShellPanesV1::pair(
        window_pane(20),
        window_pane(21),
        shell::ShellSplitSideV1::Right,
    ));
    let whole = shell::shell_release(MEASURING, paned, terminal);
    assert_eq!(whole.ui.panes, None);
    paned.pressed = card(22);
    assert_eq!(
        shell::shell_release(MEASURING, paned, card(22)).ui.panes,
        paned.panes
    );
    // A different window now under the pointer cannot inherit its press.
    state.pressed = card(20);
    assert_eq!(shell::shell_release(MEASURING, state, card(21)).focus, None);
    assert_eq!(shell::shell_release(MEASURING, state, terminal).focus, None);
    state.pressed = ShellHitV1::Tab(Some(20));
    assert_eq!(
        shell::shell_release(MEASURING, state, ShellHitV1::Tab(Some(21))).focus,
        None
    );
    // Pointing at a card shows on that card.
    let mut pointed = snap;
    pointed.ui.hover = card(20);
    assert!(shell::shell_region_changes(&l, &snap, &pointed)[REGION_VIEW]);
    assert!(render(&l, &snap) != render(&l, &pointed));
    pointed.ui.hover = terminal;
    assert!(shell::shell_region_changes(&l, &snap, &pointed)[REGION_VIEW]);
    assert!(render(&l, &snap) != render(&l, &pointed));
    // The card of whoever has the keyboard says so: the view is drawn
    // again when the keyboard goes from a window to the terminal.
    let mut unfocused = snap;
    unfocused.windows[1].focused = false;
    assert!(shell::shell_region_changes(&l, &snap, &unfocused)[REGION_VIEW]);
    assert!(render(&l, &snap) != render(&l, &unfocused));
    // No windows: the view says so, and only the terminal can be picked.
    let mut none = snap;
    none.window_count = 0;
    assert!(render(&l, &none) != render(&l, &snap));
    let mut seen = Vec::new();
    for y in (l.main.y..l.main.bottom()).step_by(5) {
        for x in (l.main.x..l.main.right()).step_by(5) {
            let hit = shell::shell_hit(&l, &none, x, y);
            if !seen.contains(&hit) {
                seen.push(hit);
            }
        }
    }
    seen.sort_by_key(|hit| *hit == ShellHitV1::Sheet);
    assert_eq!(seen, vec![terminal, ShellHitV1::Sheet]);
}

#[test]
fn the_palette_offers_the_views_and_the_rail() {
    let cfg = MEASURING;
    let titles = |state: &ShellUiV1| -> Vec<String> {
        shell::shell_palette_entries(&cfg, state)
            .into_iter()
            .map(|(_, title)| title)
            .collect()
    };
    let rest = ShellUiV1::REST;
    let listed = titles(&rest);
    assert!(listed.contains(&"表示: 窓".to_string()));
    assert!(listed.contains(&"システム".to_string()));
    assert!(listed.contains(&"システム: 動いているもの".to_string()));
    assert!(!listed.contains(&"表示: 端末".to_string()));
    assert!(listed.contains(&"左の列: 隠す".to_string()));
    let mut elsewhere = rest;
    elsewhere.view = ShellViewV1::System;
    assert!(titles(&elsewhere).contains(&"表示: 端末".to_string()));
    let shown = shell::shell_act(cfg, rest, shell::ShellActionV1::View(ShellViewV1::System));
    assert_eq!((shown.ui.view, shown.focus), (ShellViewV1::System, None));
    let back = shell::shell_act(
        cfg,
        shown.ui,
        shell::ShellActionV1::View(ShellViewV1::Terminal),
    );
    assert_eq!(back.focus, Some(ShellFocusV1::Terminal));
    let hidden = shell::shell_act(cfg, rest, shell::ShellActionV1::Rail(false));
    assert!(!hidden.cfg.rail);
}

#[test]
fn a_move_drawn_inside_its_cover_matches_a_full_render() {
    use ShellPanelKindV1::*;
    let base_cfg = MEASURING;
    let mut editing = sample_snapshot();
    editing.ui.edit = true;
    for (name, from_cfg, to_cfg, snap) in [
        (
            "reorder",
            base_cfg,
            base_cfg.with_panel_dropped(Frame, Leases),
            sample_snapshot(),
        ),
        (
            "hide while editing",
            base_cfg,
            base_cfg.with_panel_enabled(Services, false),
            editing,
        ),
        (
            "column on the left: show",
            base_cfg
                .with_side(ShellSideV1::Left)
                .with_panel_enabled(Leases, false),
            base_cfg.with_side(ShellSideV1::Left),
            sample_snapshot(),
        ),
    ] {
        for (w, h) in SIZES {
            let from = layout_with(w, h, &from_cfg, true).unwrap();
            let to = layout_with(w, h, &to_cfg, true).unwrap();
            let cover = shell::shell_slide_cover(&from, &to);
            assert!(cover[0].w < to.w, "{name}: this move keeps the work area");
            // The ground: the layout the move ends in, without its panels.
            let mut bare = to;
            bare.panels = [None; shell::SHELL_PANEL_KIND_COUNT];
            let ground = base(&bare);
            // The surface shows the layout before, with terminal text that
            // exists nowhere else.
            let mut screen = render(&from, &snap);
            write_terminal_text(&mut screen, &from);
            let terminal = grid_pixels(&screen, &from);
            for step in 1..=8u32 {
                let between = shell::shell_layout_between(
                    &from,
                    &to,
                    shell::shell_slide_progress(step * 125),
                );
                shell::shell_redraw_cover(&mut screen, &ground, &between, &snap, &cover);
                let mut expected = render(&between, &snap);
                write_terminal_text(&mut expected, &from);
                assert!(
                    screen == expected,
                    "{name} at {w}x{h}: step {step} differs from a full render"
                );
                assert_eq!(grid_pixels(&screen, &from), terminal, "{name} at {w}x{h}");
            }
        }
    }
}

// ---- launch entries -----------------------------------------------------------

fn app(id: &str, definition: &str) -> shell::ShellAppV1 {
    shell::parse_shell_app(id, definition).unwrap()
}

#[test]
fn launch_entries_are_part_of_the_composition_and_of_its_text() {
    let files = app("files", "Files | spawn-elf /bin/files --all");
    assert_eq!(files.title.as_str(), "Files");
    assert_eq!(files.command.as_str(), "spawn-elf /bin/files --all");
    // A command keeps `=` and further `|`; only the first bar separates.
    let gtk = app(
        "gtk",
        "GTK demo | import oci /b/demo profile=gtk4_relaxed | x",
    );
    assert_eq!(
        gtk.command.as_str(),
        "import oci /b/demo profile=gtk4_relaxed | x"
    );

    let cfg = MEASURING
        .with_app(files)
        .and_then(|c| c.with_app(gtk))
        .unwrap();
    assert!(cfg.is_valid());
    assert_eq!(cfg.apps().count(), 2);
    let text = config_text(&cfg);
    assert!(
        text.contains("app.files = Files | spawn-elf /bin/files --all\n"),
        "{text}"
    );
    assert_eq!(shell::parse_shell_config(&text), Ok(cfg));
    // The default composition has none and writes none.
    assert!(!config_text(&MEASURING).contains("app."));

    // The same id replaces in place; removing moves the rest up.
    let renamed = cfg.with_app(app("files", "Finder | spawn")).unwrap();
    assert_eq!(renamed.apps().count(), 2);
    assert_eq!(renamed.apps[0].title.as_str(), "Finder");
    let removed = cfg.without_app("files").unwrap();
    assert_eq!(removed.apps[0], gtk);
    assert!(removed.is_valid());
    assert_eq!(cfg.without_app("nothing"), None);

    // Eight entries at most.
    let mut full = MEASURING;
    for at in 0..shell::SHELL_APP_SLOTS {
        full = full.with_app(app(&format!("a{at}"), "T | c")).unwrap();
    }
    assert_eq!(full.with_app(app("more", "T | c")), None);
    assert!(full.with_app(app("a3", "Again | c")).is_some());

    // What cannot be read is refused with a reason.
    for (id, definition) in [
        ("files", "no bar"),
        ("files", " | spawn"),
        ("files", "Files | "),
        ("fi les", "Files | spawn"),
        ("thirteenchars", "Files | spawn"),
        ("files", "Files | caf\u{e9}"),
    ] {
        assert!(
            shell::parse_shell_app(id, definition).is_err(),
            "{id}: {definition}"
        );
    }
    assert!(shell::parse_shell_app("files", &format!("F | {}", "c".repeat(161))).is_err());
    assert!(shell::parse_shell_app("files", &format!("F | {}", "c".repeat(160))).is_ok());
    for refused in [
        "app.files = Files | a\napp.files = Files | b\n",
        "app.files = Files\n",
    ] {
        assert!(shell::parse_shell_config(refused).is_err(), "{refused}");
    }
    let nine: String = (0..9).map(|at| format!("app.a{at} = T | c\n")).collect();
    assert!(shell::parse_shell_config(&nine).is_err());
}

#[test]
fn the_palette_starts_launch_entries_by_handing_their_command_line_over() {
    let cfg = MEASURING
        .with_app(app("files", "Files | spawn-elf /bin/files"))
        .and_then(|c| c.with_app(app("probe", "Window probe | spawn")))
        .unwrap();
    let open = palette_open(cfg, false);
    // What can be started is listed first.
    assert_eq!(
        titles(&open)[..3],
        ["開く: Files", "開く: Window probe", "新しい端末"]
    );
    let chosen = typed(cfg, open, "probe");
    assert_eq!(titles(&chosen), vec!["開く: Window probe"]);
    let ran = shell::shell_palette_key(cfg, chosen, Key::Enter);
    assert_eq!(
        ran.run.map(|c| c.as_str().to_string()),
        Some("spawn".into())
    );
    assert_eq!(ran.cfg, cfg, "starting something changes no composition");
    assert_eq!(ran.ui.palette, None);
    assert_eq!(ran.focus, Some(shell::ShellFocusV1::Terminal));

    // From another view the work area comes back to the terminal, where
    // the command prints.
    let mut elsewhere = open;
    elsewhere.view = ShellViewV1::System;
    let ran = shell::shell_act(cfg, elsewhere, ShellActionV1::Launch(0));
    assert_eq!(ran.ui.view, ShellViewV1::Terminal);
    assert_eq!(
        ran.run.map(|c| c.as_str().to_string()),
        Some("spawn-elf /bin/files".into())
    );
    // A slot nothing is defined in starts nothing.
    let nothing = shell::shell_act(cfg, elsewhere, ShellActionV1::Launch(5));
    assert_eq!((nothing.run, nothing.ui.view), (None, ShellViewV1::System));
    // Nothing else the palette does hands a command line over.
    for (action, title) in palette_entries(&cfg, false) {
        let outcome = shell::shell_act(cfg, open, action);
        assert_eq!(
            outcome.run.is_some(),
            matches!(action, ShellActionV1::Launch(_) | ShellActionV1::Changes),
            "{title}"
        );
        // Only one entry opens a terminal, in a window of its own.
        assert_eq!(
            outcome.open,
            matches!(action, ShellActionV1::NewWindow),
            "{title}"
        );
    }
    for (action, io) in [
        (ShellActionV1::ShutDown, shell::ShellIoV1::ShutDown),
        (ShellActionV1::Restart, shell::ShellIoV1::Restart),
    ] {
        assert!(
            palette_entries(&cfg, false)
                .iter()
                .any(|(a, _)| *a == action)
        );
        let outcome = shell::shell_act(cfg, elsewhere, action);
        assert_eq!(outcome.run, None);
        assert_eq!(outcome.io, None);
        assert_eq!(
            shell::shell_palette_key(cfg, outcome.ui, Key::Enter).io,
            None
        );
        let second = shell::shell_palette_key(cfg, outcome.ui, Key::Down);
        assert_eq!(
            shell::shell_palette_key(cfg, second.ui, Key::Enter).io,
            Some(io)
        );
        assert_eq!(outcome.cfg, cfg);
        // The answer says what the entry said.
        let entries = palette_entries(&cfg, false);
        let (_, entry) = entries.iter().find(|(a, _)| *a == action).unwrap();
        let answers = titles(&outcome.ui);
        assert_eq!(answers[0], "やめる");
        assert!(answers[1].starts_with(entry.as_str()), "{answers:?}");
    }
    // They are found by the words of the terminal's commands too.
    let open = palette_open(cfg, false);
    for (query, title) in [
        ("shutdown", "電源を切る"),
        ("poweroff", "電源を切る"),
        ("shut down", "電源を切る"),
        ("restart", "再起動"),
    ] {
        assert_eq!(titles(&typed(cfg, open, query))[0], title, "{query}");
    }
}

#[test]
fn every_window_can_be_moved_hidden_and_closed_from_the_palette() {
    let cfg = ShellConfigV1::DEFAULT;
    let window = |id, title, focused, visible| ShellWindowV1 {
        id,
        title,
        focused,
        visible,
        external: false,
        tiled: false,
    };
    let windows = [
        window(44, "端末 2", true, true),
        window(45, "端末 3", false, false),
    ];
    let mut open = palette_open(cfg, false);
    open.palette = open
        .palette
        .map(|palette| palette.with_windows(&cfg, &open, &windows));
    let chosen = |query: &str| shell::shell_palette_key(cfg, typed(cfg, open, query), Key::Enter);
    // The entry of the window that has the keyboard names the key.
    let move_or = titles(&typed(cfg, open, "move or"));
    assert_eq!(
        move_or,
        [
            "移動・大きさの変更: 端末 2 (F6)",
            "移動・大きさの変更: 端末 3"
        ]
    );
    assert_eq!(chosen("move or resize: terminal 3").arrange, Some(45));
    let minimized = chosen("minimize");
    assert_eq!(minimized.minimize, Some(44));
    assert_eq!((minimized.close, minimized.open), (None, false));
    // One that is out of view already is not offered.
    assert_eq!(titles(&typed(cfg, open, "minimize")).len(), 1);
    let closed = chosen("close: terminal 3");
    assert_eq!((closed.close, closed.minimize), (Some(45), None));
    assert_eq!(
        titles(&typed(cfg, open, "close: terminal 2")),
        ["閉じる: 端末 2 (Alt+F4)"]
    );
    // A new terminal comes to the terminal's view, whatever was shown.
    let mut elsewhere = open;
    elsewhere.view = ShellViewV1::System;
    let opened = shell::shell_act(cfg, elsewhere, ShellActionV1::NewWindow);
    assert!(opened.open && opened.run.is_none());
    assert_eq!(opened.ui.view, ShellViewV1::Terminal);
}

#[test]
fn a_menu_offers_what_can_be_done_with_what_was_pressed() {
    use shell::{
        ShellMenuAboutV1 as About, ShellMenuDoV1 as Do, ShellMenuTargetV1 as Target, shell_menu,
    };
    let labels = |target, about| -> Vec<&'static str> {
        shell_menu(target, about)
            .items()
            .map(|item| item.label)
            .collect()
    };
    let plain = About::default();
    assert_eq!(
        labels(Target::Terminal(None), plain),
        ["写す", "貼り付ける", "新しい端末"]
    );
    assert_eq!(
        labels(Target::Tab(Some(44)), plain),
        [
            "表示する",
            "タイルにする",
            "右に分ける",
            "下に分ける",
            "移動・大きさの変更",
            "最小化",
            "閉じる"
        ]
    );
    let tile = About {
        tiled: true,
        paned: true,
        ..plain
    };
    assert_eq!(labels(Target::Terminal(Some(44)), tile)[2], "浮かせる");
    assert!(labels(Target::Tab(None), tile).contains(&"作業領域を一枚に"));
    assert_eq!(
        labels(Target::Panel(ShellPanelKindV1::Leases), plain),
        ["パネルを隠す", "パネルを編集する"]
    );
    // What has nothing to act on is there and cannot be chosen, by the
    // pointer or the keyboard.
    let menu = shell_menu(Target::Terminal(Some(44)), plain);
    assert_eq!((menu.does(0), menu.does(1)), (None, None));
    assert_eq!(menu.moved(1).chosen, Some(2));
    assert_eq!(menu.moved(-1).chosen, Some(7));
    let full = About {
        selected: true,
        clipboard: true,
        ..plain
    };
    let menu = shell_menu(Target::Terminal(Some(44)), full);
    assert_eq!(
        (menu.does(0), menu.does(1)),
        (Some(Do::Copy), Some(Do::Paste))
    );
    assert_eq!(menu.moved(1).chosen, Some(0));
    assert_eq!(menu.does(7), Some(Do::Act(ShellActionV1::CloseWindow(44))));
    // Down goes around, entry by entry.
    let mut at = menu;
    let mut seen = Vec::new();
    for _ in 0..8 {
        at = at.moved(1);
        seen.push(at.chosen.unwrap());
    }
    assert_eq!(seen, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(at.moved(1).chosen, Some(0));
}

#[test]
fn a_menu_is_on_the_screen_where_its_entries_answer_in_every_look() {
    use shell::{ShellMenuAboutV1, ShellMenuTargetV1, shell_menu};
    for preset in ShellThemePresetV1::ALL {
        let th = preset.theme();
        let menu = shell_menu(
            ShellMenuTargetV1::Terminal(Some(44)),
            ShellMenuAboutV1 {
                selected: true,
                clipboard: true,
                ..Default::default()
            },
        );
        let (w, h) = menu.size(&th);
        for press in [(0, 0), (1279, 0), (0, 719), (1279, 719), (640, 360)] {
            let (x, y) = menu.place(&th, press, (1280, 720));
            // The menu itself is on the screen; only its shadow may not be.
            for (cx, cy) in [(x + 24, y + 14), (x + w - 25, y + h - 37)] {
                assert!(
                    (0..1280).contains(&cx) && (0..720).contains(&cy),
                    "{press:?}"
                );
            }
        }
        // Every entry answers where it is drawn, and nothing beside the menu.
        let hits: Vec<Option<Option<u8>>> = (0..h).map(|y| menu.hit(&th, w / 2, y)).collect();
        for at in 0..8u8 {
            assert!(hits.contains(&Some(Some(at))), "{at}");
        }
        assert_eq!(menu.hit(&th, 2, h / 2), None);
        assert_eq!(menu.hit(&th, w / 2, h - 1), None);
        let drawn = menu.image(th, [0x7A, 0xA8, 0xFF]);
        assert_eq!((drawn.w, drawn.h), (w, h));
        // It covers what lies under it, and the choice shows.
        assert_eq!(drawn.pixel(w / 2, h / 2) >> 24, 255);
        let chosen = menu.moved(1).image(th, [0x7A, 0xA8, 0xFF]);
        assert!(drawn.px != chosen.px);
    }
}

#[test]
fn the_boundary_beside_a_tile_moves_by_the_keyboard() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let pair = ShellPanesV1::pair(Pane::Terminal, Pane::Window(44), Side::Right);
    let wider = pair.with_share_moved(Pane::Window(44), false, 50).unwrap();
    assert_eq!(Some(wider), pair.with_share(0, 550));
    // There is no boundary above or below it, and none beside a stranger.
    assert_eq!(pair.with_share_moved(Pane::Window(44), true, 50), None);
    assert_eq!(pair.with_share_moved(Pane::Window(45), false, 50), None);
    // At the limit nothing moves.
    let least = pair.with_share(0, 0).unwrap();
    assert_eq!(least.with_share_moved(Pane::Terminal, false, -50), None);
    // Of several, the one nearest around the pane moves.
    let three = pair.split(1, Side::Bottom, Pane::Window(45)).unwrap();
    let moved = three.with_share_moved(Pane::Window(45), true, 50).unwrap();
    assert_eq!(Some(moved), three.with_share(1, 550));
    let moved = three
        .with_share_moved(Pane::Window(45), false, -50)
        .unwrap();
    assert_eq!(Some(moved), three.with_share(0, 450));
}

#[test]
fn a_query_behind_the_command_sign_is_run_as_typed() {
    let cfg = MEASURING;
    let open = palette_open(cfg, false);
    // The sign alone offers nothing, and Enter does nothing.
    let sign = typed(cfg, open, ">");
    assert_eq!(sign.palette.unwrap().total, 0);
    assert_eq!(shell::shell_palette_key(cfg, sign, Key::Enter).ui, sign);
    let blank = typed(cfg, open, ">   ");
    assert_eq!(blank.palette.unwrap().total, 0);

    // A command line is the only entry, whatever it reads like.
    let line = typed(cfg, open, "> shell theme paper ");
    assert_eq!(titles(&line), vec!["実行: shell theme paper"]);
    assert_eq!(line.palette.unwrap().total, 1);
    let ran = shell::shell_palette_key(cfg, line, Key::Enter);
    assert_eq!(
        ran.run.map(|c| c.as_str().to_string()),
        Some("shell theme paper".into())
    );
    assert_eq!(ran.cfg, cfg, "the terminal runs it, not the palette");
    assert_eq!((ran.ui.palette, ran.io), (None, None));
    // A long one is still run whole, though its row shows the beginning.
    let long = format!("> echo {}", "x".repeat(70));
    let ran = shell::shell_palette_key(cfg, typed(cfg, open, &long), Key::Enter);
    assert_eq!(ran.run.unwrap().as_str(), long[2..].to_string());
    // Erasing the sign brings the entries back.
    let erased = shell::shell_palette_key(cfg, sign, Key::Backspace).ui;
    assert_eq!(titles(&erased), titles(&open));
    // The comment sign of the text form never reaches a command line.
    let hashed = typed(cfg, open, "> echo #");
    assert_eq!(hashed.palette.unwrap().total, 0);
}

#[test]
fn the_palette_offers_the_windows_that_were_open_as_it_opened() {
    let cfg = MEASURING;
    let window = |id, title, focused| ShellWindowV1 {
        id,
        title,
        focused,
        visible: true,
        external: true,
        tiled: false,
    };
    let windows = [
        window(360, "wayland probe", true),
        window(361, "editor", false),
        window(362, "", false),
        window(363, "notes", false),
    ];
    let mut open = palette_open(cfg, false);
    // Without windows given, none is offered.
    assert!(!titles(&open).iter().any(|t| t.starts_with("Window:")));
    open.palette = open
        .palette
        .map(|palette| palette.with_windows(&cfg, &open, &windows));
    // The focused window and one without a title are left out.
    assert_eq!(titles(&open)[..2], ["窓: editor", "窓: notes"]);
    // Two to go to, and for each of the three with a title a tile entry,
    // the four sides it can take beside the terminal, and entries that move
    // it, put it behind its tab and close it. The one with the keyboard can
    // have its picture taken.
    assert_eq!(
        open.palette.unwrap().total as usize,
        palette_entries(&cfg, false).len() + 2 + 3 + 3 * 4 + 3 * 3 + 1
    );
    // The list stays through typing.
    let chosen = typed(cfg, open, "window notes");
    assert_eq!(titles(&chosen), vec!["窓: notes"]);
    let went = shell::shell_palette_key(cfg, chosen, Key::Enter);
    assert_eq!(went.focus, Some(shell::ShellFocusV1::WindowId(363)));
    assert_eq!((went.run, went.cfg, went.ui.palette), (None, cfg, None));
    // The window lies over the terminal: another view gives way.
    let mut elsewhere = open;
    elsewhere.view = ShellViewV1::Windows;
    let went = shell::shell_act(cfg, elsewhere, ShellActionV1::Window(361));
    assert_eq!(went.ui.view, ShellViewV1::Terminal);
    // More windows than the snapshot lists are cut, not an overrun.
    let many: Vec<ShellWindowV1> = (0..20).map(|at| window(400 + at, "w", false)).collect();
    let cut = open.palette.unwrap().with_windows(&cfg, &open, &many);
    assert_eq!(
        cut.total as usize,
        palette_entries(&cfg, false).len() + 9 * shell::SHELL_MAX_WINDOWS
    );
}

// ---- notices ------------------------------------------------------------------

use shell::{ShellNoticeKindV1, ShellNoticeV1, ShellNoticesV1};

#[test]
fn every_entry_of_the_palette_is_reached_by_the_arrows() {
    let cfg = ShellConfigV1::DEFAULT;
    let rest = ShellUiV1::REST;
    let mut ui = shell::shell_palette_toggled(cfg, rest).ui;
    let notes: Vec<(u16, String)> = (1..=12).map(|n| (n, format!("note {n}"))).collect();
    let named = notes.iter().map(|(id, title)| (*id, title.as_str()));
    ui.palette = ui
        .palette
        .map(|palette| palette.with_notes(&cfg, &ui, named));
    let all: Vec<ShellActionV1> = shell::shell_palette_entries(&cfg, &ui)
        .into_iter()
        .map(|(action, _)| action)
        .collect();
    assert!(all.len() > 3 * shell::SHELL_PALETTE_ROWS);
    // Down through all of them and once around, what is chosen in view.
    for action in all.iter().chain(&all[..1]) {
        let open = ui.palette.unwrap();
        assert_eq!(open.chosen(), Some(*action));
        for (w, h) in [(1024, 768)] {
            let l = layout(w, h);
            let mut snap = sample_snapshot();
            snap.ui = ui;
            let _ = render_with_palette(&l, &snap);
        }
        ui = shell::shell_palette_key(cfg, ui, Key::Down).ui;
    }
    ui = shell::shell_palette_key(cfg, ui, Key::Up).ui;
    assert_eq!(ui.palette.unwrap().chosen(), Some(all[0]));
    // And up around the top to the last one.
    for action in all.iter().rev() {
        ui = shell::shell_palette_key(cfg, ui, Key::Up).ui;
        assert_eq!(ui.palette.unwrap().chosen(), Some(*action));
    }
    // Typing starts at the top of what is left.
    ui = shell::shell_palette_key(cfg, ui, Key::Char('t')).ui;
    let typed = ui.palette.unwrap();
    assert_eq!(typed.selected, 0);
    assert_eq!(typed.chosen(), typed.rows[0].map(|row| row.action));
}

#[test]
fn the_palette_offers_the_documents_of_a_desktop_that_keeps_them() {
    let cfg = ShellConfigV1::DEFAULT;
    let rest = ShellUiV1::REST;
    let mut open = shell::shell_palette_toggled(cfg, rest).ui;
    let titles = |ui: &ShellUiV1| -> Vec<String> {
        shell::shell_palette_entries(&cfg, ui)
            .into_iter()
            .map(|(_, title)| title)
            .filter(|title| title == "ノート" || title.starts_with("ノートを開く"))
            .collect()
    };
    // A desktop without documents (the browser's) offers nothing of them.
    assert!(titles(&open).is_empty());
    let notes = [(7, "Memo"), (3, "買い物")];
    open.palette = open
        .palette
        .map(|palette| palette.with_notes(&cfg, &open, notes));
    assert_eq!(
        titles(&open),
        ["ノート", "ノートを開く: Memo", "ノートを開く: 買い物"]
    );
    assert!(open.palette.unwrap().untouched());
    for ch in "note: memo".chars() {
        open = shell::shell_palette_key(cfg, open, Key::Char(ch)).ui;
    }
    assert!(!open.palette.unwrap().untouched());
    let opened = shell::shell_palette_key(cfg, open, Key::Enter);
    assert_eq!(opened.memo, Some(shell::ShellMemoV1::Note(7)));
    // The window lies over the work area, and no line is typed for it.
    assert_eq!(opened.ui.view, ShellViewV1::Terminal);
    assert_eq!((opened.run, opened.ui.palette), (None, None));
    let memo = shell::shell_act(cfg, rest, ShellActionV1::Memo);
    assert_eq!(memo.memo, Some(shell::ShellMemoV1::Last));
}

#[test]
fn notices_are_kept_newest_first_and_cut_to_what_fits() {
    let note = |text: &str, at_ms| ShellNoticeV1::new(ShellNoticeKindV1::Info, text, at_ms);
    let mut kept = ShellNoticesV1::EMPTY;
    assert_eq!(kept.newest(), None);
    for at in 0..6u64 {
        kept = kept.pushed(note(&format!("n{at}"), at * 1_000));
    }
    // The last four, newest first; the two oldest gave way.
    let texts: Vec<&str> = kept.as_slice().iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts, ["n5", "n4", "n3", "n2"]);
    assert_eq!(kept.newest().unwrap().at_ms, 5_000);
    // A notice without words changes nothing.
    assert_eq!(kept.pushed(note("   ", 9_000)), kept);
    assert_eq!(kept.pushed(note("\n\t", 9_000)), kept);

    // Blanks at the ends and control characters are dropped; long text is
    // cut at a character boundary, never inside a character, and ends
    // with "…" (144 bytes: two lines of a card).
    assert_eq!(note("  done\n", 0).text.as_str(), "done");
    let whole = note(&"\u{3042}".repeat(48), 0);
    assert_eq!(whole.text.as_str(), "\u{3042}".repeat(48));
    let long = note(&"\u{3042}".repeat(60), 0);
    assert_eq!(long.text.as_str(), format!("{}…", "\u{3042}".repeat(47)));
    let x = note(&"x".repeat(200), 0);
    assert_eq!(x.text.as_str(), format!("{}…", "x".repeat(141)));

    // Fresh for eight seconds.
    let at = note("x", 10_000);
    assert!(at.is_fresh(10_000) && at.is_fresh(17_999));
    assert!(!at.is_fresh(18_000));
    assert!(at.is_fresh(5_000), "a clock that went back shows it fresh");

    for kind in [
        ShellNoticeKindV1::Info,
        ShellNoticeKindV1::Ok,
        ShellNoticeKindV1::Attention,
    ] {
        assert_eq!(ShellNoticeKindV1::from_name(kind.name()), Some(kind));
    }
    assert_eq!(ShellNoticeKindV1::from_name("loud"), None);
}

/// As many windows as the compositor holds: each can be found again at the
/// size the desktop has by default, among the cards and in the palette.
#[test]
fn every_window_that_can_be_open_can_be_found_again() {
    let (l, mut snap) = viewing(layout(1920, 1080), ShellViewV1::Windows);
    snap.window_count = snap.windows.len() as u8;
    for (at, window) in snap.windows.iter_mut().enumerate() {
        *window = ShellWindowV1 {
            id: 300 + at as u16,
            title: "カレンダー",
            focused: false,
            visible: true,
            external: true,
            tiled: false,
        };
    }
    assert_eq!(snap.windows.len(), 16);
    let main = l.main;
    let mut cards = Vec::new();
    for y in (main.y..main.bottom()).step_by(4) {
        for x in (main.x..main.right()).step_by(4) {
            if let ShellHitV1::WindowCard(Some(id)) = shell::shell_hit(&l, &snap, x, y)
                && !cards.contains(&id)
            {
                cards.push(id);
            }
        }
    }
    let ids: Vec<u16> = snap.windows.iter().map(|window| window.id).collect();
    assert_eq!(cards, ids);
    let cfg = MEASURING;
    let open = palette_open(cfg, false);
    let palette = open.palette.unwrap();
    let listed = palette.with_windows(&cfg, &open, &snap.windows);
    assert_eq!(
        usize::from(listed.total),
        palette_entries(&cfg, false).len() + 9 * ids.len()
    );
}

#[test]
fn windows_that_come_and_go_are_announced_by_title() {
    let window = |id, title| ShellWindowV1 {
        id,
        title,
        focused: false,
        visible: true,
        external: true,
        tiled: false,
    };
    let before = [window(1, "editor"), window(2, "notes"), window(3, "")];
    let after = [
        window(2, "notes renamed"),
        window(4, "browser"),
        window(5, ""),
    ];
    let texts: Vec<String> = shell::shell_window_notices(&before, &after, 7_000)
        .iter()
        .map(|n| {
            assert_eq!((n.kind, n.at_ms), (ShellNoticeKindV1::Info, 7_000));
            n.text.as_str().to_string()
        })
        .collect();
    // By id: a new title is not a new window, and a window without a title
    // is not announced either way.
    assert_eq!(texts, ["開きました: browser", "閉じました: editor"]);
    assert!(shell::shell_window_notices(&before, &before, 7_000).is_empty());
    assert!(shell::shell_window_notices(&[], &[], 7_000).is_empty());
}

// ---- Japanese text ------------------------------------------------------------

// ---- tiles --------------------------------------------------------------------

#[test]
fn a_tile_stands_on_the_work_area_and_follows_it() {
    for (w, h) in SIZES {
        for cfg in [
            MEASURING,
            MEASURING.with_side(ShellSideV1::Left),
            MEASURING.with_side(ShellSideV1::Hidden),
            MEASURING.with_rail(false),
        ] {
            let Some(l) = layout_with(w, h, &cfg, true) else {
                continue;
            };
            let tile = l.tile_rect();
            assert!(!tile.is_empty(), "{w}x{h}");
            // It takes the work area's place, edge on edge.
            assert_eq!(tile, l.main, "{w}x{h}");
            // Clear of everything else the shell draws.
            for other in [l.top, l.status, l.side, l.rail] {
                let apart = other.is_empty()
                    || tile.right() <= other.x
                    || other.right() <= tile.x
                    || tile.bottom() <= other.y
                    || other.bottom() <= tile.y;
                assert!(apart, "{w}x{h}: {tile:?} over {other:?}");
            }
        }
    }
    // Another composition, another tile: the window has somewhere to follow.
    let (right, hidden) = (
        layout(1280, 800).tile_rect(),
        layout_with(1280, 800, &MEASURING.with_side(ShellSideV1::Hidden), true)
            .unwrap()
            .tile_rect(),
    );
    assert!(hidden.w > right.w);
}

#[test]
fn the_palette_makes_a_window_a_tile_and_lets_it_float_again() {
    let cfg = MEASURING;
    let window = |id, title, focused, tiled| ShellWindowV1 {
        id,
        title,
        focused,
        visible: true,
        external: true,
        tiled,
    };
    let windows = [
        window(360, "editor", true, false),
        window(361, "notes", false, true),
        window(362, "", false, false),
    ];
    let mut open = palette_open(cfg, false);
    open.palette = open
        .palette
        .map(|palette| palette.with_windows(&cfg, &open, &windows));
    // Going to a window is offered for the ones not in front; a tile for
    // every window with a title, by what it would change.
    assert_eq!(
        titles(&open)[..4],
        [
            "窓: notes",
            "タイルにする: editor",
            "浮かせる: notes",
            "新しい端末"
        ]
    );
    let tiled = shell::shell_palette_key(cfg, typed(cfg, open, "tile edi"), Key::Enter);
    assert_eq!(tiled.tile, Some((360, true)));
    assert_eq!(tiled.focus, Some(shell::ShellFocusV1::WindowId(360)));
    assert_eq!((tiled.cfg, tiled.run, tiled.ui.palette), (cfg, None, None));
    let floated = shell::shell_palette_key(cfg, typed(cfg, open, "float"), Key::Enter);
    assert_eq!(floated.tile, Some((361, false)));
    // A tile lies over the work area: another view gives way to it.
    let mut elsewhere = open;
    elsewhere.view = ShellViewV1::System;
    let tiled = shell::shell_act(cfg, elsewhere, ShellActionV1::Tile(360, true));
    assert_eq!(tiled.ui.view, ShellViewV1::Terminal);
    // Nothing else the palette does touches a tile.
    for (action, title) in shell::shell_palette_entries(&cfg, &open) {
        let outcome = shell::shell_act(cfg, open, action);
        assert_eq!(
            outcome.tile.is_some(),
            matches!(action, ShellActionV1::Tile(..) | ShellActionV1::Split(..)),
            "{title}"
        );
    }
}

#[test]
fn a_floating_window_stays_only_over_the_terminal_and_the_tiles() {
    // Whatever else a person picks fills the work area, and a window left
    // over it would hide what was asked for.
    for view in ShellViewV1::ALL.into_iter().chain([
        ShellViewV1::Tile,
        ShellViewV1::Task,
        ShellViewV1::Parts,
        ShellViewV1::City,
    ]) {
        assert_eq!(
            view.fills_work_area(),
            !matches!(view, ShellViewV1::Terminal | ShellViewV1::Tile),
            "{view:?}"
        );
    }
    assert!(ShellViewV1::Settings.fills_work_area());
    assert!(ShellViewV1::System.fills_work_area());
    assert!(!ShellViewV1::default().fills_work_area());
}

#[test]
fn a_tile_takes_the_work_area_as_a_view_the_user_does_not_pick() {
    // Not among the views the rail and the palette offer, nor a name the
    // `shell view` command takes.
    assert!(!ShellViewV1::ALL.contains(&ShellViewV1::Tile));
    assert_eq!(ShellViewV1::from_name(ShellViewV1::Tile.name()), None);
    for (w, h) in SIZES {
        let terminal = layout(w, h);
        let tile = terminal.with_view(ShellViewV1::Tile);
        // The terminal has no grid under a tile, and the shell draws the
        // work area's ground there: nothing of the terminal view's pixels
        // outside the work area changes.
        assert_eq!(tile.term, None, "{w}x{h}");
        let snap = sample_snapshot();
        let (a, b) = (render(&terminal, &snap), render(&tile, &snap));
        for region in [REGION_STATE, REGION_CLOCK, REGION_STATUS, REGION_TOOLS] {
            let r = shell::shell_region_rect(&terminal, region);
            for y in r.y..r.bottom() {
                let row = (y * terminal.w) as usize;
                assert_eq!(
                    a[row + r.x as usize..row + r.right() as usize],
                    b[row + r.x as usize..row + r.right() as usize],
                    "region {region} at {w}x{h}"
                );
            }
        }
    }
    // Every palette entry still does what it says from a tile.
    let cfg = MEASURING;
    let mut state = palette_open(cfg, false);
    state.view = ShellViewV1::Tile;
    let back = shell::shell_act(cfg, state, ShellActionV1::View(ShellViewV1::Terminal));
    assert_eq!(back.ui.view, ShellViewV1::Terminal);
}

#[test]
fn japanese_display_names_round_trip_with_ascii_identifiers() {
    let text = "custom.status = 日本語 | 時間: uptime\npanels = status, frame\napp.desk = 作業窓 | win open\n";
    let cfg = shell::parse_shell_config(text).unwrap();
    assert_eq!(cfg.custom[0].title.as_str(), "日本語");
    assert_eq!(cfg.apps[0].title.as_str(), "作業窓");
    assert_eq!(shell::parse_shell_config(&config_text(&cfg)), Ok(cfg));
    assert!(shell::parse_shell_config("app.日本 = Desk | win open").is_err());
    assert!(
        shell::parse_shell_config("custom.test = 日本語 | program: 日本.wasm | 値: out0").is_err()
    );
}

#[test]
fn sampling_an_open_palette_on_a_tile_keeps_its_pixels() {
    let (layout, mut snap) = viewing(layout(1280, 720), ShellViewV1::Tile);
    let cfg = MEASURING;
    snap.ui = shell::shell_palette_toggled(cfg, snap.ui).ui;
    let mut screen = render_with_palette(&layout, &snap);
    let before = screen.clone();
    let scratch = vec![0xff13_3755; screen.len()];
    let mut changed = [true; shell::SHELL_REGION_COUNT];
    shell::shell_visible_refresh_regions(&layout, &snap.ui, &mut changed);
    shell::shell_commit_regions(&mut screen, &scratch, &layout, &changed);
    for y in layout.main.y..layout.main.bottom() {
        let start = (y * layout.w + layout.main.x) as usize;
        let end = start + layout.main.w as usize;
        assert_eq!(screen[start..end], before[start..end]);
    }
    assert_ne!(
        screen, before,
        "live indicators outside the palette still refresh"
    );
}

// ---- motion -------------------------------------------------------------------

fn window_fx(kind: shell::ShellFxKindV1) -> shell::ShellFxV1 {
    shell::ShellFxV1 {
        kind,
        window: 40,
        rect: ShellRect {
            x: 180,
            y: 150,
            w: 440,
            h: 280,
        },
        origin: (150, 96),
        title: "Scratch 1",
        look: shell::ShellFxLookV1 {
            title_h: 22,
            title_bg: [0x1B, 0x24, 0x33],
            title_ink: [0xE8, 0xEE, 0xF5],
            border: [0x34, 0x42, 0x58],
            body: Some([0x12, 0x16, 0x1D]),
            buttons: Some(230),
        },
        started_ms: 10_000,
        grains: true,
    }
}

#[test]
fn a_window_effect_stays_inside_its_cover_and_leaves_nothing_behind() {
    use shell::ShellFxKindV1::{Enter, Leave};
    let l = layout(1280, 720);
    let clean = render(&l, &sample_snapshot());
    for kind in [Enter, Leave] {
        let fx = window_fx(kind);
        let cover = shell::shell_fx_cover(&l, &fx);
        assert!(!cover.is_empty());
        let mut moved = 0usize;
        let mut last = clean.clone();
        for step in 0..=24u64 {
            let now = fx.started_ms + fx.duration_ms() * step / 24;
            let mut buf = clean.clone();
            shell::render_shell_fx(&mut buf, &l, &fx, now);
            for (at, (a, b)) in buf.iter().zip(&clean).enumerate() {
                if a != b {
                    let (x, y) = ((at % 1280) as i32, (at / 1280) as i32);
                    assert!(
                        cover.contains(x, y),
                        "{kind:?} step {step} drew at {x},{y} outside {cover:?}"
                    );
                }
            }
            moved += usize::from(buf != last);
            last = buf;
        }
        assert!(moved >= 20, "{kind:?} moved in {moved} of 24 steps");
        // Once it has run its time it draws nothing.
        assert!(last == clean);
        assert!(fx.done(fx.started_ms + fx.duration_ms()));
        assert!(!fx.done(fx.started_ms + fx.duration_ms() - 1));
    }
}

#[test]
fn only_what_moves_by_itself_follows_the_motion_clock() {
    use ShellPanelKindV1::*;
    let l = layout(1280, 720);
    let mut a = sample_snapshot();
    a.anim_ms = a.uptime_ms;
    let mut b = a;
    b.anim_ms += 125;
    let changed = shell::shell_region_changes(&l, &a, &b);
    // The mark's light moves and the leases' dots breathe.
    assert!(changed[REGION_MARK]);
    assert!(changed[panel_region(Leases)]);
    // Text and charts stand still.
    for region in [
        REGION_STATE,
        REGION_CLOCK,
        REGION_STATUS,
        REGION_TOOLS,
        REGION_TABS,
    ] {
        assert!(!changed[region], "region {region}");
    }
    assert!(!changed[panel_region(Frame)]);
    assert!(!changed[panel_region(Services)]);
    assert!(!changed[panel_region(Windows)]);
    // What is drawn differs exactly there.
    let (pa, pb) = (render(&l, &a), render(&l, &b));
    for region in 0..SHELL_REGION_COUNT {
        let r = shell::shell_region_rect(&l, region);
        let differs = (r.y..r.bottom()).any(|y| {
            let row = y as usize * 1280;
            pa[row + r.x as usize..row + r.right() as usize]
                != pb[row + r.x as usize..row + r.right() as usize]
        });
        assert_eq!(differs, changed[region], "region {region}");
    }
    // At rest the clock is zero and nothing follows it.
    let (mut ra, mut rb) = (a, b);
    ra.anim_ms = 0;
    rb.anim_ms = 0;
    assert!(shell::shell_region_changes(&l, &ra, &rb).iter().all(|c| !c));
    // A service that is still starting sends out rings.
    let mut starting = a;
    starting.input_devices = 0;
    starting.uptime_ms = 3_000;
    let mut later = starting;
    later.anim_ms += 125;
    assert!(shell::shell_region_changes(&l, &starting, &later)[panel_region(Services)]);
}

/// Writes frames of everything that moves, for review:
/// `KAGIROI_SHELL_MOTION_OUT=<dir> cargo test ... --test dawn_zero_contract_tests -- --ignored shell_motion_dump`
/// produces `<dir>/<name>.ppm`. The frames come from the production
/// renderer; the terminal is empty.
#[test]
#[ignore = "writes animation frames for review; set KAGIROI_SHELL_MOTION_OUT"]
fn shell_motion_dump() {
    let Ok(dir) = std::env::var("KAGIROI_SHELL_MOTION_OUT") else {
        return;
    };
    let (w, h) = (1280usize, 720usize);
    let write = |name: &str, buf: &[u32]| {
        let mut out = format!("P6\n{w} {h}\n255\n").into_bytes();
        for px in buf {
            out.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, *px as u8]);
        }
        std::fs::write(format!("{dir}/{name}.ppm"), out).expect("write frame");
    };
    // The boot table as the boot goes on.
    for (name, now, reached) in [
        ("boot_0400", 400u64, 0usize),
        ("boot_1200", 1_200, 0),
        ("boot_1900", 1_900, 2),
        ("boot_2100", 2_100, 4),
        ("boot_2481", 2_481, 7),
    ] {
        write(name, &render_boot(w, h, &boot_frame(now, reached)));
    }
    // The table becomes the desktop.
    let l = layout(w, h);
    let mut snap = sample_snapshot();
    snap.anim_ms = 4_081;
    let frame = boot_frame(2_481, 7);
    let mut desktop = vec![0u32; w * h];
    shell::render_shell_base(&mut desktop, &l);
    let dots = shell::render_shell_values_without_dots(&mut desktop, &l, &snap);
    for elapsed in (0..=SHELL_BOOT_ASSEMBLE_MS).step_by(100) {
        let mut out = vec![0u32; w * h];
        shell::render_shell_boot_assembly(&mut out, &l, &frame, elapsed, &desktop, &dots);
        write(&format!("assemble_{elapsed:04}"), &out);
    }
    // The light of the chosen tab on its way from the terminal's tab to a
    // window's, and a tab being touched.
    {
        let mut on_terminal = snap;
        on_terminal.window_count = 3;
        for (at, (id, title)) in [(40u16, "Scratch 1"), (41, "Files"), (42, "Notes")]
            .into_iter()
            .enumerate()
        {
            on_terminal.windows[at] = ShellWindowV1 {
                id,
                title,
                focused: false,
                visible: true,
                external: false,
                tiled: false,
            };
        }
        let mut on_window = on_terminal;
        on_window.windows[2].focused = true;
        let b = base(&l);
        for permille in [0u32, 150, 300, 450, 600, 800, 1000] {
            write(
                &format!("tabs_glide_{permille:04}"),
                &motion_frame(&l, &b, &on_terminal, &on_window, permille),
            );
        }
        let mut touched = on_window;
        touched.ui.hover = ShellHitV1::TabClose(41);
        write("tabs_touch_close", &render(&l, &touched));
        touched.ui.hover = ShellHitV1::NewTab;
        write("tabs_touch_plus", &render(&l, &touched));
        // Where the parts of the row stand with no, one and two of the
        // empty windows open: the scripted pointer sessions aim by these.
        let mut places = String::new();
        for count in 0..=2u8 {
            let mut some = snap;
            some.window_count = count;
            for (at, (id, title)) in [(40u16, "Scratch 1"), (41, "Scratch 2")]
                .into_iter()
                .enumerate()
            {
                some.windows[at] = ShellWindowV1 {
                    id,
                    title,
                    focused: false,
                    visible: true,
                    external: false,
                    tiled: false,
                };
            }
            places.push_str(&format!("{count} windows: {:?}\n", tab_parts(&l, &some)));
        }
        std::fs::write(format!("{dir}/tabs_places.txt"), places).expect("write places");
        let mut carrying = on_window;
        carrying.ui.pressed = ShellHitV1::Tab(Some(40));
        carrying.ui.hover = ShellHitV1::Tab(Some(42));
        write("tabs_carry_over_tab", &render(&l, &carrying));
        carrying.ui.hover = ShellHitV1::CloseBand;
        write("tabs_carry_over_band", &render(&l, &carrying));
        carrying.ui.hover = ShellHitV1::Zone {
            pane: 0,
            side: Some(shell::ShellSplitSideV1::Right),
        };
        write("tabs_carry_over_zone", &render(&l, &carrying));
        let pair = shell::ShellPanesV1::pair(
            shell::ShellPaneV1::Terminal,
            shell::ShellPaneV1::Window(42),
            shell::ShellSplitSideV1::Right,
        );
        let framed = l.with_chrome(sample_chrome());
        write(
            "split_right",
            &render(&framed.with_panes(Some(pair)), &on_window),
        );
        let four = pair
            .split(
                1,
                shell::ShellSplitSideV1::Bottom,
                shell::ShellPaneV1::Window(41),
            )
            .and_then(|p| {
                p.split(
                    0,
                    shell::ShellSplitSideV1::Bottom,
                    shell::ShellPaneV1::Window(40),
                )
            })
            .unwrap();
        write(
            "split_four",
            &render(&framed.with_panes(Some(four)), &on_window),
        );
    }
    // The desktop at two moments of its breathing, and at rest.
    write("desktop_a", &render(&l, &snap));
    let mut later = snap;
    later.anim_ms += 1_700;
    write("desktop_b", &render(&l, &later));
    let mut rest = snap;
    rest.anim_ms = 0;
    write("desktop_rest", &render(&l, &rest));
    // Every panel, the startup timetable included, at full height.
    let mut all = MEASURING;
    for slot in all.panels.iter_mut() {
        slot.enabled = slot.kind.custom_slot().is_none();
    }
    all.panels[1].enabled = false;
    all.panels[3].enabled = false;
    write(
        "desktop_all_panels",
        &render(&layout_with(1280, 720, &all, true).unwrap(), &snap),
    );
    // A window arrives and leaves.
    let clean = render(&l, &snap);
    for kind in [shell::ShellFxKindV1::Enter, shell::ShellFxKindV1::Leave] {
        let fx = window_fx(kind);
        for step in 0..=10u64 {
            let mut buf = clean.clone();
            shell::render_shell_fx(
                &mut buf,
                &l,
                &fx,
                fx.started_ms + (fx.duration_ms() - 1) * step / 10,
            );
            write(&format!("{kind:?}_{step:02}").to_lowercase(), &buf);
        }
    }
    // A notice arrives.
    let mut noted = snap;
    noted.event_count = 0;
    noted.notices = noted.notices.pushed(shell::ShellNoticeV1::new(
        shell::ShellNoticeKindV1::Ok,
        "開きました: Scratch 1",
        snap.anim_ms,
    ));
    for ms in [80u64, 240, 400, 560, 700] {
        let mut s = noted;
        s.anim_ms = snap.anim_ms + ms;
        write(&format!("notice_{ms:03}"), &render(&l, &s));
    }
    // A press sends a wave through the dots, and a value changes.
    let leases = l.panel_rect(ShellPanelKindV1::Leases).unwrap();
    for ms in [120u64, 360, 600] {
        let mut s = snap;
        s.ui.ripple = Some(shell::ShellPressV1 {
            x: (leases.x + 60) as i16,
            y: (leases.bottom() - 16) as i16,
            at_ms: snap.anim_ms,
            sea: false,
        });
        s.anim_ms = snap.anim_ms + ms;
        write(&format!("ripple_{ms:03}"), &render(&l, &s));
    }
    let mut next = snap;
    next.frame_us = 4_260;
    next.lease_active = 14;
    next.frame_us_hist.copy_within(1.., 0);
    next.frame_us_hist[SHELL_HISTORY_LEN - 1] = 4_260;
    let all_regions = [true; SHELL_REGION_COUNT];
    let mut base = vec![0u32; w * h];
    shell::render_shell_base(&mut base, &l);
    for permille in [0u32, 250, 500, 750, 1000] {
        let mut buf = base.clone();
        shell::shell_redraw_regions_in_motion(
            &mut buf,
            &base,
            &l,
            Some(&snap),
            &next,
            &all_regions,
            permille,
        );
        write(&format!("values_{permille:04}"), &buf);
    }
}

#[test]
fn ordered_shell_brushes_and_glyphs_rebuild_the_reference_image() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    let reference = render(&l, &snap);
    let scene: shell::ShellDrawList = shell::shell_draw_list(&l, &snap, None).unwrap();
    assert_eq!(scene.atlas.len() % shell::INK_ATLAS_WIDTH, 0);
    let mut image = vec![0; reference.len()];
    assert!(scene.render_cpu(&mut image, l.theme));
    let mismatch = reference.iter().zip(&image).position(|(a, b)| a != b);
    assert!(
        mismatch.is_none(),
        "first mismatch {:?}, {} brushes, {} atlas texels",
        mismatch.map(|i| (i % 1280, i / 1280, reference[i], image[i])),
        scene.brushes.len(),
        scene.atlas.len()
    );
    assert_eq!(
        scene.native_vertices().unwrap().len(),
        288 + scene.brush_bytes().len()
    );
    assert!(
        shell::shell_draw_list_at(
            &l,
            &snap,
            None,
            None,
            &[false; shell::SHELL_REGION_COUNT],
            1000
        )
        .is_some()
    );
}

/// The frame of `snap` recorded with `density` device pixels to each of the
/// shell's, on the atlas of `earlier` when one is given.
fn dense_list(
    l: &ShellLayoutV1,
    snap: &ShellSnapshotV1,
    density: u32,
    earlier: Option<shell::ShellDrawList>,
) -> shell::ShellDrawList {
    let mut list = shell::ShellDrawList::with_density(l.w as usize, l.h as usize, density);
    if let Some(earlier) = earlier {
        assert!(list.continue_atlas(earlier));
    }
    shell::shell_draw_list_onto(
        list,
        l,
        snap,
        None,
        shell::ShellFrameMotion::REST,
        None,
        |_| true,
    )
    .expect("the frame fits a list")
}

#[test]
fn a_dense_list_is_the_same_frame_in_device_pixels() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    let plain = dense_list(&l, &snap, 1, None);
    let dense = dense_list(&l, &snap, 2, None);
    assert_eq!(
        (dense.density(), dense.atlas_width()),
        (2, 2 * shell::INK_ATLAS_WIDTH)
    );
    assert_eq!(dense.atlas.len() % dense.atlas_width(), 0);
    // Everything but text is the same brush, twice as large and in the same
    // order; a glyph is set at its device size instead.
    const GLYPH: f32 = 6.0;
    let shapes = |list: &shell::ShellDrawList| {
        list.brushes
            .iter()
            .filter(|b| b.params[0] != GLYPH)
            .map(|b| (b.params[0], b.bounds, b.color))
            .collect::<Vec<_>>()
    };
    let (one, two) = (shapes(&plain), shapes(&dense));
    assert_eq!(one.len(), two.len());
    for (a, b) in one.iter().zip(&two) {
        assert_eq!((a.0, a.2), (b.0, b.2));
        assert_eq!(a.1.map(|v| v * 2.0), b.1);
    }
    // An outline stays one shell pixel wide and a dot on a whole pixel
    // becomes a disc around that pixel's middle.
    const ROUND: f32 = 1.0;
    const CIRCLE: f32 = 2.0;
    assert!(
        dense
            .brushes
            .iter()
            .filter(|b| b.params[0] == ROUND && b.params[2] == 2.0)
            .all(|b| b.params[3] == 2.0)
    );
    assert!(
        plain
            .brushes
            .iter()
            .any(|b| b.params[0] == CIRCLE && b.params[1] == 1.0)
    );
    assert!(
        dense
            .brushes
            .iter()
            .all(|b| b.params[0] != CIRCLE || b.params[1] == 0.0)
    );
    // Glyphs keep their line: as many, and none outside the surface.
    let glyphs =
        |list: &shell::ShellDrawList| list.brushes.iter().filter(|b| b.params[0] == GLYPH).count();
    assert!(glyphs(&dense) >= glyphs(&plain));
    for b in &dense.brushes {
        assert!(b.bounds[0] >= 0.0 && b.bounds[1] >= 0.0);
        assert!(b.bounds[0] + b.bounds[2] <= 2560.0 && b.bounds[1] + b.bounds[3] <= 1440.0);
    }
    // The pixel kernels are the reference for the shell's own pixels only.
    let mut image = vec![0; 1280 * 720];
    assert!(plain.render_cpu(&mut image, l.theme));
    assert!(!dense.render_cpu(&mut image, l.theme));
}

#[test]
fn a_list_that_continues_an_atlas_places_only_the_tiles_new_to_it() {
    let l = layout(1280, 720);
    let mut snap = sample_snapshot();
    let first = dense_list(&l, &snap, 2, None);
    let (tiles, open, texels) = (
        first.atlas_tiles(),
        first.atlas_open_row(),
        first.atlas.clone(),
    );
    assert!(tiles > 0);
    // The same frame again: every glyph already has its tile.
    let again = dense_list(&l, &snap, 2, Some(first));
    assert_eq!((again.atlas_tiles(), again.atlas_open_row()), (tiles, open));
    assert_eq!(again.atlas, texels);
    // A later frame with other text adds tiles and leaves the rows above
    // the open one as they were.
    snap.uptime_ms += 3_723_000;
    snap.fps = 59;
    snap.frame_us = 16_661;
    let later = dense_list(&l, &snap, 2, Some(again));
    assert!(later.atlas_tiles() >= tiles);
    let stable = open * later.atlas_width();
    assert_eq!(later.atlas[..stable], texels[..stable]);
    // A list of another density starts its own atlas.
    let mut other = shell::ShellDrawList::with_density(1280, 720, 3);
    assert!(!other.continue_atlas(later));
}

#[test]
fn the_boot_table_recorded_as_brushes_rebuilds_its_painted_frame() {
    let frame = shell::ShellBootFrameV1 {
        now_ms: 1_250,
        startup: sample_snapshot().startup,
    };
    let (w, h) = (1280usize, 720usize);
    let mut reference = vec![0u32; w * h];
    shell::render_shell_boot_frame(&mut reference, w, h, &frame, true);
    let list = shell::shell_boot_draw_list(shell::ShellDrawList::new(w, h), &frame)
        .expect("the table fits a list");
    let mut image = vec![0u32; w * h];
    assert!(list.render_cpu(&mut image, ShellThemeV1::MIDNIGHT));
    let mismatch = reference.iter().zip(&image).position(|(a, b)| a != b);
    assert!(
        mismatch.is_none(),
        "first mismatch {:?}",
        mismatch.map(|i| (i % w, i / w, reference[i], image[i]))
    );
    // Denser, it is the same table with finer dots and glyphs.
    let dense = shell::shell_boot_draw_list(shell::ShellDrawList::with_density(w, h, 2), &frame)
        .expect("the table fits a dense list");
    assert!(dense.brushes.len() >= list.brushes.len());
}

// ---- the stage: the shell from frame to frame, for a display that draws whole frames

fn stage_ask(now_ms: u64) -> shell::ShellStageAskV1 {
    shell::ShellStageAskV1 {
        now_ms,
        sample: false,
        lively: true,
    }
}

#[test]
fn the_stage_moves_the_layout_and_changed_values_over_the_shell_s_own_times() {
    let right = layout(1280, 720);
    let left = layout_with(1280, 720, &MEASURING.with_side(ShellSideV1::Left), true).unwrap();
    let snap = sample_snapshot();
    let mut stage = shell::ShellStageV1::new();
    let first = stage.advance(stage_ask(1_000), right, snap);
    assert_eq!(first.layout, right);
    assert!(!first.moving && first.previous.is_none());
    // At rest the display may wait, but not past the next sample.
    assert!(first.wait_ms > 0 && first.wait_ms <= shell::SHELL_STAGE_SAMPLE_MS);

    // A new layout: its parts are on their way for `SHELL_SLIDE_MS`.
    let start = stage.advance(stage_ask(1_100), left, snap);
    assert!(start.moving && start.wait_ms == 0);
    let halfway = stage.advance(stage_ask(1_100 + shell::SHELL_SLIDE_MS / 2), left, snap);
    assert!(halfway.layout != right && halfway.layout != left);
    assert_eq!(
        halfway.layout,
        shell::shell_layout_between(&right, &left, shell::shell_slide_progress(500))
    );
    let there = stage.advance(stage_ask(1_100 + shell::SHELL_SLIDE_MS), left, snap);
    assert_eq!(there.layout, left);
    assert!(!there.moving);

    // A value that changed with a sample moves for `SHELL_MOTION_MS`; a
    // number that changes between samples is held until the next one.
    let mut next = snap;
    next.frame_us += 700;
    let held = stage.advance(stage_ask(1_500), left, next);
    assert_eq!(held.snapshot.frame_us, snap.frame_us);
    assert!(held.previous.is_none());
    let sampled = stage.advance(stage_ask(2_100), left, next);
    assert_eq!(sampled.snapshot.frame_us, next.frame_us);
    assert!(sampled.moving && sampled.permille == 0);
    assert_eq!(
        sampled.previous.map(|prev| prev.frame_us),
        Some(snap.frame_us)
    );
    assert!(sampled.regions.iter().any(|moves| *moves));
    let settled = stage.advance(stage_ask(2_100 + shell::SHELL_MOTION_MS), left, next);
    assert!(!settled.moving && settled.previous.is_none());

    // Without motion everything is where it belongs at once, and the
    // motion clock stands.
    let mut still = shell::ShellStageV1::new();
    let quiet = shell::ShellStageAskV1 {
        lively: false,
        ..stage_ask(1_000)
    };
    still.advance(quiet, right, snap);
    let jumped = still.advance(
        shell::ShellStageAskV1 {
            now_ms: 1_100,
            ..quiet
        },
        left,
        snap,
    );
    assert_eq!(jumped.layout, left);
    assert!(!jumped.moving && jumped.snapshot.anim_ms == 0);
}

fn arriving_window(l: &ShellLayoutV1, started_ms: u64) -> shell::ShellFxV1 {
    shell::ShellFxV1 {
        kind: shell::ShellFxKindV1::Enter,
        window: 2,
        rect: l.work_area(),
        origin: (140, 20),
        title: "端末 2",
        look: shell::ShellFxLookV1 {
            title_h: sample_chrome().title_h,
            title_bg: sample_chrome().title_bg[1],
            title_ink: sample_chrome().title_ink[1],
            border: sample_chrome().border[1],
            body: Some([0x14, 0x17, 0x18]),
            buttons: None,
        },
        started_ms,
        grains: true,
    }
}

#[test]
fn a_window_gathers_on_the_stage_and_is_recorded_as_brushes_until_it_stands() {
    let l = layout(1280, 720);
    let snap = sample_snapshot();
    let mut stage = shell::ShellStageV1::new();
    stage.advance(stage_ask(1_000), l, snap);
    let fx = arriving_window(&l, 1_016);
    // Nothing starts under the open palette; without motion the window
    // only fades, without grains.
    assert!(!stage.begin_fx(fx, true, true));
    let mut plain = shell::ShellStageV1::new();
    plain.advance(stage_ask(1_000), l, snap);
    assert!(plain.begin_fx(fx, false, false));
    let faded = plain.advance(stage_ask(1_016 + shell::SHELL_FX_PLAIN_MS / 2), l, snap);
    assert!(faded.fx.is_some_and(|fx| !fx.grains));
    assert!(stage.begin_fx(fx, true, false));
    // One at a time; the window is not shown before it has arrived.
    assert!(!stage.begin_fx(fx, true, false));
    assert_eq!(stage.arriving(), Some(2));

    let record = |frame: &shell::ShellStageFrameV1| {
        shell::shell_draw_stage_frame(
            shell::ShellDrawList::with_density(1280, 720, 2),
            frame,
            None,
            |_| true,
        )
        .expect("the frame fits a list")
    };
    let rest = record(&stage_frame_at_rest(&l, &snap));
    let mut seen = Vec::new();
    for now in [1_100, 1_300, 1_500, 1_640] {
        let frame = stage.advance(stage_ask(now), l, snap);
        assert!(frame.moving && frame.wait_ms == 0 && frame.fx.is_some());
        let list = record(&frame);
        // The grains and the rows that have become surface are more
        // brushes than the shell at rest, and no two moments are alike.
        assert!(list.brushes.len() > rest.brushes.len());
        seen.push(list.brush_bytes().to_vec());
    }
    seen.dedup();
    assert_eq!(seen.len(), 4);
    // When its time has run the effect is over and the window is shown.
    let done = stage.advance(stage_ask(1_016 + fx.duration_ms()), l, snap);
    assert!(done.fx.is_none() && !done.moving);
    assert_eq!(stage.arriving(), None);

    // The window at rest is what the grains gathered into: its body,
    // title band and outline inside its rectangle, at the list's density.
    let mut list = shell::ShellDrawList::with_density(1280, 720, 2);
    shell::shell_draw_window(&mut list, l.theme, &fx);
    assert!(list.brushes.len() >= 3);
    let r = fx.rect;
    for brush in &list.brushes {
        assert!(brush.bounds[0] >= (r.x * 2) as f32 && brush.bounds[1] >= (r.y * 2) as f32);
        assert!(brush.bounds[0] + brush.bounds[2] <= (r.right() * 2) as f32);
        assert!(brush.bounds[1] + brush.bounds[3] <= (r.bottom() * 2) as f32);
    }
}

/// The frame of a stage that has nothing on its way.
fn stage_frame_at_rest(l: &ShellLayoutV1, snap: &ShellSnapshotV1) -> shell::ShellStageFrameV1 {
    shell::ShellStageV1::new().advance(stage_ask(snap.anim_ms.max(1)), *l, *snap)
}

// ---- what is carried, as the compositor shows it over the windows -----------

/// A display too narrow for the panel column, as a phone held upright.
fn compact_layout() -> ShellLayoutV1 {
    shell::shell_viewport_layout(393, 700, &MEASURING, true, CELL.0, CELL.1)
        .expect("a narrow display keeps the rail and the terminal")
}

fn rect_pixels(buf: &[u32], l: &ShellLayoutV1, r: ShellRect) -> Vec<u32> {
    (r.y..r.bottom())
        .flat_map(|y| (r.x..r.right()).map(move |x| (x, y)))
        .map(|(x, y)| buf[(y * l.w + x) as usize])
        .collect()
}

#[test]
fn a_compact_display_shows_nothing_that_edits_the_column() {
    let l = compact_layout();
    assert!(l.is_compact());
    assert!(l.side.is_empty());
    assert!(!layout(1280, 720).is_compact());
    // The top bar keeps the tools that still act on something.
    let tools: Vec<ShellToolV1> = l.tools.into_iter().flatten().collect();
    assert_eq!(tools, [ShellToolV1::Light]);
    // The foot of the rail has no button for editing the panels.
    let mut rest = sample_snapshot();
    rest.ui = ShellUiV1::REST;
    let foot = (l.rail.x + l.rail.w / 2, l.rail.bottom() - 8 - 18);
    assert_eq!(
        shell::shell_hit(&l, &rest, foot.0, foot.1),
        ShellHitV1::None
    );
    assert_eq!(
        shell::shell_hit(&layout(1280, 720), &rest, foot.0, 720 - 28 - 8 - 18),
        ShellHitV1::Customize
    );
    // Editing switched on some other way draws no tray in the bar.
    let mut editing = rest;
    editing.ui.edit = true;
    assert_eq!(
        rect_pixels(&render(&l, &editing), &l, l.status),
        rect_pixels(&render(&l, &rest), &l, l.status)
    );
}

#[test]
fn a_compact_display_leaves_the_end_of_its_bar_to_its_host() {
    let l = compact_layout();
    let slot = shell::shell_status_host_slot(&l);
    assert!(!slot.is_empty());
    assert!(inside(l.status, slot));
    assert_eq!(slot.right(), l.w);
    // A display with room for the column keeps its bar to itself.
    assert!(shell::shell_status_host_slot(&layout(1280, 720)).is_empty());
    // The bar writes nothing there: not the uptime, and not a notice either.
    let mut snap = sample_snapshot();
    snap.ui = ShellUiV1::REST;
    snap.live = true;
    snap.uptime_ms = 3_725_000;
    assert_eq!(
        rect_pixels(&render(&l, &snap), &l, slot),
        rect_pixels(&base(&l), &l, slot)
    );
    // The same snapshot does write its uptime at the end of a wide bar.
    let wide = layout(1280, 720);
    let end = ShellRect {
        x: wide.w - slot.w,
        ..ShellRect {
            y: wide.status.y + 1,
            h: wide.status.h - 1,
            w: slot.w,
            x: 0,
        }
    };
    assert_ne!(
        rect_pixels(&render(&wide, &snap), &wide, end),
        rect_pixels(&base(&wide), &wide, end)
    );
}

// ---- the text that has the keyboard ----------------------------------------------

fn speaking(input: shell::ShellInputV1) -> ShellSnapshotV1 {
    let mut snap = sample_snapshot();
    snap.input = input;
    snap
}

fn letters(text: &str) -> Vec<char> {
    text.chars().collect()
}

#[test]
fn the_bottom_bar_shows_the_japanese_mode_and_the_line_being_typed() {
    let l = layout(1280, 720);
    let plain = sample_snapshot();
    assert_eq!(plain.input, shell::ShellInputV1::EMPTY);
    let mut kana = shell::ShellInputV1::EMPTY;
    kana.kana = true;
    let search = kana.with_line("Search history", &letters("echo "), &letters("にほ"));
    let more = shell::ShellInputV1::EMPTY.with_line("More", &letters("3 of 9 lines"), &[]);
    let words = ["日本", "二本", "ニホン"].map(letters);
    let chosen = kana.with_candidates(&words, 0, 1, 3);
    let status = shell::shell_region_rect(&l, REGION_STATUS);
    let mut shown: Vec<Vec<u32>> = Vec::new();
    for input in [shell::ShellInputV1::EMPTY, kana, search, more, chosen] {
        let snap = speaking(input);
        let changed = shell::shell_region_changes(&l, &plain, &snap);
        assert_eq!(changed[REGION_STATUS], input != plain.input);
        for (region, changed) in changed.iter().enumerate() {
            assert!(!changed || region == REGION_STATUS, "region {region}");
        }
        let pixels = render(&l, &snap);
        let bar = rect_pixels(&pixels, &l, status);
        assert!(!shown.contains(&bar), "{input:?} looks like another one");
        shown.push(bar);
    }
    // While panels are edited the tray has the bar, but not over what the
    // user is typing.
    let edited = |input| {
        let mut snap = speaking(input);
        snap.ui.edit = true;
        rect_pixels(&render(&l, &snap), &l, status)
    };
    assert_eq!(edited(kana), edited(shell::ShellInputV1::EMPTY));
    assert_ne!(edited(search), edited(kana));
}

#[test]
fn what_does_not_fit_the_bar_is_left_out_whole() {
    let long: String = "日本語の長い行".repeat(40);
    let many: Vec<Vec<char>> = (0..40)
        .map(|n| letters(&format!("候補の{n}番目")))
        .collect();
    for (w, h) in [(1024, 768)] {
        let l = layout(w, h);
        let mut input = shell::ShellInputV1::EMPTY.with_line(
            "Search history",
            &letters(&long),
            &letters(&long),
        );
        input.kana = true;
        // Drawing cuts it and does not fall over a character's middle.
        let _ = render(&l, &speaking(input));
        let (_, text, preedit) = input.line();
        assert!(!text.is_empty() && long.ends_with(text), "its end is kept");
        assert!(long.starts_with(preedit) && !preedit.is_empty());
        for selected in 0..many.len() {
            let wanted: String = many[selected].iter().collect();
            // Given whole, and as the page the chosen one is on.
            let first = selected / 9 * 9;
            let page = &many[first..many.len().min(first + 9)];
            for input in [
                input.with_candidates(&many, 0, selected, many.len()),
                input.with_candidates(page, first, selected - first, many.len()),
            ] {
                let (shown, at) = input.candidates();
                let shown: Vec<&str> = shown.collect();
                assert_eq!(shown[at], wanted, "the chosen one is shown");
                assert!(shown.len() <= shell::SHELL_INPUT_CANDIDATES);
                let _ = render(&l, &speaking(input));
            }
        }
    }
    assert!(!shell::ShellInputV1::EMPTY.speaks());
    // Text longer than its room ends at a character.
    let cut = shell::ShellInputTextV1::<4>::new("日本".chars());
    assert_eq!(cut.as_str(), "日");
}

#[test]
fn the_palette_takes_japanese_and_shows_what_is_composed() {
    let cfg = ShellConfigV1::DEFAULT;
    let open = palette_open(cfg, false);
    // 32 kana fill the query; more are not taken, and each is erased whole.
    let full: String = "あ".repeat(32);
    let mut state = typed(cfg, open, &"あ".repeat(40));
    assert_eq!(state.palette.unwrap().query(), full);
    for left in (0..32).rev() {
        state = shell::shell_palette_key(cfg, state, Key::Backspace).ui;
        assert_eq!(state.palette.unwrap().query(), "あ".repeat(left));
    }
    assert_eq!(state, open, "nothing is left of it");
    // Control characters are still none of its text.
    assert_eq!(typed(cfg, open, "\u{7f}\n").palette.unwrap().query(), "");
    // A window is found by its Japanese title.
    let window = ShellWindowV1 {
        id: 360,
        title: "日本語のメモ",
        focused: false,
        visible: true,
        external: true,
        tiled: false,
    };
    let mut listed = open;
    listed.palette = open
        .palette
        .map(|palette| palette.with_windows(&cfg, &open, &[window]));
    let found = typed(cfg, listed, "メモ");
    assert_eq!(titles(&found)[0], "窓: 日本語のメモ");
    // What is composed is drawn, and is not looked for before it is committed.
    let mut composing = found;
    composing.palette = found.palette.map(|p| p.with_preedit(&letters("にほん")));
    assert_eq!(titles(&composing), titles(&found));
    for (w, h) in SIZES {
        let l = layout(w, h);
        let drawn = |ui: ShellUiV1| {
            let mut snap = sample_snapshot();
            snap.ui = ui;
            render_with_palette(&l, &snap)
        };
        assert_ne!(drawn(composing), drawn(found));
        let mut long = typed(cfg, open, &full);
        long.palette = long.palette.map(|p| p.with_preedit(&letters(&full)));
        let _ = drawn(long);
    }
}

#[test]
fn a_typed_command_line_may_be_japanese_and_a_kept_one_is_ascii() {
    let cfg = ShellConfigV1::DEFAULT;
    let line = typed(cfg, palette_open(cfg, false), "> notify 会議は三時");
    let ran = shell::shell_palette_key(cfg, line, Key::Enter);
    assert_eq!(ran.run.unwrap().as_str(), "notify 会議は三時");
    assert!(shell::ShellCommandV1::new("notify 会議").is_none());
    assert!(shell::ShellCommandV1::typed("a\tb").is_none());
    assert!(shell::ShellCommandV1::typed(&"会".repeat(54)).is_none());
    assert!(shell::ShellCommandV1::typed(&"会".repeat(53)).is_some());
}

// ---- how the terminals stand, saved ------------------------------------------

#[test]
fn how_the_terminals_stood_is_saved_and_read_back() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let text = |cfg: &ShellConfigV1| {
        let mut out = String::new();
        shell::write_shell_config(cfg, &mut out).unwrap();
        out
    };
    // One work area and one terminal: the file says nothing of it.
    let plain = text(&ShellConfigV1::DEFAULT);
    assert!(!plain.contains("panes") && !plain.contains("tabs"));
    let pair = ShellPanesV1::pair(Pane::Terminal, Pane::Window(2), Side::Right);
    let three = pair
        .split(1, Side::Bottom, Pane::Window(4))
        .and_then(|panes| panes.with_share(1, 350))
        .unwrap();
    for (panes, tabs, lines) in [
        (
            Some(pair),
            [2, 0, 0],
            "panes = columns 500 terminal terminal2\ntabs = terminal2\n",
        ),
        (
            Some(three),
            [4, 2, 3],
            "panes = columns 500 terminal rows 350 terminal2 terminal4\ntabs = terminal4, terminal2, terminal3\n",
        ),
        (None, [3, 2, 0], "tabs = terminal3, terminal2\n"),
    ] {
        let mut cfg = ShellConfigV1::DEFAULT;
        cfg.arrangement.panes = panes;
        cfg.arrangement.tabs = tabs;
        let written = text(&cfg);
        assert!(written.contains(lines), "{written}");
        assert_eq!(shell::parse_shell_config(&written), Ok(cfg));
    }
    // A pane that is named and has no tab is brought back all the same.
    let cfg = shell::parse_shell_config("panes = rows 200 terminal3 terminal").unwrap();
    assert_eq!(cfg.arrangement.terminals().collect::<Vec<_>>(), [3]);
    assert!(cfg.arrangement.in_pane(3) && !cfg.arrangement.in_pane(2));
    // Anything else is refused, with the line.
    for refused in [
        "panes = terminal",
        "panes =",
        "panes = columns 500 terminal",
        "panes = columns 500 terminal terminal2 terminal3",
        "panes = columns 900 terminal terminal2",
        "panes = columns x terminal terminal2",
        "panes = columns 500 terminal terminal",
        "panes = columns 500 terminal window9",
        "panes = columns 500 rows 500 terminal terminal2 rows 500 terminal3 rows 500 terminal4 terminal",
        "tabs = terminal",
        "tabs = terminal2, terminal2",
        "tabs = terminal5",
    ] {
        let error = shell::parse_shell_config(refused).expect_err(refused);
        assert_eq!(error.line, 1, "{refused}");
    }
}

/// The tests that put a composition into effect, which is the process's.
static IN_EFFECT: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn only_a_composition_that_was_read_hands_the_terminals_over_and_once() {
    use shell::{ShellChangeSourceV1 as Source, ShellKeyboardV1 as Keys};
    let _alone = IN_EFFECT.lock().unwrap();
    let saved = shell::parse_shell_config(
        "panes = columns 500 terminal terminal2\ntabs = terminal2\nkeyboard = jis\n",
    )
    .unwrap();
    let shown = ShellConfigV1::DEFAULT.with_keyboard(Keys::Jis);
    // The boot's composition. It is not part of what is shown.
    assert!(shell::set_shell_config_baseline(saved));
    assert_eq!(shell::shell_config(), shown);
    assert_eq!(shell::shell_keyboard(), Keys::Jis);
    // Changes, an Undo and a Redo before the window manager took it leave it
    // where it is, and bring none of their own.
    let lit = shown.with_light(shell::ShellLightV1::Ember);
    assert!(shell::apply_shell_config(lit, Source::Typed, 1));
    let us = lit.with_keyboard(Keys::Us);
    assert!(shell::apply_shell_config(us, Source::Typed, 2));
    assert_eq!(shell::shell_keyboard(), Keys::Us);
    assert!(shell::step_shell_config(true, 3).is_ok());
    assert_eq!(
        (shell::shell_config(), shell::shell_keyboard()),
        (lit, Keys::Jis)
    );
    assert!(shell::step_shell_config(false, 4).is_ok());
    assert_eq!(
        (shell::shell_config(), shell::shell_keyboard()),
        (us, Keys::Us)
    );
    assert!(shell::step_shell_config(true, 5).is_ok());
    assert_eq!(
        shell::shell_arrangement_to_save(|| shell::ShellArrangementV1::NONE),
        saved.arrangement
    );
    assert_eq!(shell::take_shell_arrangement(), Some(saved.arrangement));
    assert_eq!(shell::take_shell_arrangement(), None);
    // Once taken, stepping brings it back no more.
    assert!(shell::step_shell_config(true, 6).is_ok());
    assert!(shell::step_shell_config(false, 7).is_ok());
    assert_eq!(shell::take_shell_arrangement(), None);
    // Applied, it hands nothing over; read again, it does.
    assert!(shell::apply_shell_config(saved, Source::Typed, 8));
    assert_eq!(shell::take_shell_arrangement(), None);
    assert!(shell::load_shell_config(saved, Source::Typed, 9));
    assert_eq!(shell::shell_config(), shown);
    assert_eq!(shell::take_shell_arrangement(), Some(saved.arrangement));
    assert!(shell::set_shell_config_baseline(ShellConfigV1::DEFAULT));
    assert_eq!(shell::take_shell_arrangement(), None);
    assert_eq!(shell::shell_keyboard(), Keys::Us);
}

#[test]
fn saved_panes_name_terminals_and_leave_out_what_is_no_terminal() {
    use shell::{ShellPaneV1 as Pane, ShellPanesV1, ShellSplitSideV1 as Side};
    let number = |id: u16| (44..47).contains(&id).then(|| id - 42);
    let window = |number: u16| (2..5).contains(&number).then(|| number + 42);
    let pair = ShellPanesV1::pair(Pane::Terminal, Pane::Window(45), Side::Left);
    let saved = pair.renamed(number).unwrap();
    assert!(saved.has(Pane::Window(3)) && saved.has(Pane::Terminal));
    assert_eq!(saved.renamed(window), Some(pair));
    // An app's window gives its pane up; alone beside the terminal it leaves
    // one work area.
    let three = pair.split(0, Side::Bottom, Pane::Window(360)).unwrap();
    assert_eq!(three.renamed(number), Some(saved));
    let app = ShellPanesV1::pair(Pane::Terminal, Pane::Window(360), Side::Right);
    assert_eq!(app.renamed(number), None);
}

#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {{
        let _ = core::format_args!($($arg)*);
    }};
}

pub mod drivers {
    pub mod framebuffer {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct ClipRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
    }
}

#[path = "../src/ui/autogenesis_feed.rs"]
pub mod autogenesis_feed;
#[path = "../src/ui/command_palette.rs"]
pub mod command_palette;
#[path = "../src/ui/dawn.rs"]
mod dawn;
#[path = "../src/ui/compositor/direct_scanout.rs"]
pub mod direct_scanout;
#[path = "../src/ui/runtime/frame_pacer.rs"]
pub mod frame_pacer;
#[path = "../src/ui/material/mod.rs"]
pub mod material;
#[path = "../src/ui/gpu/render_graph.rs"]
pub mod render_graph;
#[path = "../src/ui/renderer_engine.rs"]
pub mod renderer_engine;
#[path = "../src/scanline.rs"]
mod scanline;
#[path = "support/scanline_tests.rs"]
mod scanline_tests;
#[path = "../src/ui/gpu/scene3d.rs"]
pub mod scene3d;
#[path = "../src/ui/scenegraph/mod.rs"]
pub mod scenegraph;
#[path = "../src/ui/startup_phase.rs"]
pub mod startup_phase;
#[path = "../src/ui/text/mod.rs"]
pub mod text;
#[path = "../src/ui/compositor/upload_budget.rs"]
pub mod upload_budget;
#[path = "../src/ui/visual_design.rs"]
pub mod visual_design;
#[path = "../src/ui/gpu/zero_waste.rs"]
pub mod zero_waste;

pub mod ui {
    pub use crate::autogenesis_feed;
    pub use crate::command_palette;
    pub use crate::shell_workbench_tests::shell;
    pub use crate::visual_design;
    pub mod compositor {
        pub fn direct_scanout_receipt_snapshot() -> crate::direct_scanout::DirectScanoutReceiptV1 {
            crate::direct_scanout::direct_scanout_receipt(
                crate::direct_scanout::DirectScanoutReceiptInputV1 {
                    target_surface_id: 1,
                    target_buffer_id: 1,
                    output_w: 1280,
                    output_h: 720,
                    surface_w: 1280,
                    surface_h: 720,
                    direct_scanout_active: false,
                    overlay_pending: false,
                    cursor_overlay_pending: false,
                    overlay_invalidated: true,
                    render_graph_same_run: true,
                    surface_cache_entries: 1,
                    surface_cache_hit: true,
                    fallback_reason: "framebuffer_composite_path",
                    screenshot_only_claim: false,
                    release_proof: false,
                },
            )
        }

        pub fn render_graph_v3_effect_receipt_snapshot()
        -> crate::render_graph::RenderGraphV3EffectReceiptV1 {
            crate::render_graph::render_graph_v3_effect_receipt(
                crate::render_graph::RenderGraphV3EffectReceiptInputV1 {
                    run_id: 7,
                    item_count: 2,
                    damage_count: 2,
                    pass_mask: 0b0101,
                    colorspace: 0,
                    hdr_eotf: 0,
                    effect_mode: 1,
                    scene3d_mode: 0,
                    native_ui: true,
                    direct_scanout: false,
                    force_full: false,
                    damage_inflate_px: 6,
                    effect_budget_us: crate::render_graph::effect_budget_us(1, 2, 2),
                    frame_budget_us: crate::frame_pacer::present_budget_us(160),
                    render_task_same_run: true,
                    render_task_acceptance: true,
                    screenshot_only_claim: false,
                    release_proof: false,
                },
            )
        }

        pub fn render_graph_vulkan14_contract_snapshot()
        -> crate::render_graph::RenderGraphVulkan14ContractV1 {
            crate::render_graph::render_graph_vulkan14_contract(
                crate::render_graph::RenderGraphVulkan14ContractInputV1 {
                    run_id: 7,
                    item_count: 2,
                    damage_count: 2,
                    pass_mask: 0b0101,
                    color_attachment_count: 1,
                    depth_attachment_count: 0,
                    transient_attachment_count: 1,
                    tile_pass_count: 2,
                    max_tile_area_px: 96 * 96,
                    dynamic_rendering: true,
                    explicit_sync: true,
                    timeline_semaphore: true,
                    descriptor_indexing: true,
                    descriptor_digest_bound: true,
                    tile_damage_bound: true,
                    native_ui_pass: true,
                    render_task_same_run: true,
                    render_task_acceptance: true,
                    legacy_renderpass_required: false,
                    implicit_global_barrier: false,
                    host_only_claim: false,
                    screenshot_only_claim: false,
                    release_proof: false,
                },
            )
        }

        pub fn tile_damage_budget_receipt_snapshot()
        -> crate::upload_budget::TileDamageBudgetReceiptV1 {
            crate::upload_budget::last_tile_damage_budget_receipt()
        }
    }
    pub use crate::material;
    pub mod gpu {
        pub use crate::render_graph;
        pub use crate::scene3d;
    }
    pub use crate::renderer_engine;
    pub mod window {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct Rect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
    }
    pub mod runtime {
        #[derive(Clone, Copy, Debug, Default)]
        pub struct RuntimeSnapshot {
            pub input_coalesce: u64,
            pub render_coalesce: u64,
        }

        pub fn snapshot() -> RuntimeSnapshot {
            RuntimeSnapshot {
                input_coalesce: 1,
                render_coalesce: 1,
            }
        }

        pub fn frame_pacer_receipt_snapshot() -> crate::frame_pacer::FramePacerReceiptV1 {
            crate::frame_pacer::frame_pacer_receipt(crate::frame_pacer::FramePacerInputV1 {
                target_hz: 160,
                burst_hz: 200,
                input_boost_window_ms: 250,
                animation_active: false,
                idle_heartbeat_ms: 6,
                present_budget_us: crate::frame_pacer::present_budget_us(160),
                frame_p95_us: 0,
                frame_p99_us: 0,
                input_p95_us: 0,
                input_p99_us: 0,
                input_max_us: 0,
                input_sample_count: 0,
                render_drop_count: 0,
                input_drop_count: 0,
                measurement_source: "test_runtime_latency_window",
                screenshot_only_claim: false,
                release_proof: false,
            })
        }

        pub fn last_frame_us() -> (u64, u64, u64) {
            (0, 0, 0)
        }

        pub fn latency_green_budget_us(present_budget_us: u64) -> u64 {
            crate::frame_pacer::latency_green_budget_us(present_budget_us)
        }
    }
    pub use crate::scenegraph;
    pub use crate::startup_phase;
    pub use crate::text;
}

#[test]
fn the_cpu_fallback_never_claims_a_vulkan_frame() {
    use renderer_engine::*;
    let mut input = guest_native_vulkan_backend_claim_input_unavailable();
    let fallback = guest_native_vulkan_backend_claim_receipt(input);
    assert_eq!(fallback.status, "unavailable");
    assert_eq!(fallback.backend_fallback, "cpu_framebuffer");
    assert!(!fallback.acceptance_eligible);
    input.guest_presented_frame = true;
    let claim = guest_native_vulkan_backend_claim_receipt(input);
    assert_eq!(claim.status, "fail");
    assert!(!claim.actual_guest_frame_presented);
    assert!(!claim.primary_native_path_proof);
    assert!(!claim.release_proof);
    assert!(!claim.acceptance_eligible);
}

fn dawn_dynamic_surface_refresh_input() -> zero_waste::DawnDynamicSurfaceRefreshInputV1 {
    zero_waste::DawnDynamicSurfaceRefreshInputV1 {
        pass_mask: 0b1111_1111,
        effect_mode: 2,
        scene3d_mode: 1,
        item_count: 3,
        same_run_bound: true,
        accepted: true,
        monotonic_ms: 10_000,
        animation_refresh_enabled: false,
        input_critical: true,
        raw_telemetry_state: 0x33,
        last_graph_state: 0,
        last_telemetry_state: 0,
    }
}

#[test]
fn dawn_zero_waste_dynamic_surface_refresh_freezes_background_phase_when_animation_disabled() {
    let idle = zero_waste::DawnDynamicSurfaceRefreshInputV1 {
        input_critical: false,
        ..dawn_dynamic_surface_refresh_input()
    };
    let first = zero_waste::dawn_dynamic_surface_refresh_state(idle);
    assert!(first.graph_changed);
    let later = zero_waste::dawn_dynamic_surface_refresh_state(
        zero_waste::DawnDynamicSurfaceRefreshInputV1 {
            monotonic_ms: 30_000,
            last_graph_state: first.graph_state,
            ..idle
        },
    );

    assert_eq!(first.graph_state >> 56, 0);
    assert_eq!(later.graph_state, first.graph_state);
    assert!(!later.graph_changed);
}

#[test]
fn dawn_zero_waste_dynamic_surface_refresh_defers_telemetry_during_input() {
    let state =
        zero_waste::dawn_dynamic_surface_refresh_state(dawn_dynamic_surface_refresh_input());

    assert_eq!(state.graph_state, 0);
    assert!(!state.graph_changed);
    assert_eq!(state.telemetry_state, 0);
    assert!(!state.telemetry_changed);
}

#[test]
fn dawn_zero_waste_dynamic_surface_refresh_allows_animation_bucket_when_enabled() {
    let state = zero_waste::dawn_dynamic_surface_refresh_state(
        zero_waste::DawnDynamicSurfaceRefreshInputV1 {
            animation_refresh_enabled: true,
            input_critical: false,
            ..dawn_dynamic_surface_refresh_input()
        },
    );

    assert_eq!(state.graph_state >> 56, 40);
    assert_eq!(state.telemetry_state, 0x33);
    assert!(state.graph_changed);
    assert!(state.telemetry_changed);
}
const VIRTIO_GPU_INIT_PATH_RS: &str = include_str!("../src/drivers/virtio/gpu/init_path.rs");

#[test]
fn the_desktop_stays_under_every_window_whoever_has_the_keyboard() {
    use scene3d::Scene3dMode;
    let rect = |x, y, w, h| ui::window::Rect { x, y, w, h };
    let (desktop, app) = (rect(0, 0, 1280, 720), rect(104, 88, 440, 280));
    for mode in [
        Scene3dMode::Off,
        Scene3dMode::Stack,
        Scene3dMode::Carousel,
        Scene3dMode::Cyberspace,
    ] {
        // Two windows float over the desktop: the desktop is the deepest
        // of the three, and each in turn has the keyboard.
        for holder in 0..3 {
            let project = |at: i32, base, is_desktop| {
                scene3d::project_window_rect(
                    base,
                    2 - at,
                    at - holder,
                    at == holder,
                    is_desktop,
                    1280,
                    720,
                    mode,
                )
            };
            let ground = project(0, desktop, true);
            for at in [1, 2] {
                let window = project(at, app, false);
                assert!(
                    window.layer_z > ground.layer_z,
                    "{mode:?}: window {at} at {} under the desktop at {} with the keyboard at {holder}",
                    window.layer_z,
                    ground.layer_z
                );
            }
        }
        // Having the keyboard still lifts a window over the other windows.
        let lifted = scene3d::project_window_rect(app, 1, 0, true, false, 1280, 720, mode);
        let other = scene3d::project_window_rect(app, 0, 1, false, false, 1280, 720, mode);
        assert!(lifted.layer_z > other.layer_z, "{mode:?}");
    }
    // Without a projection the desktop is drawn where it is.
    let flat = scene3d::project_window_rect(desktop, 2, 0, true, true, 1280, 720, Scene3dMode::Off);
    assert_eq!(
        (flat.rect.x, flat.rect.y, flat.rect.w, flat.rect.h),
        (0, 0, 1280, 720)
    );
}

#[test]
fn a_frame_is_cut_to_where_no_window_above_lies() {
    let rect = |x, y, w, h| ui::window::Rect { x, y, w, h };
    let inside = |r: ui::window::Rect, x: i32, y: i32| {
        x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
    };
    // Every point of `clip` is in exactly one part when no cover has it,
    // and in none when one has.
    let check = |clip: ui::window::Rect, above: &[ui::window::Rect]| {
        let mut parts = [clip; scene3d::UNCOVERED_MAX];
        let len = scene3d::uncovered(clip, above, &mut parts).expect("few enough parts");
        for y in clip.y - 2..clip.y + clip.h + 2 {
            for x in clip.x - 2..clip.x + clip.w + 2 {
                let hits = parts[..len]
                    .iter()
                    .filter(|part| inside(**part, x, y))
                    .count();
                let open = inside(clip, x, y) && !above.iter().any(|cover| inside(*cover, x, y));
                assert_eq!(hits, usize::from(open), "at {x},{y} with {above:?}");
            }
        }
        len
    };
    let clip = rect(10, 10, 60, 40);
    assert_eq!(check(clip, &[]), 1);
    // A window in front of the lower right, as two floating windows overlap.
    assert_eq!(check(clip, &[rect(40, 30, 60, 40)]), 2);
    // One in the middle leaves four strips; one over everything, nothing.
    assert_eq!(check(clip, &[rect(30, 20, 10, 10)]), 4);
    assert_eq!(check(clip, &[rect(0, 0, 100, 100)]), 0);
    // Covers that overlap each other, lie outside, or are empty.
    check(
        clip,
        &[
            rect(20, 5, 30, 30),
            rect(35, 25, 50, 50),
            rect(0, 45, 30, 20),
        ],
    );
    assert_eq!(
        check(clip, &[rect(200, 200, 10, 10), rect(20, 20, 0, 9)]),
        1
    );
    assert_eq!(check(rect(5, 5, 0, 9), &[]), 0);
    // More pieces than there is room for is said, not cut short: every
    // hole down a diagonal leaves three more strips.
    let wide = rect(0, 0, 200, 200);
    let holes: Vec<_> = (0..12).map(|i| rect(2 + i * 4, 2 + i * 4, 1, 1)).collect();
    assert!(check(wide, &holes[..10]) > 28);
    let mut parts = [wide; scene3d::UNCOVERED_MAX];
    assert_eq!(scene3d::uncovered(wide, &holes, &mut parts), None);
}

#[path = "support/parts_motion_tests.rs"]
mod parts_motion_tests;
#[path = "support/shell_workbench_tests.rs"]
mod shell_workbench_tests;

extern crate alloc;
#[path = "support/document_memo_tests.rs"]
pub mod document_memo_tests;
/// The pure parts of the document store, where the Memo window looks for
/// them.
pub mod storage {
    pub mod documents {
        pub use crate::document_memo_tests::engine::{Asker, Job, News, Which, Why};
        pub use crate::document_memo_tests::{engine, index};
    }
}

#[path = "support/orchestrator_runtime_report_tests.rs"]
mod orchestrator_runtime_report_tests;

#[path = "../src/ui/terminal/blink.rs"]
mod caret_blink;
#[path = "support/caret_blink_tests.rs"]
mod caret_blink_tests;

#[test]
fn every_render_path_owns_the_display_event_of_the_borrowed_gpu_line() {
    // A QEMU window raises virtio-gpu's DISPLAY event when it shows. Without
    // the display configuration owner, the input pump reads that ISR bit as
    // graphics_irq_configuration_changed and disables both input devices: a
    // CPU-drawn desktop in a window took no key at all (2026-12-01).
    let call = VIRTIO_GPU_INIT_PATH_RS
        .find("virtio_input::configure_graphics_display(")
        .expect("the GPU init path prepares the display configuration");
    let condition_start = VIRTIO_GPU_INIT_PATH_RS[..call]
        .rfind("if ")
        .expect("the preparation is checked");
    let condition = &VIRTIO_GPU_INIT_PATH_RS[condition_start..call];
    assert!(
        !condition.contains("render_path") && !condition.contains("Cpu2d"),
        "the display configuration must not depend on the render path: {condition}"
    );
    let borrowed = VIRTIO_GPU_INIT_PATH_RS
        .find("virtio_input::borrow_graphics_irq(")
        .expect("the GPU line is borrowed");
    assert!(
        borrowed < call,
        "the line is borrowed before its display owner is prepared"
    );
}

#[test]
fn boot_times_after_a_restart_count_from_that_boot() {
    use startup_phase::since_boot_ms;
    // The counter ran 40 s in the boot before `restart` (QEMU reset keeps it).
    assert_eq!(since_boot_ms(41_960, 40_000), 1_960);
    assert_eq!(since_boot_ms(0, 40_000), 0, "not reached stays not reached");
    assert_eq!(
        since_boot_ms(39_000, 40_000),
        1,
        "a reading of this boot is never zero"
    );
    assert_eq!(
        since_boot_ms(1_960, 0),
        1_960,
        "the first boot is unchanged"
    );
}

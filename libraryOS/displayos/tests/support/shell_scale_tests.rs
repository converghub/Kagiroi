//! Host tests of the workbench shell on a display with a scale: what its
//! callers get stays in device pixels, and what it draws is the same shell
//! with every unit taking more pixels. Included by `shell_workbench_tests.rs`.
//! They run the production layout and renderer on plain buffers; they are not
//! a guest scanout or input witness.
//!
//! A test asks for its scale on its own thread (`set_shell_scale_for_tests`),
//! so these run beside each other and beside the shell's other tests.

use super::shell::{
    self, DisplayScale, SHELL_REGION_COUNT, ShellConfigV1, ShellHitV1, ShellLayoutV1, ShellRect,
    ShellSnapshotV1,
};

/// Runs `test` with the shell at `quarters` quarters, and puts the scale back.
fn at<R>(quarters: u32, test: impl FnOnce(DisplayScale) -> R) -> R {
    let scale = DisplayScale::from_quarters(quarters).expect("a supported scale");
    shell::set_shell_scale_for_tests(Some(scale));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| test(scale)));
    shell::set_shell_scale_for_tests(None);
    match result {
        Ok(result) => result,
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// The displays the scales are used on.
const DISPLAYS: [(usize, usize); 4] = [(1280, 720), (1920, 1080), (2560, 1440), (3840, 2160)];

fn layout(w: usize, h: usize, scale: DisplayScale) -> Option<ShellLayoutV1> {
    let (cell_w, cell_h) = scale.cell();
    shell::shell_viewport_layout(w, h, &ShellConfigV1::DEFAULT, true, cell_w, cell_h)
}

fn snapshot() -> ShellSnapshotV1 {
    let mut snap = ShellSnapshotV1::EMPTY;
    snap.live = true;
    snap.uptime_ms = 754_000;
    snap.wall_clock_s = 1_790_415_687;
    snap.orch_label = "run";
    snap.storage_label = "mounted";
    snap.gate_open = true;
    snap.fps = 60;
    snap.process_count = 14;
    snap
}

fn render(layout: &ShellLayoutV1, snap: &ShellSnapshotV1) -> Vec<u32> {
    let mut buf = vec![0u32; (layout.w * layout.h) as usize];
    shell::render_shell_base(&mut buf, layout);
    shell::render_shell_values(&mut buf, layout, snap);
    buf
}

fn inside(outer: ShellRect, inner: ShellRect) -> bool {
    inner.x >= outer.x
        && inner.y >= outer.y
        && inner.right() <= outer.right()
        && inner.bottom() <= outer.bottom()
}

#[test]
fn a_layout_is_handed_out_in_pixels_at_every_scale() {
    for quarters in (5..=8).chain([12, 16]) {
        at(quarters, |scale| {
            for (w, h) in DISPLAYS {
                if !scale.fits(w as u32, h as u32) {
                    continue;
                }
                let l = layout(w, h, scale).unwrap_or_else(|| panic!("{scale} {w}x{h}"));
                let whole = ShellRect {
                    x: 0,
                    y: 0,
                    w: w as i32,
                    h: h as i32,
                };
                let (cell_w, cell_h) = (scale.cell().0 as i32, scale.cell().1 as i32);
                assert_eq!((l.w, l.h, l.cell), (w as i32, h as i32, (cell_w, cell_h)));
                assert!(l.units.is_some(), "{scale} {w}x{h}");
                // The bars span the surface to its last pixel.
                assert_eq!((l.top.x, l.top.y, l.top.w), (0, 0, w as i32));
                assert_eq!(
                    (l.status.x, l.status.w, l.status.bottom()),
                    (0, w as i32, h as i32)
                );
                assert_eq!(l.top.h, scale.px(40));
                // Everything lies on the surface, the work area between the bars.
                for r in [l.main, l.area, l.side, l.rail] {
                    assert!(inside(whole, r), "{scale} {w}x{h} {r:?}");
                }
                assert!(l.main.y >= l.top.bottom() && l.main.bottom() <= l.status.y);
                for panel in l.panels.iter().flatten() {
                    assert!(inside(l.side, panel.rect), "{scale} {w}x{h} {panel:?}");
                }
                // The terminal's grid is whole cells of the scaled cell, its
                // top on a cell row of the surface, inside the work area.
                let term = l.term.expect("the terminal is shown");
                assert!(inside(l.main, term), "{scale} {w}x{h} {term:?}");
                assert_eq!(term.w % cell_w, 0);
                assert_eq!(term.h % cell_h, 0);
                assert_eq!(term.y % cell_h, 0);
                assert!(term.w / cell_w >= 16 && term.h / cell_h >= 6);
            }
        });
    }
}

#[test]
fn a_scaled_display_shows_the_layout_of_the_units_it_holds() {
    // 1920x1080 at 1.5 holds exactly 1280x720 units: every place is the
    // place of the 1280x720 shell with its edges at the scale.
    let one = at(4, |scale| layout(1280, 720, scale).unwrap());
    at(6, |scale| {
        let l = layout(1920, 1080, scale).unwrap();
        let px = |r: ShellRect| {
            let (x, y) = (scale.px(r.x), scale.px(r.y));
            ShellRect {
                x,
                y,
                w: scale.px(r.right()) - x,
                h: scale.px(r.bottom()) - y,
            }
        };
        assert_eq!(l.top, px(one.top));
        assert_eq!(l.status, px(one.status));
        assert_eq!(l.main, px(one.main));
        assert_eq!(l.area, px(one.area));
        assert_eq!(l.side, px(one.side));
        assert_eq!(l.rail, px(one.rail));
        for (scaled, plain) in l.panels.iter().zip(one.panels.iter()) {
            assert_eq!(scaled.map(|p| p.kind), plain.map(|p| p.kind));
            assert_eq!(scaled.map(|p| p.rect), plain.map(|p| px(p.rect)));
        }
        // The grid starts where the 1280x720 grid does and holds the cells
        // of 14x24 pixels that fit the same room.
        let (term, plain) = (l.term.unwrap(), one.term.unwrap());
        assert_eq!((term.x, term.y), (scale.px(plain.x), scale.px(plain.y)));
        assert_eq!(term.h / 24, plain.h / 16);
        assert_eq!(term.w / 14, (scale.px(plain.right()) - term.x) / 14);
        // Each region a caller damages is the 1280x720 region at the scale.
        for region in 0..SHELL_REGION_COUNT {
            assert_eq!(
                shell::shell_region_rect(&l, region),
                px(shell::shell_region_rect(&one, region)),
                "region {region}"
            );
        }
    });
}

#[test]
fn the_pointer_hits_the_part_drawn_under_it() {
    // What is under unit (x, y) of the 1280x720 shell is under the pixels
    // that unit takes on 1920x1080 at 1.5, 2560x1440 at 2, and UHD at 3.
    // A 4x UHD desktop has the layout of a 960x540 shell.
    compare_hits(1280, 720, &[6, 8, 12]);
    compare_hits(960, 540, &[16]);
}

fn compare_hits(width: usize, height: usize, scales: &[u32]) {
    let snap = snapshot();
    let points: Vec<(i32, i32)> = (0..height as i32)
        .step_by(7)
        .flat_map(|y| (0..width as i32).step_by(11).map(move |x| (x, y)))
        .collect();
    let plain: Vec<ShellHitV1> = at(4, |scale| {
        let l = layout(width, height, scale).unwrap();
        points
            .iter()
            .map(|&(x, y)| shell::shell_hit(&l, &snap, x, y))
            .collect()
    });
    assert!(plain.iter().any(|hit| *hit != ShellHitV1::None));
    for &quarters in scales {
        at(quarters, |scale| {
            let w = scale.px(width as i32) as usize;
            let h = scale.px(height as i32) as usize;
            let l = layout(w, h, scale).unwrap();
            for (&(x, y), want) in points.iter().zip(plain.iter()) {
                // Every pixel of the unit, first and last.
                let (x0, y0) = (scale.px(x), scale.px(y));
                let (x1, y1) = (scale.px(x + 1) - 1, scale.px(y + 1) - 1);
                for (px, py) in [(x0, y0), (x1, y1)] {
                    if scale.units(px) != x || scale.units(py) != y {
                        continue;
                    }
                    assert_eq!(
                        shell::shell_hit(&l, &snap, px, py),
                        *want,
                        "{scale} unit ({x}, {y}) pixel ({px}, {py})"
                    );
                }
            }
        });
    }
}

#[test]
fn the_whole_surface_is_drawn_and_regions_redraw_into_the_same_pixels() {
    for (quarters, w, h) in [
        (5, 1280, 720),
        (6, 1920, 1080),
        (6, 1280, 720),
        (7, 1920, 1080),
        (8, 1920, 1080),
        (12, 3840, 2160),
        (16, 3840, 2160),
    ] {
        at(quarters, |scale| {
            let l = layout(w, h, scale).unwrap();
            let before = snapshot();
            let mut after = before;
            after.uptime_ms += 61_000;
            after.wall_clock_s += 61;
            after.fps = 48;
            after.process_count = 15;
            let shown = render(&l, &before);
            // Nothing of the surface is left as the buffer was.
            assert!(shown.iter().all(|px| px >> 24 == 0xff), "{scale} {w}x{h}");
            // Redrawing only what changed gives the picture a full render gives.
            let mut base = vec![0u32; shown.len()];
            shell::render_shell_base(&mut base, &l);
            let changed = shell::shell_region_changes(&l, &before, &after);
            assert!(changed.iter().any(|c| *c));
            let mut frame = shown.clone();
            let redrawn = shell::shell_redraw_regions(&mut frame, &base, &l, &after, &changed);
            assert!(redrawn > 0);
            let full = render(&l, &after);
            let differing = frame
                .iter()
                .zip(full.iter())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(differing, 0, "{scale} {w}x{h}: {differing} pixels differ");
            // And what is copied to the screen stays inside the regions told.
            let mut screen = shown.clone();
            let (rects, count, _) = shell::shell_commit_regions(&mut screen, &frame, &l, &changed);
            assert!(screen == full, "{scale} {w}x{h}");
            for rect in &rects[..count] {
                assert!(
                    (0..SHELL_REGION_COUNT).any(|region| changed[region]
                        && inside(shell::shell_region_rect(&l, region), *rect)),
                    "{scale} {w}x{h} {rect:?}"
                );
            }
        });
    }
}

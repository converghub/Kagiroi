use crate::client_scale::{
    SurfaceUnits, ViewportSource, logical_output_size, preferred_scale_payload, shown_part,
    viewport_source,
};
use crate::configure::ConfigureSize;
use crate::geometry::Rect;
use crate::popup_place::{Positioner, Rect0};
use libos_common::display_scale::DisplayScale;

fn scale(quarters: u32) -> DisplayScale {
    DisplayScale::from_quarters(quarters).unwrap()
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

fn align4(len: usize) -> usize {
    (len + 3) & !3
}

include!("../../src/runtime/tasks/wayland_runtime/output_events.rs");

#[test]
fn at_scale_one_every_surface_counts_in_pixels() {
    for follows in [false, true] {
        for buffer_scale in [0, 1, 2, 3] {
            let units = SurfaceUnits::of(DisplayScale::ONE, follows, buffer_scale);
            assert_eq!(units, SurfaceUnits::PIXELS);
            assert!(units.is_pixels());
        }
    }
    let units = SurfaceUnits::PIXELS;
    for r in [rect(0, 0, 913, 996), rect(-12, 7, 3, 1), rect(40, 40, 0, 0)] {
        assert_eq!(units.rect_px(r), r);
        assert_eq!(units.cover_px(r), r);
        assert_eq!(units.place(r), [r.x, r.y, r.w, r.h]);
    }
    for v in [-3, 0, 1, 719, 1280] {
        assert_eq!(units.px(v), v);
        assert_eq!(units.fixed(v), v * 256);
        assert_eq!(units.nearest(v), v);
        assert_eq!(units.within(v), v);
    }
    let size = ConfigureSize::new(900, 420).unwrap();
    assert_eq!(units.configure(size), size);
    let rules = Positioner {
        size: (120, 80),
        anchor_rect: Rect0 {
            x: 5,
            y: 6,
            w: 7,
            h: 8,
        },
        anchor: 2,
        gravity: 8,
        adjust: 15,
        offset: (3, -4),
    };
    assert_eq!(units.positioner(rules), rules);
}

#[test]
fn a_surface_follows_the_display_or_its_own_whole_scale() {
    let half = scale(6);
    // It asked to hear the scale: it counts with the display.
    assert_eq!(SurfaceUnits::of(half, true, 0).px(4), 6);
    assert_eq!(SurfaceUnits::of(half, true, 2).px(4), 6);
    // It never asked: it counts with the whole scale it set, or in pixels.
    assert_eq!(SurfaceUnits::of(half, false, 0), SurfaceUnits::PIXELS);
    assert_eq!(SurfaceUnits::of(half, false, 1), SurfaceUnits::PIXELS);
    assert_eq!(SurfaceUnits::of(half, false, 2).px(24), 48);
    assert_eq!(SurfaceUnits::of(half, false, 3).px(24), 72);
    assert_eq!(SurfaceUnits::of(half, false, 99).px(1), 4);
    assert_eq!(SurfaceUnits::of(half, false, -1), SurfaceUnits::PIXELS);
}

#[test]
fn the_whole_surface_is_the_whole_buffer() {
    for quarters in (5..=8).chain([12, 16]) {
        let display = scale(quarters);
        let units = SurfaceUnits::of(display, true, 0);
        for (w, h) in [
            (853, 480),
            (1280, 720),
            (609, 664),
            (913, 996),
            (1, 1),
            (37, 3),
        ] {
            // A client sizes its buffer with the scale it heard.
            let buffer = (display.buffer_px(w), display.buffer_px(h));
            assert_eq!(
                units.rect_px(rect(0, 0, w, h)),
                rect(0, 0, buffer.0, buffer.1)
            );
            // Parts that touch in units touch in pixels.
            let left = units.rect_px(rect(0, 0, w / 2, h));
            let right = units.rect_px(rect(w / 2, 0, w - w / 2, h));
            assert_eq!(left.x + left.w, right.x);
            assert_eq!(right.x + right.w, buffer.0);
            // What changed is covered whole.
            let changed = rect(w / 3, h / 3, 5, 7);
            let (exact, cover) = (units.rect_px(changed), units.cover_px(changed));
            assert!(cover.x <= exact.x && cover.y <= exact.y);
            assert!(cover.x + cover.w >= exact.x + exact.w);
            assert!(cover.y + cover.h >= exact.y + exact.h);
        }
    }
}

#[test]
fn a_window_is_asked_for_units_whose_buffer_fits_the_pixels() {
    for quarters in (5..=8).chain([12, 16]) {
        let display = scale(quarters);
        let units = SurfaceUnits::of(display, true, 0);
        for (w, h) in [
            (1280, 720),
            (913, 996),
            (1026, 685),
            (1887, 1012),
            (640, 400),
            (1, 1),
        ] {
            let asked = units.configure(ConfigureSize::new(w, h).unwrap());
            let (uw, uh) = asked.extent();
            assert!(uw >= 1 && uh >= 1);
            // The buffer the client then draws never exceeds the tile...
            assert!(
                display.buffer_px(uw) <= w.max(display.buffer_px(1)),
                "{display} {w}"
            );
            assert!(
                display.buffer_px(uh) <= h.max(display.buffer_px(1)),
                "{display} {h}"
            );
            // ...and one more unit would.
            assert!(display.buffer_px(uw + 1) > w);
            assert!(display.buffer_px(uh + 1) > h);
        }
    }
    let half = SurfaceUnits::of(scale(6), true, 0);
    assert_eq!(
        half.configure(ConfigureSize::new(1920, 1080).unwrap())
            .extent(),
        (1280, 720)
    );
    assert_eq!(
        half.configure(ConfigureSize::new(1280, 720).unwrap())
            .extent(),
        (853, 480)
    );
    // The wire carries the units.
    assert_eq!(
        half.configure(ConfigureSize::new(1350, 630).unwrap())
            .payload(),
        [132, 3, 0, 0, 164, 1, 0, 0, 0, 0, 0, 0]
    );
}

#[test]
fn the_pointer_is_told_in_the_units_of_the_surface_under_it() {
    let half = SurfaceUnits::of(scale(6), true, 0);
    // Pixel 300 of a 1.5x surface is unit 200.
    assert_eq!(half.fixed(300), 200 * 256);
    assert_eq!(half.fixed(1), 170);
    assert_eq!(half.fixed(-3), -2 * 256);
    let quarter = SurfaceUnits::of(scale(5), true, 0);
    assert_eq!(quarter.fixed(5), 4 * 256);
    assert_eq!(quarter.fixed(1279), 1279 * 1024 / 5);
    let double = SurfaceUnits::of(scale(8), true, 0);
    assert_eq!(double.fixed(1), 128);
    // A surface that draws at a whole scale of its own hears that one.
    let legacy = SurfaceUnits::of(scale(6), false, 2);
    assert_eq!(legacy.fixed(300), 150 * 256);
    for quarters in (5..=8).chain([12, 16]) {
        let display = scale(quarters);
        let units = SurfaceUnits::of(display, true, 0);
        for width in [1, 2, 853, 1280] {
            // Every pixel of the buffer is inside the surface.
            let last = units.fixed(display.buffer_px(width) - 1);
            assert!((0..width * 256).contains(&last), "{display} {width} {last}");
        }
    }
}

#[test]
fn a_popup_is_placed_in_pixels_and_told_in_units() {
    let half = SurfaceUnits::of(scale(6), true, 0);
    let rules = Positioner {
        size: (200, 100),
        anchor_rect: Rect0 {
            x: 10,
            y: 20,
            w: 30,
            h: 40,
        },
        anchor: 2,
        gravity: 8,
        adjust: 15,
        offset: (4, -2),
    };
    let px = half.positioner(rules);
    assert_eq!(px.size, (300, 150));
    assert_eq!(
        px.anchor_rect,
        Rect0 {
            x: 15,
            y: 30,
            w: 45,
            h: 60
        }
    );
    assert_eq!(px.offset, (6, -3));
    assert_eq!((px.anchor, px.gravity, px.adjust), (2, 8, 15));
    // The place it got goes back in the units it asked in.
    assert_eq!(half.place(rect(15, 90, 300, 150)), [10, 60, 200, 100]);
    assert_eq!(half.place(rect(-45, 0, 301, 149)), [-30, 0, 201, 99]);
}

#[test]
fn the_scale_is_told_in_120ths_and_the_output_in_units() {
    let told: Vec<u32> = (4..=8)
        .chain([12, 16])
        .map(|q| u32::from_le_bytes(preferred_scale_payload(scale(q))))
        .collect();
    assert_eq!(told, [120, 150, 180, 210, 240, 360, 480]);
    assert_eq!(logical_output_size(scale(12), (3840, 2160)), (1280, 720));
    assert_eq!(logical_output_size(scale(16), (3840, 2160)), (960, 540));
    assert_eq!(logical_output_size(scale(6), (1920, 1080)), (1280, 720));
    assert_eq!(logical_output_size(scale(5), (1920, 1080)), (1536, 864));
    assert_eq!(logical_output_size(scale(8), (1920, 1080)), (960, 540));
    assert_eq!(logical_output_size(scale(6), (1280, 720)), (853, 480));
    assert_eq!(
        logical_output_size(DisplayScale::ONE, (1280, 720)),
        (1280, 720)
    );
    assert_eq!(logical_output_size(scale(8), (-1, 0)), (0, 0));
    // The output's own scale is the next whole one; its mode stays in pixels.
    for (quarters, whole) in [(4, 1), (5, 2), (6, 2), (7, 2), (8, 2), (12, 3), (16, 4)] {
        let events = output_events(
            [1920, 1080],
            [510, 285],
            60_000,
            3,
            scale(quarters).wayland_output_scale(),
        );
        let opcodes: Vec<u16> = events.iter().map(|(opcode, _)| *opcode).collect();
        assert_eq!(opcodes, [0, 1, 3, 2]);
        assert_eq!(events[2].1, (whole as i32).to_le_bytes());
        let mode = &events[1].1;
        assert_eq!(mode[4..8], 1920i32.to_le_bytes());
        assert_eq!(mode[8..12], 1080i32.to_le_bytes());
    }
    // The first version of the output has neither a scale nor an end.
    let first = output_events([1280, 720], [340, 190], 60_000, 1, 2);
    assert_eq!(first.len(), 2);
}

#[test]
fn a_viewport_shows_whole_pixels_of_its_buffer_or_all_of_it() {
    let fixed = |x: i32, y: i32, w: i32, h: i32| rect(x * 256, y * 256, w * 256, h * 256);
    assert_eq!(
        viewport_source(rect(-256, -256, -256, -256), 1),
        ViewportSource::Whole
    );
    assert_eq!(
        viewport_source(fixed(0, 0, 1280, 720), 1),
        ViewportSource::Part(rect(0, 0, 1280, 720))
    );
    assert_eq!(
        viewport_source(fixed(4, 8, 100, 50), 2),
        ViewportSource::Part(rect(8, 16, 200, 100))
    );
    assert_eq!(
        viewport_source(fixed(4, 8, 100, 50), 0),
        ViewportSource::Part(rect(4, 8, 100, 50))
    );
    // Half a pixel cannot be shown without stretching: all of the buffer is.
    assert_eq!(
        viewport_source(rect(128, 0, 256, 256), 1),
        ViewportSource::Whole
    );
    for bad in [
        fixed(-2, 0, 4, 4),
        fixed(0, -2, 4, 4),
        fixed(0, 0, 0, 4),
        fixed(0, 0, 4, -3),
    ] {
        assert_eq!(viewport_source(bad, 1), ViewportSource::Invalid);
    }
    assert_eq!(shown_part(1280, 720, None), rect(0, 0, 1280, 720));
    assert_eq!(
        shown_part(1280, 720, Some(rect(10, 20, 100, 50))),
        rect(10, 20, 100, 50)
    );
    for outside in [
        rect(1200, 0, 100, 50),
        rect(0, 700, 10, 21),
        rect(-1, 0, 4, 4),
        rect(0, 0, 0, 4),
    ] {
        assert_eq!(shown_part(1280, 720, Some(outside)), rect(0, 0, 1280, 720));
    }
}

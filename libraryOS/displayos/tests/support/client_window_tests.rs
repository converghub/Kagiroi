//! How a client's buffer lies around its window, where windows and popups
//! open, and what a configure tells them.

use crate::client_frame::{
    ClientFrame, LegacyOutputView, accepted_size, anchored_origin, float_origin, opening_origin,
    opening_place,
};
use crate::configure::{ConfigureSize, ConfigureStates};
use crate::geometry::Rect;
use crate::popup_place::{Positioner, Rect0};

const fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
    Rect { x, y, w, h }
}

#[test]
fn a_legacy_output_keeps_the_panel_and_status_bar_outside_its_pixels_and_pointer() {
    for (monitor, work) in [
        ((1920, 1080), rect(56, 48, 1468, 996)),
        ((1280, 720), rect(56, 48, 1216, 636)),
        ((1366, 768), rect(0, 0, 1366, 713)),
    ] {
        let mut viewport = LegacyOutputView::default();
        let source = viewport.crop(1, monitor, monitor, || work).unwrap();
        assert_eq!(
            viewport.crop(1, monitor, monitor, || panic!()),
            Some(source)
        );
        assert_eq!(source, rect(0, 0, work.w, work.h));
        assert_eq!(opening_origin(work, monitor), (work.x, work.y));
        let frame = ClientFrame::of(source.w, source.h, None, None);
        assert_eq!(frame.buffer_rect(work), work);
        assert!(frame.takes_pointer(work, work.x + work.w - 1, work.y + work.h - 1));
        assert!(!frame.takes_pointer(work, work.x + work.w, work.y));
        assert!(!frame.takes_pointer(work, work.x, work.y + work.h));
        assert_eq!(viewport.crop(4, monitor, monitor, || panic!()), None);
        assert_eq!(viewport.crop(1, (800, 600), monitor, || panic!()), None);
        let full = rect(0, 0, monitor.0, monitor.1);
        assert_eq!(viewport.crop(3, monitor, monitor, || full), None);
    }
    let logical = (1536, 864);
    let work = rect(70, 60, 1355, 975);
    let mut viewport = LegacyOutputView::default();
    let view = viewport.crop(1, logical, logical, || work).unwrap();
    assert_eq!(view, rect(0, 0, 1355, 864));
    assert_eq!(opening_origin(work, logical), (70, 115));
    let frame = ClientFrame::of(view.w, view.h, None, None);
    let placed = rect(70, 115, view.w, view.h);
    assert!(frame.takes_pointer(placed, 1424, 978));
    assert!(!frame.takes_pointer(placed, 1425, 978));
    assert!(!frame.takes_pointer(placed, 1424, 979));
    let changed = (1024, 768);
    assert_eq!(viewport.crop(1, changed, changed, || work), None);
    assert_eq!(viewport.crop(1, changed, changed, || panic!()), None);
}

#[test]
fn the_margin_of_a_buffer_lies_around_the_window_and_is_clicked_through() {
    // A toolkit's 420x280 window in a 472x332 buffer, the pointer taken up to
    // 12 pixels out.
    let frame = ClientFrame::of(
        472,
        332,
        Some(rect(26, 23, 420, 280)),
        Some(rect(14, 11, 444, 304)),
    );
    let window = rect(400, 200, 420, 280);
    assert!(frame.has_margin());
    assert_eq!(frame.visible_size(), (420, 280));
    assert_eq!(frame.buffer_rect(window), rect(374, 177, 472, 332));
    assert!(frame.takes_pointer(window, 400, 200));
    assert!(frame.takes_pointer(window, 388, 188), "a resize handle");
    assert!(!frame.takes_pointer(window, 387, 300), "the shadow");
    assert!(!frame.takes_pointer(window, 410, 490 + 30));
    // Without an input region only the window itself is there.
    let plain = ClientFrame::of(472, 332, Some(rect(26, 23, 420, 280)), None);
    assert!(plain.takes_pointer(window, 819, 479));
    assert!(!plain.takes_pointer(window, 399, 300));
    // An empty region takes no pointer at all.
    let ghost = ClientFrame::of(64, 64, None, Some(rect(0, 0, 0, 0)));
    assert!(!ghost.takes_pointer(rect(0, 0, 64, 64), 10, 10));
}

#[test]
fn the_handles_around_a_window_say_which_edges_they_move() {
    use crate::geometry::FrameEdges;
    let frame = ClientFrame::of(
        472,
        332,
        Some(rect(26, 23, 420, 280)),
        Some(rect(14, 11, 444, 304)),
    );
    let window = rect(400, 200, 420, 280);
    let only = |left, right, top, bottom| FrameEdges {
        left,
        right,
        top,
        bottom,
    };
    let at = |x, y| frame.handle_at(window, x, y);
    assert_eq!(at(822, 340), only(false, true, false, false));
    assert_eq!(at(395, 340), only(true, false, false, false));
    assert_eq!(at(600, 195), only(false, false, true, false));
    assert_eq!(at(600, 485), only(false, false, false, true));
    // Near a corner both edges move.
    assert_eq!(at(822, 478), only(false, true, false, true));
    assert_eq!(at(405, 195), only(true, false, true, false));
    // On the window, and in the shadow past the handles, there is none.
    assert!(!at(600, 340).any());
    assert!(!at(840, 340).any());
}

#[test]
fn a_geometry_that_misses_the_buffer_is_the_whole_buffer() {
    let window = rect(10, 10, 100, 80);
    for geometry in [
        None,
        Some(rect(200, 200, 10, 10)),
        Some(rect(0, 0, 0, 0)),
        Some(rect(i32::MAX, i32::MAX, i32::MAX, i32::MAX)),
    ] {
        let frame = ClientFrame::of(100, 80, geometry, None);
        assert_eq!(frame.visible_size(), (100, 80));
        assert!(!frame.has_margin());
        assert_eq!(frame.buffer_rect(window), window);
    }
    // One that reaches past it is cut to it.
    let cut = ClientFrame::of(100, 80, Some(rect(10, 10, 900, 900)), None);
    assert_eq!(cut.visible_size(), (90, 70));
    // Before the first buffer the window is its rectangle.
    assert_eq!(ClientFrame::NONE.buffer_rect(window), window);
    assert!(ClientFrame::NONE.takes_pointer(window, 10, 10));
}

#[test]
fn a_new_window_opens_in_the_middle_and_the_next_one_beside_it() {
    let area = rect(56, 40, 1000, 640);
    assert_eq!(opening_origin(area, (800, 600)), (156, 60));
    // A window larger than the area begins at its top left.
    assert_eq!(opening_origin(area, (1400, 900)), (56, 40));
    let gap = 12;
    let inside = |(x, y): (i32, i32), (w, h): (i32, i32)| {
        x >= area.x && y >= area.y && x + w <= area.x + area.w && y + h <= area.y + area.h
    };
    let apart = |a: &Rect, b: &Rect| {
        a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
    };
    // Programs of different sizes, opened one after the other.
    let mut open: Vec<Rect> = Vec::new();
    for size in [(400, 300), (300, 420), (260, 300)] {
        let at = opening_place(area, size, &open, gap);
        assert!(inside(at, size), "{size:?} at {at:?}");
        let new = rect(at.0, at.1, size.0, size.1);
        assert!(
            open.iter().all(|other| apart(other, &new)),
            "{new:?} over {open:?}"
        );
        if open.is_empty() {
            assert_eq!(at, opening_origin(area, size));
        }
        open.insert(0, new);
    }
    // Where there is no room beside them it opens over them, and the title of
    // each stays in reach: none begins where another does.
    let size = (900, 560);
    let mut open: Vec<Rect> = Vec::new();
    for _ in 0..4 {
        let at = opening_place(area, size, &open, gap);
        assert!(inside(at, size), "{at:?}");
        assert!(
            open.iter()
                .all(|other| (other.x - at.0).abs() >= gap || (other.y - at.1).abs() >= gap),
            "{at:?} on {open:?}"
        );
        open.insert(0, rect(at.0, at.1, size.0, size.1));
    }
    // One that fills the area, or is larger, begins at its top left.
    let full = rect(56, 40, 1000, 640);
    assert_eq!(opening_place(area, (1000, 640), &[full], gap), (56, 40));
    assert_eq!(opening_place(area, (1400, 900), &[full], gap), (56, 40));
}

#[test]
fn a_size_is_asked_within_what_the_client_accepts() {
    let area = (1200, 640);
    assert_eq!(accepted_size((800, 500), (0, 0), (0, 0), area), (800, 500));
    assert_eq!(
        accepted_size((100, 50), (320, 200), (0, 0), area),
        (320, 200)
    );
    assert_eq!(
        accepted_size((900, 700), (0, 0), (640, 480), area),
        (640, 480)
    );
    assert_eq!(accepted_size((2000, 2000), (0, 0), (0, 0), area), area);
    // A minimum larger than the area is the client's own matter.
    assert_eq!(
        accepted_size((500, 500), (1300, 0), (0, 0), area),
        (1300, 500)
    );
}

#[test]
fn the_edges_that_are_not_carried_stay_where_they_were() {
    let start = rect(200, 100, 400, 300);
    assert_eq!(anchored_origin(start, false, false, (500, 320)), (200, 100));
    assert_eq!(anchored_origin(start, true, true, (500, 320)), (100, 80));
    assert_eq!(anchored_origin(start, true, false, (350, 300)), (250, 100));
}

#[test]
fn a_tile_carried_by_its_title_bar_floats_under_the_pointer() {
    let tile = rect(400, 48, 800, 600);
    let float = rect(0, 0, 400, 300);
    // Pressed in the middle, at the left end and at the right end.
    assert_eq!(float_origin(tile, float, (800, 60)), (600, 48));
    assert_eq!(float_origin(tile, float, (400, 60)), (400, 48));
    assert_eq!(float_origin(tile, float, (1200, 60)), (800, 48));
}

#[test]
fn a_configure_names_the_states_and_lets_the_client_choose_its_first_size() {
    let word =
        |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at * 4..at * 4 + 4].try_into().unwrap());
    let first = ConfigureStates {
        activated: true,
        ..Default::default()
    }
    .payload(None);
    assert_eq!(first.len(), 16);
    assert_eq!(
        (0..4).map(|at| word(&first, at)).collect::<Vec<_>>(),
        [0, 0, 4, 4]
    );
    let all = ConfigureStates {
        activated: true,
        maximized: true,
        resizing: true,
    }
    .payload(ConfigureSize::new(900, 420));
    assert_eq!(
        (0..6).map(|at| word(&all, at)).collect::<Vec<_>>(),
        [900, 420, 12, 1, 3, 4]
    );
    // Without a state the wire is what it always was.
    let size = ConfigureSize::new(640, 480).unwrap();
    assert_eq!(
        ConfigureStates::default().payload(Some(size)).as_slice(),
        size.payload()
    );
}

#[test]
fn an_answer_to_an_older_configure_is_neither_taken_nor_refused() {
    use crate::configure::ack_is_outdated;
    assert!(ack_is_outdated(17, 17, 25));
    assert!(ack_is_outdated(24, 17, 25));
    for (serial, first, configured) in [(25, 17, 25), (26, 17, 25), (16, 17, 25), (0, 0, 25)] {
        assert!(!ack_is_outdated(serial, first, configured));
    }
}

/// A menu button's popup: below it, toward the right, flipped and slid where
/// the screen ends.
fn menu() -> Positioner {
    Positioner {
        size: (200, 240),
        anchor_rect: Rect0 {
            x: 300,
            y: 6,
            w: 34,
            h: 34,
        },
        anchor: 2,
        gravity: 2,
        adjust: 1 | 2 | 4 | 8,
        offset: (0, 4),
    }
}

#[test]
fn a_menu_opens_below_its_button() {
    let bounds = rect(-200, -100, 1280, 720);
    // Centered on the button, four pixels below it.
    assert_eq!(menu().place(bounds), rect(217, 44, 200, 240));
}

#[test]
fn a_menu_flips_above_its_button_at_the_end_of_the_screen() {
    let mut low = menu();
    low.anchor_rect.y = 500;
    let bounds = rect(-200, -100, 1280, 720);
    assert_eq!(low.place(bounds), rect(217, 500 - 4 - 240, 200, 240));
}

#[test]
fn a_menu_slides_into_the_screen_and_is_cut_only_when_it_may_be() {
    let mut right = menu();
    right.anchor_rect.x = 1040;
    let bounds = rect(-200, -100, 1280, 720);
    assert_eq!(right.place(bounds).x, 1080 - 200);
    let mut tall = menu();
    tall.size.1 = 900;
    let slid = tall.place(bounds);
    assert_eq!((slid.y, slid.h), (-100, 900), "kept to the top, not cut");
    tall.adjust |= 32;
    let cut = tall.place(bounds);
    assert_eq!((cut.y, cut.h), (-100, 720));
}

#[test]
fn a_submenu_opens_at_the_side_of_its_row_and_flips_to_the_other() {
    let mut sub = Positioner {
        size: (160, 100),
        anchor_rect: Rect0 {
            x: 0,
            y: 40,
            w: 200,
            h: 30,
        },
        anchor: 7,
        gravity: 8,
        adjust: 4 | 2,
        offset: (0, 0),
    };
    let bounds = rect(-800, -100, 1280, 720);
    assert_eq!(sub.place(bounds), rect(200, 40, 160, 100));
    sub.anchor_rect.x = 250;
    assert_eq!(sub.place(bounds), rect(90, 40, 160, 100));
    assert!(!Positioner::default().complete());
    assert!(sub.complete());
}

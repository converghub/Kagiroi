#[path = "../src/ui/window/geometry.rs"]
mod geometry;

#[path = "../src/ui/window/ownership.rs"]
mod ownership;

#[path = "../src/ui/window/configure.rs"]
mod configure;

#[path = "../src/ui/window/presence.rs"]
mod presence;

#[path = "../src/ui/window/arrange.rs"]
mod arrange;
#[path = "../src/ui/window/client_frame.rs"]
#[allow(dead_code)]
mod client_frame;
#[path = "../src/ui/window/client_scale.rs"]
#[allow(dead_code)]
mod client_scale;
#[path = "support/client_scale_tests.rs"]
mod client_scale_tests;
#[path = "support/client_window_tests.rs"]
mod client_window_tests;
#[path = "support/panel_dock_tests.rs"]
mod panel_dock_tests;
#[path = "../src/ui/window/popup_place.rs"]
#[allow(dead_code)]
mod popup_place;

/// A window that draws its own header has no title band: nothing is drawn for
/// one, and no press is taken for one of its buttons or to carry the window.
/// Its edges still resize it.
#[test]
fn a_window_without_a_title_band_is_neither_drawn_nor_pressed_as_if_it_had_one() {
    let body = |source: &'static str, name: &str| {
        let rest = source.split(name).nth(1).unwrap();
        rest.split("\n}\n").next().unwrap()
    };
    let dispatch = include_str!("../src/ui/dispatch.rs");
    let press = body(dispatch, "\nfn press(");
    assert!(press.contains("let titled = super::compositor::window_has_title(id);"));
    for place in ["window::hit_rect(", "window::hit_test_titlebar_rect("] {
        assert_eq!(press.matches(place).count(), 1);
        assert!(press.contains(&format!("titled && {place}")), "{place}");
    }
    assert!(press.contains("let carry = if edges.any() {"));
    let framed = body(dispatch, "\nfn framed(");
    assert!(framed.contains("} else if !super::compositor::window_has_server_chrome(id) {"));
    let focus = include_str!("../src/ui/window/focus.rs");
    let pixels = body(focus, "fn window_title_pixels(");
    assert!(pixels.contains("h: win.title_h(),") && pixels.contains("bar.h <= 0"));
    // Without them the GPU still shows the window.
    let staged = include_str!("../src/ui/compositor/render_parts/dawn_windows.rs");
    assert!(staged.contains("let title = if w.title_h() > 0 &&"));
}

#[test]
fn surface_retirement_clears_window_before_releasing_client_buffers() {
    let source = include_str!("../src/runtime/tasks/wayland_runtime/wayland_dispatch.rs");
    let remove = source.split("fn remove_object(").nth(1).unwrap();
    let surface = remove
        .split("Some(ObjectRole::Surface) =>")
        .nth(1)
        .unwrap()
        .split("Some(ObjectRole::XdgSurface) =>")
        .next()
        .unwrap();
    assert!(
        surface
            .find("remove_object(client, surface.xdg_surface_id)")
            .unwrap()
            < surface
                .find("maybe_finalize_buffer(client, buffer_id)")
                .unwrap()
    );
    let xdg = remove
        .split("Some(ObjectRole::XdgSurface) =>")
        .nth(1)
        .unwrap()
        .split("Some(ObjectRole::XdgToplevel) =>")
        .next()
        .unwrap();
    assert!(xdg.contains("remove_object(client, xdg.toplevel_id)"));
}

#[test]
fn a_frame_edge_band_reaches_outside_the_frame_and_past_its_corners() {
    use geometry::{FrameEdges, Rect, edges_near};
    let r = Rect {
        x: 100,
        y: 50,
        w: 200,
        h: 120,
    };
    let edges = |x, y| edges_near(r, x, y, 5);
    let only = |left, right, top, bottom| FrameEdges {
        left,
        right,
        top,
        bottom,
    };
    // On the line, and up to the margin inside or outside it.
    assert_eq!(edges(100, 100), only(true, false, false, false));
    assert_eq!(edges(95, 100), only(true, false, false, false));
    assert_eq!(edges(105, 100), only(true, false, false, false));
    assert_eq!(edges(305, 100), only(false, true, false, false));
    assert_eq!(edges(200, 45), only(false, false, true, false));
    assert_eq!(edges(200, 175), only(false, false, false, true));
    // Just outside a corner takes both of its edges.
    assert_eq!(edges(96, 46), only(true, false, true, false));
    assert_eq!(edges(304, 174), only(false, true, false, true));
    // Past the margin, and well inside the frame, there is no edge.
    assert!(!edges(94, 100).any());
    assert!(!edges(306, 100).any());
    assert!(!edges(94, 44).any());
    assert!(!edges(200, 100).any());
}

#[test]
fn a_window_out_of_view_is_closed_only_when_nothing_keeps_it() {
    use presence::Presence;
    let none = Presence::default();
    // Closed: the window manager's own, out of view for no reason.
    assert!(!none.is_open());
    for open in [
        Presence {
            visible: true,
            ..none
        },
        // Behind its tab: what it shows and what runs in it stay.
        Presence {
            minimized: true,
            ..none
        },
        // A tile that stepped back, and one that was put behind its tab.
        Presence {
            maximized: true,
            ..none
        },
        Presence {
            maximized: true,
            minimized: true,
            ..none
        },
        // Aside for the windows view.
        Presence {
            aside: true,
            ..none
        },
        // A client's: the client decides when it closes.
        Presence {
            owned: true,
            ..none
        },
    ] {
        assert!(open.is_open(), "{open:?}");
        // Retired, it is gone whatever else was true of it.
        assert!(
            !Presence {
                retired: true,
                ..open
            }
            .is_open(),
            "{open:?}"
        );
    }
}

#[test]
fn the_tabs_are_counted_from_the_first_terminal() {
    use presence::nth_window;
    const DESKTOP: u16 = 6;
    for order in [
        &[][..],
        &[44][..],
        &[45, 44][..],
        &[40, 44, 45, 46, 360, 361][..],
        // The snapshot's order has empty places, and never the desktop.
        &[44, 0, 45, 0, 6][..],
    ] {
        let windows: Vec<u16> = core::iter::once(DESKTOP)
            .chain(order.iter().copied().filter(|id| *id != 0 && *id != 6))
            .collect();
        for (at, id) in windows.iter().enumerate() {
            assert_eq!(nth_window(order, DESKTOP, at + 1), Some(*id));
        }
        assert_eq!(nth_window(order, DESKTOP, windows.len() + 1), None);
        assert_eq!(nth_window(order, DESKTOP, 0), None);
    }
}

/// What a lap of Alt+Tab goes over, in its order.
fn lap(open: &[(Option<u16>, bool)], recent: &[Option<u16>]) -> Vec<Option<u16>> {
    let mut lap = open.to_vec();
    lap.sort_by_key(|(id, away)| presence::place_on_lap(*id, *away, recent));
    lap.into_iter().map(|(id, _)| id).collect()
}

#[test]
fn a_lap_starts_with_what_was_used_last() {
    let (memo, sums, files, page) = (Some(40), Some(41), Some(42), None);
    let open = [(page, false), (memo, false), (sums, false), (files, false)];
    // The one in use, the one before it, and what was never used in the
    // order it is listed in.
    assert_eq!(lap(&open, &[sums, memo]), [sums, memo, page, files]);
    // One press goes to the one before, and the next one back.
    let mut recent = vec![sums, memo];
    for expected in [memo, sums, memo] {
        let to = lap(&open, &recent)[1];
        assert_eq!(to, expected);
        recent.retain(|was| *was != to);
        recent.insert(0, to);
    }
    // The page takes its turn like a window.
    assert_eq!(lap(&open, &[page, files])[..2], [page, files]);
    // What was put away comes last, the one used last of them first.
    let some_away = [(memo, true), (sums, false), (files, true)];
    let recent = [files, memo, sums];
    assert_eq!(lap(&some_away, &recent), [sums, files, memo]);
    // One that closed is not on it, whatever was used.
    assert_eq!(lap(&[(memo, false)], &[Some(999), memo]), [memo]);
}

#[test]
fn the_arrow_keys_move_and_size_a_window_inside_the_work_area() {
    use arrange::{ArrangeKey as Key, Arranging, Mode, STEP, Side, Step};
    use geometry::{RESIZE_MIN_H, RESIZE_MIN_W, Rect};
    let bounds = Rect {
        x: 56,
        y: 48,
        w: 863,
        h: 636,
    };
    let start = Rect {
        x: 80,
        y: 72,
        w: 400,
        h: 300,
    };
    let mut on = Arranging::new(44, start);
    assert_eq!(
        on.key(Key::Right, false, bounds),
        Step::Show(Rect {
            x: 80 + STEP,
            ..start
        })
    );
    assert_eq!(on.key(Key::Left, false, bounds), Step::Show(start));
    // Against an edge of the work area it stays, and nothing is drawn.
    for _ in 0..40 {
        on.key(Key::Up, false, bounds);
    }
    assert_eq!(on.now.y, bounds.y);
    assert_eq!(on.key(Key::Up, false, bounds), Step::Nothing);
    // Sizing moves the right and the lower edge, down to the least size.
    assert_eq!(on.key(Key::Tab, false, bounds), Step::Switched(Mode::Size));
    let at = on.now;
    assert_eq!(
        on.key(Key::Down, false, bounds),
        Step::Show(Rect {
            h: at.h + STEP,
            ..at
        })
    );
    for _ in 0..80 {
        on.key(Key::Left, false, bounds);
        on.key(Key::Up, false, bounds);
    }
    assert_eq!((on.now.w, on.now.h), (RESIZE_MIN_W, RESIZE_MIN_H));
    assert_eq!((on.now.x, on.now.y), (at.x, at.y));
    // Where it was is kept, for Esc.
    assert_eq!(on.start, start);
    assert_eq!(on.key(Key::Esc, false, bounds), Step::Back);
    assert_eq!(on.key(Key::Enter, false, bounds), Step::Keep);
    for (ch, step) in [('t', Step::Tile), ('M', Step::Minimize), ('x', Step::Close)] {
        assert_eq!(on.key(Key::Char(ch), false, bounds), step);
    }
    assert_eq!(on.key(Key::Char('q'), false, bounds), Step::Nothing);
    // The panes decide where a tile stands: the arrows put it on a side, or
    // move the boundary beside it. Its rectangle is not touched.
    let mut tile = Arranging::new(44, bounds);
    assert_eq!(tile.key(Key::Right, true, bounds), Step::Put(Side::Right));
    tile.key(Key::Tab, true, bounds);
    assert_eq!(tile.key(Key::Up, true, bounds), Step::Share(Side::Top, -50));
    assert_eq!(tile.now, bounds);
}

#[test]
fn a_client_resize_stays_a_preview_across_arrows_and_mode_changes() {
    use arrange::{ArrangeKey as Key, Arranging, Mode, STEP, Step};
    use geometry::Rect;
    let bounds = Rect {
        x: 0,
        y: 0,
        w: 3840,
        h: 2160,
    };
    let start = Rect {
        x: 800,
        y: 400,
        w: 1720,
        h: 1200,
    };
    let mut on = Arranging::new(44, start);
    assert_eq!(on.client_preview(), None);
    assert_eq!(on.key(Key::Tab, false, bounds), Step::Switched(Mode::Size));
    for n in 1..=3 {
        let frame = Rect {
            w: start.w + n * STEP,
            ..start
        };
        assert_eq!(on.key(Key::Right, false, bounds), Step::Show(frame));
        assert_eq!(on.client_preview(), Some(frame));
    }
    let frame = on.now;
    assert_eq!(on.key(Key::Tab, false, bounds), Step::Switched(Mode::Move));
    on.key(Key::Left, false, bounds);
    assert_eq!(
        on.client_preview(),
        Some(Rect {
            x: start.x - STEP,
            ..frame
        })
    );
    assert_eq!(on.key(Key::Esc, false, bounds), Step::Back);
    assert_eq!(on.start, start);
    assert_eq!(on.key(Key::Enter, false, bounds), Step::Keep);

    let client = client_frame::ClientFrame::of(
        1976,
        1456,
        Some(Rect {
            x: 128,
            y: 128,
            ..start
        }),
        None,
    );
    assert_eq!(
        client.resize_pages(frame),
        3 * (2024_u64 * 1456).div_ceil(1024)
    );
    on.key(Key::Tab, false, bounds);
    for _ in 0..3 {
        on.key(Key::Left, false, bounds);
    }
    assert_eq!(on.client_preview(), None);
}

#[test]
fn a_window_over_most_of_the_terminal_hides_what_is_typed_there() {
    use geometry::{Rect, covers_most};
    let terminal = Rect {
        x: 56,
        y: 48,
        w: 863,
        h: 636,
    };
    let at = |x, y, w, h| Rect { x, y, w, h };
    // Another terminal as it opens, over nearly all of it.
    assert!(covers_most(at(80, 72, 815, 588), terminal));
    assert!(covers_most(terminal, terminal));
    // A small window, one at the side, and one that is not over it at all.
    assert!(!covers_most(at(104, 88, 440, 280), terminal));
    assert!(!covers_most(at(500, 48, 780, 636), terminal));
    assert!(!covers_most(at(930, 48, 300, 636), terminal));
    // Beside it, however large.
    assert!(!covers_most(at(919, 0, 2000, 2000), terminal));
    // An empty area is covered by nothing.
    assert!(!covers_most(terminal, at(0, 0, 0, 0)));
}

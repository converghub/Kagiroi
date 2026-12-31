//! Host regressions for terminal cell bounds, compositor damage folding,
//! wrapping the terminal's lines again at a new width and ANSI colors.

extern crate alloc;
pub mod drivers {
    pub mod framebuffer {
        pub const GLYPH_W: usize = 8;
        pub const GLYPH_H: usize = 16;
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub struct ClipRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
    }
}

#[path = "../src/ui/terminal/cell_bounds.rs"]
mod cell_bounds;
#[path = "../src/ui/compositor/damage_set.rs"]
#[allow(dead_code)]
mod damage_set;

use drivers::framebuffer::ClipRect;

const GLYPH_W: usize = 8;
const GLYPH_H: usize = 16;

#[test]
fn bottom_row_cell_fits_in_a_padded_pane_slice() {
    // 1280x720 Dawn surface, pane slice starting after a 16 px left pad.
    let (stride, surf_h, pad) = (1280usize, 720usize, 16usize);
    let len = stride * surf_h - pad;
    let bottom_y = surf_h - GLYPH_H;
    assert!(cell_bounds::cell_fits(
        len, stride, 0, bottom_y, GLYPH_W, GLYPH_H
    ));
    let last_col_x = (stride - pad) / GLYPH_W * GLYPH_W - GLYPH_W;
    assert!(cell_bounds::cell_fits(
        len, stride, last_col_x, bottom_y, GLYPH_W, GLYPH_H
    ));
}

#[test]
fn cells_outside_the_buffer_are_rejected() {
    let (stride, len) = (64usize, 64 * 32 - 3);
    assert!(!cell_bounds::cell_fits(
        len, stride, 0, 32, GLYPH_W, GLYPH_H
    ));
    assert!(!cell_bounds::cell_fits(
        len, stride, 60, 0, GLYPH_W, GLYPH_H
    ));
    assert!(!cell_bounds::cell_fits(len, 0, 0, 0, GLYPH_W, GLYPH_H));
    // The very last cell would end 3 px past the slice.
    assert!(!cell_bounds::cell_fits(
        len, stride, 56, 16, GLYPH_W, GLYPH_H
    ));
}

fn covers(r: ClipRect, inner: ClipRect) -> bool {
    r.x <= inner.x
        && r.y <= inner.y
        && r.x + r.w >= inner.x + inner.w
        && r.y + r.h >= inner.y + inner.h
}

#[test]
fn full_damage_folds_new_rects_instead_of_dropping_them() {
    let mut d: damage_set::Damage<4> = damage_set::Damage::new();
    let spread: Vec<ClipRect> = (0..4)
        .map(|i| ClipRect {
            x: i * 100,
            y: 0,
            w: 10,
            h: 10,
        })
        .collect();
    for r in &spread {
        d.add(*r);
    }
    assert_eq!(d.n, 4);
    let late = ClipRect {
        x: 305,
        y: 500,
        w: 20,
        h: 16,
    };
    d.add(late);
    assert_eq!(d.n, 4);
    let kept = &d.rects[..d.n];
    assert!(
        kept.iter().any(|r| covers(*r, late)),
        "late damage dropped: {kept:?}"
    );
    for r in &spread {
        assert!(
            kept.iter().any(|k| covers(*k, *r)),
            "earlier damage lost: {kept:?}"
        );
    }
}

mod layout {
    #[derive(Clone, Copy)]
    pub struct TerminalPaintArea {
        pub cols: usize,
        pub rows: usize,
        pub x_pad_px: usize,
        pub row_offset_rows: usize,
    }
    /// Whether the first terminal has no place to be drawn in, as a test
    /// says it.
    pub static OUT_OF_VIEW: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    pub fn primary_out_of_view() -> bool {
        OUT_OF_VIEW.load(std::sync::atomic::Ordering::Relaxed)
    }
}
mod ui {
    pub mod shell {
        pub struct ShellRect {
            pub x: i32,
            pub y: i32,
            pub w: i32,
            pub h: i32,
        }
        impl ShellRect {
            pub fn is_empty(&self) -> bool {
                self.w <= 0 || self.h <= 0
            }
        }
    }
}
#[path = "../src/ui/terminal/ansi.rs"]
#[allow(dead_code)]
mod ansi;
#[path = "../src/ui/terminal/assist_paint.rs"]
mod assist_paint;
#[path = "../src/ui/terminal/backing.rs"]
#[allow(dead_code)]
mod backing;
#[path = "../src/ui/terminal/lines.rs"]
#[allow(dead_code)]
mod lines;
#[path = "../src/ui/terminal/marks.rs"]
#[allow(dead_code)]
mod marks;
#[path = "../src/ui/terminal/prompt.rs"]
mod prompt;
#[path = "../src/ui/terminal/sample.rs"]
mod sample;
#[path = "support/terminal_ansi_sample_tests.rs"]
mod terminal_ansi_sample_tests;
#[path = "support/terminal_ansi_tests.rs"]
mod terminal_ansi_tests;
#[path = "support/terminal_assist_tests.rs"]
mod terminal_assist_tests;
#[path = "support/terminal_block_tests.rs"]
mod terminal_block_tests;
#[path = "support/terminal_reflow_tests.rs"]
mod terminal_reflow_tests;
#[path = "support/terminal_selection_tests.rs"]
mod terminal_selection_tests;
#[path = "support/terminal_word_tests.rs"]
mod terminal_word_tests;

// The screen of a program that draws (`run --tty`): the reader of control
// sequences, the screen it writes on, the keys as a program reads them,
// and the check program the guest runs (`ansi vt`).
#[path = "../src/ui/terminal/keys.rs"]
#[allow(dead_code)]
mod keys;
#[path = "../src/ui/terminal/screen.rs"]
#[allow(dead_code)]
mod screen;
#[path = "support/terminal_vt_keys_tests.rs"]
mod terminal_vt_keys_tests;
#[path = "support/terminal_vt_parser_tests.rs"]
mod terminal_vt_parser_tests;
#[path = "support/terminal_vt_program_tests.rs"]
mod terminal_vt_program_tests;
#[path = "support/terminal_vt_screen_tests.rs"]
mod terminal_vt_screen_tests;
#[path = "../src/ui/terminal/unicode.rs"]
#[allow(dead_code)]
mod unicode;
#[path = "../src/ui/terminal/vt.rs"]
#[allow(dead_code)]
mod vt;

#[test]
fn covered_terminal_is_restored_at_new_position_without_writing_outside_it() {
    let _fixture = backing::TEST_BACKING.lock();
    // Start from nothing another test left: no kept rows, and a grid made
    // anew (`fit` keeps the pixels of a grid that already has this size).
    backing::clear_history();
    let area = layout::TerminalPaintArea {
        cols: 2,
        rows: 2,
        x_pad_px: 3,
        row_offset_rows: 1,
    };
    let mut grid = backing::GRID.lock();
    assert!(grid.fit(layout::TerminalPaintArea { cols: 1, ..area }, [1, 2, 3]));
    assert!(grid.fit(area, [1, 2, 3]));
    grid.pixels[16 * 16] = 0xffaabbcc;
    let mut surface = vec![7; 32 * 64];
    grid.present(&mut surface, 32, area, 1, 1);
    assert_eq!(surface[32 * 32 + 3], 0xffaabbcc);
    assert_eq!(surface[31 * 32 + 3], 7);
    drop(grid);
    surface.fill(11);
    backing::restore_shell_grid(
        &mut surface,
        32,
        ui::shell::ShellRect {
            x: 5,
            y: 8,
            w: 16,
            h: 32,
        },
    );
    assert_eq!(surface[24 * 32 + 5], 0xffaabbcc);
    assert_eq!(surface[24 * 32 + 4], 11);

    // Old rows retain their original width when the pane grows.
    backing::remember_row(&[0xff123456; 8 * GLYPH_H]);
    backing::HISTORY.lock().scroll(1);
    let grid = backing::GRID.lock();
    grid.present(&mut surface, 32, area, 0, 0);
    assert_eq!(surface[16 * 32 + 3], 0xff123456);
    assert_eq!(surface[16 * 32 + 11], 0xff010203);
    backing::clear_history();
    grid.present(&mut surface, 32, area, 1, 1);
    assert_eq!(surface[32 * 32 + 3], 0xffaabbcc);
}

#[test]
fn a_held_surface_keeps_what_the_terminal_draws_and_gets_it_whole_on_release() {
    let _fixture = backing::TEST_BACKING.lock();
    backing::clear_history();
    let area = layout::TerminalPaintArea {
        cols: 2,
        rows: 2,
        x_pad_px: 0,
        row_offset_rows: 0,
    };
    let (w, h) = (2 * GLYPH_W, 2 * GLYPH_H);
    let mut surface = vec![7u32; w * h];
    let mut grid = backing::GRID.lock();
    assert!(grid.fit(area, [1, 2, 3]));
    // While a window arrives the effect owns the surface: what the
    // terminal writes meanwhile (an entered line, output) goes into its
    // grid, and nothing of it onto the surface.
    assert!(!backing::hold_presents(true));
    grid.pixels[0] = 0xffaa_bbcc;
    grid.present_input(&mut surface, w, area, 0, 1);
    assert!(!grid.present(&mut surface, w, area, 0, 1));
    assert!(surface.iter().all(|p| *p == 7));
    // On release the left-out presents are reported once: the whole grid
    // is presented, with what was drawn while held.
    assert!(backing::hold_presents(false));
    assert!(!backing::hold_presents(false));
    assert!(grid.present(&mut surface, w, area, 0, h / GLYPH_H - 1));
    assert_eq!(surface[0], 0xffaa_bbcc);
    // A hold in which nothing was drawn asks for no present.
    assert!(!backing::hold_presents(true));
    assert!(!backing::hold_presents(false));
    // The first terminal has no place under a tile, though the surface is
    // not held for the terminal the tile is: what it draws waits as well.
    let out_of_view = |on| layout::OUT_OF_VIEW.store(on, std::sync::atomic::Ordering::Relaxed);
    grid.pixels[0] = 0xff11_2233;
    out_of_view(true);
    assert!(!grid.present(&mut surface, w, area, 0, 1));
    assert_eq!(surface[0], 0xffaa_bbcc);
    out_of_view(false);
    assert!(grid.present(&mut surface, w, area, 0, 1));
    assert_eq!(surface[0], 0xff11_2233);
}

#[test]
fn retained_cells_scroll_by_address_and_copy_only_changed_cells() {
    let _fixture = backing::TEST_BACKING.lock();
    backing::clear_history();
    for rows in [8, 40] {
        let cols = 4;
        let (w, h) = (cols * GLYPH_W, rows * GLYPH_H);
        let area = layout::TerminalPaintArea {
            cols,
            rows,
            x_pad_px: 0,
            row_offset_rows: 0,
        };
        let mut surface = vec![0; w * h];
        let mut atlas = vec![0; w * h];
        {
            let mut grid = backing::GRID.lock();
            assert!(grid.fit(area, [0; 3]));
            grid.bind_cells(6, area);
            for (row, pixels) in grid.pixels.chunks_exact_mut(w * GLYPH_H).enumerate() {
                pixels.fill(row as u32 + 1);
            }
            grid.present_input(&mut surface, w, area, 0, rows - 1);
        }
        backing::copy_cells(&mut atlas, w, [0, 0], w, h, true, |_| {}).unwrap();
        backing::cells_submitted(true);
        {
            let mut grid = backing::GRID.lock();
            grid.first_row = 1;
            grid.surface_stale = true;
            grid.pixels[..GLYPH_W].fill(0xff778899);
            grid.dirty.add(backing::CellBox {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            });
        }
        let (_, _, origin) = backing::retained_cells().unwrap();
        let mut copied = 0;
        backing::copy_cells(&mut atlas, w, [0, 0], w, h, false, |r| copied += r.w * r.h).unwrap();
        assert_eq!(copied, GLYPH_W * GLYPH_H);
        assert_eq!(origin, GLYPH_H);
        backing::cells_submitted(false);
        assert_eq!(backing::stale_cells_target(), Some(6));
        assert!(backing::restore_cells_surface(6, &mut surface, w));
        for y in 0..h {
            let sy = (origin + y) % h;
            assert_eq!(surface[y * w..(y + 1) * w], atlas[sy * w..(sy + 1) * w]);
        }
        assert_eq!(backing::stale_cells_target(), None);
    }
}

#[test]
fn arranged_damage_is_drawn_but_is_no_content_damage() {
    let mut d: damage_set::Damage<4> = damage_set::Damage::new();
    let moved = ClipRect {
        x: 100,
        y: 100,
        w: 300,
        h: 200,
    };
    let typed = ClipRect {
        x: 120,
        y: 140,
        w: 40,
        h: 16,
    };
    d.add_arranged(moved);
    assert_eq!((d.n, d.content_n), (1, 0));
    d.add(typed);
    // Both are drawn and presented; only the typed text is content.
    assert!(covers(d.rects[0], moved) && covers(d.rects[0], typed));
    assert_eq!(d.n, 1);
    assert_eq!(&d.content[..d.content_n], &[typed]);
    d.clear();
    assert_eq!((d.n, d.content_n), (0, 0));
    assert!(d.is_empty());
}

#[test]
fn client_move_only_spares_the_desktop_if_both_frames_keep_the_client_in_the_scene() {
    let mut d = damage_set::Damage::<4>::new();
    let moved = ClipRect {
        x: 500,
        y: 300,
        w: 2000,
        h: 1456,
    };
    let cursor = ClipRect {
        x: 780,
        y: 620,
        w: 32,
        h: 32,
    };
    let typed = ClipRect {
        x: 932,
        y: 680,
        w: 64,
        h: 20,
    };
    d.add_client_move(moved);
    assert_eq!(d.for_desktop(true), &[moved]);
    d.add_arranged(cursor);
    d.add(typed);
    assert_eq!(d.for_desktop(true), &[cursor, typed]);
    assert_eq!(d.for_desktop(false), &[moved]);
    assert_eq!(&d.content[..d.content_n], &[typed]);
    d.clear();
    assert!(d.for_desktop(true).is_empty());
    d.add_arranged(moved);
    d.add(typed);
    assert_eq!(d.for_desktop(true), &[moved]);
}

#[test]
fn a_piece_is_drawn_again_where_it_goes_from_the_framebuffer_into_the_scene_or_back() {
    let dock = ClipRect {
        x: 24,
        y: 380,
        w: 144,
        h: 760,
    };
    let card = ClipRect {
        x: 1810,
        y: 80,
        w: 730,
        h: 280,
    };
    let at = [Some(dock), None, Some(card)];
    let again =
        |places: [Option<ClipRect>; 3]| -> Vec<ClipRect> { places.into_iter().flatten().collect() };
    let mut held: damage_set::Holders<3> = damage_set::Holders::new();
    // A page arrives: the scene shows nothing and both are drawn into the
    // framebuffer, frame after frame, with nothing to draw again for it.
    for _ in 0..3 {
        assert_eq!(again(held.hand_over(0, &at)), []);
        held.drew(0, Some(dock));
        held.drew(1, None);
        held.drew(2, Some(card));
    }
    // It has arrived and the scene shows both: what they lay on is drawn
    // again without them, once. The terminal's text shows the framebuffer,
    // and a notice had twice its shadow there until the text was drawn again.
    assert_eq!(again(held.hand_over(0b101, &at)), [dock, card]);
    for slot in 0..3 {
        held.drew(slot, None);
    }
    assert_eq!(again(held.hand_over(0b101, &at)), []);
    // The scene has no room for the card: the framebuffer has to show it,
    // where nothing else changed.
    assert_eq!(again(held.hand_over(0b001, &at)), [card]);
    held.drew(2, Some(card));
    assert_eq!(again(held.hand_over(0b001, &at)), []);
    // Taken away while the framebuffer held it: its going damaged its place,
    // and a card that comes later finds nothing of it.
    let gone = [Some(dock), None, None];
    assert_eq!(again(held.hand_over(0b001, &gone)), []);
    held.drew(2, None);
    assert_eq!(again(held.hand_over(0b101, &at)), []);
}

#[test]
fn every_terminal_global_is_kept_per_session_or_listed_as_shared() {
    // A global the session switch does not exchange would leak from one
    // terminal into another (`ui/terminal/session.rs`).
    let session = include_str!("../src/ui/terminal/session.rs");
    let shared = session
        .split_once("pub(super) const SHARED: &[&str] = &[")
        .unwrap()
        .1
        .split_once("];")
        .unwrap()
        .0;
    let exchanged = session.split_once("fn exchange(&mut self) {").unwrap().1;
    let view = session.split_once("view! {").unwrap().1;
    let files = [
        ("ansi.rs", include_str!("../src/ui/terminal/ansi.rs")),
        ("backing.rs", include_str!("../src/ui/terminal/backing.rs")),
        ("blink.rs", include_str!("../src/ui/terminal/blink.rs")),
        ("caret.rs", include_str!("../src/ui/terminal/caret.rs")),
        (
            "cell_bounds.rs",
            include_str!("../src/ui/terminal/cell_bounds.rs"),
        ),
        ("input.rs", include_str!("../src/ui/terminal/input.rs")),
        ("keys.rs", include_str!("../src/ui/terminal/keys.rs")),
        ("layout.rs", include_str!("../src/ui/terminal/layout.rs")),
        ("lines.rs", include_str!("../src/ui/terminal/lines.rs")),
        ("marks.rs", include_str!("../src/ui/terminal/marks.rs")),
        ("mod.rs", include_str!("../src/ui/terminal/mod.rs")),
        (
            "pixel_cell.rs",
            include_str!("../src/ui/terminal/pixel_cell.rs"),
        ),
        ("prompt.rs", include_str!("../src/ui/terminal/prompt.rs")),
        ("sample.rs", include_str!("../src/ui/terminal/sample.rs")),
        ("screen.rs", include_str!("../src/ui/terminal/screen.rs")),
        (
            "screen_surface.rs",
            include_str!("../src/ui/terminal/screen_surface.rs"),
        ),
        (
            "selection.rs",
            include_str!("../src/ui/terminal/selection.rs"),
        ),
        ("session.rs", session),
        ("unicode.rs", include_str!("../src/ui/terminal/unicode.rs")),
        ("vt.rs", include_str!("../src/ui/terminal/vt.rs")),
    ];
    let mut seen = 0;
    for (file, source) in files {
        for line in source.lines() {
            let declaration = ["pub(super) ", "pub(crate) ", "pub "]
                .iter()
                .fold(line, |line, vis| line.strip_prefix(vis).unwrap_or(line));
            let Some(rest) = declaration.strip_prefix("static ") else {
                continue;
            };
            let rest = rest.strip_prefix("mut ").unwrap_or(rest);
            let name: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if name.starts_with("TEST_") {
                continue;
            }
            seen += 1;
            let quoted = format!("\"{name}\"");
            let in_view = view.contains(&format!("=> {name},"));
            let swapped = exchanged.contains(&format!("::{name}."));
            assert!(
                shared.contains(&quoted) || in_view || swapped,
                "{file}: the global {name} is neither exchanged per session nor listed as shared"
            );
        }
    }
    assert!(seen > 40, "only {seen} globals found");
}

#[path = "../src/ui/terminal/blend.rs"]
mod live_blend;
#[test]
fn all_byte_channels_match_the_independent_wide_reference() {
    for a in 0..=255u32 {
        for b in 0..=255u32 {
            for f in 0..=255u32 {
                let expected = ((b * (255 - a) + f * a + 127) / 255) as u8;
                let bg = [b as u8; 3];
                let fg = [f as u8; 3];
                let pixel = u32::from_be_bytes([255, expected, expected, expected]);
                assert_eq!(live_blend::blend::<0>(bg, fg, a as u8), pixel);
                assert_eq!(live_blend::blend::<1>(bg, fg, a as u8), pixel);
                assert_eq!(live_blend::blend::<2>(bg, fg, a as u8), pixel);
                assert_eq!(live_blend::blend::<3>(bg, fg, a as u8), pixel);
                assert_eq!(live_blend::blend::<4>(bg, fg, a as u8), pixel);
            }
        }
    }
}

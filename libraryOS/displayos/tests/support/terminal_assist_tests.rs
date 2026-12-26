//! Host tests of what the terminal draws for the shell's help while a line
//! is typed, by pixels: where the list of words stands, its rows, edges,
//! chosen row and scroll dots, how it opens over what it covers, and the
//! frames of a block's mark. Included by
//! `terminal_damage_regression_tests`.

use crate::assist_paint::{self, MenuFrame, MenuLook, MenuPlace, MenuRow, about_col, menu_place};
use crate::marks::{self, Ended, MarkColors, MarkForm};

const GW: usize = 8;
const GH: usize = 16;

fn px(rgb: [u8; 3]) -> u32 {
    u32::from_be_bytes([255, rgb[0], rgb[1], rgb[2]])
}

const LOOK: MenuLook = MenuLook {
    ground: [20, 20, 28],
    edge: [40, 40, 52],
    accent: [242, 166, 90],
    word: [180, 180, 190],
    chosen: [240, 238, 232],
    about: [120, 118, 130],
    dots: [90, 88, 100],
};

/// What a glyph call drew: its cell, its width, its ink and character.
type Drawn = Vec<(usize, usize, usize, [u8; 3], char)>;

fn paint(cols: usize, frame: &MenuFrame<'_>) -> (Vec<u32>, Drawn) {
    let stride = cols * GW;
    let mut buf = vec![0u32; stride * GH * frame.rows.len()];
    let mut drawn = Vec::new();
    assist_paint::paint_menu(
        &mut buf,
        stride,
        cols,
        (GW, GH),
        frame,
        &LOOK,
        |ch| if ch as u32 >= 0x3000 { 2 } else { 1 },
        |_, col, row, cells, fg, _, ch| drawn.push((col, row, cells, fg, ch)),
    );
    (buf, drawn)
}

fn rows() -> Vec<MenuRow<'static>> {
    vec![
        MenuRow {
            word: "note",
            about: "ディスクに残す文",
        },
        MenuRow {
            word: "notify",
            about: "下のバーに通知を出す",
        },
    ]
}

fn frame<'a>(rows: &'a [MenuRow<'a>], chosen: usize) -> MenuFrame<'a> {
    MenuFrame {
        rows,
        chosen,
        wash_at: chosen as f32,
        word_cols: 6,
        first: 0,
        total: rows.len(),
    }
}

#[test]
fn the_list_stands_above_the_line_and_below_it_near_the_top() {
    // Room above: right on top of the line.
    assert_eq!(
        menu_place(20, 1, 24, 6),
        Some(MenuPlace {
            top: 14,
            rows: 6,
            below: false
        })
    );
    // The line at the top: below it, past all its rows.
    assert_eq!(
        menu_place(0, 2, 24, 6),
        Some(MenuPlace {
            top: 2,
            rows: 6,
            below: true
        })
    );
    // Room for neither: the side with more rows, as many as fit.
    assert_eq!(
        menu_place(3, 1, 8, 6),
        Some(MenuPlace {
            top: 4,
            rows: 4,
            below: true
        })
    );
    assert_eq!(
        menu_place(5, 1, 8, 6),
        Some(MenuPlace {
            top: 0,
            rows: 5,
            below: false
        })
    );
    // A grid of the line alone has no room.
    assert_eq!(menu_place(0, 1, 1, 2), None);
}

#[test]
fn what_a_word_does_is_cut_with_an_ellipsis_on_a_narrow_terminal() {
    let rows = rows();
    let cols = 22;
    let (_, drawn) = paint(cols, &frame(&rows, 0));
    let at = about_col(cols, 6).unwrap();
    let row1: Vec<&(usize, usize, usize, [u8; 3], char)> =
        drawn.iter().filter(|d| d.1 == 1 && d.0 >= at).collect();
    let last = row1.last().unwrap();
    assert_eq!(last.4, '…');
    assert!(last.0 + last.2 <= cols - 2);
    // Too narrow for it: the words alone.
    assert_eq!(about_col(12, 6), None);
    let (_, drawn) = paint(12, &frame(&rows, 0));
    assert!(drawn.iter().all(|d| d.0 < 12 - 2 && d.4.is_ascii()));
}

#[test]
fn opening_shows_the_list_from_the_line_and_mixes_it_over_what_it_covers() {
    let (stride, height) = (4, 8);
    let under = vec![px([0, 0, 0]); stride * height];
    let over = vec![px([160, 160, 160]); stride * height];
    let mut out = vec![0; stride * height];
    // Half of it, above the line: its lower rows, half strong.
    assist_paint::reveal(&under, &over, &mut out, stride, stride, height, 4, 8, true);
    assert_eq!(out[0], under[0]);
    assert_eq!(out[3 * stride], under[0]);
    assert_eq!(out[4 * stride], px([80, 80, 80]));
    assert_eq!(out[7 * stride + 3], px([80, 80, 80]));
    // Below the line it opens from its top.
    assist_paint::reveal(
        &under, &over, &mut out, stride, stride, height, 2, 16, false,
    );
    assert_eq!(out[0], over[0]);
    assert_eq!(out[stride], over[0]);
    assert_eq!(out[2 * stride], under[0]);
    // Closed: what it covered, whole.
    assist_paint::reveal(&under, &over, &mut out, stride, stride, height, 0, 16, true);
    assert_eq!(out, under);
}

const COLORS: MarkColors = MarkColors {
    run: [242, 166, 90],
    ring: [90, 88, 100],
    ok: [94, 211, 166],
    bad: [240, 123, 110],
    soft: [128, 124, 140],
};

#[test]
fn a_mark_never_draws_outside_its_clip() {
    let stride = 24;
    let mut buf = vec![px([0, 0, 0]); stride * 24];
    marks::paint_mark(
        &mut buf,
        stride,
        (8, 0, 16, 24),
        (12, 12),
        4,
        marks::landing(Ended::Ok, 0.0),
        &COLORS,
    );
    for y in 0..24 {
        for x in (0..8).chain(16..24) {
            assert_eq!(buf[y * stride + x], px([0, 0, 0]));
        }
    }
}

/// The pixels a mark at rest changes, as their extent and their number.
fn mark_extent(radius: i32, form: MarkForm) -> (i32, i32, usize) {
    let stride = 64;
    let mut buf = vec![px([0, 0, 0]); stride * 64];
    marks::paint_mark(
        &mut buf,
        stride,
        (0, 0, 64, 64),
        (32, 32),
        radius,
        form,
        &COLORS,
    );
    let drawn: Vec<(i32, i32)> = (0..64 * 64)
        .filter(|at| buf[*at] != px([0, 0, 0]))
        .map(|at| ((at % stride) as i32, (at / stride) as i32))
        .collect();
    let span = |of: fn(&(i32, i32)) -> i32| {
        drawn.iter().map(of).max().unwrap() - drawn.iter().map(of).min().unwrap() + 1
    };
    (span(|at| at.0), span(|at| at.1), drawn.len())
}

/// A mark stands in the same proportion to the text on every display: at
/// 1.5 and 2 times the scale it is that much larger.
#[test]
fn a_mark_grows_with_the_scale_of_the_display() {
    let ended = [Ended::Ok, Ended::Bad, Ended::Unknown].map(MarkForm::at_rest);
    for form in ended.into_iter().chain([MarkForm::Spin(3)]) {
        let one = mark_extent(4, form);
        let two = mark_extent(8, form);
        let half = mark_extent(6, form);
        assert_eq!((two.0, two.1), (2 * one.0, 2 * one.1), "{form:?}");
        assert!(one.0 < half.0 && half.0 < two.0, "{form:?}");
        assert!(
            (3 * one.2..=4 * one.2 + 4).contains(&two.2),
            "{form:?}: {} and {} pixels",
            one.2,
            two.2
        );
    }
}

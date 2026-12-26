//! Host tests for the terminal's logical lines: wrapping again at a new
//! column count, wide characters, the edit line and its caret, memory
//! bounds, and the grid keeping its rows on a change of row count only.

use crate::layout::TerminalPaintArea;
use crate::lines::{
    Cell, EditPlace, Lines, MAX_CELLS, MAX_LINES, Role, Shape, Tone, Visit, hit, place_edit,
};
use crate::{GLYPH_H, GLYPH_W, backing};

/// Wide in these fixtures: kana and kanji.
fn wide(ch: char) -> bool {
    ch as u32 >= 0x3000
}

/// Lines drawn in a grid `cols` wide, as `fit_grid` leaves them.
fn at(cols: usize) -> Lines {
    let mut lines = Lines::new();
    lines.cols = cols;
    lines
}

/// Feeds output the way the drain path does.
fn write(lines: &mut Lines, text: &str) {
    for ch in text.chars() {
        match ch {
            '\n' => lines.newline(),
            '\r' => lines.carriage_return(),
            '\u{8}' => lines.backspace(),
            ch => lines.put(Cell::new(ch, wide(ch), Role::Ink)),
        }
    }
}

fn cells(text: &str, role: Role) -> impl Iterator<Item = Cell> + '_ {
    text.chars().map(move |ch| Cell::new(ch, wide(ch), role))
}

/// Every row the lines take at `cols`, as text without trailing blanks.
/// Also checks that rows come once and in order and that no cell crosses
/// the right edge.
fn screen(lines: &Lines, cols: usize) -> Vec<String> {
    let mut rows: Vec<Vec<char>> = Vec::new();
    lines.visit(cols, 0, lines.shape(cols).rows, |seen| match seen {
        Visit::Row(row) => {
            assert_eq!(row, rows.len());
            rows.push(vec![' '; cols]);
        }
        Visit::Cell(col, cell) => {
            assert!(
                col + cell.width() <= cols,
                "{cell:?} at column {col} crosses the edge of {cols}"
            );
            let row = rows.last_mut().unwrap();
            row[col] = cell.ch;
            if cell.wide() {
                row[col + 1] = '\0';
            }
        }
        // No command was entered here: no block rows.
        Visit::Head(_)
        | Visit::Fold(_)
        | Visit::Tint(_)
        | Visit::Gutter(_)
        | Visit::Note(_)
        | Visit::Changed(_)
        | Visit::Dot(_) => {
            unreachable!("no blocks in these lines")
        }
    });
    rows.into_iter()
        .map(|row| {
            let text: String = row.into_iter().filter(|ch| *ch != '\0').collect();
            text.trim_end().to_string()
        })
        .collect()
}

#[test]
fn narrow_then_wide_then_narrow_keeps_every_line_and_its_wrapping() {
    let mut lines = at(20);
    write(
        &mut lines,
        "usage: help, import pe <path> [args...], namespace [pid]\nshow counters now\n",
    );
    let narrow = screen(&lines, 20);
    assert_eq!(
        narrow,
        [
            "usage: help, import",
            "pe <path> [args...],",
            " namespace [pid]",
            "show counters now",
            "",
        ]
    );
    // Wider: each line is whole again, no word cut where the old edge was.
    lines.cols = 80;
    assert_eq!(
        screen(&lines, 80),
        [
            "usage: help, import pe <path> [args...], namespace [pid]",
            "show counters now",
            "",
        ]
    );
    assert_eq!(lines.shape(80).cursor, (2, 0));
    // And back: the same rows as first drawn.
    lines.cols = 20;
    assert_eq!(screen(&lines, 20), narrow);
    // Output after a change of width goes on from the cursor.
    lines.cols = 80;
    write(&mut lines, "counters: 3\n");
    assert_eq!(screen(&lines, 20)[4], "counters: 3");
    assert_eq!(screen(&lines, 80)[2], "counters: 3");
}

#[test]
fn wide_characters_move_whole_to_the_next_row() {
    let mut lines = at(7);
    write(&mut lines, "ab日本語のテキスト\n");
    assert_eq!(screen(&lines, 7), ["ab日本", "語のテ", "キスト", ""]);
    for cols in 2..=16 {
        // `screen` checks no wide cell crosses the edge.
        let text: String = screen(&lines, cols).concat();
        assert_eq!(text, "ab日本語のテキスト", "{cols} columns");
    }
}

#[test]
fn a_filled_row_then_a_newline_leaves_the_empty_row_the_grid_drew() {
    // The output path moves to the next row as soon as one is full, and a
    // newline then moves once more.
    let mut lines = at(5);
    write(&mut lines, "abcde\nf\n");
    assert_eq!(screen(&lines, 5), ["abcde", "", "f", ""]);
    assert_eq!(screen(&lines, 6), ["abcde", "f", ""]);
}

#[test]
fn carriage_return_and_backspace_stay_on_the_cursor_row() {
    let mut lines = at(10);
    write(&mut lines, "0123456789abc\rXY\n");
    assert_eq!(screen(&lines, 10), ["0123456789", "XYc", ""]);
    let mut lines = at(5);
    write(&mut lines, "abcdefg\u{8}\u{8}\u{8}XY");
    assert_eq!(screen(&lines, 5), ["abcde", "XY"]);
}

/// Output, then a prompt with typed text whose caret sits after "echo 日",
/// before cell 15.
fn edited() -> Lines {
    let mut lines = at(20);
    write(&mut lines, "first line of output that wraps\n");
    lines.begin_edit();
    lines.set_edit(
        cells("kagi-sh> ", Role::Prompt(Tone::Plain)).chain(cells("echo 日本", Role::Ink)),
        15,
    );
    lines
}

#[test]
fn the_edit_line_comes_back_on_its_row_with_the_caret_where_it_was() {
    let mut lines = edited();
    let shape = |lines: &Lines, cols| lines.shape(cols);
    assert_eq!(
        shape(&lines, 20),
        Shape {
            rows: 3,
            cursor: (2, 18),
            open_row: 2,
            caret: Some((2, 16)),
        }
    );
    assert_eq!(screen(&lines, 20)[2], "kagi-sh> echo 日本");
    // Wider: the output above takes one row, the edit row moves up.
    assert_eq!(
        shape(&lines, 40),
        Shape {
            rows: 2,
            cursor: (1, 18),
            open_row: 1,
            caret: Some((1, 16)),
        }
    );
    // Narrower: the edit line wraps like output, the caret before 本 on
    // the second of its rows.
    assert_eq!(
        shape(&lines, 10),
        Shape {
            rows: 6,
            cursor: (5, 8),
            open_row: 4,
            caret: Some((5, 6)),
        }
    );
    assert_eq!(screen(&lines, 10)[4..], ["kagi-sh> e", "cho 日本"]);
    // The prompt keeps its role, so it is drawn in the prompt's color.
    let mut roles = Vec::new();
    lines.visit(20, 2, 3, |seen| {
        if let Visit::Cell(_, cell) = seen {
            roles.push(cell.role);
        }
    });
    assert_eq!(roles[..9], [Role::Prompt(Tone::Plain); 9]);
    assert_eq!(roles[9..], [Role::Ink; 7]);
    // Entered: the line is output from now on and wraps like it.
    lines.commit_edit();
    lines.newline();
    assert_eq!(screen(&lines, 10)[4..], ["kagi-sh> e", "cho 日本", ""]);
    assert_eq!(lines.shape(10).caret, None);
}

#[test]
fn an_edit_line_started_below_wrapped_output_keeps_that_output() {
    for text in ["abcdefg", "abcde"] {
        let mut lines = at(5);
        write(&mut lines, text);
        lines.begin_edit();
        lines.set_edit(cells("> ", Role::Prompt(Tone::Plain)), 2);
        // The grid drew the prompt on the cursor's row, below "abcde".
        assert_eq!(lines.shape(5).open_row, 1, "{text}");
        assert_eq!(screen(&lines, 5), ["abcde", ">"], "{text}");
        assert_eq!(screen(&lines, 10), ["abcde", ">"], "{text}");
    }
}

#[test]
fn kept_lines_and_cells_stay_bounded_and_the_oldest_go_first() {
    let mut lines = at(80);
    let written = MAX_LINES + 1000;
    for i in 0..written {
        write(&mut lines, &format!("line {i}\n"));
    }
    // A line each, so a row each: the history above the grid is told how
    // many are gone, once.
    assert_eq!(lines.take_dropped_rows(), 1000);
    assert_eq!(lines.take_dropped_rows(), 0);
    assert_eq!(lines.lines(), MAX_LINES);
    let rows = screen(&lines, 80);
    assert_eq!(rows[0], "line 1000");
    assert_eq!(rows[rows.len() - 2], format!("line {}", written - 1));
    // One endless line is ended in pieces and old lines give way.
    for _ in 0..MAX_CELLS * 2 {
        lines.put(Cell::new('x', false, Role::Ink));
    }
    assert!(lines.cells() <= MAX_CELLS, "{}", lines.cells());
    assert!(lines.lines() <= MAX_LINES);
    lines.clear();
    assert_eq!((lines.lines(), lines.cells()), (0, 0));
    assert_eq!(lines.cols, 80);
}

#[test]
fn a_change_of_rows_only_keeps_the_rows_in_order_and_scrolls_the_top_away() {
    let _fixture = backing::TEST_BACKING.lock();
    backing::clear_history();
    let area = |rows| TerminalPaintArea {
        cols: 1,
        rows,
        x_pad_px: 0,
        row_offset_rows: 0,
    };
    let mut grid = backing::GRID.lock();
    assert!(grid.fit(area(3), [0; 3]));
    assert!(grid.fit(area(4), [0; 3]));
    // The rows are a ring: row 0 is stored third.
    grid.first_row = 2;
    let row_px = GLYPH_W * GLYPH_H;
    for row in 0..4 {
        let stored = (2 + row) % 4;
        grid.pixels[stored * row_px..][..row_px].fill(row as u32 + 1);
    }
    // Two rows, the last two in view: the first two go to the history.
    assert!(grid.fit_keeping(area(2), [0; 3], 2));
    assert_eq!(grid.size(), (GLYPH_W, 2 * GLYPH_H));
    assert_eq!(grid.first_row, 0);
    assert_eq!(grid.pixels[0], 3);
    assert_eq!(grid.pixels[row_px], 4);
    assert_eq!(backing::HISTORY.lock().kept(), 2);
    backing::HISTORY.lock().scroll(2);
    let mut view = vec![0; 2 * row_px];
    grid.present(&mut view, GLYPH_W, area(2), 0, 1);
    assert_eq!((view[0], view[row_px]), (1, 2));
    // Wrapping again starts the history over and keeps the view as far
    // back as the new history reaches.
    assert_eq!(backing::restart_history(), 2);
    assert_eq!(backing::HISTORY.lock().kept(), 0);
    backing::remember_row(&[5; GLYPH_W * GLYPH_H]);
    backing::set_history_back(2);
    assert_eq!(backing::HISTORY.lock().offset, 1);
    // Taller again: the rows stay on top in order, the rest is ground.
    backing::clear_history();
    assert!(grid.fit(area(3), [0; 3]));
    assert_eq!(
        (grid.pixels[0], grid.pixels[row_px], grid.pixels[2 * row_px]),
        (3, 4, 0xff000000)
    );
}

#[test]
fn the_history_holds_as_many_rows_as_its_bounds_allow() {
    // 128 rows at most, and 1 MiB of pixels; further up the rows are kept
    // as text.
    assert_eq!(backing::history_room(GLYPH_W), 128);
    let wide_row = 1024 * 1024 / (GLYPH_H * 4) / 32;
    assert_eq!(backing::history_room(wide_row), 32);
    assert_eq!(backing::history_room(0), 0);
}

/// A prompt and `typed` as an edit line's cells.
fn edit_cells(prompt: &str, typed: &str) -> Vec<Cell> {
    cells(prompt, Role::Prompt(Tone::Plain))
        .chain(cells(typed, Role::Ink))
        .collect()
}

#[test]
fn a_long_edit_line_wraps_onto_the_next_rows_with_the_caret_on_its_row() {
    let typed: String = (0..100)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let line = edit_cells("kagi-sh> ", &typed);
    // 109 columns at 40: rows of 40, 40 and 29.
    let end = place_edit(&line, 40, line.len());
    assert_eq!(
        end,
        EditPlace {
            rows: 3,
            end: (2, 29),
            caret: (2, 29),
        }
    );
    // The caret in the middle: before typed character 50, cell 59.
    assert_eq!(place_edit(&line, 40, 59).caret, (1, 19));
    // At the start of a row it stands at its first column, not past the
    // end of the row above.
    assert_eq!(place_edit(&line, 40, 40).caret, (1, 0));
    // A line that fills its last row puts the caret, and the output after
    // it, on a row of its own.
    let full = edit_cells("kagi-sh> ", &typed[..31]);
    assert_eq!(
        place_edit(&full, 40, full.len()),
        EditPlace {
            rows: 2,
            end: (1, 0),
            caret: (1, 0),
        }
    );
    // Backspace over the edge: one row again.
    let shorter = edit_cells("kagi-sh> ", &typed[..30]);
    assert_eq!(place_edit(&shorter, 40, shorter.len()).rows, 1);
}

#[test]
fn a_wide_character_that_does_not_fit_takes_the_caret_to_the_next_row() {
    // "> abcdefg" fills nine of ten columns; 日 goes to the next row.
    let line = edit_cells("> ", "abcdefg日本");
    assert_eq!(place_edit(&line, 10, 9).caret, (1, 0));
    assert_eq!(place_edit(&line, 10, line.len()).end, (1, 4));
    let mut lines = at(10);
    lines.set_edit(line.iter().copied(), 9);
    assert_eq!(screen(&lines, 10), ["> abcdefg", "日本"]);
}

#[test]
fn a_pointer_on_a_wrapped_edit_line_finds_the_boundary_under_it() {
    // "> " then "abcdefg日本" at 10 columns: row 0 "> abcdefg", row 1 "日本".
    let line = edit_cells("> ", "abcdefg日本");
    assert_eq!(hit(&line, 10, 0, 0), 0);
    assert_eq!(hit(&line, 10, 0, 4), 4);
    // Right of a row's last cell: after it.
    assert_eq!(hit(&line, 10, 0, 9), 9);
    // The left and right halves of a wide cell.
    assert_eq!(hit(&line, 10, 1, 0), 9);
    assert_eq!(hit(&line, 10, 1, 1), 10);
    assert_eq!(hit(&line, 10, 1, 2), 10);
    // Past the end and below the line: its end.
    assert_eq!(hit(&line, 10, 1, 7), 11);
    assert_eq!(hit(&line, 10, 3, 0), 11);
}

#[test]
fn a_long_edit_line_wraps_again_when_the_grid_changes_width() {
    let typed: String = (0..100)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let mut lines = at(40);
    write(&mut lines, "output\n");
    lines.begin_edit();
    let line = edit_cells("kagi-sh> ", &typed);
    lines.set_edit(line.iter().copied(), 59);
    for cols in [40, 25, 60, 120] {
        let shape = lines.shape(cols);
        let place = place_edit(&line, cols, 59);
        // The edit line starts below the output, takes its rows and keeps
        // the caret where the same layout puts it.
        assert_eq!(shape.open_row, 1, "{cols}");
        assert_eq!(shape.rows, 1 + place.rows, "{cols}");
        assert_eq!(shape.cursor, (1 + place.end.0, place.end.1), "{cols}");
        assert_eq!(
            shape.caret,
            Some((1 + place.caret.0, place.caret.1)),
            "{cols}"
        );
        let text: String = screen(&lines, cols)[1..].concat();
        assert_eq!(text, format!("kagi-sh> {typed}"), "{cols}");
    }
}

#[test]
fn the_view_goes_back_past_the_kept_pixels_to_the_rows_kept_as_text() {
    let _fixture = backing::TEST_BACKING.lock();
    backing::clear_history();
    let area = TerminalPaintArea {
        cols: 1,
        rows: 2,
        x_pad_px: 0,
        row_offset_rows: 0,
    };
    let mut grid = backing::Grid::EMPTY;
    assert!(grid.fit(area, [1, 2, 3]));
    let px = GLYPH_W * GLYPH_H;
    for row in 0..200u32 {
        backing::remember_row(&vec![row + 1; px]);
    }
    let mut history = backing::HISTORY.lock();
    assert_eq!((history.kept(), history.total()), (128, 200));
    history.scroll(128);
    assert!(!history.is_deep());
    assert!(history.take_view(2 * px).is_none());
    history.scroll(72);
    assert!(history.is_deep());
    history.scroll(1);
    assert_eq!(history.offset, 200);
    drop(history);
    // Nothing drawn from the text yet: the ground, never other rows.
    let mut shown = vec![0; 2 * px];
    assert!(grid.present(&mut shown, GLYPH_W, area, 0, 1));
    assert!(shown.iter().all(|p| *p == 0xff010203));
    // Drawn: the view shows it whole.
    let mut history = backing::HISTORY.lock();
    let mut view = history.take_view(2 * px).expect("room");
    view.resize(2 * px, 7);
    history.put_view(view);
    drop(history);
    grid.present(&mut shown, GLYPH_W, area, 0, 1);
    assert!(shown.iter().all(|p| *p == 7));
    // New output does not move what is being read.
    backing::remember_row(&vec![500; px]);
    let history = backing::HISTORY.lock();
    assert_eq!((history.offset, history.total()), (201, 201));
    drop(history);
    grid.present(&mut shown, GLYPH_W, area, 0, 1);
    assert!(shown.iter().all(|p| *p == 7));
    // Until the text it shows is given up: the view is moved to what is
    // left, and is to be drawn again.
    let mut history = backing::HISTORY.lock();
    assert!(history.forget_oldest(10));
    assert_eq!((history.offset, history.total()), (191, 191));
    assert!(!history.forget_oldest(0));
    // Back at the newest, its memory is given back.
    history.scroll(i32::MIN);
    assert!(!history.is_deep() && history.take_view(2 * px).is_none());
    drop(history);
    backing::clear_history();
}

#[test]
fn a_withdrawn_edit_line_leaves_its_place_to_the_output() {
    let mut lines = edited();
    assert!(lines.withdraw_edit());
    assert!(!lines.withdraw_edit());
    write(&mut lines, "started git (pid 4103)\n");
    lines.begin_edit();
    lines.set_edit(
        cells("kagi-sh> ", Role::Prompt(Tone::Plain)).chain(cells("echo 日本", Role::Ink)),
        15,
    );
    let rows = screen(&lines, 40);
    assert_eq!(
        rows,
        [
            "first line of output that wraps",
            "started git (pid 4103)",
            "kagi-sh> echo 日本",
        ]
    );
}

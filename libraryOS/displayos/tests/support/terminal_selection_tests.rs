//! Host tests for selecting the terminal's text on its logical lines: the
//! cell under a row and column, the row a place lies on, the copied text,
//! the selected cells a redraw paints, and line numbers that outlive the
//! lines they named.

use crate::lines::{Cell, Lines, MAX_LINES, Pos, Role, Visit};

fn wide(ch: char) -> bool {
    ch as u32 >= 0x3000
}

fn lines(cols: usize, text: &str) -> Lines {
    let mut lines = Lines::new();
    lines.cols = cols;
    for ch in text.chars() {
        match ch {
            '\n' => lines.newline(),
            ch => lines.put(Cell::new(ch, wide(ch), Role::Ink)),
        }
    }
    lines
}

fn pos(line: u64, index: usize) -> Pos {
    Pos { line, index }
}

#[test]
fn a_row_and_column_name_the_cell_drawn_there_also_on_a_wrapped_row() {
    // "abcdefgh" wraps at 5 columns: "abcde" / "fgh".
    let l = lines(5, "abcdefgh\nxy");
    assert_eq!(l.at(5, 0, 0), Some(pos(0, 0)));
    assert_eq!(l.at(5, 0, 4), Some(pos(0, 4)));
    assert_eq!(l.at(5, 1, 1), Some(pos(0, 6)));
    // Right of the last cell of the line's last row: the end of the line.
    assert_eq!(l.at(5, 1, 4), Some(pos(0, 8)));
    assert_eq!(l.at(5, 2, 1), Some(pos(1, 1)));
    // Past the lines.
    assert_eq!(l.at(5, 9, 0), None);
}

#[test]
fn a_wide_cell_is_one_cell_whichever_half_is_hit() {
    let l = lines(10, "aかb");
    assert_eq!(l.at(10, 0, 1), Some(pos(0, 1)));
    assert_eq!(l.at(10, 0, 2), Some(pos(0, 1)));
    assert_eq!(l.at(10, 0, 3), Some(pos(0, 2)));
}

#[test]
fn the_row_of_a_place_follows_the_width_the_lines_are_wrapped_at() {
    let l = lines(5, "abcdefgh\nxy");
    assert_eq!(l.row_of(5, pos(0, 6)), Some(1));
    assert_eq!(l.row_of(5, pos(1, 0)), Some(2));
    assert_eq!(l.row_of(10, pos(1, 0)), Some(1));
    assert_eq!(l.row_of(5, pos(7, 0)), None);
}

#[test]
fn copied_text_joins_a_wrapped_line_and_ends_each_line_with_a_newline() {
    let l = lines(5, "abcdefgh  \nxy\nlast");
    // From the middle of the wrapped first line to the middle of the third,
    // in either order; trailing blanks are dropped.
    assert_eq!(l.text(pos(0, 2), pos(2, 1)), "cdefgh\nxy\nla");
    assert_eq!(l.text(pos(2, 1), pos(0, 2)), "cdefgh\nxy\nla");
    // One cell.
    assert_eq!(l.text(pos(1, 1), pos(1, 1)), "y");
}

#[test]
fn a_redraw_paints_the_selected_cells_as_selected_and_only_those() {
    let l = lines(5, "abcdefgh\nxy");
    let mut seen = Vec::new();
    l.visit_marked(5, 0, 3, Some((pos(1, 0), pos(0, 6))), |v| {
        if let Visit::Cell(col, cell) = v {
            seen.push((col, cell.ch, cell.role == Role::Selected));
        }
    });
    let selected: String = seen.iter().filter(|c| c.2).map(|c| c.1).collect();
    assert_eq!(selected, "ghx");
    assert!(seen.iter().any(|c| c.1 == 'f' && !c.2));
    // Without a mark nothing is selected.
    let mut any = false;
    l.visit(5, 0, 3, |v| {
        if let Visit::Cell(_, cell) = v {
            any |= cell.role == Role::Selected;
        }
    });
    assert!(!any);
}

#[test]
fn line_numbers_are_not_given_again_after_old_lines_go_or_a_clear() {
    let mut l = lines(20, "");
    for n in 0..MAX_LINES + 44 {
        for ch in alloc_text(n).chars() {
            l.put(Cell::new(ch, false, Role::Ink));
        }
        l.newline();
    }
    // Only the newest lines are kept; the first kept is not numbered 0.
    let first = l.at(20, 0, 0).expect("oldest kept line").line;
    assert!(first > 0);
    assert_eq!(
        l.text(pos(0, 0), pos(0, 3)),
        "",
        "a dropped line copies nothing"
    );
    let open = l.open_line();
    l.clear();
    assert!(l.open_line() > open);
    assert_eq!(l.text(pos(first, 0), pos(first, 3)), "");
}

fn alloc_text(n: usize) -> String {
    format!("line {n}")
}

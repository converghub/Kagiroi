//! Words and whole lines a double or triple click takes
//! (`lines::word_around`, `Lines::word`, `Lines::whole_line`).

use crate::lines::{Cell, Lines, Pos, Role, word_around};

fn cells(text: &str) -> Vec<Cell> {
    text.chars()
        .map(|ch| Cell::new(ch, false, Role::Ink))
        .collect()
}

fn word(text: &str, index: usize) -> Option<&str> {
    let cells = cells(text);
    let (first, last) = word_around(&cells, index)?;
    let start = text.char_indices().nth(first).unwrap().0;
    let end = text
        .char_indices()
        .nth(last + 1)
        .map_or(text.len(), |(at, _)| at);
    Some(&text[start..end])
}

#[test]
fn a_word_runs_through_letters_digits_and_the_marks_of_paths() {
    let line = "ls -la /usr/local/bin_2 user@host:~/x.txt, done";
    assert_eq!(word(line, 0), Some("ls"));
    assert_eq!(word(line, 4), Some("-la"));
    assert_eq!(word(line, 10), Some("/usr/local/bin_2"));
    assert_eq!(word(line, 30), Some("user@host:~/x.txt"));
    // A mark of its own is a word of one cell; blanks are a run.
    assert_eq!(word(line, 41), Some(","));
    assert_eq!(word("a   b", 2), Some("   "));
    // At either end of the line, and past it.
    assert_eq!(word(line, line.len() - 1), Some("done"));
    assert_eq!(word(line, line.len()), None);
    assert_eq!(word("", 0), None);
}

#[test]
fn letters_of_any_script_are_one_word() {
    assert_eq!(word("端末の文字 です", 1), Some("端末の文字"));
}

#[test]
fn the_lines_give_a_word_and_a_whole_line_as_places() {
    let mut lines = Lines::new();
    lines.cols = 80;
    for ch in "first line".chars() {
        lines.put(Cell::new(ch, false, Role::Ink));
    }
    lines.newline();
    for ch in "second".chars() {
        lines.put(Cell::new(ch, false, Role::Ink));
    }
    lines.newline();
    let first = lines.open_line() - 2;
    let at = |index| Pos { line: first, index };
    assert_eq!(lines.word(at(7)), Some((at(6), at(9))));
    assert_eq!(lines.whole_line(at(3)), Some((at(0), at(9))));
    assert_eq!(lines.text(at(6), at(9)), "line");
    // The open line is empty: no line to take.
    let open = Pos {
        line: lines.open_line(),
        index: 0,
    };
    assert_eq!(lines.whole_line(open), None);
    assert_eq!(lines.word(open), None);
}

#[test]
fn the_edit_line_gives_the_word_around_the_caret_as_a_range() {
    use crate::lines::chars_word;
    let line: Vec<char> = "git commit -m fix".chars().collect();
    assert_eq!(chars_word(&line, 0), (0, 3));
    assert_eq!(chars_word(&line, 6), (4, 10));
    assert_eq!(chars_word(&line, 3), (3, 4));
    // At the end, the word before it.
    assert_eq!(chars_word(&line, line.len()), (14, 17));
    assert_eq!(chars_word(&line, 99), (14, 17));
    assert_eq!(chars_word(&[], 0), (0, 0));
}

#[test]
fn a_drag_on_the_edit_line_goes_on_by_the_unit_its_click_took() {
    use crate::lines::edit_reach;
    let line: Vec<char> = "git commit -m fix".chars().collect();
    // A single click: from the press to the pointer.
    assert_eq!(edit_reach(&line, 1, (4, 4), 8), (4, 8));
    assert_eq!(edit_reach(&line, 1, (4, 4), 99), (4, 17));
    // A double click on "commit": its word stays selected, and the drag
    // takes whole words on either side.
    assert_eq!(edit_reach(&line, 2, (4, 10), 6), (4, 10));
    assert_eq!(edit_reach(&line, 2, (4, 10), 15), (4, 17));
    assert_eq!(edit_reach(&line, 2, (4, 10), 1), (10, 0));
    // A triple click takes the line wherever the pointer goes.
    assert_eq!(edit_reach(&line, 3, (0, 17), 2), (0, 17));
}

//! Host tests for command blocks in the terminal's logical lines: the line
//! a command was entered on becomes a one-row head, a long output is folded
//! when its command ends, a long output that ended well closes when the
//! next command is entered, and the rows reported always add up to the
//! shape the grid is drawn at.

use crate::lines::{
    CLOSE_OVER, FOLD_HEAD, FOLD_OVER, FOLD_TAIL, HEAD_COLS, HeadView, Lines, MAX_LINES, Outcome,
    Pos, Role, Visit, fold_words, head_facts, lines_words, took_words,
};
use crate::lines::{Cell, GUTTER_COLS, GUTTER_TEXT_COLS, Gutter, Note, NoteMark, Tint, Tone};
use crate::lines::{found_step, found_tally, head_acts, pinned_strength};
use crate::marks;
use crate::prompt::{Prompt, PromptStyle};

/// The shell's prompt before any command, as the head rows leave it out.
const PROMPT: &str = "kagi-sh › ";
const COLS: usize = 40;

fn wide(ch: char) -> bool {
    ch as u32 >= 0x3000
}

fn cells(text: &str, role: Role) -> impl Iterator<Item = Cell> + '_ {
    text.chars().map(move |ch| Cell::new(ch, wide(ch), role))
}

fn write(lines: &mut Lines, text: &str) {
    for ch in text.chars() {
        match ch {
            '\n' => lines.newline(),
            ch => lines.put(Cell::new(ch, wide(ch), Role::Ink)),
        }
    }
}

/// The prompt comes back, as `print_prompt` draws it.
fn prompt(lines: &mut Lines) {
    lines.begin_edit();
    lines.set_edit(
        cells(PROMPT, Role::Prompt(Tone::Plain)),
        PROMPT.chars().count(),
    );
}

/// Enter on `command` typed at the prompt, the way the shell submits it:
/// the edit line is committed, the block begins, and the newline after the
/// line is written.
fn enter(lines: &mut Lines, command: &str, now: u64) {
    prompt(lines);
    let typed = PROMPT.chars().count() + command.chars().count();
    lines.set_edit(
        cells(PROMPT, Role::Prompt(Tone::Plain)).chain(cells(command, Role::Ink)),
        typed,
    );
    lines.commit_edit();
    lines.begin_block(now, cells(command, Role::Ink));
    write(lines, "\n");
}

/// `n` lines of output, numbered from 1.
fn output(lines: &mut Lines, n: usize) {
    for i in 1..=n {
        write(lines, &format!("line {i}\n"));
    }
}

fn fresh() -> Lines {
    let mut lines = Lines::new();
    lines.cols = COLS;
    lines
}

#[derive(Debug, PartialEq)]
enum Row {
    Head(HeadView, String),
    Fold(usize),
    Text(String),
    /// A note's first row: its mark, depth and facts, then its text as
    /// laid out.
    Note(NoteMark, u8, String, String),
}

/// Every row the lines take, checking that rows come once and in order and
/// that their count is the shape's.
fn rows(lines: &Lines) -> Vec<Row> {
    let total = lines.shape(COLS).rows;
    let mut out: Vec<Row> = Vec::new();
    lines.visit(COLS, 0, total, |seen| match seen {
        Visit::Row(row) => {
            assert_eq!(row, out.len(), "rows come once and in order");
            out.push(Row::Text(String::new()));
        }
        Visit::Head(view) => *out.last_mut().unwrap() = Row::Head(view, String::new()),
        Visit::Fold(n) => *out.last_mut().unwrap() = Row::Fold(n),
        Visit::Tint(_) | Visit::Gutter(_) | Visit::Changed(_) | Visit::Dot(_) => {}
        Visit::Note(note) => {
            *out.last_mut().unwrap() =
                Row::Note(note.mark, note.depth, note.facts.clone(), String::new())
        }
        Visit::Cell(col, cell) => match out.last_mut().unwrap() {
            Row::Head(_, text) => {
                assert!(col >= HEAD_COLS, "a head's command starts after the mark");
                assert!(col + cell.width() <= COLS, "a head is one row");
                text.push(cell.ch);
            }
            Row::Text(text) => {
                while text.chars().count() < col {
                    text.push(' ');
                }
                text.push(cell.ch);
            }
            Row::Fold(_) => panic!("a fold row has no cells"),
            Row::Note(_, _, _, text) => {
                while text.chars().count() < col {
                    text.push(' ');
                }
                text.push(cell.ch);
            }
        },
    });
    assert_eq!(out.len(), total);
    out
}

fn texts(rows: &[Row]) -> Vec<String> {
    rows.iter()
        .map(|row| match row {
            Row::Head(view, text) => format!("H[{:?}] {text}", view.outcome),
            Row::Fold(n) => format!("F[{n}]"),
            Row::Text(text) => text.trim_end().to_string(),
            Row::Note(mark, depth, facts, text) => {
                format!("N[{mark:?} {depth}] {} | {facts}", text.trim())
                    .trim_end()
                    .to_string()
            }
        })
        .collect()
}

#[test]
fn the_entered_line_becomes_a_one_row_head_and_the_prompt_ends_the_block() {
    let mut lines = fresh();
    enter(&mut lines, "ps", 1_000);
    output(&mut lines, 2);
    prompt(&mut lines);
    assert!(lines.end_block(None, 1_300));
    let shown = rows(&lines);
    let Row::Head(view, command) = &shown[0] else {
        panic!("first row is the head: {:?}", texts(&shown));
    };
    assert_eq!(command, "ps", "the prompt is left out of the head");
    assert_eq!(view.outcome, Outcome::Ended(None));
    assert_eq!(view.lines, 2);
    assert_eq!((view.started_ms, view.ended_ms), (1_000, 1_300));
    assert_eq!(
        texts(&shown)[1..],
        ["line 1", "line 2", "kagi-sh ›"].map(String::from)
    );
    assert!(lines.take_reshaped(), "the grid is to be drawn again");
    assert!(!lines.end_block(Some(0), 1_400), "a block ends once");
}

#[test]
fn a_long_command_line_still_takes_one_row() {
    let mut lines = fresh();
    let long = "echo ".to_string() + &"x".repeat(3 * COLS);
    enter(&mut lines, &long, 0);
    prompt(&mut lines);
    lines.end_block(Some(0), 10);
    let shown = rows(&lines);
    let Row::Head(_, command) = &shown[0] else {
        panic!("{:?}", texts(&shown));
    };
    assert_eq!(command.chars().count(), COLS - HEAD_COLS);
    assert_eq!(shown.len(), 2, "head and prompt");
}

#[test]
fn a_long_output_is_folded_when_its_command_ends() {
    let mut lines = fresh();
    let n = FOLD_OVER + 20;
    enter(&mut lines, "cargo test", 0);
    output(&mut lines, n);
    let running = rows(&lines);
    assert_eq!(running.len(), 1 + n + 1, "nothing is folded while it runs");
    prompt(&mut lines);
    lines.end_block(Some(101), 48_000);
    let shown = texts(&rows(&lines));
    let hidden = n - FOLD_HEAD - FOLD_TAIL;
    let mut expected = vec!["H[Ended(Some(101))] cargo test".to_string()];
    expected.extend((1..=FOLD_HEAD).map(|i| format!("line {i}")));
    expected.push(format!("F[{hidden}]"));
    expected.extend((n - FOLD_TAIL + 1..=n).map(|i| format!("line {i}")));
    expected.push("kagi-sh ›".into());
    assert_eq!(shown, expected);
}

#[test]
fn opening_a_fold_shows_every_line_again() {
    let mut lines = fresh();
    let n = FOLD_OVER + 5;
    enter(&mut lines, "make", 0);
    output(&mut lines, n);
    prompt(&mut lines);
    lines.end_block(Some(2), 10);
    let fold_line = (0..)
        .map(|i| lines.blocks().next().unwrap().head + 1 + i)
        .find(|number| lines.is_fold(*number))
        .unwrap();
    assert!(lines.unfold(fold_line));
    assert!(!lines.unfold(fold_line), "already open");
    assert_eq!(rows(&lines).len(), 1 + n + 1);
}

#[test]
fn a_long_output_that_ended_well_closes_when_the_next_command_is_entered() {
    let mut lines = fresh();
    enter(&mut lines, "cargo build", 0);
    output(&mut lines, CLOSE_OVER + 1);
    prompt(&mut lines);
    lines.end_block(Some(0), 134_000);
    assert!(
        !matches!(rows(&lines)[0], Row::Head(HeadView { closed: true, .. }, _)),
        "still open while it is the last thing shown"
    );
    enter(&mut lines, "git status --short", 135_000);
    write(&mut lines, " M dots.rs\n");
    prompt(&mut lines);
    lines.end_block(None, 135_100);
    let shown = texts(&rows(&lines));
    assert_eq!(
        shown,
        [
            "H[Ended(Some(0))] cargo build",
            "H[Ended(None)] git status --short",
            " M dots.rs",
            "kagi-sh ›",
        ]
        .map(String::from)
    );
}

#[test]
fn a_failed_or_short_output_stays_open_and_a_closed_block_opens_by_hand() {
    let mut lines = fresh();
    enter(&mut lines, "false-ish", 0);
    output(&mut lines, CLOSE_OVER + 1);
    prompt(&mut lines);
    lines.end_block(Some(1), 5);
    enter(&mut lines, "ls", 6);
    output(&mut lines, 2);
    prompt(&mut lines);
    lines.end_block(Some(0), 7);
    enter(&mut lines, "pwd", 8);
    prompt(&mut lines);
    lines.end_block(Some(0), 9);
    let heads: Vec<_> = lines
        .blocks()
        .map(|block| (block.head, block.closed))
        .collect();
    assert!(
        heads.iter().all(|(_, closed)| !closed),
        "failed and short blocks stay open: {heads:?}"
    );
    let ls = heads[1].0;
    assert!(lines.toggle_block(ls));
    let shown = texts(&rows(&lines));
    let at = shown.iter().position(|row| row.ends_with(" ls")).unwrap();
    assert!(shown[at + 1].starts_with("H["), "ls shows only its head");
    assert!(lines.toggle_block(ls));
    assert_eq!(texts(&rows(&lines))[at + 1], "line 1");
}

#[test]
fn a_running_block_cannot_be_closed() {
    let mut lines = fresh();
    enter(&mut lines, "run python3 slow.py", 0);
    output(&mut lines, 3);
    let head = lines.blocks().next().unwrap().head;
    assert!(!lines.toggle_block(head));
}

#[test]
fn a_click_on_a_head_row_lands_on_the_command_and_a_fold_on_its_first_line() {
    let mut lines = fresh();
    enter(&mut lines, "cargo test", 0);
    output(&mut lines, FOLD_OVER + 1);
    prompt(&mut lines);
    lines.end_block(Some(101), 1);
    let head = lines.blocks().next().unwrap().head;
    let prompt_cells = PROMPT.chars().count();
    assert_eq!(
        lines.at(COLS, 0, HEAD_COLS + 2),
        Some(Pos {
            line: head,
            index: prompt_cells + 2
        })
    );
    assert_eq!(
        lines.at(COLS, 0, 0).map(|pos| pos.index),
        Some(prompt_cells),
        "the mark lands before the command"
    );
    let fold_row = 1 + FOLD_HEAD;
    let pos = lines.at(COLS, fold_row, 7).unwrap();
    assert!(lines.is_fold(pos.line));
    assert_eq!(pos.index, 0);
    assert_eq!(lines.row_of(COLS, pos), Some(fold_row));
    // A hidden line lies where the next shown row starts.
    let hidden = Pos {
        line: pos.line + 1,
        index: 0,
    };
    assert_eq!(lines.row_of(COLS, hidden), Some(fold_row + 1));
}

#[test]
fn blocks_are_chosen_from_the_newest_back_and_forth() {
    let mut lines = fresh();
    for (i, command) in ["a", "b", "c"].iter().enumerate() {
        enter(&mut lines, command, i as u64);
        prompt(&mut lines);
        lines.end_block(Some(0), i as u64);
    }
    let heads: Vec<u64> = lines.blocks().map(|block| block.head).collect();
    assert_eq!(lines.pick(false), None, "Ctrl+Down with nothing chosen");
    assert_eq!(lines.pick(true), Some(heads[2]));
    assert_eq!(lines.pick(true), Some(heads[1]));
    assert_eq!(lines.pick(true), Some(heads[0]));
    assert_eq!(lines.pick(true), Some(heads[0]), "stays at the oldest");
    assert_eq!(lines.pick(false), Some(heads[1]));
    let shown = rows(&lines);
    assert!(
        shown
            .iter()
            .any(|row| matches!(row, Row::Head(HeadView { picked: true, .. }, c) if c == "b"))
    );
    assert_eq!(lines.pick(false), Some(heads[2]));
    assert_eq!(
        lines.pick(false),
        None,
        "past the newest: back to the prompt"
    );
    assert!(!lines.unpick());
}

#[test]
fn a_block_s_text_is_its_whole_output_hidden_lines_included() {
    let mut lines = fresh();
    enter(&mut lines, "seq", 0);
    output(&mut lines, FOLD_OVER + 2);
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    let head = lines.blocks().next().unwrap().head;
    let text = lines.block_text(head).unwrap();
    assert_eq!(text.lines().count(), FOLD_OVER + 2);
    assert!(text.starts_with("line 1\nline 2\n"));
    assert!(text.ends_with(&format!("line {}", FOLD_OVER + 2)));
}

#[test]
fn a_block_whose_head_was_given_up_shows_its_output_as_text() {
    let mut lines = fresh();
    enter(&mut lines, "flood", 0);
    output(&mut lines, FOLD_OVER + 2);
    prompt(&mut lines);
    lines.end_block(Some(1), 1);
    enter(&mut lines, "flood again", 2);
    // Enough to push out the first head and the first lines after it, not
    // the second head.
    output(&mut lines, MAX_LINES - 10);
    assert_eq!(
        lines.blocks().count(),
        1,
        "the first block went with its head"
    );
    let shown = texts(&rows(&lines));
    assert!(
        shown.iter().all(|row| !row.starts_with("F[")),
        "nothing is folded without its head"
    );
    let last_of_first = format!("line {}", FOLD_OVER + 2);
    let at = shown.iter().position(|row| *row == last_of_first).unwrap();
    assert!(
        shown[at + 1].starts_with("H[Running] flood again"),
        "the rest of the first block is plain text before the second head"
    );
}

#[test]
fn clearing_forgets_the_blocks() {
    let mut lines = fresh();
    enter(&mut lines, "ls", 0);
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    lines.clear();
    assert_eq!(lines.blocks().count(), 0);
    assert_eq!(lines.picked(), None);
}

#[test]
fn the_head_s_facts_say_how_long_how_much_and_any_bad_status() {
    let view = |outcome, ms: u64, lines| HeadView {
        outcome,
        started_ms: 1_000,
        ended_ms: 1_000 + ms,
        lines,
        closed: false,
        picked: false,
        hovered: false,
    };
    assert_eq!(
        head_facts(&view(Outcome::Ended(Some(0)), 134_000, 1_204)),
        ("2分14秒 · 1,204行".to_string(), None)
    );
    assert_eq!(
        head_facts(&view(Outcome::Ended(Some(101)), 48_000, 418)),
        ("48秒 · 418行".to_string(), Some("終了 101".to_string()))
    );
    assert_eq!(
        head_facts(&view(Outcome::Ended(None), 300, 0)),
        ("0.3秒".to_string(), None)
    );
    assert_eq!(
        head_facts(&view(Outcome::Ended(None), 40, 9)),
        ("9行".to_string(), None),
        "under a tenth of a second the time is left out"
    );
    assert_eq!(
        head_facts(&view(Outcome::Ended(Some(127)), 0, 1)),
        ("1行".to_string(), Some("終了 127".to_string()))
    );
    assert_eq!(head_facts(&view(Outcome::Ended(None), 0, 0)).0, "");
    assert_eq!(head_facts(&view(Outcome::Running, 0, 5)).0, "動いています");
    assert_eq!(took_words(3_725_000), "1時間02分");
    assert_eq!(lines_words(1_234_567), "1,234,567行");
    assert_eq!(lines_words(999), "999行");
    assert_eq!(fold_words(398), "398行をたたんでいます");
}

#[test]
fn a_command_run_without_being_typed_on_its_line_is_named_in_its_head() {
    let mut lines = fresh();
    // An autoscript submits a line the edit line never showed: only the
    // prompt was committed.
    prompt(&mut lines);
    lines.commit_edit();
    lines.begin_block(0, cells("route 0", Role::Ink));
    write(&mut lines, "\n");
    write(&mut lines, "route: Serial\n");
    prompt(&mut lines);
    lines.end_block(None, 1);
    let shown = texts(&rows(&lines));
    assert_eq!(shown[0], "H[Ended(None)] route 0");
    assert_eq!(shown[1], "route: Serial");
}

#[test]
fn a_typed_command_is_not_written_twice() {
    let mut lines = fresh();
    enter(&mut lines, "ps", 0);
    prompt(&mut lines);
    lines.end_block(None, 1);
    assert_eq!(texts(&rows(&lines))[0], "H[Ended(None)] ps");
}

/// The tint each row of the lines is reported with, by row.
fn tints(lines: &Lines) -> Vec<Option<Tint>> {
    let total = lines.shape(COLS).rows;
    let mut out: Vec<Option<Tint>> = Vec::new();
    lines.visit(COLS, 0, total, |seen| match seen {
        Visit::Row(_) => out.push(None),
        Visit::Tint(tint) => *out.last_mut().unwrap() = Some(tint),
        _ => {}
    });
    out
}

#[test]
fn the_lines_of_a_difference_are_tinted_by_how_they_start() {
    let mut lines = fresh();
    enter(&mut lines, "git diff", 0);
    for line in [
        "diff --git a/dots.rs b/dots.rs",
        "index 4be1f0a..9c2d7e1 100644",
        "--- a/dots.rs",
        "+++ b/dots.rs",
        "@@ -509,9 +509,24 @@ fn sky_at",
        "     let minutes = 0;",
        "-    let dawn = 6 * 60;",
        "+    let dawn = sunrise();",
    ] {
        write(&mut lines, line);
        write(&mut lines, "\n");
    }
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    let file = Some(Tint::File);
    assert_eq!(
        tints(&lines),
        [
            None,
            file,
            file,
            file,
            file,
            Some(Tint::Hunk),
            None,
            Some(Tint::Removed),
            Some(Tint::Added),
            None,
        ]
    );
}

#[test]
fn a_wrapped_line_of_a_difference_is_tinted_on_every_row() {
    let mut lines = fresh();
    enter(&mut lines, "git show HEAD", 0);
    write(&mut lines, &format!("+{}\n", "x".repeat(COLS + 5)));
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    assert_eq!(
        tints(&lines),
        [None, Some(Tint::Added), Some(Tint::Added), None]
    );
    // Each row's cells come after that row's tint, on that row.
    let shown = texts(&rows(&lines));
    assert_eq!(shown[1], format!("+{}", "x".repeat(COLS - 1)));
    assert_eq!(shown[2], "x".repeat(6));
}

#[test]
fn other_commands_are_not_tinted() {
    let mut lines = fresh();
    enter(&mut lines, "git status --short", 0);
    write(&mut lines, "-not a removal\n+nor an addition\n");
    prompt(&mut lines);
    lines.end_block(None, 1);
    assert!(tints(&lines).iter().all(Option::is_none));
}

#[test]
fn a_difference_run_as_a_linux_program_is_tinted_too() {
    let mut lines = fresh();
    enter(&mut lines, "run git diff --no-index a b", 0);
    write(&mut lines, "@@ -1 +1 @@\n-a\n+b\n");
    prompt(&mut lines);
    lines.end_block(Some(1), 1);
    assert_eq!(
        tints(&lines),
        [
            None,
            Some(Tint::Hunk),
            Some(Tint::Removed),
            Some(Tint::Added),
            None
        ]
    );
}

/// What each row of the lines at `cols` is reported with: `None` for a
/// row without a gutter, `Some(numbers)` for one with, the numbers on a
/// line's first row only.
fn gutters(lines: &Lines, cols: usize) -> Vec<Option<Option<Gutter>>> {
    let total = lines.shape(cols).rows;
    let mut out = Vec::new();
    lines.visit(cols, 0, total, |seen| match seen {
        Visit::Row(_) => out.push(None),
        Visit::Gutter(numbers) => *out.last_mut().unwrap() = Some(numbers),
        _ => {}
    });
    out
}

fn numbered(old: u32, new: u32) -> Option<Option<Gutter>> {
    Some(Some(Gutter { old, new }))
}

/// A `git diff` of one file with two hunks; the first removes a line
/// that itself starts with `--`.
fn two_hunks(lines: &mut Lines) {
    enter(lines, "git diff", 0);
    for line in [
        "diff --git a/f b/f",
        "index 1..2 100644",
        "--- a/f",
        "+++ b/f",
        "@@ -10,4 +10,5 @@ fn f",
        " a",
        "-b",
        "--- c",
        "+B",
        "+C",
        "+D",
        " d",
        "\\ No newline at end of file",
        "@@ -40 +41 @@",
        "-x",
        "+y",
    ] {
        write(lines, line);
        write(lines, "\n");
    }
    prompt(lines);
    lines.end_block(Some(0), 1);
}

#[test]
fn the_lines_of_a_hunk_are_numbered_before_and_after_the_change() {
    let mut lines = fresh();
    two_hunks(&mut lines);
    assert_eq!(
        gutters(&lines, COLS),
        [
            None,
            None,
            None,
            None,
            None,
            None,
            numbered(10, 10),
            numbered(11, 0),
            numbered(12, 0),
            numbered(0, 11),
            numbered(0, 12),
            numbered(0, 13),
            numbered(13, 14),
            None,
            None,
            numbered(40, 0),
            numbered(0, 41),
            None,
        ]
    );
    // The removed `-- c` is a removal, not a file's name.
    assert_eq!(tints(&lines)[8], Some(Tint::Removed));
    let shown = texts(&rows(&lines));
    let pad = " ".repeat(GUTTER_COLS);
    assert_eq!(
        shown[5], "@@ -10,4 +10,5 @@ fn f",
        "a hunk's head has no gutter"
    );
    assert_eq!(shown[6], format!("{pad} a"));
    assert_eq!(shown[8], format!("{pad}--- c"));
    assert_eq!(shown[13], "\\ No newline at end of file");
}

#[test]
fn a_long_line_of_a_hunk_wraps_beside_its_gutter() {
    let mut lines = fresh();
    enter(&mut lines, "git diff", 0);
    let text = COLS - GUTTER_COLS;
    write(&mut lines, "@@ -1 +1 @@\n");
    write(&mut lines, &format!("+{}\n", "y".repeat(text + 4)));
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    assert_eq!(
        gutters(&lines, COLS),
        [None, None, numbered(0, 1), Some(None), None]
    );
    let shown = texts(&rows(&lines));
    let pad = " ".repeat(GUTTER_COLS);
    assert_eq!(shown[2], format!("{pad}+{}", "y".repeat(text - 1)));
    assert_eq!(shown[3], format!("{pad}{}", "y".repeat(5)));
}

#[test]
fn a_narrow_grid_shows_a_hunk_without_its_gutter() {
    let mut lines = fresh();
    two_hunks(&mut lines);
    let narrow = GUTTER_COLS + GUTTER_TEXT_COLS - 1;
    assert!(gutters(&lines, narrow).iter().all(Option::is_none));
    let mut first_col = None;
    let total = lines.shape(narrow).rows;
    lines.visit(narrow, 6, 7.min(total), |seen| {
        if let Visit::Cell(col, _) = seen {
            first_col.get_or_insert(col);
        }
    });
    assert_eq!(first_col, Some(0));
}

#[test]
fn a_click_in_a_gutter_lands_on_the_start_of_its_line() {
    let mut lines = fresh();
    two_hunks(&mut lines);
    let pos = lines.at(COLS, 7, 2).expect("a row of a hunk");
    assert_eq!(pos.index, 0);
    assert_eq!(lines.at(COLS, 7, GUTTER_COLS + 1).unwrap().index, 1);
    assert_eq!(lines.row_of(COLS, pos), Some(7));
    assert_eq!(
        lines.row_of(
            COLS,
            Pos {
                line: pos.line,
                index: 1
            }
        ),
        Some(7)
    );
}

#[test]
fn numbers_start_over_with_the_next_difference() {
    let mut lines = fresh();
    enter(&mut lines, "git diff", 0);
    write(&mut lines, "@@ -5,2 +5,2 @@\n a\n");
    // Cut short: the next command starts a new block without its hunk.
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    enter(&mut lines, "git diff", 2);
    write(&mut lines, " a\n");
    prompt(&mut lines);
    lines.end_block(Some(0), 3);
    let shown = gutters(&lines, COLS);
    assert_eq!(shown[2], numbered(5, 5));
    assert_eq!(
        shown[4], None,
        "a context line outside a hunk is not numbered"
    );
}

fn note(mark: NoteMark, depth: u8, text: &str, facts: &str) -> (Vec<Cell>, Note) {
    (
        cells(text, Role::Ink).collect(),
        Note {
            mark,
            depth,
            label: "",
            facts: facts.to_string(),
            urgent: false,
            quiet: false,
            wraps: false,
        },
    )
}

/// The block of `codex`, entered and still running.
fn agent_block(lines: &mut Lines) -> u64 {
    enter(lines, "codex fix the sky", 0);
    lines.blocks().last().unwrap().head
}

#[test]
fn notes_are_the_last_rows_of_their_block_and_are_replaced_whole() {
    let mut lines = fresh();
    let head = agent_block(&mut lines);
    assert!(lines.set_notes(
        head,
        [
            note(NoteMark::Running, 0, "Codex", "進行中"),
            note(NoteMark::Done, 1, "read the test", "12秒"),
        ]
    ));
    let first = texts(&rows(&lines));
    assert_eq!(first[1], "N[Running 0] Codex | 進行中");
    assert_eq!(first[2], "N[Done 1] read the test | 12秒");
    assert_eq!(first.len(), 4, "head, two notes and the open line");
    assert!(lines.set_notes(
        head,
        [
            note(NoteMark::Running, 0, "Codex", "進行中"),
            note(NoteMark::Done, 1, "read the test", "12秒"),
            note(NoteMark::Asks, 1, "run the tests", "待っています"),
        ]
    ));
    let second = texts(&rows(&lines));
    assert_eq!(second.len(), 5, "the notes before were replaced, not kept");
    assert_eq!(second[3], "N[Asks 1] run the tests | 待っています");
    // A note's text starts at its indent: past the mark, two columns
    // further right for each level.
    let total = lines.shape(COLS).rows;
    let mut cols = Vec::new();
    lines.visit(COLS, 0, total, |seen| {
        if let Visit::Cell(col, _) = seen {
            cols.push(col);
        }
    });
    let (codex, step) = (
        note(NoteMark::Running, 0, "", "").1,
        note(NoteMark::Done, 1, "", "").1,
    );
    assert!(cols.contains(&codex.indent()));
    assert!(cols.contains(&step.indent()));
    assert_eq!(step.indent(), codex.indent() + 2);
}

#[test]
fn output_after_notes_keeps_them_in_place_and_the_new_ones_follow() {
    let mut lines = fresh();
    let head = agent_block(&mut lines);
    lines.set_notes(head, [note(NoteMark::Running, 0, "Codex", "")]);
    write(&mut lines, "a word from the system\n");
    lines.set_notes(head, [note(NoteMark::Done, 0, "Codex", "完了")]);
    let shown = texts(&rows(&lines));
    assert_eq!(
        shown,
        [
            "H[Running] codex fix the sky",
            "a word from the system",
            "N[Done 0] Codex | 完了",
            "",
        ],
        "the replaced notes take no row"
    );
    // Copying the block leaves the replaced notes out.
    assert_eq!(
        lines.block_text(head).unwrap(),
        "a word from the system\nCodex"
    );
}

#[test]
fn notes_are_not_counted_as_output_nor_folded() {
    let mut lines = fresh();
    let head = agent_block(&mut lines);
    output(&mut lines, 2);
    let many: Vec<_> = (0..FOLD_OVER + 5)
        .map(|i| note(NoteMark::Done, 2, &format!("event {i}"), ""))
        .collect();
    lines.set_notes(head, many);
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    let shown = rows(&lines);
    match &shown[0] {
        Row::Head(view, _) => assert_eq!(view.lines, 2, "only output is counted"),
        row => panic!("not a head: {row:?}"),
    }
    assert!(
        !shown.iter().any(|row| matches!(row, Row::Fold(_))),
        "notes are not folded"
    );
}

#[test]
fn closing_a_block_hides_its_notes_and_opening_shows_them_again() {
    let mut lines = fresh();
    let head = agent_block(&mut lines);
    lines.set_notes(head, [note(NoteMark::Done, 0, "Codex", "完了")]);
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    assert!(lines.toggle_block(head));
    assert_eq!(texts(&rows(&lines)).len(), 2, "head and prompt");
    assert!(lines.toggle_block(head));
    assert_eq!(texts(&rows(&lines))[1], "N[Done 0] Codex | 完了");
}

#[test]
fn a_wrapping_note_wraps_beside_its_indent_and_a_click_on_a_note_lands_on_its_text() {
    let mut lines = fresh();
    let head = agent_block(&mut lines);
    let (cells_said, mut said) = note(NoteMark::None, 0, &"w".repeat(30), "");
    said.wraps = true;
    said.label = "Codex";
    let indent = said.indent();
    lines.set_notes(head, [(cells_said, said)]);
    let shown = texts(&rows(&lines));
    assert_eq!(
        shown[1],
        format!("N[None 0] {} |", "w".repeat(COLS - indent))
    );
    assert_eq!(
        shown[2],
        format!("{}{}", " ".repeat(indent), "w".repeat(30 - (COLS - indent)))
    );
    // Only notes of the newest block can be set.
    enter(&mut lines, "ps", 1);
    assert!(!lines.set_notes(head, [note(NoteMark::Done, 0, "late", "")]));
    let pos = lines.at(COLS, 1, 0).unwrap();
    assert_eq!(pos.index, 0, "a click left of the text lands on its start");
}

/// The cells reported as changed words, by row.
fn changed_words(lines: &Lines) -> Vec<String> {
    let total = lines.shape(COLS).rows;
    let mut out: Vec<String> = Vec::new();
    let mut next = None;
    lines.visit(COLS, 0, total, |seen| match seen {
        Visit::Row(_) => out.push(String::new()),
        Visit::Changed(tint) => next = Some(tint),
        Visit::Cell(_, cell) => {
            if next.take().is_some() {
                out.last_mut().unwrap().push(cell.ch);
            }
        }
        _ => {}
    });
    out
}

fn hunk(lines: &mut Lines, text: &str) {
    enter(lines, "git diff", 0);
    write(lines, text);
    prompt(lines);
    lines.end_block(Some(0), 1);
}

#[test]
fn the_words_a_changed_line_changed_are_marked_against_its_pair() {
    let mut lines = fresh();
    hunk(
        &mut lines,
        "@@ -1,3 +1,3 @@\n let a = 1;\n-let v124 = 124;\n+let v125 = 1250;\n ok\n",
    );
    let shown = changed_words(&lines);
    assert_eq!(shown[2], "", "context is not marked");
    assert_eq!(shown[3], "v124 = 124");
    assert_eq!(shown[4], "v125 = 1250");
}

#[test]
fn only_runs_of_the_same_length_are_paired_and_an_insertion_marks_the_added_words() {
    let mut lines = fresh();
    hunk(&mut lines, "@@ -1,2 +1,1 @@\n-a b\n-c d\n+a x\n");
    assert!(changed_words(&lines).iter().all(String::is_empty));
    let mut lines = fresh();
    hunk(&mut lines, "@@ -1 +1 @@\n-let a;\n+let a b;\n");
    let shown = changed_words(&lines);
    assert_eq!(shown[2], "", "nothing of the removed line changed");
    assert_eq!(shown[3], " b");
    // Lines with nothing in common are not marked word by word.
    let mut lines = fresh();
    hunk(&mut lines, "@@ -1 +1 @@\n-alpha\n+beta\n");
    assert!(changed_words(&lines).iter().all(String::is_empty));
}

/// The cells reported as dots of a `--stat` bar, by row: `+` for an
/// addition's, `-` for a removal's.
fn stat_dots(lines: &Lines) -> Vec<String> {
    let total = lines.shape(COLS).rows;
    let mut out: Vec<String> = Vec::new();
    lines.visit(COLS, 0, total, |seen| match seen {
        Visit::Row(_) => out.push(String::new()),
        Visit::Dot(Tint::Added) => out.last_mut().unwrap().push('+'),
        Visit::Dot(Tint::Removed) => out.last_mut().unwrap().push('-'),
        _ => {}
    });
    out
}

#[test]
fn the_bar_of_a_stat_line_is_drawn_as_dots_and_copied_as_written() {
    let mut lines = fresh();
    enter(&mut lines, "git diff --stat", 0);
    let stat = [
        " dots.rs   | 21 +++++++++++++----",
        " config.rs |  4 ++--",
        " a - b.txt | 2 -",
        " 2 files changed, 20 insertions(+), 5 deletions(-)",
    ];
    for line in stat {
        write(&mut lines, line);
        write(&mut lines, "\n");
    }
    prompt(&mut lines);
    lines.end_block(Some(0), 1);
    let dots = stat_dots(&lines);
    assert_eq!(dots[1], "+++++++++++++----");
    assert_eq!(dots[2], "++--");
    assert_eq!(dots[3], "-", "a name with a dash is not a bar");
    assert_eq!(dots[4], "", "the summary has no bar");
    let head = lines.blocks().last().unwrap().head;
    assert_eq!(lines.block_text(head).unwrap(), stat.join("\n"));
    // Outside a difference the same line is plain text.
    let mut lines = fresh();
    enter(&mut lines, "cat notes", 0);
    write(&mut lines, " a | 3 +++\n");
    prompt(&mut lines);
    lines.end_block(None, 1);
    assert!(stat_dots(&lines).iter().all(String::is_empty));
}

// ---- the prompt after a block ---------------------------------------------------

/// The words of `prompt` with the tone each is drawn in, checking that a
/// word is in one tone throughout.
fn words(prompt: &Prompt) -> Vec<(String, Tone)> {
    let mut out = Vec::new();
    let mut at = 0;
    for word in prompt.text().split(' ') {
        let n = word.chars().count();
        if n > 0 {
            let tone = prompt.tone(at);
            assert!(
                (at..at + n).all(|i| prompt.tone(i) == tone),
                "{word} is in one tone"
            );
            out.push((word.to_string(), tone));
        }
        at += n + 1;
    }
    out
}

fn shell(last: Option<(Outcome, u64)>) -> Prompt {
    Prompt::shell(&PromptStyle::DEFAULT, last)
}

#[test]
fn the_prompt_says_what_the_user_chose() {
    let ended = Some((Outcome::Ended(Some(2)), 2_300));
    let style = PromptStyle {
        name: "かぎろひ@dawn",
        arrow: "$",
        ..PromptStyle::DEFAULT
    };
    let chosen = Prompt::shell(&style, ended);
    assert_eq!(chosen.text(), "× 2 2.3秒 かぎろひ@dawn $ ");
    assert_eq!(
        words(&chosen)[3..],
        [
            ("かぎろひ@dawn".to_string(), Tone::Plain),
            ("$".to_string(), Tone::Accent)
        ]
    );
    // Each part can be left out: the status, the time, the name or the
    // arrow.
    let quiet = PromptStyle {
        status: false,
        time: false,
        ..style
    };
    assert_eq!(Prompt::shell(&quiet, ended).text(), "かぎろひ@dawn $ ");
    let bare = PromptStyle {
        name: "",
        ..PromptStyle::DEFAULT
    };
    assert_eq!(Prompt::shell(&bare, None).text(), "› ");
    let named = PromptStyle {
        arrow: "",
        ..PromptStyle::DEFAULT
    };
    assert_eq!(
        Prompt::shell(&named, Some((Outcome::Ended(Some(0)), 0))).text(),
        "✓ kagi-sh "
    );
}

#[test]
fn the_prompt_says_how_the_command_before_went_and_how_long_it_took() {
    let said = |prompt: &Prompt| -> Vec<(String, Tone)> { words(prompt) };
    let owned = |list: &[(&str, Tone)]| -> Vec<(String, Tone)> {
        list.iter().map(|(w, t)| (w.to_string(), *t)).collect()
    };
    let first = shell(None);
    assert_eq!(
        first.text(),
        PROMPT,
        "before any command: the name and the arrow"
    );
    assert_eq!(
        said(&first),
        owned(&[("kagi-sh", Tone::Plain), ("›", Tone::Accent)])
    );
    let ok = shell(Some((Outcome::Ended(Some(0)), 2_300)));
    assert_eq!(ok.text(), "✓ 2.3秒 kagi-sh › ");
    assert_eq!(
        said(&ok),
        owned(&[
            ("✓", Tone::Ok),
            ("2.3秒", Tone::Faint),
            ("kagi-sh", Tone::Plain),
            ("›", Tone::Accent),
        ])
    );
    let bad = shell(Some((Outcome::Ended(Some(127)), 40)));
    assert_eq!(
        bad.text(),
        "× 127 kagi-sh › ",
        "under a tenth of a second the time is left out"
    );
    assert_eq!(
        said(&bad)[..2],
        owned(&[("×", Tone::Attention), ("127", Tone::Attention)])
    );
    // A command that reports no status shows its time alone; one still
    // running (a prompt drawn while a job runs) shows nothing.
    assert_eq!(
        shell(Some((Outcome::Ended(None), 48_000))).text(),
        "48秒 kagi-sh › "
    );
    assert_eq!(shell(Some((Outcome::Ended(None), 99))).text(), PROMPT);
    assert_eq!(shell(Some((Outcome::Running, 5_000))).text(), PROMPT);
    assert_eq!(
        shell(Some((Outcome::Ended(Some(-1)), 134_000))).text(),
        "× -1 2分14秒 kagi-sh › ",
        "the time in the head rows' words"
    );
    // A program's prompt is drawn as it wrote it, in the prompt's color.
    let program = Prompt::plain("Name? ");
    assert_eq!(program.text(), "Name? ");
    assert!((0..8).all(|i| program.tone(i) == Tone::Plain));
    // The edit line is drawn again for a prompt of the same width that
    // says something else, or the same in other tones.
    let tenths = |ms| shell(Some((Outcome::Ended(None), ms))).signature();
    assert_ne!(tenths(300), tenths(400));
    assert_eq!(tenths(300), tenths(300));
    let mut accent = Prompt::default();
    accent.push("ab", Tone::Accent);
    assert_ne!(accent.signature(), Prompt::plain("ab").signature());
}

/// The cells of the shell's prompt after the newest block, as
/// `print_prompt` draws them once that block has ended.
fn shell_prompt_cells(lines: &Lines) -> (Vec<Cell>, String) {
    let last = lines
        .last_block()
        .map(|block| (block.outcome, block.ended_ms - block.started_ms));
    let prompt = shell(last);
    let cells = prompt
        .chars()
        .iter()
        .enumerate()
        .map(|(i, ch)| Cell::new(*ch, wide(*ch), Role::Prompt(prompt.tone(i))))
        .collect();
    (cells, prompt.text())
}

#[test]
fn the_next_prompt_reads_the_block_before_and_its_head_leaves_that_prompt_out() {
    let mut lines = fresh();
    assert_eq!(lines.last_block(), None);
    enter(&mut lines, "false", 1_000);
    // The prompt comes back: the block ends, then the prompt reads it.
    assert!(lines.end_block(Some(1), 3_300));
    let (prompt, text) = shell_prompt_cells(&lines);
    assert_eq!(text, "× 1 2.3秒 kagi-sh › ");
    lines.begin_edit();
    lines.set_edit(
        prompt.iter().copied().chain(cells("ps", Role::Ink)),
        prompt.len() + 2,
    );
    lines.commit_edit();
    lines.begin_block(4_000, cells("ps", Role::Ink));
    write(&mut lines, "\n");
    assert_eq!(
        lines.last_block().map(|block| block.prompt),
        Some(prompt.len()),
        "every cell of the prompt, in any tone, is the prompt's"
    );
    lines.end_block(Some(0), 4_020);
    let shown = texts(&rows(&lines));
    assert_eq!(
        shown[..2],
        ["H[Ended(Some(1))] false", "H[Ended(Some(0))] ps"]
    );
    assert_eq!(shell_prompt_cells(&lines).1, "✓ kagi-sh › ");
    lines.clear();
    assert_eq!(
        shell_prompt_cells(&lines).1,
        PROMPT,
        "nothing is said after clear"
    );
}

#[test]
fn the_check_mark_is_drawn_as_a_stroke_in_the_middle_of_its_cell() {
    assert!(marks::draws('✓'));
    assert!(!marks::draws('x') && !marks::draws('×') && !marks::draws('›'));
    for (w, h) in [(9, 16), (8, 16), (18, 32)] {
        let cover: Vec<Vec<u8>> = (0..h)
            .map(|y| (0..w).map(|x| marks::cover('✓', (w, h), (x, y))).collect())
            .collect();
        // Rows above and below the height of a small letter stay empty.
        for (y, row) in cover.iter().enumerate() {
            if y < h * 3 / 16 || y >= h * 13 / 16 {
                assert!(row.iter().all(|a| *a == 0), "row {y} of {w}x{h}");
            }
        }
        // The middle of each arm is inked through.
        let inked_near = |fx: f32, fy: f32| {
            let (x, y) = ((fx * w as f32) as usize, (fy * h as f32) as usize);
            (y - 1..=y + 1).any(|y| (x - 1..=x + 1).any(|x| cover[y][x] == 255))
        };
        assert!(inked_near(0.28, 0.655), "left arm of {w}x{h}");
        assert!(inked_near(0.63, 0.515), "right arm of {w}x{h}");
        // A stroke, not a blot.
        let ink: u32 = cover.iter().flatten().map(|a| u32::from(*a)).sum();
        let share = ink as f32 / 255.0 / (w * h) as f32;
        assert!((0.08..0.25).contains(&share), "{share} of {w}x{h}");
        assert!(
            (0..h).all(|y| (0..w).all(|x| marks::cover('a', (w, h), (x, y)) == 0)),
            "a letter is the faces' to draw"
        );
    }
}

#[test]
fn a_note_from_outside_comes_above_the_prompt_and_never_into_running_output() {
    let mut lines = fresh();
    // While a command runs, nothing comes into its output.
    let _ = agent_block(&mut lines);
    let (cells, asks) = note(
        NoteMark::Asks,
        0,
        "参加の申請が1件、あなたを待っています",
        "Macの作業画面で決めます",
    );
    assert!(!lines.add_note(cells.clone(), asks.clone()));
    lines.end_block(Some(0), 10);
    // At the prompt it stands above the line being edited, and it stays
    // when the next command's notes come.
    prompt(&mut lines);
    assert!(lines.add_note(cells, asks));
    let shown = texts(&rows(&lines));
    let at = shown
        .iter()
        .position(|row| {
            row.starts_with("N[Asks 0] 参 加 の 申 請")
                && row.ends_with("| Macの作業画面で決めます")
        })
        .unwrap_or_else(|| panic!("the note: {shown:?}"));
    assert_eq!(at + 2, shown.len(), "the prompt is the last row: {shown:?}");
    let head = agent_block(&mut lines);
    lines.set_notes(head, [note(NoteMark::Running, 0, "Codex", "")]);
    assert!(
        texts(&rows(&lines))
            .iter()
            .any(|row| row.starts_with("N[Asks 0] 参 加 の 申 請"))
    );
}

// ---- searching the kept text, and acting on blocks ----

/// The roles of the cells of the first row that reads `text`.
fn roles_of(lines: &Lines, text: &str) -> Vec<Role> {
    let total = lines.shape(COLS).rows;
    let mut rows: Vec<(String, Vec<Role>)> = Vec::new();
    lines.visit(COLS, 0, total, |seen| match seen {
        Visit::Row(_) => rows.push((String::new(), Vec::new())),
        Visit::Cell(_, cell) => {
            let row = rows.last_mut().unwrap();
            row.0.push(cell.ch);
            row.1.push(cell.role);
        }
        _ => {}
    });
    rows.into_iter()
        .find(|(row, _)| row.trim_end() == text)
        .map(|(_, roles)| roles)
        .unwrap_or_else(|| panic!("no row reads {text}"))
}

fn q(text: &str) -> Vec<char> {
    text.chars().collect()
}

#[test]
fn the_search_counts_matches_without_minding_case_and_leaves_out_prompts_and_the_edit_line() {
    let mut lines = fresh();
    enter(&mut lines, "echo Alpha", 0);
    write(&mut lines, "alpha beta alpha\nALPHA\n日本語の行\n");
    lines.end_block(Some(0), 1);
    prompt(&mut lines);
    lines.set_edit(
        cells(PROMPT, Role::Prompt(Tone::Plain)).chain(cells("alpha", Role::Ink)),
        PROMPT.chars().count() + 5,
    );
    // The head's command, twice in a line, a line in capitals; not what
    // is being typed.
    assert_eq!(lines.find(&q("alpha"), 0), 4);
    assert_eq!(lines.found(), (4, None));
    // The prompt is not the command's.
    assert_eq!(lines.find(&q("kagi"), 0), 0);
    assert_eq!(lines.find(&q("本語"), 0), 1);
    assert_eq!(lines.find(&q(""), 0), 0);
    // From a line on: what a pager wrote after it.
    let head = lines.blocks().next().unwrap().head;
    assert_eq!(lines.find(&q("alpha"), head + 2), 1);
}

#[test]
fn the_search_steps_round_and_says_where_it_stands() {
    assert_eq!(found_step(None, 3, true), Some(0));
    assert_eq!(found_step(None, 3, false), Some(2));
    assert_eq!(found_step(Some(2), 3, true), Some(0));
    assert_eq!(found_step(Some(0), 3, false), Some(2));
    assert_eq!(found_step(Some(1), 3, true), Some(2));
    assert_eq!(found_step(None, 0, true), None);
    assert_eq!(found_tally(Some(2), 17), "3 / 17");
    assert_eq!(found_tally(None, 17), "17 件");
    assert_eq!(found_tally(None, 0), "0 件");
}

#[test]
fn matches_are_drawn_faint_and_the_one_it_stands_on_strong() {
    let mut lines = fresh();
    enter(&mut lines, "x", 0);
    write(&mut lines, "ab ab\n");
    lines.end_block(Some(0), 1);
    assert_eq!(lines.find(&q("AB"), 0), 2);
    let roles = roles_of(&lines, "ab ab");
    assert_eq!(&roles[..2], &[Role::Found, Role::Found]);
    assert_eq!(roles[2], Role::Ink);
    lines.find_go(1);
    let roles = roles_of(&lines, "ab ab");
    assert_eq!(&roles[..2], &[Role::Found, Role::Found]);
    assert_eq!(&roles[3..], &[Role::FoundNow, Role::FoundNow]);
    // The rows the matches start on, for the scrollbar.
    let shown = texts(&rows(&lines));
    let row = shown.iter().position(|t| t == "ab ab").unwrap();
    assert_eq!(lines.found_rows(COLS), vec![row, row]);
    assert_eq!(lines.found_near(COLS, row), Some(1));
    assert_eq!(lines.found_near(COLS, 0), Some(0));
    lines.find_clear();
    assert_eq!(lines.found(), (0, None));
    assert_eq!(roles_of(&lines, "ab ab")[0], Role::Ink);
}

#[test]
fn a_match_in_a_folded_or_closed_block_opens_it_until_the_search_moves_on() {
    let mut lines = fresh();
    enter(&mut lines, "seq", 0);
    output(&mut lines, FOLD_OVER + 20);
    lines.end_block(Some(0), 1);
    let folded = texts(&rows(&lines));
    assert!(folded.iter().any(|t| t.starts_with("F[")));
    assert!(!folded.contains(&"line 20".to_string()));
    assert_eq!(lines.find(&q("line 20"), 0), 1);
    lines.find_go(0);
    let open = texts(&rows(&lines));
    assert!(open.contains(&"line 20".to_string()), "{open:?}");
    assert!(!open.iter().any(|t| t.starts_with("F[")));
    lines.find_clear();
    assert_eq!(texts(&rows(&lines)), folded);
    // The next command closes the long block that ended well; a match in
    // it opens it, and the search's end closes it again.
    enter(&mut lines, "next", 2);
    lines.end_block(Some(0), 3);
    let closed = texts(&rows(&lines));
    assert!(!closed.iter().any(|t| t.starts_with("line ")), "{closed:?}");
    assert_eq!(lines.find(&q("line 7"), 0), 1);
    lines.find_go(0);
    assert!(texts(&rows(&lines)).contains(&"line 7".to_string()));
    lines.find_clear();
    assert_eq!(texts(&rows(&lines)), closed);
    // Rows always add up while it is open (`rows` checks the shape).
    lines.find(&q("line"), 0);
    lines.find_go(30);
    let _ = rows(&lines);
}

#[test]
fn failed_blocks_are_chosen_one_after_the_other_and_their_command_is_given_back() {
    let mut lines = fresh();
    let mut heads = Vec::new();
    for (at, (command, status)) in [("ok", 0), ("bad one", 1), ("fine", 0), ("bad two", 2)]
        .into_iter()
        .enumerate()
    {
        enter(&mut lines, command, at as u64);
        write(&mut lines, "out\n");
        lines.end_block(Some(status), at as u64);
        heads.push(lines.blocks().last().unwrap().head);
    }
    assert_eq!(lines.pick_failed(true), Some(heads[3]));
    assert_eq!(lines.pick_failed(true), Some(heads[1]));
    // None before it: the choice stays.
    assert_eq!(lines.pick_failed(true), None);
    assert_eq!(lines.picked(), Some(heads[1]));
    assert_eq!(lines.pick_failed(false), Some(heads[3]));
    assert_eq!(lines.pick_failed(false), None);
    assert_eq!(lines.block_command(heads[3]).as_deref(), Some("bad two"));
    assert_eq!(lines.block_command(heads[0]).as_deref(), Some("ok"));
    // Without a failed block nothing is chosen.
    let mut none = fresh();
    enter(&mut none, "ok", 0);
    none.end_block(Some(0), 1);
    assert_eq!(none.pick_failed(true), None);
    assert_eq!(none.picked(), None);
}

#[test]
fn a_chosen_or_pointed_head_offers_what_its_keys_do() {
    let mut lines = fresh();
    enter(&mut lines, "ls", 0);
    write(&mut lines, "a\n");
    lines.end_block(Some(0), 1);
    let head = lines.blocks().next().unwrap().head;
    assert!(lines.hover(Some(head)));
    assert!(!lines.hover(Some(head)));
    let view = rows(&lines)
        .into_iter()
        .find_map(|row| match row {
            Row::Head(view, _) => Some(view),
            _ => None,
        })
        .unwrap();
    assert!(view.hovered && !view.picked);
    assert_eq!(
        head_acts(&view),
        &[("r", "もう一度"), ("c", "写す"), ("Enter", "たたむ")]
    );
    let closed = HeadView {
        closed: true,
        ..view
    };
    assert_eq!(head_acts(&closed)[2], ("Enter", "開く"));
    let running = HeadView {
        outcome: Outcome::Running,
        ..view
    };
    assert_eq!(head_acts(&running), &[("r", "もう一度"), ("c", "写す")]);
    // Not a head: nothing is pointed.
    assert!(lines.hover(Some(head + 1)));
    assert!(!lines.hover(None));
}

#[test]
fn the_running_head_is_kept_at_the_top_once_output_pushed_it_above_and_fades_when_it_ends() {
    let run = Outcome::Running;
    // In view: not kept.
    assert_eq!(pinned_strength(10, 10, run, 0, 0, 220, true), None);
    assert_eq!(pinned_strength(12, 10, run, 0, 0, 220, true), None);
    // Above the grid's top while it runs: kept whole, with or without motion.
    assert_eq!(pinned_strength(3, 10, run, 0, 0, 220, true), Some(16));
    assert_eq!(pinned_strength(3, 10, run, 0, 0, 220, false), Some(16));
    // Ended: it fades over 220 ms, and is gone at once without motion.
    let ended = Outcome::Ended(Some(0));
    assert_eq!(
        pinned_strength(3, 10, ended, 1_000, 1_000, 220, true),
        Some(16)
    );
    assert_eq!(
        pinned_strength(3, 10, ended, 1_000, 1_110, 220, true),
        Some(8)
    );
    assert_eq!(pinned_strength(3, 10, ended, 1_000, 1_220, 220, true), None);
    assert_eq!(
        pinned_strength(3, 10, ended, 1_000, 1_000, 220, false),
        None
    );
}

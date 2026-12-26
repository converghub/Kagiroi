//! Soft wrapping: the rows a text is shown in. Pure; the width of a
//! character comes from the caller. Latin words are kept whole where they
//! fit, Japanese breaks between any two characters except before a closing
//! mark and after an opening one.

use alloc::vec::Vec;

/// One row: the characters `from..to` of the text. The line break that ends
/// a row is not part of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub from: usize,
    pub to: usize,
    /// The row ends with a line break (or the text), not because it is full.
    pub ends: bool,
}

/// Marks a row does not start with.
const CLOSING: &str = "、。，．・：；？！゛゜ヽヾゝゞ々ー’”）〕］｝〉》」』】ぁぃぅぇぉっゃゅょゎァィゥェォッャュョヮヵヶ,.:;?!)]}";
/// Marks a row does not end with.
const OPENING: &str = "‘“（〔［｛〈《「『【([{";

fn wide(ch: char) -> bool {
    matches!(u32::from(ch), 0x2e80..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xff60)
}

/// Whether a row may end between `left` and `right`.
fn breaks(left: char, right: char) -> bool {
    if CLOSING.contains(right) || OPENING.contains(left) {
        return false;
    }
    left == ' ' || left == '\t' || left == '-' || wide(left) || wide(right)
}

/// The rows of `text` in a column `width` wide. `advance` is the width of a
/// character in the same unit. There is always at least one row.
pub fn rows(text: &[char], width: i32, advance: impl FnMut(char) -> i32) -> Vec<Row> {
    let mut rows = Vec::new();
    append_rows(&mut rows, text, 0, width, advance);
    rows
}

fn append_rows(
    rows: &mut Vec<Row>,
    text: &[char],
    mut from: usize,
    width: i32,
    mut advance: impl FnMut(char) -> i32,
) {
    let mut used = 0;
    let mut best = None;
    let mut at = from;
    while at < text.len() {
        let ch = text[at];
        if ch == '\n' {
            rows.push(Row {
                from,
                to: at,
                ends: true,
            });
            from = at + 1;
            (used, best) = (0, None);
            at += 1;
            continue;
        }
        let step = advance(ch);
        // A blank at the end of a full row hangs over the margin.
        if used + step > width && at > from && ch != ' ' {
            if breaks(text[at - 1], ch) {
                best = Some(at);
            }
            let to = match best {
                Some(to) if to > from => to,
                _ => at,
            };
            rows.push(Row {
                from,
                to,
                ends: false,
            });
            from = to;
            used = 0;
            best = None;
            at = to;
            continue;
        }
        if at > from && breaks(text[at - 1], ch) {
            best = Some(at);
        }
        used += step;
        at += 1;
    }
    rows.push(Row {
        from,
        to: text.len(),
        ends: true,
    });
}

/// Rewrap only the paragraphs touched by the edit. A soft break can move
/// when a word changes on the next row. A shared newline stops that change.
pub fn rewrap(
    previous: &[char],
    text: &[char],
    rows: &mut Vec<Row>,
    width: i32,
    advance: impl FnMut(char) -> i32,
) {
    let common = previous
        .iter()
        .zip(text)
        .position(|(a, b)| a != b)
        .unwrap_or(previous.len().min(text.len()));
    if common == previous.len() && common == text.len() {
        return;
    }
    let before = rows.partition_point(|row| row.to < common);
    let keep = rows[..before]
        .iter()
        .rposition(|row| row.ends)
        .map_or(0, |i| i + 1);
    let from = keep.checked_sub(1).map_or(0, |i| rows[i].to + 1);

    let shared_tail = previous[common..]
        .iter()
        .rev()
        .zip(text[common..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let tail = rows.partition_point(|row| row.to < previous.len() - shared_tail);
    let first_unchanged = rows[tail..]
        .iter()
        .position(|row| row.ends)
        .map_or(rows.len(), |i| tail + i + 1);
    let mut unchanged = rows.split_off(first_unchanged);
    rows.truncate(keep);
    if let Some(first) = unchanged.first() {
        let old_start = first.from;
        let start = text.len() - (previous.len() - old_start);
        append_rows(rows, &text[..start], from, width, advance);
        rows.pop(); // The final empty row belongs to the unchanged paragraph.
        for row in &mut unchanged {
            row.from = start + (row.from - old_start);
            row.to = start + (row.to - old_start);
        }
        rows.append(&mut unchanged);
    } else {
        append_rows(rows, text, from, width, advance);
    }
}

/// The row the caret is in. At the place where a row was filled it stands
/// at the start of the next one.
pub fn row_of(rows: &[Row], caret: usize) -> usize {
    rows.partition_point(|row| row.from <= caret)
        .saturating_sub(1)
}

/// The character of `row` at `x` from the row's start: where a press there
/// puts the caret.
pub fn at_x(text: &[char], row: Row, x: i32, mut advance: impl FnMut(char) -> i32) -> usize {
    let mut used = 0;
    for at in row.from..row.to {
        let step = advance(text[at]);
        if x < used + step / 2 {
            return at;
        }
        used += step;
    }
    // Past the end of a row that was only full, the caret stays in it.
    if row.ends || row.to == row.from {
        row.to
    } else {
        row.to - 1
    }
}

/// Where the caret before character `at` stands in `row`.
pub fn x_of(text: &[char], row: Row, at: usize, mut advance: impl FnMut(char) -> i32) -> i32 {
    text[row.from..at.clamp(row.from, row.to)]
        .iter()
        .map(|ch| advance(*ch))
        .sum()
}

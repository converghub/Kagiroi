//! The terminal's text, kept as logical lines beside its pixel grid.
//!
//! The grid holds pixels wrapped at the width they were drawn at. These
//! lines hold what was written: each cell's character, whether it takes two
//! columns, and the role that picks its colors. When the column count
//! changes, the grid and its history are drawn again from here, wrapped at
//! the new width. Pure (alloc only), so host tests include it by path.

use super::ansi::Pen;
use alloc::{collections::VecDeque, vec::Vec};

/// Finished lines kept: how far back the terminal can be read. The rows
/// nearest the grid are also kept as pixels (`backing::History`); the rest
/// are drawn from here when the view goes back to them.
pub const MAX_LINES: usize = 4096;
/// Cells kept over all lines, 8 bytes each (1 MiB).
pub const MAX_CELLS: usize = 128 * 1024;
/// A line that grows past this many cells is ended there.
pub const MAX_LINE_CELLS: usize = 8 * 1024;

/// What a cell was drawn as; the role picks its colors when it is drawn
/// again, so a redraw follows the current look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Output and committed input, in the terminal's ink.
    Ink,
    /// The prompt of the line being edited, each part in its tone.
    Prompt(Tone),
    /// Selected text of the line being edited.
    Selected,
    /// IME composition in the line being edited.
    Composing,
    /// Output that matches what the terminal is searched for (Ctrl+F, the
    /// pager's `/`): a faint ground of the accent.
    Found,
    /// The match the search stands on: a strong ground of the accent.
    FoundNow,
}

/// The color a part of the prompt takes from the look, by what it says.
/// One byte together with `Role`, so a cell stays 8 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// The prompt's own color.
    #[default]
    Plain,
    /// The command before ended with status 0.
    Ok,
    /// The command before ended with another status.
    Attention,
    /// The arrow before what is typed.
    Accent,
    /// Quiet words: how long the command before took.
    Faint,
}

impl Tone {
    /// Every tone, in the order of its discriminant.
    pub const ALL: [Self; 5] = [
        Self::Plain,
        Self::Ok,
        Self::Attention,
        Self::Accent,
        Self::Faint,
    ];
}

/// 8 bytes: what keeps memory to `MAX_CELLS` times that. Besides the
/// character and its role, one byte holds whether it takes two columns and
/// the flags of the pen it was written in (bold, and which of its colors
/// are not the terminal's own), and two hold those colors, each one of
/// xterm's 256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub role: Role,
    /// `WIDE`, and the pen's flags (`Pen::FLAGS`).
    flags: u8,
    /// The pen's foreground and ground.
    colors: [u8; 2],
}

/// In `Cell::flags`: the cell takes two columns.
const WIDE: u8 = 0x80;
const _: () = assert!(WIDE & Pen::FLAGS == 0);
const _: () = assert!(core::mem::size_of::<Cell>() == 8);

impl Cell {
    pub const fn new(ch: char, wide: bool, role: Role) -> Self {
        Self {
            role,
            ..Self::written(ch, wide, Pen::PLAIN)
        }
    }

    /// Output written in `pen`.
    pub const fn written(ch: char, wide: bool, pen: Pen) -> Self {
        let [flags, fg, bg] = pen.to_bytes();
        Self {
            ch,
            role: Role::Ink,
            flags: if wide { flags | WIDE } else { flags },
            colors: [fg, bg],
        }
    }

    /// Takes two columns.
    pub const fn wide(self) -> bool {
        self.flags & WIDE != 0
    }

    /// The colors output wrote it in (SGR); only output in ink has them.
    pub const fn pen(self) -> Pen {
        Pen::from_bytes([self.flags, self.colors[0], self.colors[1]])
    }

    pub const fn width(self) -> usize {
        if self.wide() { 2 } else { 1 }
    }
}

/// How a kept line is shown. The line a command was entered on becomes the
/// head of its block and takes one row; the output of a closed block, and
/// the middle of a folded one, takes none, except the fold's first line,
/// which stands for the rest in one row. A note that does not wrap takes
/// one row; one that was replaced by newer notes takes none, ever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Show {
    Text,
    Head,
    Hidden,
    Fold,
    Note,
    Gone,
}

struct Line {
    cells: Vec<Cell>,
    /// Ended because the edit line started the next row, not by a newline:
    /// the next line starts the row after the last cell, not one below it.
    cut: bool,
    /// The rows it takes at the width it was ended at, so that counting the
    /// rows of everything kept does not lay it all out again.
    laid: (usize, usize),
    show: Show,
    /// Its numbers before and after the change, for a line of a hunk of a
    /// difference: its text is then laid out right of them.
    gutter: Option<Gutter>,
    /// What it notes, for a row a block shows that its command did not
    /// write: its text is then laid out right of the note's mark.
    note: Option<alloc::boxed::Box<Note>>,
}

impl Line {
    fn new(cells: Vec<Cell>, cut: bool, cols: usize) -> Self {
        let rows = laid_rows(&cells, cut, cols.max(1));
        Self {
            cells,
            cut,
            laid: (cols.max(1), rows),
            show: Show::Text,
            gutter: None,
            note: None,
        }
    }

    /// Columns its text is moved right by at `cols`: a note's, or the
    /// gutter's for a line of a hunk, when the grid is wide enough to keep
    /// some text beside them.
    fn indent(&self, cols: usize) -> usize {
        match (&self.note, self.show) {
            (Some(note), Show::Text | Show::Note) => {
                let indent = note.indent();
                if cols >= indent + NOTE_TEXT_COLS {
                    indent
                } else {
                    0
                }
            }
            (None, Show::Text)
                if self.gutter.is_some() && cols >= GUTTER_COLS + GUTTER_TEXT_COLS =>
            {
                GUTTER_COLS
            }
            _ => 0,
        }
    }
}

/// How a note's mark looks: how the thing it notes stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteMark {
    /// No mark: words that go with the rows above.
    None,
    Running,
    Done,
    Failed,
    /// Waits for the user's answer.
    Asks,
    /// Not started yet.
    Pending,
    /// The user said no.
    Declined,
    /// Over, in a way the record does not name.
    Unknown,
}

/// A row a block shows that its command did not write: what the shell was
/// told of the command's work, such as the plan steps and events of a
/// Codex turn. Its text is the line's cells, so it is selected and copied
/// like output; the mark, the label and the facts are drawn around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub mark: NoteMark,
    /// How deep it is nested; its mark stands two columns further right
    /// for each.
    pub depth: u8,
    /// A word before the text, such as what kind of event it is.
    pub label: &'static str,
    /// At the right of its row; the text stops before them.
    pub facts: alloc::string::String,
    /// The facts ask for attention.
    pub urgent: bool,
    /// Said quietly: its text is drawn faint.
    pub quiet: bool,
    /// Its text wraps onto more rows instead of ending at the facts.
    pub wraps: bool,
}

/// Columns a note's label takes before its text.
pub const NOTE_LABEL_COLS: usize = 7;
/// Columns of text a grid has to keep beside a note's mark and label to
/// indent its text.
pub const NOTE_TEXT_COLS: usize = 12;

impl Note {
    /// The column its mark starts at; the mark takes two.
    pub fn mark_col(&self) -> usize {
        HEAD_COLS + 2 * usize::from(self.depth)
    }

    /// The column its text starts at.
    pub fn indent(&self) -> usize {
        let label = if self.label.is_empty() {
            0
        } else {
            NOTE_LABEL_COLS
        };
        self.mark_col() + 3 + label
    }
}

/// Columns a line of a hunk gives its numbers before and after the change.
pub const GUTTER_COLS: usize = 9;
/// Columns of text a grid has to keep beside the gutter to show it.
pub const GUTTER_TEXT_COLS: usize = 24;

/// A line of a hunk of a difference: its number in the file before the
/// change and after it, 0 where it has none (an added line has no number
/// before, a removed one none after).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gutter {
    pub old: u32,
    pub new: u32,
}

/// Where a hunk is: the numbers its next line has before and after the
/// change, and how many lines of each it has left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hunk {
    old: u32,
    new: u32,
    old_left: u32,
    new_left: u32,
}

impl Hunk {
    /// The hunk a `@@ -a,b +c,d @@` line starts; a count left out is 1.
    /// `None` for anything else, a combined difference's `@@@` included.
    fn starting(cells: &[Cell]) -> Option<Self> {
        let text: alloc::string::String = cells.iter().map(|cell| cell.ch).collect();
        let rest = text.strip_prefix("@@ -")?;
        let (ranges, _) = rest.split_once(" @@")?;
        let (old, new) = ranges.split_once(" +")?;
        let range = |text: &str| -> Option<(u32, u32)> {
            match text.split_once(',') {
                Some((at, count)) => Some((at.parse().ok()?, count.parse().ok()?)),
                None => Some((text.parse().ok()?, 1)),
            }
        };
        let (old, old_left) = range(old)?;
        let (new, new_left) = range(new)?;
        (old_left > 0 || new_left > 0).then_some(Self {
            old,
            new,
            old_left,
            new_left,
        })
    }

    /// The numbers of the hunk's next line, `cells`, and the hunk after
    /// it; `None` for a line that is not one of the hunk's.
    fn step(self, cells: &[Cell]) -> (Option<Gutter>, Option<Self>) {
        let mut next = self;
        let gutter = match cells.first().map(|cell| cell.ch) {
            Some('+') if self.new_left > 0 => {
                next.new += 1;
                next.new_left -= 1;
                Gutter {
                    old: 0,
                    new: self.new,
                }
            }
            Some('-') if self.old_left > 0 => {
                next.old += 1;
                next.old_left -= 1;
                Gutter {
                    old: self.old,
                    new: 0,
                }
            }
            // A context line; some tools leave the blank off an empty one.
            Some(' ') | None if self.old_left > 0 && self.new_left > 0 => {
                next.old += 1;
                next.new += 1;
                next.old_left -= 1;
                next.new_left -= 1;
                Gutter {
                    old: self.old,
                    new: self.new,
                }
            }
            // `\ No newline at end of file` belongs to the line before.
            Some('\\') => return (None, Some(self)),
            _ => return (None, None),
        };
        let more = next.old_left > 0 || next.new_left > 0;
        (Some(gutter), more.then_some(next))
    }
}

/// Blocks kept: older ones are given up, their lines shown as plain text.
pub const MAX_BLOCKS: usize = 1024;
/// A block whose output has more lines than this is folded when it ends:
/// its first `FOLD_HEAD` and last `FOLD_TAIL` lines stay, one row stands
/// for the rest.
pub const FOLD_OVER: usize = 40;
pub const FOLD_HEAD: usize = 3;
pub const FOLD_TAIL: usize = 12;
/// A block that ended with status 0 and wrote more lines than this is
/// closed to its head when the next command is entered.
pub const CLOSE_OVER: usize = 40;
/// Columns the head row gives the mark and the arrow before the command.
pub const HEAD_COLS: usize = 4;

/// How a command ended, as far as the shell knows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// No prompt has come back since it was entered.
    Running,
    /// The prompt came back. The exit status when the shell knows one (a
    /// program run with `run`, a line the shell refused); `None` for a
    /// command that reports none.
    Ended(Option<i32>),
}

/// A command and the output written after it, up to the next command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Block {
    /// The line the command was entered on.
    pub head: u64,
    /// Cells of the prompt at the start of that line.
    pub prompt: usize,
    pub started_ms: u64,
    pub ended_ms: u64,
    pub outcome: Outcome,
    /// Only its head is shown.
    pub closed: bool,
    /// The middle of its long output is shown: the fold was opened.
    pub unfolded: bool,
    /// Its command writes a difference: its lines are tinted.
    pub diff: bool,
    /// Closed or opened by hand: left as it is from then on.
    touched: bool,
    /// The lines of its notes, first to last (not included).
    notes: Option<(u64, u64)>,
    /// Lines it keeps that are notes, or were and were replaced.
    noted: usize,
}

/// What the head row of a block shows besides the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadView {
    pub outcome: Outcome,
    pub started_ms: u64,
    pub ended_ms: u64,
    /// Lines of output kept.
    pub lines: usize,
    pub closed: bool,
    /// Chosen from the keyboard (Ctrl+Up / Ctrl+Down).
    pub picked: bool,
    /// The pointer is on it.
    pub hovered: bool,
}

/// What a chosen or pointed head offers, as small tags left of its facts:
/// the key and what it does. Running, it can only be run again or copied.
pub fn head_acts(view: &HeadView) -> &'static [(&'static str, &'static str)] {
    const ENDED: [(&str, &str); 3] = [("r", "もう一度"), ("c", "写す"), ("Enter", "たたむ")];
    const CLOSED: [(&str, &str); 3] = [("r", "もう一度"), ("c", "写す"), ("Enter", "開く")];
    match view.outcome {
        Outcome::Ended(_) if view.lines > 0 && view.closed => &CLOSED,
        Outcome::Ended(_) if view.lines > 0 => &ENDED,
        _ => &ENDED[..2],
    }
}

/// How strong the running block's head is kept at the top of the grid
/// (sixteenths), once output pushed it above the grid: whole while the
/// command runs, fading over `fade_ms` after it ended (at once without
/// motion). `None` while the head is in view or nothing is kept there.
pub fn pinned_strength(
    head_row: usize,
    top_row: usize,
    outcome: Outcome,
    ended_ms: u64,
    now_ms: u64,
    fade_ms: u64,
    motion: bool,
) -> Option<u32> {
    if head_row >= top_row {
        return None;
    }
    match outcome {
        Outcome::Running => Some(16),
        Outcome::Ended(_) => {
            let gone = now_ms.saturating_sub(ended_ms);
            if !motion || gone >= fade_ms || fade_ms == 0 {
                return None;
            }
            let left = (16 * (fade_ms - gone) / fade_ms) as u32;
            (left > 0).then_some(left)
        }
    }
}

/// A place the kept text matches what it is searched for: the line, its
/// first cell and the cell after its last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub line: u64,
    pub from: usize,
    pub to: usize,
}

/// Where the next match is, from `now` among `count`: forward or back,
/// round from the last to the first.
pub fn found_step(now: Option<usize>, count: usize, forward: bool) -> Option<usize> {
    if count == 0 {
        return None;
    }
    Some(match (now, forward) {
        (None, true) => 0,
        (None, false) => count - 1,
        (Some(at), true) => (at + 1) % count,
        (Some(at), false) => (at + count - 1) % count,
    })
}

/// What a bar says of where a search stands: "3 / 17", "0 件", and the
/// count alone before it stands on one.
pub fn found_tally(now: Option<usize>, count: usize) -> alloc::string::String {
    match (now, count) {
        (_, 0) => alloc::string::String::from("0 件"),
        (Some(at), _) => alloc::format!("{} / {count}", at + 1),
        (None, _) => alloc::format!("{count} 件"),
    }
}

/// Matches kept at most: a search that finds more stops counting there.
pub const MAX_FOUND: usize = 10_000;

/// A block the search opened to show a match in it, and how it stood.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Opened {
    head: u64,
    closed: bool,
    unfolded: bool,
    touched: bool,
}

/// The matches of the search under way, oldest line first; the one it
/// stands on.
struct Finding {
    found: Vec<Found>,
    now: Option<usize>,
    opened: Option<Opened>,
}

/// Whether `a` matches `b`, not minding the case of letters.
fn same_letter(a: char, b: char) -> bool {
    a == b || (a.is_alphabetic() && a.to_lowercase().eq(b.to_lowercase()))
}

/// Where `query` stands in `cells` from `start` on, without overlapping,
/// not minding case.
fn matches_in(cells: &[Cell], start: usize, query: &[char], mut each: impl FnMut(usize)) {
    let n = query.len();
    if n == 0 || cells.len() < n {
        return;
    }
    let mut at = start;
    while at + n <= cells.len() {
        if cells[at..at + n]
            .iter()
            .zip(query)
            .all(|(cell, ch)| same_letter(cell.ch, *ch))
        {
            each(at);
            at += n;
        } else {
            at += 1;
        }
    }
}

/// How long a command took, in words: "0.3秒", "48秒", "2分14秒", "1時間02分".
pub fn took_words(ms: u64) -> alloc::string::String {
    use core::fmt::Write;
    let mut out = alloc::string::String::new();
    let secs = ms / 1000;
    let _ = if ms < 10_000 {
        write!(out, "{}.{}秒", secs, (ms % 1000) / 100)
    } else if secs < 60 {
        write!(out, "{secs}秒")
    } else if secs < 3600 {
        write!(out, "{}分{:02}秒", secs / 60, secs % 60)
    } else {
        write!(out, "{}時間{:02}分", secs / 3600, (secs % 3600) / 60)
    };
    out
}

/// A count of lines with thousands marked: "418行", "1,204行".
pub fn lines_words(n: usize) -> alloc::string::String {
    let digits = alloc::format!("{n}");
    let mut out = alloc::string::String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.push('行');
    out
}

/// The facts the head row writes at its right: how it went in plain ink,
/// and an exit status other than 0 apart, to be drawn in the warning color.
pub fn head_facts(view: &HeadView) -> (alloc::string::String, Option<alloc::string::String>) {
    match view.outcome {
        Outcome::Running => (alloc::string::String::from("動いています"), None),
        Outcome::Ended(status) => {
            // A command that took less than a tenth of a second says only
            // how much it wrote.
            let took = view.ended_ms.saturating_sub(view.started_ms);
            let mut main = if took >= 100 {
                took_words(took)
            } else {
                alloc::string::String::new()
            };
            if view.lines > 0 {
                if !main.is_empty() {
                    main.push_str(" · ");
                }
                main.push_str(&lines_words(view.lines));
            }
            let bad = status
                .filter(|status| *status != 0)
                .map(|status| alloc::format!("終了 {status}"));
            (main, bad)
        }
    }
}

/// The words of a fold row standing for `hidden` lines.
pub fn fold_words(hidden: usize) -> alloc::string::String {
    let mut out = lines_words(hidden);
    out.push_str("をたたんでいます");
    out
}

/// A cell among the lines: the line, numbered since the terminal started
/// (a number outlives the line it named, so a dropped line is no other's),
/// and the cell's index in it. An index past the last cell is the end of
/// the line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub line: u64,
    pub index: usize,
}

/// Places `cells` from the start of a row as the output path draws them: a
/// cell wider than what is left of the row starts the next row, and a row
/// once filled moves the cursor on to the next. Calls `each(row, col,
/// index)` for every cell and returns the row and column after the last.
pub fn place(
    cells: &[Cell],
    cols: usize,
    mut each: impl FnMut(usize, usize, usize),
) -> (usize, usize) {
    let cols = cols.max(1);
    let (mut row, mut col) = (0, 0);
    for (index, cell) in cells.iter().enumerate() {
        let width = cell.width();
        if col + width > cols {
            row += 1;
            col = 0;
        }
        each(row, col, index);
        col += width;
        if col >= cols {
            row += 1;
            col = 0;
        }
    }
    (row, col)
}

/// How an edit line lies from the start of its first row: it wraps like
/// output does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EditPlace {
    /// Rows it takes, the row the cursor moves on to included.
    pub rows: usize,
    /// Row and column after the last cell: where output continues.
    pub end: (usize, usize),
    /// Row and column of the caret.
    pub caret: (usize, usize),
}

/// Lays out an edit line whose caret stands before cell `caret` (after the
/// last cell when `caret` is past them). A caret before a cell sits where
/// that cell is drawn, so a wide cell moved to the next row takes it along.
pub fn place_edit(cells: &[Cell], cols: usize, caret: usize) -> EditPlace {
    let mut at = None;
    let end = place(cells, cols, |row, col, index| {
        if index == caret {
            at = Some((row, col));
        }
    });
    EditPlace {
        rows: end.0 + 1,
        end,
        caret: at.unwrap_or(end),
    }
}

/// The boundary between cells nearest to column `col` of row `row` of a
/// line laid out at `cols`, as the number of cells before it: a click on
/// the right half of a wide cell lands after it, a click right of a row's
/// last cell after that cell, a click below the line at its end.
pub fn hit(cells: &[Cell], cols: usize, row: usize, col: usize) -> usize {
    let mut found = None;
    let mut last_on_row = None;
    let mut first_below = None;
    place(cells, cols, |r, c, index| {
        if r > row {
            first_below.get_or_insert(index);
        }
        if found.is_some() || r != row {
            return;
        }
        last_on_row = Some(index);
        let width = cells[index].width();
        if col < c + width {
            let right_half = width > 1 && (col.max(c) - c) * 2 >= width;
            found = Some(index + usize::from(right_half));
        }
    });
    found
        .or(last_on_row.map(|index| index + 1))
        .or(first_below)
        .unwrap_or(cells.len())
}

/// Rows a finished line takes at `cols`. After a newline the next line
/// starts one row below the cursor, so a line that fills its last row
/// leaves that next row empty, as the grid drew it.
fn line_rows(line: &Line, cols: usize) -> usize {
    match line.show {
        Show::Head | Show::Fold | Show::Note => 1,
        Show::Hidden | Show::Gone => 0,
        Show::Text if line.laid.0 == cols => line.laid.1,
        Show::Text => laid_rows(&line.cells, line.cut, cols - line.indent(cols)),
    }
}

/// Where the command's cells go on a head row: from `HEAD_COLS` on, as far
/// as the row reaches. Calls `each(col, index)` for each cell shown.
fn place_head(cells: &[Cell], prompt: usize, cols: usize, mut each: impl FnMut(usize, usize)) {
    let mut col = HEAD_COLS;
    for (index, cell) in cells.iter().enumerate().skip(prompt) {
        if col + cell.width() > cols {
            break;
        }
        each(col, index);
        col += cell.width();
    }
}

/// Where a one-row note's cells go: from `indent` on, as far as the row
/// reaches. Calls `each(col, index)` for each cell shown.
fn place_row(cells: &[Cell], indent: usize, cols: usize, mut each: impl FnMut(usize, usize)) {
    let mut col = indent;
    for (index, cell) in cells.iter().enumerate() {
        if col + cell.width() > cols {
            break;
        }
        each(col, index);
        col += cell.width();
    }
}

fn laid_rows(cells: &[Cell], cut: bool, cols: usize) -> usize {
    let (row, col) = place(cells, cols, |_, _, _| {});
    if cut {
        (row + usize::from(col > 0)).max(1)
    } else {
        row + 1
    }
}

/// How the lines lie at a width, counted in rows from the oldest line kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Rows all lines take, the cursor's row included.
    pub rows: usize,
    /// Row and column where the next output goes.
    pub cursor: (usize, usize),
    /// First row of the open line, where an edit line is drawn.
    pub open_row: usize,
    /// Row and column of the caret while a line is being edited.
    pub caret: Option<(usize, usize)>,
}

/// What `Lines::visit` reports, in order: every row of the range once, then
/// the cells drawn on it. A block's head row reports `Head` before the
/// command's cells; a fold row reports `Fold` with the lines it stands for
/// and no cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visit<'a> {
    Row(usize),
    Cell(usize, Cell),
    Head(HeadView),
    Fold(usize),
    /// The row belongs to a line of a difference, before its cells.
    Tint(Tint),
    /// The row belongs to a line of a hunk, after its tint: its numbers
    /// on the line's first row, `None` on the rows it wraps onto. Its
    /// cells start `GUTTER_COLS` right.
    Gutter(Option<Gutter>),
    /// The row is a note's first, before its cells; they start at the
    /// note's indent.
    Note(&'a Note),
    /// The next cell is one of the words a removed or added line changed
    /// against its pair: its ground is the tint's, stronger.
    Changed(Tint),
    /// The next cell is a mark of the bar of a `--stat` line (`+` added,
    /// `-` removed): it is drawn as a dot in that color.
    Dot(Tint),
}

/// What a line of a difference (`git diff` and the like) is, by how it
/// starts: its row is grounded in a color of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    /// `+`, not `+++`.
    Added,
    /// `-`, not `---`.
    Removed,
    /// `@@`: where a hunk starts.
    Hunk,
    /// `diff --git`, `index`, `---`, `+++`: which file.
    File,
}

/// Whether the command after a head's prompt writes a difference.
fn writes_difference(command: &[Cell]) -> bool {
    let text: alloc::string::String = command.iter().map(|cell| cell.ch).collect();
    // A Linux program is run with `run` (or `!` while another one runs).
    let text = text.trim_start();
    let text = text.strip_prefix('!').unwrap_or(text).trim_start();
    let text = text.strip_prefix("run ").unwrap_or(text).trim_start();
    [
        "git diff",
        "git show",
        "git log -p",
        "git stash show -p",
        "diff -u",
        "diff ",
    ]
    .iter()
    .any(|start| text.starts_with(start))
}

/// The tint of a line of a difference, from how it starts.
fn tint_of(cells: &[Cell]) -> Option<Tint> {
    let starts = |text: &str| {
        cells.len() >= text.chars().count()
            && cells.iter().zip(text.chars()).all(|(c, t)| c.ch == t)
    };
    if starts("diff --git") || starts("index ") || starts("+++") || starts("---") {
        Some(Tint::File)
    } else if starts("@@") {
        Some(Tint::Hunk)
    } else if starts("+") {
        Some(Tint::Added)
    } else if starts("-") {
        Some(Tint::Removed)
    } else {
        None
    }
}

/// Where the bar of a `--stat` line (` path | 12 ++++--`) starts: the run
/// of `+` and `-` that ends the line after a count and the bar between
/// the name and the count.
fn stat_bar(cells: &[Cell]) -> Option<usize> {
    let text: Vec<char> = cells.iter().map(|cell| cell.ch).collect();
    let end = text.iter().rposition(|ch| *ch != ' ')? + 1;
    let mut start = end;
    while start > 0 && matches!(text[start - 1], '+' | '-') {
        start -= 1;
    }
    if start == end || start < 2 || text[start - 1] != ' ' {
        return None;
    }
    let digits_end = start - 1;
    let mut at = digits_end;
    while at > 0 && text[at - 1].is_ascii_digit() {
        at -= 1;
    }
    if at == digits_end || at < 3 {
        return None;
    }
    let before: alloc::string::String = text[..at].iter().collect();
    before.trim_end().ends_with(" |").then_some(start)
}

/// Runs of removed or added lines longer than this are not paired.
const PAIR_RUN: usize = 64;

/// The cells of `a` that differ from `b`, two lines of a hunk past their
/// signs, by words: what lies between the words both start with and the
/// words both end with. `None` when nothing or everything differs, or only
/// blanks do.
fn changed_words(a: &[Cell], b: &[Cell]) -> Option<(usize, usize)> {
    fn words(cells: &[Cell]) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        for (index, cell) in cells.iter().enumerate().skip(1) {
            match out.last_mut() {
                Some(last)
                    if word_class(cells[last.1 - 1].ch) == word_class(cell.ch)
                        && word_class(cell.ch) != 2 =>
                {
                    last.1 = index + 1;
                }
                _ => out.push((index, index + 1)),
            }
        }
        out
    }
    let same = |(a0, a1): (usize, usize), (b0, b1): (usize, usize)| {
        a1 - a0 == b1 - b0 && a[a0..a1].iter().zip(&b[b0..b1]).all(|(x, y)| x.ch == y.ch)
    };
    let (wa, wb) = (words(a), words(b));
    let prefix = wa
        .iter()
        .zip(&wb)
        .take_while(|(x, y)| same(**x, **y))
        .count();
    let left = wa.len().min(wb.len()) - prefix;
    let suffix = wa
        .iter()
        .rev()
        .zip(wb.iter().rev())
        .take(left)
        .take_while(|(x, y)| same(**x, **y))
        .count();
    if prefix + suffix >= wa.len() || (prefix == 0 && suffix == 0) {
        return None;
    }
    let span = (wa[prefix].0, wa[wa.len() - 1 - suffix].1);
    a[span.0..span.1]
        .iter()
        .any(|cell| cell.ch != ' ')
        .then_some(span)
}

/// What a double click takes as one word: letters and digits together
/// with the marks paths and addresses are made of, a run of blanks, or a
/// single other mark.
fn word_class(ch: char) -> u8 {
    if ch == ' ' || ch == '\0' {
        0
    } else if ch.is_alphanumeric() || "_-./~:@%+=?&#".contains(ch) {
        1
    } else {
        2
    }
}

/// The first and last cell of the word around cell `index` of `cells`;
/// `None` past the line's end.
pub fn word_around(cells: &[Cell], index: usize) -> Option<(usize, usize)> {
    let class = word_class(cells.get(index)?.ch);
    if class == 2 {
        return Some((index, index));
    }
    let same = |cell: &Cell| word_class(cell.ch) == class;
    let first = cells[..index]
        .iter()
        .rposition(|cell| !same(cell))
        .map_or(0, |i| i + 1);
    let last = cells[index..]
        .iter()
        .position(|cell| !same(cell))
        .map_or(cells.len(), |i| index + i)
        - 1;
    Some((first, last))
}

/// The word around `index` of the edit line's `chars`, as the half-open
/// range a selection of it covers; at the end of the line, the word before
/// the end.
pub fn chars_word(chars: &[char], index: usize) -> (usize, usize) {
    let Some(index) = index
        .min(chars.len())
        .checked_sub(usize::from(index >= chars.len()))
    else {
        return (0, 0);
    };
    let class = word_class(chars[index]);
    if class == 2 {
        return (index, index + 1);
    }
    let first = chars[..index]
        .iter()
        .rposition(|ch| word_class(*ch) != class)
        .map_or(0, |i| i + 1);
    let end = chars[index..]
        .iter()
        .position(|ch| word_class(*ch) != class)
        .map_or(chars.len(), |i| index + i);
    (first, end)
}

/// Where a drag over the edit line `chars` puts its selection with the
/// pointer at `hit`, after a press that was the `clicks`th of a click and
/// took `span` (a point for a single click, the word for a double, the
/// line for a triple): the selection's anchor and the caret. A drag after a
/// double click goes on by whole words, keeping the clicked word.
pub fn edit_reach(chars: &[char], clicks: u8, span: (usize, usize), hit: usize) -> (usize, usize) {
    let hit = hit.min(chars.len());
    match clicks {
        2 => {
            let (first, end) = chars_word(chars, hit);
            if first < span.0 {
                (span.1, first)
            } else {
                (span.0, end.max(span.1))
            }
        }
        3 => (0, chars.len()),
        _ => (span.0, hit),
    }
}

pub struct Lines {
    done: VecDeque<Line>,
    done_cells: usize,
    /// The number of the oldest line kept; the open line's is this plus
    /// the finished lines kept.
    first: u64,
    /// The line output is writing; while editing, the edit line.
    open: Vec<Cell>,
    /// Where the next output cell goes in `open`.
    at: usize,
    /// Columns the grid draws in now: where a carriage return and a new
    /// edit line go.
    pub cols: usize,
    /// While `open` is the line being edited: the cell the caret stands
    /// before.
    caret: Option<usize>,
    /// Rows of the lines given up since this was last asked for.
    dropped_rows: usize,
    /// The commands entered, oldest first, each with the output after it.
    blocks: VecDeque<Block>,
    /// The head of the block chosen from the keyboard.
    picked: Option<u64>,
    /// Prompt cells of the edit line last committed.
    committed_prompt: usize,
    /// Rows were shown differently than the grid drew them: it is to be
    /// drawn again from the lines.
    reshaped: bool,
    /// What the search found (Ctrl+F, the pager's `/`).
    finding: Finding,
    /// The head the pointer is on.
    hovered: Option<u64>,
    /// The hunk the newest block's output is in, when its command writes
    /// a difference.
    hunk: Option<Hunk>,
}

impl Lines {
    pub const fn new() -> Self {
        Self {
            done: VecDeque::new(),
            done_cells: 0,
            first: 0,
            open: Vec::new(),
            at: 0,
            cols: 0,
            caret: None,
            dropped_rows: 0,
            blocks: VecDeque::new(),
            picked: None,
            committed_prompt: 0,
            reshaped: false,
            finding: Finding {
                found: Vec::new(),
                now: None,
                opened: None,
            },
            hovered: None,
            hunk: None,
        }
    }

    /// The rows of the lines given up since the last call, at the width
    /// the grid draws in.
    pub fn take_dropped_rows(&mut self) -> usize {
        core::mem::take(&mut self.dropped_rows)
    }

    /// Forgets every line and gives their memory back. Their numbers are
    /// not given out again.
    pub fn clear(&mut self) {
        let cols = self.cols;
        let next = self.open_line() + 1;
        *self = Self::new();
        self.cols = cols;
        self.first = next;
    }

    /// The number of the open line, the one output writes or the edit line.
    pub fn open_line(&self) -> u64 {
        self.first + self.done.len() as u64
    }

    /// The word around `pos`, as the first and last place of it; `None`
    /// past the end of its line or for a line no longer kept.
    pub fn word(&self, pos: Pos) -> Option<(Pos, Pos)> {
        let (cells, _) = self.line(pos.line)?;
        let (first, last) = word_around(cells, pos.index)?;
        Some((
            Pos {
                line: pos.line,
                index: first,
            },
            Pos {
                line: pos.line,
                index: last,
            },
        ))
    }

    /// The whole line `pos` is on, as its first and last place; `None` for
    /// an empty line or one no longer kept.
    pub fn whole_line(&self, pos: Pos) -> Option<(Pos, Pos)> {
        let (cells, _) = self.line(pos.line)?;
        let last = cells.len().checked_sub(1)?;
        Some((
            Pos {
                line: pos.line,
                index: 0,
            },
            Pos {
                line: pos.line,
                index: last,
            },
        ))
    }

    /// The cells of every line kept, the oldest first; the open line last.
    pub fn kept(&self) -> impl Iterator<Item = &[Cell]> {
        (self.first..=self.open_line()).filter_map(|line| self.line(line).map(|(cells, _)| cells))
    }

    /// The cells of line `line` and whether it was cut rather than ended
    /// by a newline; `None` when it is no longer (or not yet) kept.
    fn line(&self, line: u64) -> Option<(&[Cell], bool)> {
        let at = usize::try_from(line.checked_sub(self.first)?).ok()?;
        match at.cmp(&self.done.len()) {
            core::cmp::Ordering::Less => {
                let line = &self.done[at];
                Some((&line.cells, line.cut))
            }
            core::cmp::Ordering::Equal => Some((&self.open, false)),
            core::cmp::Ordering::Greater => None,
        }
    }

    /// The cell drawn at row `row`, column `col` of the lines laid out at
    /// `cols`: right of a row's last cell, the cell after it (the end of
    /// the line when that was its last row). `None` past the lines.
    pub fn at(&self, cols: usize, row: usize, col: usize) -> Option<Pos> {
        let cols = cols.max(1);
        let mut base = 0;
        let lines = self
            .done
            .iter()
            .map(|line| {
                (
                    &line.cells[..],
                    line_rows(line, cols),
                    line.show,
                    line.indent(cols),
                )
            })
            .chain(core::iter::once((
                &self.open[..],
                place(&self.open, cols, |_, _, _| {}).0 + 1,
                Show::Text,
                0,
            )));
        for (number, (cells, rows, show, indent)) in (self.first..).zip(lines) {
            if row < base + rows && show != Show::Text {
                // A fold row stands for its lines; a head row shows the
                // command after the mark, the prompt left out.
                let prompt = match show {
                    Show::Head => self.block_with_head(number).map_or(0, |b| b.prompt),
                    _ => 0,
                };
                let mut index = None;
                let mut after = prompt.min(cells.len());
                let mut hit = |c: usize, i: usize| {
                    after = i + 1;
                    if index.is_none() && col < c + cells[i].width() {
                        index = Some(i);
                    }
                };
                match show {
                    Show::Head => place_head(cells, prompt, cols, &mut hit),
                    Show::Note => place_row(cells, indent, cols, &mut hit),
                    _ => {}
                }
                return Some(Pos {
                    line: number,
                    index: index.unwrap_or(after),
                });
            }
            if row < base + rows {
                let (row, mut index) = (row - base, None);
                let mut after_row = None;
                place(cells, cols - indent, |r, c, i| {
                    let c = c + indent;
                    if r == row {
                        after_row = Some(i + 1);
                        if index.is_none() && col < c + cells[i].width() {
                            index = Some(i);
                        }
                    } else if r > row && after_row.is_none() {
                        after_row = Some(i);
                    }
                });
                let index = index.or(after_row).unwrap_or(cells.len());
                return Some(Pos {
                    line: number,
                    index,
                });
            }
            base += rows;
        }
        None
    }

    /// The row where `pos` lies when the lines are laid out at `cols`; the
    /// end of a line lies after its last cell. `None` for a line no longer
    /// kept.
    pub fn row_of(&self, cols: usize, pos: Pos) -> Option<usize> {
        let cols = cols.max(1);
        let (cells, _) = self.line(pos.line)?;
        let at = usize::try_from(pos.line - self.first).ok()?;
        let base: usize = self.done.iter().take(at).map(|l| line_rows(l, cols)).sum();
        if self
            .done
            .get(at)
            .is_some_and(|line| line.show != Show::Text)
        {
            // A head or fold row is one row; a hidden line lies where the
            // next shown row starts.
            return Some(base);
        }
        let indent = self.done.get(at).map_or(0, |line| line.indent(cols));
        let mut row = None;
        let end = place(cells, cols - indent, |r, _, i| {
            if i == pos.index {
                row = Some(r);
            }
        });
        Some(base + row.unwrap_or(end.0))
    }

    /// The text of the cells from `a` through `b`, in either order: each
    /// line's trailing blanks dropped, and a newline between lines, except
    /// after a line that was cut rather than ended. Lines no longer kept
    /// are left out.
    pub fn text(&self, a: Pos, b: Pos) -> alloc::string::String {
        let (from, to) = if a <= b { (a, b) } else { (b, a) };
        let mut out = alloc::string::String::new();
        for line in from.line..=to.line {
            let Some((cells, cut)) = self.line(line) else {
                continue;
            };
            if self.gone(line) {
                continue;
            }
            let start = if line == from.line { from.index } else { 0 };
            let end = if line == to.line {
                to.index.saturating_add(1)
            } else {
                cells.len()
            };
            let part = cells.get(start.min(cells.len())..end.min(cells.len()));
            let text: alloc::string::String =
                part.unwrap_or(&[]).iter().map(|cell| cell.ch).collect();
            out.push_str(text.trim_end());
            if line != to.line && !cut {
                out.push('\n');
            }
        }
        out
    }

    /// Finished lines kept.
    pub fn lines(&self) -> usize {
        self.done.len()
    }

    /// Cells kept, the open line's included.
    pub fn cells(&self) -> usize {
        self.done_cells + self.open.len()
    }

    /// Output drew `cell` at the cursor.
    pub fn put(&mut self, cell: Cell) {
        self.caret = None;
        if let Some(slot) = self.open.get_mut(self.at) {
            *slot = cell;
            self.at += 1;
            return;
        }
        if self.open.len() >= MAX_LINE_CELLS {
            self.end(self.open.len(), true);
        }
        if !self.make_room() {
            return;
        }
        self.open.push(cell);
        self.at = self.open.len();
        if self.cells() > MAX_CELLS {
            self.trim();
        }
    }

    /// The cursor went back to the start of its row.
    pub fn carriage_return(&mut self) {
        self.at = self.row_start();
        self.caret = None;
    }

    /// The cursor stepped back within its row, blanking that cell.
    pub fn backspace(&mut self) {
        let start = self.row_start();
        self.caret = None;
        if self.at > start {
            self.at -= 1;
            self.open[self.at] = Cell::new(' ', false, Role::Ink);
        }
    }

    pub fn newline(&mut self) {
        self.caret = None;
        self.end(self.open.len(), false);
    }

    /// The cursor goes to column `col` of its row (CHA, CUF, CUB); blanks
    /// fill the row up to it where nothing was written. A wide character
    /// that `col` falls inside of keeps the cursor before it.
    pub fn seek_col(&mut self, col: usize) {
        self.caret = None;
        let mut index = self.row_start();
        let mut at_col = 0;
        while index < self.open.len() && at_col + self.open[index].width() <= col {
            at_col += self.open[index].width();
            index += 1;
        }
        while at_col < col && index == self.open.len() {
            if self.open.len() >= MAX_LINE_CELLS || !self.make_room() {
                break;
            }
            self.open.push(Cell::new(' ', false, Role::Ink));
            index += 1;
            at_col += 1;
        }
        self.at = index;
        if self.cells() > MAX_CELLS {
            self.trim();
        }
    }

    /// EL: erases the cursor's row from the cursor on (`0`), up to and with
    /// it (`1`) or whole (`2`); the cursor stays.
    pub fn erase_in_row(&mut self, mode: u16) {
        self.caret = None;
        let start = self.row_start().min(self.open.len());
        let at = self.at.min(self.open.len());
        let blank = Cell::new(' ', false, Role::Ink);
        match mode {
            0 => self.open.truncate(at),
            1 => {
                let end = (at + 1).min(self.open.len());
                self.open[start..end].fill(blank);
            }
            2 => {
                self.open[start..at].fill(blank);
                self.open.truncate(at);
            }
            _ => {}
        }
    }

    /// ECH: blanks `n` cells from the cursor on; the cursor stays.
    pub fn erase_cells(&mut self, n: usize) {
        self.caret = None;
        let from = self.at.min(self.open.len());
        let to = from.saturating_add(n).min(self.open.len());
        self.open[from..to].fill(Cell::new(' ', false, Role::Ink));
    }

    /// An edit line starts on the cursor's row: what output wrote on the
    /// rows above it stays a line of its own.
    pub fn begin_edit(&mut self) {
        let start = self.row_start();
        if start > 0 {
            self.end(start, true);
        }
    }

    /// The edit line now reads `cells` (prompt first) with the caret before
    /// cell `caret`. It takes the open line's place.
    pub fn set_edit(&mut self, cells: impl IntoIterator<Item = Cell>, caret: usize) {
        self.open.clear();
        for cell in cells {
            if self.open.len() >= MAX_LINE_CELLS || !self.make_room() {
                break;
            }
            self.open.push(cell);
        }
        self.at = self.open.len();
        self.caret = Some(caret);
        if self.cells() > MAX_CELLS {
            self.trim();
        }
    }

    /// The cells of the line being edited, prompt first.
    pub fn edit(&self) -> Option<&[Cell]> {
        self.caret.map(|_| self.open.as_slice())
    }

    /// The caret was erased and the edit line redrawn in ink: it is output
    /// from now on.
    pub fn commit_edit(&mut self) {
        if self.caret.take().is_some() {
            self.committed_prompt = self
                .open
                .iter()
                .take_while(|cell| matches!(cell.role, Role::Prompt(_)))
                .count();
            for cell in &mut self.open {
                cell.role = Role::Ink;
            }
        }
    }

    /// The edit line is taken off the grid: what is written next starts in
    /// its place. False when no line is being edited.
    pub fn withdraw_edit(&mut self) -> bool {
        if self.caret.take().is_none() {
            return false;
        }
        self.open.clear();
        self.at = 0;
        true
    }

    pub fn shape(&self, cols: usize) -> Shape {
        let cols = cols.max(1);
        let open_row: usize = self.done.iter().map(|line| line_rows(line, cols)).sum();
        let end = place(&self.open, cols, |_, _, _| {});
        let cursor = place(&self.open[..self.at], cols, |_, _, _| {});
        let caret = self.caret.map(|caret| {
            let (row, col) = place_edit(&self.open, cols, caret).caret;
            (open_row + row, col)
        });
        Shape {
            rows: open_row + end.0.max(cursor.0) + 1,
            cursor: (open_row + cursor.0, cursor.1),
            open_row,
            caret,
        }
    }

    /// Lays the lines out at `cols` and reports rows `from..to`: each row
    /// once and in order, rows past the last line included, each followed
    /// by its cells and their columns.
    pub fn visit<'a>(&'a self, cols: usize, from: usize, to: usize, f: impl FnMut(Visit<'a>)) {
        self.visit_marked(cols, from, to, None, f);
    }

    /// `visit`, with the cells from `mark.0` through `mark.1` (in either
    /// order) reported as selected.
    pub fn visit_marked<'a>(
        &'a self,
        cols: usize,
        from: usize,
        to: usize,
        mark: Option<(Pos, Pos)>,
        mut f: impl FnMut(Visit<'a>),
    ) {
        let cols = cols.max(1);
        let mark = mark.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let shown = |line: u64, index: usize, cell: Cell| match mark {
            Some((a, b)) if (a..=b).contains(&Pos { line, index }) => Cell {
                role: Role::Selected,
                ..cell
            },
            _ => match self.found_at(line, index) {
                Some(now) if cell.role == Role::Ink => Cell {
                    role: if now { Role::FoundNow } else { Role::Found },
                    ..cell
                },
                _ => cell,
            },
        };
        let mut next = from;
        let mut base = 0;
        for (at, (number, line)) in (self.first..).zip(&self.done).enumerate() {
            if base >= to {
                break;
            }
            let rows = line_rows(line, cols);
            if base + rows > from {
                match line.show {
                    Show::Text => {
                        let indent = line.indent(cols);
                        let marks = RowMarks {
                            tint: self.diff_tint(number, line),
                            gutter: (indent > 0 && line.note.is_none()).then_some(line.gutter),
                            note: line.note.as_deref(),
                            first: base,
                        };
                        let end = (base + rows).min(to);
                        let mut marked = base.max(from);
                        let changed = match marks.tint {
                            Some(tint @ (Tint::Added | Tint::Removed)) if indent > 0 => {
                                self.changed_span(at).map(|span| (span, tint))
                            }
                            _ => None,
                        };
                        let bar = (marks.tint.is_none()
                            && line.gutter.is_none()
                            && line.note.is_none()
                            && self.in_difference(number))
                        .then(|| stat_bar(&line.cells))
                        .flatten();
                        let laid = place(&line.cells, cols - indent, |row, col, index| {
                            if (from..end).contains(&(base + row)) {
                                marks.up_to(base + row + 1, &mut marked, &mut next, &mut f);
                                if let Some(((a, b), tint)) = changed
                                    && (a..b).contains(&index)
                                {
                                    f(Visit::Changed(tint));
                                }
                                if bar.is_some_and(|start| index >= start) {
                                    match line.cells[index].ch {
                                        '+' => f(Visit::Dot(Tint::Added)),
                                        '-' => f(Visit::Dot(Tint::Removed)),
                                        _ => {}
                                    }
                                }
                            }
                            emit(
                                &mut next,
                                from,
                                to,
                                base + row,
                                col + indent,
                                shown(number, index, line.cells[index]),
                                &mut f,
                            );
                        });
                        marks.up_to(end, &mut marked, &mut next, &mut f);
                        laid
                    }
                    Show::Hidden | Show::Gone => (0, 0),
                    Show::Note => {
                        announce(&mut next, base + 1, &mut f);
                        if let Some(note) = line.note.as_deref() {
                            f(Visit::Note(note));
                        }
                        place_row(&line.cells, line.indent(cols), cols, |col, index| {
                            f(Visit::Cell(col, shown(number, index, line.cells[index])));
                        });
                        (0, 0)
                    }
                    Show::Fold => {
                        announce(&mut next, base + 1, &mut f);
                        f(Visit::Fold(self.fold_hidden(number)));
                        (0, 0)
                    }
                    Show::Head => {
                        announce(&mut next, base + 1, &mut f);
                        let prompt = match self.head_view(number) {
                            Some((view, prompt)) => {
                                f(Visit::Head(view));
                                prompt
                            }
                            None => 0,
                        };
                        place_head(&line.cells, prompt, cols, |col, index| {
                            f(Visit::Cell(col, shown(number, index, line.cells[index])));
                        });
                        (0, 0)
                    }
                };
            }
            base += rows;
        }
        if base < to {
            let number = self.open_line();
            place(&self.open, cols, |row, col, index| {
                emit(
                    &mut next,
                    from,
                    to,
                    base + row,
                    col,
                    shown(number, index, self.open[index]),
                    &mut f,
                );
            });
        }
        announce(&mut next, to, &mut f);
    }

    /// Where the cursor's row starts in the open line.
    fn row_start(&self) -> usize {
        if self.caret.is_some() || self.cols == 0 {
            return 0;
        }
        let (mut start, mut last_row) = (0, 0);
        let (row, _) = place(&self.open[..self.at], self.cols, |row, _, index| {
            if row != last_row {
                last_row = row;
                start = index;
            }
        });
        if row != last_row { self.at } else { start }
    }

    /// Ends the open line after its first `upto` cells; the rest of it
    /// becomes the open line. Without memory for it the line is lost.
    fn end(&mut self, upto: usize, cut: bool) {
        let mut open = core::mem::take(&mut self.open);
        let upto = upto.min(open.len());
        let mut cells = Vec::new();
        loop {
            if cells.try_reserve_exact(upto).is_ok() && self.done.try_reserve(1).is_ok() {
                cells.extend_from_slice(&open[..upto]);
                self.done_cells += upto;
                let mut line = Line::new(cells, cut, self.cols);
                let number = self.open_line();
                if self.blocks.back().is_some_and(|block| block.head == number) {
                    // The command's line, ended by the newline after it:
                    // from now on its block's head.
                    line.show = Show::Head;
                    self.reshaped = true;
                } else if self
                    .blocks
                    .back()
                    .is_some_and(|block| block.diff && block.head < number)
                {
                    self.number_line(&mut line);
                }
                self.done.push_back(line);
                break;
            }
            if !self.drop_oldest() {
                break;
            }
        }
        open.drain(..upto);
        self.at = self.at.saturating_sub(upto);
        self.open = open;
        self.trim();
    }

    /// Room for one more cell in the open line, giving up old lines first.
    fn make_room(&mut self) -> bool {
        while self.open.try_reserve(1).is_err() {
            if !self.drop_oldest() {
                return false;
            }
        }
        true
    }

    fn trim(&mut self) {
        while self.done.len() > MAX_LINES || self.cells() > MAX_CELLS {
            if !self.drop_oldest() {
                break;
            }
        }
    }

    fn drop_oldest(&mut self) -> bool {
        let Some(old) = self.done.pop_front() else {
            return false;
        };
        self.done_cells -= old.cells.len();
        self.dropped_rows += line_rows(&old, self.cols.max(1));
        self.first += 1;
        // A block whose head is gone shows the rest of its output as text.
        while self
            .blocks
            .front()
            .is_some_and(|block| block.head < self.first)
        {
            self.forget_oldest_block();
        }
        true
    }

    /// Gives up the oldest block; what is kept of its output is shown as
    /// plain text again.
    fn forget_oldest_block(&mut self) {
        if self.blocks.is_empty() {
            return;
        }
        let end = self.block_end(0);
        if let Some(old) = self.blocks.pop_front() {
            for number in old.head..end {
                if let Some(line) = self.done_line_mut(number)
                    && !matches!(line.show, Show::Text | Show::Gone)
                {
                    line.show = Show::Text;
                    self.reshaped = true;
                }
            }
            if self.picked == Some(old.head) {
                self.picked = None;
            }
        }
    }

    fn done_line_mut(&mut self, number: u64) -> Option<&mut Line> {
        let at = usize::try_from(number.checked_sub(self.first)?).ok()?;
        self.done.get_mut(at)
    }

    fn block_index(&self, head: u64) -> Option<usize> {
        self.blocks
            .binary_search_by_key(&head, |block| block.head)
            .ok()
    }

    fn block_with_head(&self, head: u64) -> Option<&Block> {
        self.block_index(head).map(|i| &self.blocks[i])
    }

    /// The index of the block line `number` belongs to (its head or its
    /// output).
    fn block_of_line(&self, number: u64) -> Option<usize> {
        match self
            .blocks
            .binary_search_by_key(&number, |block| block.head)
        {
            Ok(i) => Some(i),
            Err(0) => None,
            Err(i) => Some(i - 1),
        }
    }

    /// The first line after block `i`: the next command's line, or the
    /// open line (the prompt being edited, or output not ended yet).
    fn block_end(&self, i: usize) -> u64 {
        self.blocks
            .get(i + 1)
            .map_or_else(|| self.open_line(), |next| next.head)
    }

    /// Lines of output block `i` has kept.
    fn block_lines(&self, i: usize) -> usize {
        let head = self.blocks[i].head;
        let first = (head + 1).max(self.first);
        usize::try_from(self.block_end(i).saturating_sub(first)).unwrap_or(0)
    }

    /// What the head row of block `head` shows.
    pub fn head_view_of(&self, head: u64) -> Option<HeadView> {
        self.head_view(head).map(|(view, _)| view)
    }

    fn head_view(&self, head: u64) -> Option<(HeadView, usize)> {
        let i = self.block_index(head)?;
        let block = self.blocks[i];
        Some((
            HeadView {
                outcome: block.outcome,
                started_ms: block.started_ms,
                ended_ms: block.ended_ms,
                lines: self.block_lines(i).saturating_sub(block.noted),
                closed: block.closed,
                picked: self.picked == Some(head),
                hovered: self.hovered == Some(head),
            },
            block.prompt,
        ))
    }

    /// The tint of output line `number` of a block whose command writes
    /// a difference: a line of a hunk by its numbers, any other by how it
    /// starts (a removed `--` line is no file's name).
    fn diff_tint(&self, number: u64, line: &Line) -> Option<Tint> {
        let i = self.block_of_line(number)?;
        let block = &self.blocks[i];
        if !block.diff || number == block.head {
            return None;
        }
        match line.gutter {
            Some(Gutter { old: 0, .. }) => Some(Tint::Added),
            Some(Gutter { new: 0, .. }) => Some(Tint::Removed),
            Some(_) => None,
            None => tint_of(&line.cells),
        }
    }

    /// Whether output line `number` belongs to a block whose command
    /// writes a difference.
    fn in_difference(&self, number: u64) -> bool {
        self.block_of_line(number)
            .is_some_and(|i| self.blocks[i].diff && self.blocks[i].head != number)
    }

    /// The cells of kept line `at` (a removed or added line of a hunk)
    /// that its pair changed: the line at the same place of the run of
    /// the other kind next to it, when the two runs are as long.
    fn changed_span(&self, at: usize) -> Option<(usize, usize)> {
        let removed = |line: &Line| match line.gutter {
            Some(Gutter { old, new: 0 }) if old != 0 => Some(true),
            Some(Gutter { old: 0, new }) if new != 0 => Some(false),
            _ => None,
        };
        let line = self.done.get(at)?;
        let kind = removed(line)?;
        let run = |from: usize, step_back: bool, of: bool| -> usize {
            let mut n = 0;
            loop {
                let next = if step_back {
                    from.checked_sub(n + 1)
                } else {
                    Some(from + n)
                };
                match next.and_then(|i| self.done.get(i)) {
                    Some(l) if removed(l) == Some(of) && n <= PAIR_RUN => n += 1,
                    _ => return n,
                }
            }
        };
        let before = run(at, true, kind);
        let after = run(at + 1, false, kind);
        let (start, len) = (at - before, before + 1 + after);
        let (other, other_len) = if kind {
            (start + len, run(start + len, false, false))
        } else {
            let n = run(start, true, true);
            (start - n, n)
        };
        if len > PAIR_RUN || other_len != len {
            return None;
        }
        let pair = self.done.get(other + before)?;
        changed_words(&line.cells, &pair.cells)
    }

    /// Gives `line`, the newest block's output just ended, its numbers
    /// when it is a line of a hunk, and moves the hunk on.
    fn number_line(&mut self, line: &mut Line) {
        let (gutter, hunk) = match self.hunk {
            Some(hunk) => hunk.step(&line.cells),
            None => (None, Hunk::starting(&line.cells)),
        };
        // A hunk ends where its counts run out; the line after it may
        // start the next one.
        self.hunk = match (gutter, hunk) {
            (None, None) => Hunk::starting(&line.cells),
            _ => hunk,
        };
        line.gutter = gutter;
        if gutter.is_some() {
            let cols = line.laid.0;
            line.laid = (
                cols,
                laid_rows(&line.cells, line.cut, cols - line.indent(cols)),
            );
        }
    }

    /// Lines a fold row at line `number` stands for: itself and the hidden
    /// lines after it.
    fn fold_hidden(&self, number: u64) -> usize {
        let Some(at) = number
            .checked_sub(self.first)
            .and_then(|at| usize::try_from(at).ok())
        else {
            return 0;
        };
        1 + self
            .done
            .iter()
            .skip(at + 1)
            .take_while(|line| line.show == Show::Hidden)
            .count()
    }

    /// Shows block `i`'s lines as its state says: the head as a head; its
    /// output hidden when closed, folded in the middle when long, ended
    /// and not opened; as text otherwise.
    fn lay_block(&mut self, i: usize) {
        let block = self.blocks[i];
        let end = self.block_end(i);
        let lines = self.block_lines(i);
        // Notes are not folded: a block that has them is shown whole.
        let fold = (matches!(block.outcome, Outcome::Ended(_))
            && !block.unfolded
            && block.noted == 0
            && lines > FOLD_OVER)
            .then(|| (block.head + 1 + FOLD_HEAD as u64, end - FOLD_TAIL as u64));
        for number in block.head..end {
            let Some(line) = self.done_line_mut(number) else {
                continue;
            };
            let show = if line.show == Show::Gone {
                Show::Gone
            } else if number == block.head {
                Show::Head
            } else if block.closed {
                Show::Hidden
            } else if let Some(note) = &line.note {
                if note.wraps { Show::Text } else { Show::Note }
            } else {
                match fold {
                    Some((from, _)) if number == from => Show::Fold,
                    Some((from, to)) if (from..to).contains(&number) => Show::Hidden,
                    _ => Show::Text,
                }
            };
            if line.show != show {
                line.show = show;
                self.reshaped = true;
            }
        }
    }

    /// A command was entered: the edit line just committed is the head of
    /// a new block, from the newline after it on. Long blocks that ended
    /// well and were left as they were close to their heads first. When the
    /// line shows no command (one run without being typed there), `command`
    /// is written after its prompt, so the head names what ran.
    pub fn begin_block(&mut self, now_ms: u64, command: impl IntoIterator<Item = Cell>) {
        for i in 0..self.blocks.len() {
            let block = self.blocks[i];
            if !block.touched
                && !block.closed
                && block.outcome == Outcome::Ended(Some(0))
                && self.block_lines(i) > CLOSE_OVER
            {
                self.blocks[i].closed = true;
                self.lay_block(i);
            }
        }
        if self.blocks.len() >= MAX_BLOCKS {
            self.forget_oldest_block();
        }
        let head = self.open_line();
        if self.blocks.back().is_some_and(|block| block.head >= head) {
            return;
        }
        if self.blocks.try_reserve(1).is_err() {
            return;
        }
        let prompt = self.committed_prompt.min(self.open.len());
        if self.open[prompt..].iter().all(|cell| cell.ch == ' ') {
            self.open.truncate(prompt);
            for cell in command {
                if self.open.len() >= MAX_LINE_CELLS || !self.make_room() {
                    break;
                }
                self.open.push(Cell {
                    role: Role::Ink,
                    ..cell
                });
            }
            self.at = self.open.len();
        }
        let diff = writes_difference(&self.open[prompt..]);
        self.hunk = None;
        self.blocks.push_back(Block {
            head,
            prompt,
            diff,
            started_ms: now_ms,
            ended_ms: now_ms,
            outcome: Outcome::Running,
            closed: false,
            unfolded: false,
            touched: false,
            notes: None,
            noted: 0,
        });
        self.reshaped = true;
    }

    /// The prompt came back: the newest block, if still running, ended
    /// with `status` (when known). A long output is folded.
    pub fn end_block(&mut self, status: Option<i32>, now_ms: u64) -> bool {
        let newest = self.blocks.len().checked_sub(1);
        let mut ended = false;
        for i in 0..self.blocks.len() {
            if self.blocks[i].outcome != Outcome::Running {
                continue;
            }
            // A command entered while another still ran (`!` during a
            // job) ends with it; only the newest one's status is known.
            let status = if Some(i) == newest { status } else { None };
            self.blocks[i].outcome = Outcome::Ended(status);
            self.blocks[i].ended_ms = now_ms.max(self.blocks[i].started_ms);
            self.lay_block(i);
            ended = true;
        }
        // The head rows' facts changed.
        self.reshaped |= ended;
        ended
    }

    /// The blocks kept, oldest first.
    pub fn blocks(&self) -> impl Iterator<Item = &Block> {
        self.blocks.iter()
    }

    /// The newest block: the command entered last, for the prompt after it.
    pub fn last_block(&self) -> Option<Block> {
        self.blocks.back().copied()
    }

    /// The block whose head or output `pos` lies on.
    pub fn block_at(&self, pos: Pos) -> Option<Block> {
        self.block_of_line(pos.line).map(|i| self.blocks[i])
    }

    /// Whether line `number` is shown as a fold row.
    pub fn is_fold(&self, number: u64) -> bool {
        usize::try_from(number.saturating_sub(self.first))
            .ok()
            .and_then(|at| self.done.get(at))
            .is_some_and(|line| number >= self.first && line.show == Show::Fold)
    }

    /// Whether line `number` is a block's head row.
    pub fn is_head(&self, number: u64) -> bool {
        usize::try_from(number.saturating_sub(self.first))
            .ok()
            .and_then(|at| self.done.get(at))
            .is_some_and(|line| number >= self.first && line.show == Show::Head)
    }

    /// Closes or opens the block with head `head` by hand. A running
    /// block stays open. False when nothing changed.
    pub fn toggle_block(&mut self, head: u64) -> bool {
        let Some(i) = self.block_index(head) else {
            return false;
        };
        if self.blocks[i].outcome == Outcome::Running {
            return false;
        }
        self.blocks[i].closed = !self.blocks[i].closed;
        self.blocks[i].touched = true;
        self.lay_block(i);
        true
    }

    /// Opens the fold of the block line `number` belongs to.
    pub fn unfold(&mut self, number: u64) -> bool {
        let Some(i) = self.block_of_line(number) else {
            return false;
        };
        if self.blocks[i].unfolded {
            return false;
        }
        self.blocks[i].unfolded = true;
        self.blocks[i].touched = true;
        self.lay_block(i);
        true
    }

    /// Chooses the block before (`back`) or after the chosen one, the
    /// newest first; its head. Running blocks can be chosen too.
    pub fn pick(&mut self, back: bool) -> Option<u64> {
        let heads = || self.blocks.iter().map(|block| block.head);
        let next = match (self.picked, back) {
            (None, true) => heads().last(),
            (None, false) => None,
            (Some(at), true) => heads().take_while(|head| *head < at).last().or(Some(at)),
            (Some(at), false) => heads().find(|head| *head > at),
        };
        if next != self.picked {
            self.picked = next;
            self.reshaped = true;
        }
        self.picked
    }

    /// No block is chosen any more.
    pub fn unpick(&mut self) -> bool {
        let was = self.picked.take().is_some();
        self.reshaped |= was;
        was
    }

    pub fn picked(&self) -> Option<u64> {
        self.picked
    }

    /// Chooses the block before (`back`) or after the chosen one, the
    /// newest first, among those that ended with a status other than 0;
    /// its head. `None`, with the choice left as it was, when there is
    /// none that way.
    pub fn pick_failed(&mut self, back: bool) -> Option<u64> {
        let failed = |block: &&Block| matches!(block.outcome, Outcome::Ended(Some(s)) if s != 0);
        let mut heads = self.blocks.iter().filter(failed).map(|block| block.head);
        let next = match (self.picked, back) {
            (None, true) => heads.last(),
            (None, false) => None,
            (Some(at), true) => heads.take_while(|head| *head < at).last(),
            (Some(at), false) => heads.find(|head| *head > at),
        }?;
        if Some(next) != self.picked {
            self.picked = Some(next);
            self.reshaped = true;
        }
        Some(next)
    }

    /// The command of the block with head `head`, as it was entered: the
    /// head line without its prompt.
    pub fn block_command(&self, head: u64) -> Option<alloc::string::String> {
        let block = self.block_with_head(head)?;
        let (cells, _) = self.line(head)?;
        let text: alloc::string::String = cells
            .get(block.prompt.min(cells.len())..)?
            .iter()
            .map(|cell| cell.ch)
            .collect();
        Some(alloc::string::String::from(text.trim()))
    }

    /// The pointer is on the head `head`, or on none: a head it is on
    /// shows what it offers. False when that did not change.
    pub fn hover(&mut self, head: Option<u64>) -> bool {
        let head = head.filter(|head| self.is_head(*head));
        if head == self.hovered {
            return false;
        }
        self.hovered = head;
        self.reshaped = true;
        true
    }

    // ---- searching the kept text ----

    /// Finds `query` in the kept text from line `from` on, not minding
    /// case: output, notes and the commands of heads (their prompts left
    /// out); not the line being edited. What an earlier search opened is
    /// closed again first. The number of matches.
    pub fn find(&mut self, query: &[char], from: u64) -> usize {
        self.find_clear();
        if query.is_empty() {
            return 0;
        }
        let editing = self.caret.is_some();
        let last = if editing {
            self.open_line()
        } else {
            self.open_line() + 1
        };
        let mut found = Vec::new();
        for number in from.max(self.first)..last {
            if found.len() >= MAX_FOUND {
                break;
            }
            if self.gone(number) {
                continue;
            }
            let Some((cells, _)) = self.line(number) else {
                continue;
            };
            let start = if self.is_head(number) {
                self.block_with_head(number).map_or(0, |block| block.prompt)
            } else {
                0
            };
            matches_in(cells, start, query, |at| {
                if found.len() < MAX_FOUND {
                    found.push(Found {
                        line: number,
                        from: at,
                        to: at + query.len(),
                    });
                }
            });
        }
        let count = found.len();
        self.finding.found = found;
        self.reshaped |= count > 0;
        count
    }

    /// The search ends: no match is shown, and a block it opened closes
    /// again.
    pub fn find_clear(&mut self) {
        self.close_opened();
        self.finding.now = None;
        if !self.finding.found.is_empty() {
            self.finding.found = Vec::new();
            self.reshaped = true;
        }
    }

    /// How many matches, and which one the search stands on.
    pub fn found(&self) -> (usize, Option<usize>) {
        (self.finding.found.len(), self.finding.now)
    }

    /// Match `at`, by number from the first.
    pub fn found_one(&self, at: usize) -> Option<Found> {
        self.finding.found.get(at).copied()
    }

    /// Stands on match `at`. A match in a closed block or in the middle
    /// of a folded one opens that block until the search moves on or
    /// ends; it then stands as it stood.
    pub fn find_go(&mut self, at: usize) -> Option<Found> {
        let found = *self.finding.found.get(at)?;
        let block = self.block_of_line(found.line);
        let head = block.map(|i| self.blocks[i].head);
        if self.finding.opened.is_some_and(|o| Some(o.head) != head) {
            self.close_opened();
        }
        let hidden = usize::try_from(found.line.saturating_sub(self.first))
            .ok()
            .and_then(|at| self.done.get(at))
            .is_some_and(|line| matches!(line.show, Show::Hidden | Show::Fold));
        if let Some(i) = block
            && hidden
            && self.finding.opened.is_none()
        {
            let b = self.blocks[i];
            self.finding.opened = Some(Opened {
                head: b.head,
                closed: b.closed,
                unfolded: b.unfolded,
                touched: b.touched,
            });
            self.blocks[i].closed = false;
            self.blocks[i].unfolded = true;
            self.lay_block(i);
        }
        self.finding.now = Some(at);
        self.reshaped = true;
        Some(found)
    }

    /// The block the search opened stands as it stood again.
    fn close_opened(&mut self) {
        let Some(opened) = self.finding.opened.take() else {
            return;
        };
        if let Some(i) = self.block_index(opened.head) {
            self.blocks[i].closed = opened.closed;
            self.blocks[i].unfolded = opened.unfolded;
            self.blocks[i].touched = opened.touched;
            self.lay_block(i);
        }
    }

    /// The row each match starts on at `cols`, in the order of the
    /// matches; a match in a hidden line lies where the next shown row
    /// starts.
    pub fn found_rows(&self, cols: usize) -> Vec<usize> {
        let cols = cols.max(1);
        let found = &self.finding.found;
        let mut rows = Vec::with_capacity(found.len());
        let mut base = 0;
        let mut next = 0;
        for (number, line) in (self.first..).zip(&self.done) {
            while next < found.len() && found[next].line == number {
                let row = if line.show == Show::Text && line.gutter.is_none() && line.note.is_none()
                {
                    let mut row = None;
                    let at = found[next].from;
                    place(&line.cells, cols, |r, _, i| {
                        if i == at && row.is_none() {
                            row = Some(r);
                        }
                    });
                    row.unwrap_or(0)
                } else {
                    0
                };
                rows.push(base + row);
                next += 1;
            }
            base += line_rows(line, cols);
        }
        while next < found.len() {
            rows.push(base);
            next += 1;
        }
        rows
    }

    /// The match nearest above row `row` (on or before it); the first one
    /// below when none is above.
    pub fn found_near(&self, cols: usize, row: usize) -> Option<usize> {
        let rows = self.found_rows(cols);
        if rows.is_empty() {
            return None;
        }
        Some(rows.iter().rposition(|r| *r <= row).unwrap_or(0))
    }

    /// Whether cell `index` of line `line` is in a match, and whether in
    /// the one the search stands on.
    fn found_at(&self, line: u64, index: usize) -> Option<bool> {
        let found = &self.finding.found;
        if found.is_empty() {
            return None;
        }
        let at = found.partition_point(|f| (f.line, f.to) <= (line, index));
        let f = found.get(at)?;
        (f.line == line && f.from <= index).then_some(self.finding.now == Some(at))
    }

    /// The output of the block with head `head` as text, lines joined as
    /// `text` joins them; hidden lines included.
    pub fn block_text(&self, head: u64) -> Option<alloc::string::String> {
        let i = self.block_index(head)?;
        let end = self.block_end(i);
        let first = (head + 1).max(self.first);
        if first >= end {
            return Some(alloc::string::String::new());
        }
        let (last_cells, _) = self.line(end - 1)?;
        Some(self.text(
            Pos {
                line: first,
                index: 0,
            },
            Pos {
                line: end - 1,
                index: last_cells.len(),
            },
        ))
    }

    /// Whether line `number` is a note that newer notes replaced.
    fn gone(&self, number: u64) -> bool {
        number
            .checked_sub(self.first)
            .and_then(|at| usize::try_from(at).ok())
            .and_then(|at| self.done.get(at))
            .is_some_and(|line| line.show == Show::Gone)
    }

    /// Shows `notes` (each its text and what it notes) as the last rows of
    /// the newest block, the one with head `head`, in place of the notes it
    /// showed before. When output came after those, they are given up
    /// where they are and the new ones follow the output. False when
    /// `head` is not the newest block's.
    pub fn set_notes(
        &mut self,
        head: u64,
        notes: impl IntoIterator<Item = (Vec<Cell>, Note)>,
    ) -> bool {
        let Some(i) = self.block_index(head) else {
            return false;
        };
        if i + 1 != self.blocks.len() {
            return false;
        }
        // Output left unended goes on its own line first, unless it is
        // the line being edited.
        if self.caret.is_none() && !self.open.is_empty() {
            self.newline();
        }
        let Some(i) = self.block_index(head) else {
            return false;
        };
        if let Some((from, to)) = self.blocks[i].notes {
            if to == self.open_line() {
                // The notes are the block's last lines: they go.
                while self.open_line() > from.max(self.first) {
                    let Some(old) = self.done.pop_back() else {
                        break;
                    };
                    self.done_cells -= old.cells.len();
                    self.blocks[i].noted = self.blocks[i].noted.saturating_sub(1);
                }
            } else {
                for number in from..to {
                    if let Some(line) = self.done_line_mut(number) {
                        line.show = Show::Gone;
                    }
                }
            }
        }
        let first = self.open_line();
        let closed = self.blocks[i].closed;
        let mut added = 0;
        for (cells, note) in notes {
            if self.done.try_reserve(1).is_err() {
                break;
            }
            let show = if closed {
                Show::Hidden
            } else if note.wraps {
                Show::Text
            } else {
                Show::Note
            };
            self.done_cells += cells.len();
            let mut line = Line::new(cells, false, self.cols);
            line.show = show;
            line.note = Some(alloc::boxed::Box::new(note));
            let cols = line.laid.0;
            line.laid = (
                cols,
                laid_rows(&line.cells, false, cols - line.indent(cols)),
            );
            self.done.push_back(line);
            added += 1;
        }
        self.blocks[i].notes = Some((first, first + added as u64));
        self.blocks[i].noted += added;
        self.reshaped = true;
        self.trim();
        true
    }

    /// Shows `cells` as a note of its own after the newest output, above
    /// the line being edited: something the shell was told that no command
    /// wrote. No block's notes replace it. While a command runs nothing is
    /// added (false), so that it never lands in the middle of its output.
    pub fn add_note(&mut self, cells: Vec<Cell>, note: Note) -> bool {
        if self
            .blocks
            .back()
            .is_some_and(|block| block.outcome == Outcome::Running)
        {
            return false;
        }
        if self.caret.is_none() && !self.open.is_empty() {
            self.newline();
        }
        if self.done.try_reserve(1).is_err() {
            return false;
        }
        let show = if note.wraps { Show::Text } else { Show::Note };
        self.done_cells += cells.len();
        let mut line = Line::new(cells, false, self.cols);
        line.show = show;
        line.note = Some(alloc::boxed::Box::new(note));
        let cols = line.laid.0;
        line.laid = (
            cols,
            laid_rows(&line.cells, false, cols - line.indent(cols)),
        );
        self.done.push_back(line);
        // A block that has notes is not folded over them.
        if let Some(last) = self.blocks.back_mut() {
            last.noted += 1;
        }
        self.reshaped = true;
        self.trim();
        true
    }

    /// Whether rows came to be shown differently since the last call: the
    /// grid is then to be drawn again from the lines.
    pub fn take_reshaped(&mut self) -> bool {
        core::mem::take(&mut self.reshaped)
    }
}

impl Default for Lines {
    fn default() -> Self {
        Self::new()
    }
}

/// What each row of a shown line is reported with before its cells.
struct RowMarks<'a> {
    tint: Option<Tint>,
    /// The line's numbers, when its rows have a gutter.
    gutter: Option<Option<Gutter>>,
    /// The note a wrapping note line is, reported on its first row.
    note: Option<&'a Note>,
    /// The line's first row: the only one its numbers are on.
    first: usize,
}

impl<'a> RowMarks<'a> {
    /// Reports rows from `*marked` up to `upto`, each with its marks, so a
    /// row's marks come before its own cells and after the last row's.
    fn up_to(
        &self,
        upto: usize,
        marked: &mut usize,
        next: &mut usize,
        f: &mut impl FnMut(Visit<'a>),
    ) {
        if self.tint.is_none() && self.gutter.is_none() && self.note.is_none() {
            return;
        }
        while *marked < upto {
            announce(next, *marked + 1, f);
            if let Some(tint) = self.tint {
                f(Visit::Tint(tint));
            }
            if let Some(numbers) = self.gutter {
                f(Visit::Gutter(numbers.filter(|_| *marked == self.first)));
            }
            if let Some(note) = self.note
                && *marked == self.first
            {
                f(Visit::Note(note));
            }
            *marked += 1;
        }
    }
}

fn announce<'a>(next: &mut usize, upto: usize, f: &mut impl FnMut(Visit<'a>)) {
    while *next < upto {
        f(Visit::Row(*next));
        *next += 1;
    }
}

fn emit<'a>(
    next: &mut usize,
    from: usize,
    to: usize,
    row: usize,
    col: usize,
    cell: Cell,
    f: &mut impl FnMut(Visit<'a>),
) {
    if row < from || row >= to {
        return;
    }
    announce(next, row + 1, f);
    f(Visit::Cell(col, cell));
}

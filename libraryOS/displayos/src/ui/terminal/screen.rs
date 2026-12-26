//! The screen of a program that draws: rows times columns of cells, a
//! cursor that goes anywhere on it, and the alternate screen.
//!
//! The terminal shows its output as logical lines (`lines`), which suits a
//! program that writes line after line. A program that draws (an editor, a
//! list that it keeps up to date, a question it asks again in place) moves
//! the cursor up and over and writes over what it wrote; for that, the
//! terminal keeps a screen as such a terminal does, and shows it in place
//! of the lines while the program runs (`screen_surface`).
//!
//! What it takes is what `vt::Parser` reads, as xterm takes it: cursor
//! moves, erasing, inserting and deleting characters and lines, the scroll
//! region, SGR (`ansi::sgr`), tab stops, wrapping at the right edge,
//! DEC's line-drawing characters, the alternate screen, the modes a
//! program sets and asks for, the window's title, and the answers to what
//! it asks (where the cursor is, what the terminal is, its size, its
//! colors). What it does not take is counted by kind (`Stats`), never
//! acted on in part.
//!
//! The screen starts below what the terminal showed before the program:
//! the rows above the cursor are not the program's (`foreign`). They scroll
//! away first, as on any terminal; a program that wants the rows themselves
//! (it clears the screen, goes to its top, sets a scroll region over them)
//! gets the whole screen at once: those rows scroll away first
//! (`claim`).
//!
//! Every change marks the cells it touched (`take_dirty`), so that only
//! those are drawn again; rows that scroll off the top of the main screen
//! are handed on in order (`take_scrolls`), so that they join the lines.
//! Nothing grows without a bound: the size is capped, and answers, combined
//! marks and rows waiting to be handed on are too.
//!
//! Pure (alloc only), so host tests include it by path.

use super::ansi::{Faces, Pen, sgr};
use super::lines::{Cell, Lines};
use super::vt::{Csi, Perform, Skip};
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// The widest and tallest screen kept: about 4 MiB of cells each for the
/// main and the alternate screen.
pub const MAX_COLS: usize = 1024;
pub const MAX_ROWS: usize = 512;
/// Bytes of answers waiting to be sent to the program; more are dropped.
pub const REPLY_MAX: usize = 4096;
/// Characters of a title kept.
pub const TITLE_MAX: usize = 256;
/// Rows that scrolled off the top kept until they are taken.
pub const GONE_MAX: usize = 4096;
/// Combining characters kept on one cell.
const MARKS_PER_CELL: usize = 2;

/// In `GridCell::flags`.
const WIDE: u8 = 0x01;
/// The right half of a wide character: it shows nothing of its own.
const SPACER: u8 = 0x02;
/// The row keeps combining characters for this cell.
const MARKED: u8 = 0x04;
/// `Faces` stand in the high bits.
const FACES_SHIFT: u32 = 4;

/// One cell: its character, the pen it was written in, and whether it is
/// one half of a wide character. 8 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub ch: char,
    pen: [u8; 3],
    flags: u8,
}

const _: () = assert!(core::mem::size_of::<GridCell>() == 8);

impl GridCell {
    pub const BLANK: Self = Self {
        ch: ' ',
        pen: Pen::PLAIN.to_bytes(),
        flags: 0,
    };

    /// A cell erased with `pen`: blank, on the pen's ground.
    pub const fn erased(pen: Pen) -> Self {
        Self {
            ch: ' ',
            pen: pen.ground_only().to_bytes(),
            flags: 0,
        }
    }

    const fn written(ch: char, pen: Pen, faces: Faces, flags: u8) -> Self {
        Self {
            ch,
            pen: pen.to_bytes(),
            flags: flags | (faces.bits() << FACES_SHIFT),
        }
    }

    pub const fn pen(self) -> Pen {
        Pen::from_bytes(self.pen)
    }

    pub const fn faces(self) -> Faces {
        Faces::from_bits(self.flags >> FACES_SHIFT)
    }

    /// The left half of a wide character.
    pub const fn wide(self) -> bool {
        self.flags & WIDE != 0
    }

    /// The right half of a wide character.
    pub const fn spacer(self) -> bool {
        self.flags & SPACER != 0
    }

    pub const fn marked(self) -> bool {
        self.flags & MARKED != 0
    }

    /// Nothing written: a blank on the terminal's own ground.
    pub fn is_blank(self) -> bool {
        self.ch == ' ' && self.pen().bg().is_none() && !self.pen().reverse() && !self.marked()
    }
}

/// One row of the screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    cells: Vec<GridCell>,
    /// What is written on it goes on in the next row: the cursor wrapped
    /// at the right edge.
    pub wrapped: bool,
    /// Combining characters, by column, in the order they came.
    marks: Vec<(u16, char)>,
}

impl Row {
    fn blank(cols: usize, cell: GridCell) -> Option<Self> {
        let mut cells = Vec::new();
        cells.try_reserve_exact(cols).ok()?;
        cells.resize(cols, cell);
        Some(Self {
            cells,
            wrapped: false,
            marks: Vec::new(),
        })
    }

    fn clear(&mut self, cell: GridCell) {
        self.cells.fill(cell);
        self.wrapped = false;
        self.marks.clear();
    }

    pub fn cells(&self) -> &[GridCell] {
        &self.cells
    }

    /// The combining characters on column `col`.
    pub fn marks_at(&self, col: usize) -> impl Iterator<Item = char> + '_ {
        self.marks
            .iter()
            .filter(move |(at, _)| usize::from(*at) == col)
            .map(|(_, ch)| *ch)
    }

    /// The columns before the first blank that has only blanks after it.
    pub fn text_end(&self) -> usize {
        self.cells
            .iter()
            .rposition(|cell| !cell.is_blank())
            .map_or(0, |at| at + 1)
    }

    /// The text of the row, without the blanks at its end: wide
    /// characters once, combining characters after theirs.
    pub fn text(&self) -> String {
        let mut text = String::new();
        for (col, cell) in self.cells[..self.text_end()].iter().enumerate() {
            if cell.spacer() {
                continue;
            }
            text.push(cell.ch);
            if cell.marked() {
                text.extend(self.marks_at(col));
            }
        }
        text
    }

    fn drop_marks(&mut self, from: usize, to: usize) {
        if self.marks.is_empty() {
            return;
        }
        self.marks
            .retain(|(at, _)| !(from..to).contains(&usize::from(*at)));
    }
}

/// The cursor and what writing at it uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Cursor {
    row: usize,
    col: usize,
    pen: Pen,
    faces: Faces,
    /// A character was written in the last column: the next one goes to
    /// the start of the next row (with autowrap).
    pending_wrap: bool,
}

/// What DECSC keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Saved {
    cursor: Cursor,
    origin: bool,
    graphics: [bool; 2],
    shift: usize,
}

/// The modes a program sets, and the terminal acts on or reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    /// DECAWM: a character past the right edge goes on the next row.
    pub autowrap: bool,
    /// DECOM: rows are counted from the scroll region's top.
    pub origin: bool,
    /// IRM: characters push what stands at the cursor to the right.
    pub insert: bool,
    /// LNM: a line feed also returns to the first column.
    pub newline: bool,
    /// DECTCEM.
    pub cursor_visible: bool,
    /// DECCKM: the cursor keys send `ESC O` instead of `ESC [`.
    pub app_cursor: bool,
    /// DECKPAM: the keypad sends its own sequences.
    pub app_keypad: bool,
    /// 2004: what is pasted is put between `ESC[200~` and `ESC[201~`.
    pub bracketed_paste: bool,
    /// 2026: the program draws a frame; it is shown once it is whole.
    pub synchronized: bool,
    /// 1004: the program is told when the terminal gains and loses the
    /// keyboard (`CSI I`, `CSI O`).
    pub focus_events: bool,
    /// The mouse reporting asked for last (9, 1000, 1002, 1003), 0 for
    /// none: what the terminal reports of the pointer (`keys::mouse`).
    pub mouse: u16,
    /// 1006: mouse reports in SGR's form (`CSI < b ; x ; y M`).
    pub mouse_sgr: bool,
    /// DECSCNM: the whole screen in reverse. Kept, not drawn.
    pub reverse_video: bool,
    /// DECSCUSR: the cursor's shape (0..=6). Kept; the cursor is a block.
    pub cursor_shape: u8,
}

impl Modes {
    pub const START: Self = Self {
        autowrap: true,
        origin: false,
        insert: false,
        newline: false,
        cursor_visible: true,
        app_cursor: false,
        app_keypad: false,
        bracketed_paste: false,
        synchronized: false,
        focus_events: false,
        mouse: 0,
        mouse_sgr: false,
        reverse_video: false,
        cursor_shape: 0,
    };
}

/// A sequence the screen read and did not act on, as a short signature:
/// what introduced it (`[` CSI, `]` OSC, `E` ESC, `h` a mode set or reset),
/// its private marker, intermediate bytes and final byte, and its first
/// parameter (an OSC's number, a mode's).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub kind: u8,
    pub private: u8,
    pub intermediates: [u8; 2],
    pub final_byte: u8,
    pub first: u16,
}

impl Seen {
    pub const NONE: Self = Self {
        kind: 0,
        private: 0,
        intermediates: [0; 2],
        final_byte: 0,
        first: 0,
    };

    /// As it would be written, `CSI ? 1000 h`.
    pub fn describe(&self) -> String {
        let mut text = String::new();
        let byte = |text: &mut String, b: u8| {
            if b != 0 {
                text.push(char::from(b));
            }
        };
        match self.kind {
            b'[' | b'h' => {
                text.push_str("CSI ");
                byte(&mut text, self.private);
                text.push_str(&alloc::format!("{}", self.first));
                for b in self.intermediates {
                    byte(&mut text, b);
                }
                byte(&mut text, self.final_byte);
            }
            b']' => text.push_str(&alloc::format!("OSC {}", self.first)),
            _ => {
                text.push_str("ESC ");
                for b in self.intermediates {
                    byte(&mut text, b);
                }
                byte(&mut text, self.final_byte);
            }
        }
        text
    }
}

/// Distinct sequences kept with their counts.
pub const SEEN_KINDS: usize = 8;

/// What the screen read and did not act on, by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// CSI, ESC and OSC sequences the terminal does not take.
    pub csi: u32,
    pub esc: u32,
    pub osc: u32,
    /// Modes set or reset that the terminal does not act on (the mouse,
    /// for one).
    pub modes: u32,
    pub dcs: u32,
    pub strings: u32,
    pub malformed: u32,
    pub too_long: u32,
    pub cancelled: u32,
    pub unended: u32,
    pub bad_utf8: u32,
    /// Answers that found no room, combining characters past what a cell
    /// keeps, rows that scrolled off and could not be kept.
    pub replies_dropped: u32,
    pub marks_dropped: u32,
    pub rows_lost: u32,
    /// The sequences not acted on, the most frequent kept.
    pub seen: [(Seen, u32); SEEN_KINDS],
}

impl Stats {
    pub const EMPTY: Self = Self {
        csi: 0,
        esc: 0,
        osc: 0,
        modes: 0,
        dcs: 0,
        strings: 0,
        malformed: 0,
        too_long: 0,
        cancelled: 0,
        unended: 0,
        bad_utf8: 0,
        replies_dropped: 0,
        marks_dropped: 0,
        rows_lost: 0,
        seen: [(Seen::NONE, 0); SEEN_KINDS],
    };

    pub fn total(&self) -> u64 {
        [
            self.csi,
            self.esc,
            self.osc,
            self.modes,
            self.dcs,
            self.strings,
            self.malformed,
            self.too_long,
            self.cancelled,
            self.unended,
            self.bad_utf8,
        ]
        .iter()
        .map(|n| u64::from(*n))
        .sum()
    }

    fn note(&mut self, seen: Seen) {
        if let Some(slot) = self.seen.iter_mut().find(|(s, n)| *n > 0 && *s == seen) {
            slot.1 = slot.1.saturating_add(1);
            return;
        }
        // A new one takes an empty place, or that of the rarest.
        let slot = self
            .seen
            .iter_mut()
            .min_by_key(|(_, n)| *n)
            .expect("SEEN_KINDS > 0");
        *slot = (seen, 1);
    }

    /// Adds `other`'s counts to these.
    pub fn add(&mut self, other: &Stats) {
        let pairs: [(&mut u32, u32); 14] = [
            (&mut self.csi, other.csi),
            (&mut self.esc, other.esc),
            (&mut self.osc, other.osc),
            (&mut self.modes, other.modes),
            (&mut self.dcs, other.dcs),
            (&mut self.strings, other.strings),
            (&mut self.malformed, other.malformed),
            (&mut self.too_long, other.too_long),
            (&mut self.cancelled, other.cancelled),
            (&mut self.unended, other.unended),
            (&mut self.bad_utf8, other.bad_utf8),
            (&mut self.replies_dropped, other.replies_dropped),
            (&mut self.marks_dropped, other.marks_dropped),
            (&mut self.rows_lost, other.rows_lost),
        ];
        for (count, more) in pairs {
            *count = count.saturating_add(more);
        }
        for (seen, n) in other.seen {
            if n == 0 {
                continue;
            }
            if let Some(slot) = self.seen.iter_mut().find(|(s, c)| *c > 0 && *s == seen) {
                slot.1 = slot.1.saturating_add(n);
            } else if let Some(slot) = self.seen.iter_mut().min_by_key(|(_, c)| *c)
                && slot.1 < n
            {
                *slot = (seen, n);
            }
        }
    }
}

/// Rows that scrolled off the top of the main screen since they were last
/// taken, oldest first: `foreign` rows that were not the program's, then
/// the program's own `rows` (as many as were kept; `lost` were not).
#[derive(Debug, Default)]
pub struct Scrolls {
    pub foreign: usize,
    pub rows: VecDeque<Row>,
    pub lost: usize,
}

impl Scrolls {
    pub fn count(&self) -> usize {
        self.foreign + self.rows.len() + self.lost
    }
}

/// A clean row in `dirty`.
const CLEAN: (u16, u16) = (u16::MAX, 0);

/// DEC Special Graphics: the line-drawing set, for `0x5F..=0x7E`.
const GRAPHICS: [char; 32] = [
    ' ', '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─',
    '⎼', '⎽', '├', '┤', '┴', '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
];

pub struct Screen {
    cols: usize,
    rows: usize,
    main: Vec<Row>,
    /// Empty until the program first asks for it.
    alt: Vec<Row>,
    alt_active: bool,
    cursor: Cursor,
    /// DECSC's, for the main screen and the alternate one.
    saved: [Option<Saved>; 2],
    /// The scroll region, inclusive.
    top: usize,
    bottom: usize,
    modes: Modes,
    tabs: Vec<bool>,
    /// G0 and G1: whether each is the line-drawing set.
    graphics: [bool; 2],
    /// Which of them is in use (SI, SO).
    shift: usize,
    /// The last character written and its width, for REP.
    last: Option<(char, usize)>,
    title: Option<String>,
    title_changed: bool,
    replies: Vec<u8>,
    /// Per row of the screen shown: the first and last column to draw
    /// again.
    dirty: Vec<(u16, u16)>,
    /// The screen shown was changed as a whole (switched, reset).
    switched: bool,
    scrolls: Scrolls,
    /// Rows at the top of the main screen that are not the program's.
    foreign: usize,
    stats: Stats,
    /// The terminal's ink and ground, for the answers to OSC 10 and 11.
    colors: [[u8; 3]; 2],
    /// A cell's size in pixels, for the answers to CSI 14 t and 16 t.
    cell_px: (u16, u16),
    /// A line feed on the main screen also returns to the first column, as
    /// a terminal's line discipline makes it (ONLCR) for a program that
    /// did not turn that off; on the alternate screen it does not.
    onlcr: bool,
    width: fn(char) -> usize,
}

impl Screen {
    /// A screen of `cols` by `rows` (capped to `MAX_COLS` and `MAX_ROWS`)
    /// with the cursor at the start of row `foreign`, below rows that are
    /// not the program's. `width` is how many columns a character takes
    /// (0 for a combining one). `None` without memory for it.
    pub fn new(cols: usize, rows: usize, foreign: usize, width: fn(char) -> usize) -> Option<Self> {
        let cols = cols.clamp(1, MAX_COLS);
        let rows = rows.clamp(1, MAX_ROWS);
        let foreign = foreign.min(rows - 1);
        let main = Self::blank_rows(cols, rows)?;
        let mut tabs = Vec::new();
        tabs.try_reserve_exact(cols).ok()?;
        tabs.extend((0..cols).map(|col| col % 8 == 0));
        let mut dirty = Vec::new();
        dirty.try_reserve_exact(rows).ok()?;
        dirty.resize(rows, CLEAN);
        Some(Self {
            cols,
            rows,
            main,
            alt: Vec::new(),
            alt_active: false,
            cursor: Cursor {
                row: foreign,
                col: 0,
                pen: Pen::PLAIN,
                faces: Faces::NONE,
                pending_wrap: false,
            },
            saved: [None, None],
            top: 0,
            bottom: rows - 1,
            modes: Modes::START,
            tabs,
            graphics: [false, false],
            shift: 0,
            last: None,
            title: None,
            title_changed: false,
            replies: Vec::new(),
            dirty,
            switched: false,
            scrolls: Scrolls::default(),
            foreign,
            stats: Stats::default(),
            colors: [[0xFF; 3], [0; 3]],
            cell_px: (8, 16),
            onlcr: false,
            width,
        })
    }

    fn blank_rows(cols: usize, rows: usize) -> Option<Vec<Row>> {
        let mut all = Vec::new();
        all.try_reserve_exact(rows).ok()?;
        for _ in 0..rows {
            all.push(Row::blank(cols, GridCell::BLANK)?);
        }
        Some(all)
    }

    /// The colors OSC 10 and 11 answer with.
    pub fn set_colors(&mut self, ink: [u8; 3], ground: [u8; 3]) {
        self.colors = [ink, ground];
    }

    /// A cell's size in pixels, for CSI 14 t and 16 t.
    pub fn set_cell_px(&mut self, width: u16, height: u16) {
        self.cell_px = (width, height);
    }

    /// Whether a line feed on the main screen also returns to the first
    /// column (ONLCR): what a program that writes `\n` on a terminal with
    /// the line discipline's defaults expects. The system keeps no line
    /// discipline for it, so the terminal does this.
    pub fn set_onlcr(&mut self, on: bool) {
        self.onlcr = on;
    }

    pub fn size(&self) -> (usize, usize) {
        (self.cols, self.rows)
    }

    /// The cursor's row and column.
    pub fn cursor(&self) -> (usize, usize) {
        (self.cursor.row, self.cursor.col)
    }

    pub fn modes(&self) -> Modes {
        self.modes
    }

    pub fn alt_active(&self) -> bool {
        self.alt_active
    }

    /// Rows at the top of the main screen that are not the program's.
    pub fn foreign(&self) -> usize {
        if self.alt_active { 0 } else { self.foreign }
    }

    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// Row `row` of the screen shown.
    pub fn row(&self, row: usize) -> &Row {
        &self.buffer()[row]
    }

    fn buffer(&self) -> &Vec<Row> {
        if self.alt_active {
            &self.alt
        } else {
            &self.main
        }
    }

    fn buffer_mut(&mut self) -> &mut Vec<Row> {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.main
        }
    }

    /// The text of the screen shown, row by row, without the blanks at
    /// the end of each row.
    pub fn text(&self) -> Vec<String> {
        self.buffer().iter().map(Row::text).collect()
    }

    // ---- what the terminal takes from the screen ----

    /// Whether something is to be drawn again.
    pub fn is_dirty(&self) -> bool {
        self.switched || self.dirty.iter().any(|&(lo, hi)| lo <= hi)
    }

    /// The cell at `row`, `col` of the screen shown is to be drawn again
    /// (something else was drawn over it).
    pub fn touch(&mut self, row: usize, col: usize) {
        self.mark(row, col, col);
    }

    /// Everything is to be drawn again.
    pub fn mark_all(&mut self) {
        let last = (self.cols - 1) as u16;
        self.dirty.fill((0, last));
    }

    /// Whether the screen shown was replaced as a whole since the last
    /// call: switched to or from the alternate screen, reset.
    pub fn take_switched(&mut self) -> bool {
        core::mem::take(&mut self.switched)
    }

    /// Hands out what is to be drawn again, row by row, as the row and
    /// its first and last column, until `budget` cells were handed out;
    /// the rest stays to be drawn. Returns how many cells were.
    pub fn take_dirty(
        &mut self,
        budget: usize,
        mut each: impl FnMut(usize, usize, usize),
    ) -> usize {
        let mut given = 0;
        for row in 0..self.rows {
            let (lo, hi) = self.dirty[row];
            if lo > hi {
                continue;
            }
            if given >= budget {
                break;
            }
            let (lo, hi) = (usize::from(lo), usize::from(hi).min(self.cols - 1));
            let room = budget - given;
            let end = hi.min(lo.saturating_add(room - 1));
            // A wide character is drawn whole.
            let end = if end < hi && self.buffer()[row].cells[end].wide() {
                end + 1
            } else {
                end
            };
            each(row, lo, end);
            given += end - lo + 1;
            self.dirty[row] = if end >= hi {
                CLEAN
            } else {
                ((end + 1) as u16, hi as u16)
            };
        }
        given
    }

    /// The rows that scrolled off the top of the main screen since the
    /// last call.
    pub fn take_scrolls(&mut self) -> Scrolls {
        core::mem::take(&mut self.scrolls)
    }

    /// What the program asked that the terminal answers, to be sent to it
    /// as if typed.
    pub fn take_replies(&mut self) -> Vec<u8> {
        core::mem::take(&mut self.replies)
    }

    /// The title the program set, once after it changed.
    pub fn take_title(&mut self) -> Option<&str> {
        if core::mem::take(&mut self.title_changed) {
            Some(self.title.as_deref().unwrap_or(""))
        } else {
            None
        }
    }

    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    /// The rows of the main screen that are the program's and hold what
    /// it wrote, from the first: up to the last that is not blank, or the
    /// cursor's when something stands before it.
    pub fn written_rows(&self) -> &[Row] {
        let from = self.foreign;
        let mut end = self.main[from..]
            .iter()
            .rposition(|row| row.text_end() > 0)
            .map_or(from, |at| from + at + 1);
        if !self.alt_active
            && self.cursor.row >= from
            && (self.cursor.col > 0 || self.cursor.pending_wrap)
        {
            end = end.max(self.cursor.row + 1);
        }
        &self.main[from..end]
    }

    // ---- the program's rows and the rows above them ----

    /// The program gets the whole screen: the rows above it that are not
    /// its own scroll away, and what it wrote moves up with the cursor.
    pub fn claim(&mut self) {
        let n = self.foreign;
        if n == 0 {
            return;
        }
        self.foreign = 0;
        for _ in 0..n {
            let row = self.main.remove(0);
            let mut row = row;
            row.clear(GridCell::BLANK);
            self.main.push(row);
        }
        self.scrolls.foreign += n;
        if !self.alt_active {
            self.cursor.row = self.cursor.row.saturating_sub(n);
            self.shift_dirty_up(n);
        }
        for saved in self.saved.iter_mut().take(1).flatten() {
            saved.cursor.row = saved.cursor.row.saturating_sub(n);
        }
    }

    /// Moves the marks of what is to be drawn up by `n` rows, with the
    /// rows: the main screen scrolled as a whole.
    fn shift_dirty_up(&mut self, n: usize) {
        let n = n.min(self.rows);
        self.dirty.drain(..n);
        let last = (self.cols - 1) as u16;
        self.dirty.resize(self.rows, (0, last));
    }

    // ---- marking ----

    fn mark(&mut self, row: usize, lo: usize, hi: usize) {
        if row >= self.rows || lo > hi {
            return;
        }
        let hi = hi.min(self.cols - 1);
        let (old_lo, old_hi) = self.dirty[row];
        self.dirty[row] = if old_lo > old_hi {
            (lo as u16, hi as u16)
        } else {
            ((lo as u16).min(old_lo), (hi as u16).max(old_hi))
        };
    }

    fn mark_rows(&mut self, from: usize, to: usize) {
        for row in from..=to.min(self.rows - 1) {
            self.mark(row, 0, self.cols - 1);
        }
    }

    fn reply(&mut self, bytes: &[u8]) {
        if self.replies.len() + bytes.len() > REPLY_MAX
            || self.replies.try_reserve(bytes.len()).is_err()
        {
            self.stats.replies_dropped = self.stats.replies_dropped.saturating_add(1);
            return;
        }
        self.replies.extend_from_slice(bytes);
    }

    // ---- writing ----

    fn print_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let ch = if self.graphics[self.shift] && ('\u{5F}'..='\u{7E}').contains(&ch) {
            GRAPHICS[ch as usize - 0x5F]
        } else {
            ch
        };
        let width = (self.width)(ch).min(2);
        if width == 0 {
            return self.combine(ch);
        }
        if self.cursor.pending_wrap && self.modes.autowrap {
            self.wrap();
        }
        let width = if width == 2 && self.cols < 2 {
            1
        } else {
            width
        };
        if width == 2 && self.cursor.col + 1 >= self.cols {
            if self.modes.autowrap {
                // It does not fit: the last column stays blank and the
                // character goes on the next row.
                let (row, col) = (self.cursor.row, self.cursor.col);
                self.erase_cells(row, col, self.cols);
                self.wrap();
            } else {
                self.cursor.col = self.cols - 2;
            }
        }
        if self.modes.insert {
            self.insert_chars(width);
        }
        let (row, col) = (self.cursor.row, self.cursor.col);
        self.put(row, col, ch, width);
        self.last = Some((ch, width));
        if col + width >= self.cols {
            self.cursor.col = self.cols - 1;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = col + width;
        }
    }

    /// Writes `ch` over the cells at `col` (two for a wide one), taking
    /// apart a wide character it covers half of.
    fn put(&mut self, row: usize, col: usize, ch: char, width: usize) {
        let end = (col + width).min(self.cols);
        self.split_wide(row, col, end);
        let (pen, faces) = (self.cursor.pen, self.cursor.faces);
        let cols = self.cols;
        let line = &mut self.buffer_mut()[row];
        line.drop_marks(col, end);
        line.cells[col] = GridCell::written(ch, pen, faces, if width == 2 { WIDE } else { 0 });
        if width == 2 && col + 1 < cols {
            line.cells[col + 1] = GridCell::written(' ', pen, faces, SPACER);
        }
        self.mark(row, col, end - 1);
    }

    /// Before cells `from..to` of `row` change: a wide character of which
    /// only one half is among them is erased whole.
    fn split_wide(&mut self, row: usize, from: usize, to: usize) {
        if from >= to {
            return;
        }
        let cols = self.cols;
        let line = &mut self.buffer_mut()[row];
        let mut lo = from;
        let mut hi = to;
        if from > 0 && line.cells[from].spacer() {
            line.cells[from - 1] = GridCell::erased(line.cells[from - 1].pen());
            lo = from - 1;
        }
        if to < cols && line.cells[to].spacer() {
            line.cells[to] = GridCell::erased(line.cells[to].pen());
            hi = to + 1;
        }
        if lo < from || hi > to {
            line.drop_marks(lo, from);
            line.drop_marks(to, hi);
            self.mark(row, lo, hi - 1);
        }
    }

    /// A character of no width: it joins the one before the cursor.
    fn combine(&mut self, ch: char) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let at = if self.cursor.pending_wrap {
            col
        } else if col > 0 {
            col - 1
        } else {
            return;
        };
        let cols = self.cols;
        let line = &mut self.buffer_mut()[row];
        let at = if line.cells[at].spacer() && at > 0 {
            at - 1
        } else {
            at
        };
        let on_cell = line
            .marks
            .iter()
            .filter(|(c, _)| usize::from(*c) == at)
            .count();
        if on_cell >= MARKS_PER_CELL
            || line.marks.len() >= cols * MARKS_PER_CELL
            || line.marks.try_reserve(1).is_err()
        {
            self.stats.marks_dropped = self.stats.marks_dropped.saturating_add(1);
            return;
        }
        line.marks.push((at as u16, ch));
        line.cells[at].flags |= MARKED;
        self.mark(row, at, at);
    }

    fn wrap(&mut self) {
        let row = self.cursor.row;
        self.buffer_mut()[row].wrapped = true;
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
        self.linefeed();
    }

    // ---- moving ----

    /// Down one row, scrolling the region at its bottom.
    fn linefeed(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.bottom {
            self.scroll_up(1);
        } else if self.cursor.row + 1 < self.rows {
            self.cursor.row += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.top {
            self.scroll_down(1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
    }

    /// The program's own rows begin at `row`: the rows above it are not
    /// its own unless it claims them.
    fn reach(&mut self, row: usize) {
        if !self.alt_active && row < self.foreign {
            self.claim();
        }
    }

    fn cursor_up(&mut self, n: usize) {
        let limit = if self.cursor.row >= self.top {
            self.top
        } else {
            0
        };
        let target = self.cursor.row.saturating_sub(n).max(limit);
        self.reach(target);
        let limit = if self.cursor.row >= self.top {
            self.top
        } else {
            0
        };
        self.cursor.row = self.cursor.row.saturating_sub(n).max(limit);
        self.cursor.pending_wrap = false;
    }

    fn cursor_down(&mut self, n: usize) {
        let limit = if self.cursor.row <= self.bottom {
            self.bottom
        } else {
            self.rows - 1
        };
        self.cursor.row = (self.cursor.row + n).min(limit);
        self.cursor.pending_wrap = false;
    }

    fn set_col(&mut self, col: usize) {
        self.cursor.col = col.min(self.cols - 1);
        self.cursor.pending_wrap = false;
    }

    /// To row `row` (from the region's top in origin mode) and column
    /// `col`, both from 0.
    fn goto(&mut self, row: usize, col: usize) {
        let row = if self.modes.origin {
            (self.top + row).min(self.bottom)
        } else {
            row.min(self.rows - 1)
        };
        self.reach(row);
        self.cursor.row = row;
        self.set_col(col);
    }

    fn home(&mut self) {
        self.goto(0, 0);
    }

    fn tab_forward(&mut self, n: usize) {
        for _ in 0..n.min(self.cols) {
            let next = (self.cursor.col + 1..self.cols).find(|&col| self.tabs[col]);
            self.cursor.col = next.unwrap_or(self.cols - 1);
        }
        self.cursor.pending_wrap = false;
    }

    fn tab_back(&mut self, n: usize) {
        for _ in 0..n.min(self.cols) {
            let previous = (0..self.cursor.col).rev().find(|&col| self.tabs[col]);
            self.cursor.col = previous.unwrap_or(0);
        }
        self.cursor.pending_wrap = false;
    }

    // ---- erasing ----

    /// Erases cells `from..to` of `row` with the pen's ground.
    fn erase_cells(&mut self, row: usize, from: usize, to: usize) {
        let to = to.min(self.cols);
        if from >= to {
            return;
        }
        self.split_wide(row, from, to);
        let blank = GridCell::erased(self.cursor.pen);
        let line = &mut self.buffer_mut()[row];
        line.cells[from..to].fill(blank);
        line.drop_marks(from, to);
        self.mark(row, from, to - 1);
    }

    fn erase_row(&mut self, row: usize) {
        let cols = self.cols;
        self.erase_cells(row, 0, cols);
        self.buffer_mut()[row].wrapped = false;
    }

    fn erase_line(&mut self, mode: u16) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        match mode {
            0 => {
                self.erase_cells(row, col, self.cols);
                self.buffer_mut()[row].wrapped = false;
            }
            1 => self.erase_cells(row, 0, col + 1),
            2 => self.erase_row(row),
            _ => return self.unknown_csi(b'K', 0, &[], mode),
        }
        self.cursor.pending_wrap = false;
    }

    fn erase_display(&mut self, mode: u16) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        match mode {
            0 => {
                self.erase_cells(row, col, self.cols);
                self.buffer_mut()[row].wrapped = false;
                for below in row + 1..self.rows {
                    self.erase_row(below);
                }
            }
            1 => {
                self.reach(0);
                let row = self.cursor.row;
                for above in 0..row {
                    self.erase_row(above);
                }
                self.erase_cells(row, 0, col + 1);
            }
            2 => {
                self.reach(0);
                for any in 0..self.rows {
                    self.erase_row(any);
                }
            }
            // The rows kept above the screen belong to the terminal's
            // lines, which the program does not erase.
            3 => {}
            _ => return self.unknown_csi(b'J', 0, &[], mode),
        }
        self.cursor.pending_wrap = false;
    }

    // ---- inserting and deleting ----

    fn insert_chars(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let n = n.min(self.cols - col);
        let cols = self.cols;
        // The wide character at the cursor and the one cut at the edge.
        self.split_wide(row, col, col + 1);
        self.split_wide(row, cols - n, cols);
        let blank = GridCell::erased(self.cursor.pen);
        let line = &mut self.buffer_mut()[row];
        line.cells[col..].rotate_right(n);
        line.cells[col..col + n].fill(blank);
        line.drop_marks(cols - n, cols);
        for (at, _) in &mut line.marks {
            if usize::from(*at) >= col {
                *at += n as u16;
            }
        }
        self.mark(row, col, cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let n = n.min(self.cols - col);
        let cols = self.cols;
        self.split_wide(row, col, col + n);
        let blank = GridCell::erased(self.cursor.pen);
        let line = &mut self.buffer_mut()[row];
        line.drop_marks(col, col + n);
        line.cells[col..].rotate_left(n);
        line.cells[cols - n..].fill(blank);
        for (at, _) in &mut line.marks {
            if usize::from(*at) >= col + n {
                *at -= n as u16;
            }
        }
        self.mark(row, col, cols - 1);
        self.cursor.pending_wrap = false;
    }

    fn erase_chars(&mut self, n: usize) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        self.erase_cells(row, col, col.saturating_add(n));
        self.cursor.pending_wrap = false;
    }

    /// A blank row for the screen: `reuse` cleared, or a new one.
    fn fresh_row(&mut self, reuse: Option<Row>) -> Option<Row> {
        let blank = GridCell::erased(self.cursor.pen);
        match reuse {
            Some(mut row) => {
                row.clear(blank);
                Some(row)
            }
            None => Row::blank(self.cols, blank),
        }
    }

    /// Scrolls rows `top..=bottom` of the screen shown up by `n`. Rows
    /// that leave the top of the main screen are handed on.
    fn scroll_region_up(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom + 1 - top);
        let whole = !self.alt_active && top == 0 && bottom == self.rows - 1;
        for _ in 0..n {
            let gone = self.buffer_mut().remove(top);
            let reuse = if !whole {
                gone
            } else if self.foreign > 0 {
                self.foreign -= 1;
                self.scrolls.foreign += 1;
                gone
            } else {
                // The program's row is kept for the lines, when there is
                // memory for a row to take its place.
                match self.fresh_row(None) {
                    Some(fresh) => match self.keep_gone(gone) {
                        None => {
                            self.buffer_mut().insert(bottom, fresh);
                            continue;
                        }
                        Some(other) => {
                            drop(fresh);
                            other
                        }
                    },
                    None => {
                        self.scrolls.lost += 1;
                        self.stats.rows_lost = self.stats.rows_lost.saturating_add(1);
                        gone
                    }
                }
            };
            let mut row = reuse;
            row.clear(GridCell::erased(self.cursor.pen));
            self.buffer_mut().insert(bottom, row);
        }
        if whole {
            self.shift_dirty_up(n);
            for saved in self.saved.iter_mut().take(1).flatten() {
                saved.cursor.row = saved.cursor.row.saturating_sub(n);
            }
        } else {
            self.mark_rows(top, bottom);
        }
    }

    /// Keeps a row that scrolled off the program's part of the main
    /// screen; gives back a row to reuse when none could be kept.
    fn keep_gone(&mut self, row: Row) -> Option<Row> {
        let mut reuse = None;
        if self.scrolls.rows.len() >= GONE_MAX {
            reuse = self.scrolls.rows.pop_front();
            self.scrolls.lost += 1;
            self.stats.rows_lost = self.stats.rows_lost.saturating_add(1);
        }
        if self.scrolls.rows.try_reserve(1).is_err() {
            self.scrolls.lost += 1;
            self.stats.rows_lost = self.stats.rows_lost.saturating_add(1);
            return Some(row);
        }
        self.scrolls.rows.push_back(row);
        reuse
    }

    fn scroll_region_down(&mut self, top: usize, bottom: usize, n: usize) {
        let n = n.min(bottom + 1 - top);
        for _ in 0..n {
            let gone = self.buffer_mut().remove(bottom);
            let Some(row) = self.fresh_row(Some(gone)) else {
                return;
            };
            self.buffer_mut().insert(top, row);
        }
        self.mark_rows(top, bottom);
    }

    fn scroll_up(&mut self, n: usize) {
        let (top, bottom) = (self.top, self.bottom);
        self.scroll_region_up(top, bottom, n);
    }

    fn scroll_down(&mut self, n: usize) {
        self.reach(self.top);
        let (top, bottom) = (self.top, self.bottom);
        self.scroll_region_down(top, bottom, n);
    }

    fn insert_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        let bottom = self.bottom;
        self.scroll_region_down(row, bottom, n);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    fn delete_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        let bottom = self.bottom;
        // Rows deleted inside the screen are not scrolled off its top.
        let n = n.min(bottom + 1 - row);
        for _ in 0..n {
            let gone = self.buffer_mut().remove(row);
            let Some(fresh) = self.fresh_row(Some(gone)) else {
                return;
            };
            self.buffer_mut().insert(bottom, fresh);
        }
        self.mark_rows(row, bottom);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    fn set_region(&mut self, top: u16, bottom: u16) {
        let top = usize::from(top.max(1)) - 1;
        let bottom = match bottom {
            0 => self.rows - 1,
            b => (usize::from(b) - 1).min(self.rows - 1),
        };
        if top >= bottom {
            return;
        }
        let whole = top == 0 && bottom == self.rows - 1;
        if !whole {
            self.reach(top);
        }
        self.top = top;
        self.bottom = bottom;
        self.home();
    }

    // ---- the alternate screen ----

    fn enter_alt(&mut self, clear: bool) {
        if self.alt_active {
            if clear {
                for row in 0..self.rows {
                    self.erase_row(row);
                }
            }
            return;
        }
        if self.alt.is_empty() {
            match Self::blank_rows(self.cols, self.rows) {
                Some(rows) => self.alt = rows,
                None => {
                    self.stats.rows_lost = self.stats.rows_lost.saturating_add(1);
                    return;
                }
            }
        } else if clear {
            for row in &mut self.alt {
                row.clear(GridCell::BLANK);
            }
        }
        // The rows above the program are kept on no screen: once it draws
        // on its own, it gets the whole main screen when it comes back.
        self.claim();
        self.alt_active = true;
        self.switched = true;
        self.mark_all();
    }

    fn leave_alt(&mut self) {
        if !self.alt_active {
            return;
        }
        self.alt_active = false;
        self.switched = true;
        self.mark_all();
    }

    // ---- saving the cursor ----

    fn save_cursor(&mut self) {
        let slot = usize::from(self.alt_active);
        self.saved[slot] = Some(Saved {
            cursor: self.cursor,
            origin: self.modes.origin,
            graphics: self.graphics,
            shift: self.shift,
        });
    }

    fn restore_cursor(&mut self) {
        let slot = usize::from(self.alt_active);
        match self.saved[slot] {
            Some(saved) => {
                self.reach(saved.cursor.row);
                // Claiming moved the rows, and the place kept with them.
                let saved = self.saved[slot].unwrap_or(saved);
                self.cursor = Cursor {
                    row: saved.cursor.row.min(self.rows - 1),
                    col: saved.cursor.col.min(self.cols - 1),
                    ..saved.cursor
                };
                self.modes.origin = saved.origin;
                self.graphics = saved.graphics;
                self.shift = saved.shift;
            }
            None => {
                self.cursor.pen = Pen::PLAIN;
                self.cursor.faces = Faces::NONE;
                self.modes.origin = false;
                self.graphics = [false, false];
                self.shift = 0;
                self.home();
            }
        }
    }

    // ---- resetting ----

    /// DECSTR: the modes and the pen as they start; the text stays.
    fn soft_reset(&mut self) {
        let keep = (
            self.modes.bracketed_paste,
            self.modes.mouse,
            self.modes.mouse_sgr,
            self.modes.focus_events,
        );
        self.modes = Modes {
            bracketed_paste: keep.0,
            mouse: keep.1,
            mouse_sgr: keep.2,
            focus_events: keep.3,
            ..Modes::START
        };
        self.top = 0;
        self.bottom = self.rows - 1;
        self.cursor.pen = Pen::PLAIN;
        self.cursor.faces = Faces::NONE;
        self.cursor.pending_wrap = false;
        self.graphics = [false, false];
        self.shift = 0;
        self.saved = [None, None];
    }

    /// RIS: as the screen started, all of it the program's.
    fn full_reset(&mut self) {
        self.leave_alt();
        self.soft_reset();
        self.modes = Modes::START;
        for (col, stop) in self.tabs.iter_mut().enumerate() {
            *stop = col % 8 == 0;
        }
        self.claim();
        for row in 0..self.rows {
            self.erase_row(row);
        }
        self.cursor.row = 0;
        self.cursor.col = 0;
        self.title = None;
        self.title_changed = true;
        self.switched = true;
    }

    // ---- what the program asks ----

    /// CPR: the cursor's row and column, from 1 (from the region in origin
    /// mode).
    fn report_cursor(&mut self, private: bool) {
        let row = if self.modes.origin {
            self.cursor.row.saturating_sub(self.top)
        } else {
            self.cursor.row
        };
        let text = alloc::format!(
            "\x1b[{}{};{}R",
            if private { "?" } else { "" },
            row + 1,
            self.cursor.col + 1
        );
        self.reply(text.as_bytes());
    }

    /// DECRQM: 1 set, 2 reset, 0 a mode the terminal does not know.
    fn report_mode(&mut self, private: bool, mode: u16) {
        let value = if private {
            match self.dec_mode(mode) {
                Some(true) => 1,
                Some(false) => 2,
                None => 0,
            }
        } else {
            match mode {
                4 => 2 - u8::from(self.modes.insert),
                20 => 2 - u8::from(self.modes.newline),
                _ => 0,
            }
        };
        let text = alloc::format!(
            "\x1b[{}{};{}$y",
            if private { "?" } else { "" },
            mode,
            value
        );
        self.reply(text.as_bytes());
    }

    /// The state of DEC mode `mode`, when the terminal acts on it.
    fn dec_mode(&self, mode: u16) -> Option<bool> {
        Some(match mode {
            1 => self.modes.app_cursor,
            6 => self.modes.origin,
            7 => self.modes.autowrap,
            25 => self.modes.cursor_visible,
            47 | 1047 | 1049 => self.alt_active,
            66 => self.modes.app_keypad,
            1004 => self.modes.focus_events,
            9 | 1000 | 1002 | 1003 => self.modes.mouse == mode,
            1006 => self.modes.mouse_sgr,
            2004 => self.modes.bracketed_paste,
            2026 => self.modes.synchronized,
            _ => return None,
        })
    }

    fn set_dec_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor = on,
            5 => self.modes.reverse_video = on,
            6 => {
                self.modes.origin = on;
                self.home();
            }
            7 => self.modes.autowrap = on,
            25 => self.modes.cursor_visible = on,
            66 => self.modes.app_keypad = on,
            1004 => self.modes.focus_events = on,
            2004 => self.modes.bracketed_paste = on,
            2026 => self.modes.synchronized = on,
            // 132 columns, autorepeat, the cursor's blinking, scrolling
            // with the wheel on the alternate screen, how Alt and Meta are
            // sent: nothing the terminal does differs.
            3 | 8 | 12 | 1007 | 1034 | 1036 | 1039 => {}
            47 | 1047 => {
                if on {
                    self.enter_alt(false);
                } else {
                    if mode == 1047 && self.alt_active {
                        for row in 0..self.rows {
                            self.erase_row(row);
                        }
                    }
                    self.leave_alt();
                }
            }
            1048 => {
                if on {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    self.save_cursor();
                    self.enter_alt(true);
                } else {
                    self.leave_alt();
                    self.restore_cursor();
                }
            }
            9 | 1000 | 1002 | 1003 => {
                self.modes.mouse = if on { mode } else { 0 };
            }
            1006 => self.modes.mouse_sgr = on,
            _ => self.unknown_mode(mode, on),
        }
    }

    fn unknown_mode(&mut self, mode: u16, on: bool) {
        self.stats.modes = self.stats.modes.saturating_add(1);
        self.stats.note(Seen {
            kind: b'h',
            private: b'?',
            intermediates: [0; 2],
            final_byte: if on { b'h' } else { b'l' },
            first: mode,
        });
    }

    fn unknown_csi(&mut self, final_byte: u8, private: u8, intermediates: &[u8], first: u16) {
        self.stats.csi = self.stats.csi.saturating_add(1);
        let mut kept = [0u8; 2];
        for (slot, b) in kept.iter_mut().zip(intermediates) {
            *slot = *b;
        }
        self.stats.note(Seen {
            kind: b'[',
            private,
            intermediates: kept,
            final_byte,
            first,
        });
    }

    fn window_op(&mut self, op: u16) {
        let text = match op {
            // The text area in characters, in pixels, a cell in pixels.
            18 => alloc::format!("\x1b[8;{};{}t", self.rows, self.cols),
            14 => alloc::format!(
                "\x1b[4;{};{}t",
                self.rows * usize::from(self.cell_px.1),
                self.cols * usize::from(self.cell_px.0)
            ),
            16 => alloc::format!("\x1b[6;{};{}t", self.cell_px.1, self.cell_px.0),
            // Keeping titles on a stack: there is one title.
            22 | 23 => return,
            _ => return self.unknown_csi(b't', 0, &[], op),
        };
        self.reply(text.as_bytes());
    }

    fn osc_dispatch(&mut self, data: &[u8], cut: bool) {
        let (number, text) = match data.iter().position(|b| *b == b';') {
            Some(at) => (&data[..at], &data[at + 1..]),
            None => (data, &data[data.len()..]),
        };
        let number = core::str::from_utf8(number)
            .ok()
            .and_then(|n| n.parse::<u16>().ok());
        let unknown = |screen: &mut Self, first: u16| {
            screen.stats.osc = screen.stats.osc.saturating_add(1);
            screen.stats.note(Seen {
                kind: b']',
                first,
                ..Seen::default()
            });
        };
        match number {
            Some(0 | 2) if !cut => {
                let title: String = String::from_utf8_lossy(text)
                    .chars()
                    .filter(|ch| !ch.is_control())
                    .take(TITLE_MAX)
                    .collect();
                self.title = Some(title);
                self.title_changed = true;
            }
            // The icon's name: there is no icon.
            Some(1) => {}
            Some(n @ (10 | 11 | 12)) if text == b"?" => {
                let [r, g, b] = match n {
                    11 => self.colors[1],
                    _ => self.colors[0],
                };
                let wide = |v: u8| u16::from(v) * 0x101;
                let text = alloc::format!(
                    "\x1b]{n};rgb:{:04x}/{:04x}/{:04x}\x1b\\",
                    wide(r),
                    wide(g),
                    wide(b)
                );
                self.reply(text.as_bytes());
            }
            Some(n) => unknown(self, n),
            None => unknown(self, u16::MAX),
        }
    }
}

impl Perform for Screen {
    fn print(&mut self, ch: char) {
        self.print_char(ch);
    }

    fn execute(&mut self, control: u8) {
        match control {
            // The bell: nothing rings.
            0x07 => {}
            0x08 => {
                if self.cursor.pending_wrap {
                    self.cursor.pending_wrap = false;
                }
                self.cursor.col = self.cursor.col.saturating_sub(1);
            }
            0x09 => self.tab_forward(1),
            0x0A..=0x0C => {
                self.linefeed();
                if self.modes.newline || (control == 0x0A && self.onlcr && !self.alt_active) {
                    self.cursor.col = 0;
                }
            }
            0x0D => {
                self.cursor.col = 0;
                self.cursor.pending_wrap = false;
            }
            0x0E => self.shift = 1,
            0x0F => self.shift = 0,
            _ => {}
        }
    }

    fn csi(&mut self, csi: &Csi<'_>) {
        let p = csi.params;
        let n = |i: usize| usize::from(p.or(i, 1));
        match (csi.private, csi.intermediates, csi.final_byte) {
            (0, [], b'@') => self.insert_chars(n(0)),
            (0, [], b'A') => self.cursor_up(n(0)),
            (0, [], b'B' | b'e') => self.cursor_down(n(0)),
            (0, [], b'C' | b'a') => {
                let col = self.cursor.col.saturating_add(n(0));
                self.set_col(col);
            }
            (0, [], b'D') => {
                let col = self.cursor.col.saturating_sub(n(0));
                self.set_col(col);
            }
            (0, [], b'E') => {
                self.cursor_down(n(0));
                self.cursor.col = 0;
            }
            (0, [], b'F') => {
                self.cursor_up(n(0));
                self.cursor.col = 0;
            }
            (0, [], b'G' | b'`') => self.set_col(n(0) - 1),
            (0, [], b'H' | b'f') => self.goto(n(0) - 1, n(1) - 1),
            (0, [], b'I') => self.tab_forward(n(0)),
            (0 | b'?', [], b'J') => self.erase_display(p.get(0)),
            (0 | b'?', [], b'K') => self.erase_line(p.get(0)),
            (0, [], b'L') => self.insert_lines(n(0)),
            (0, [], b'M') => self.delete_lines(n(0)),
            (0, [], b'P') => self.delete_chars(n(0)),
            (0, [], b'S') => self.scroll_up(n(0)),
            (0, [], b'T') if p.len() <= 1 => self.scroll_down(n(0)),
            (0, [], b'X') => self.erase_chars(n(0)),
            (0, [], b'Z') => self.tab_back(n(0)),
            (0, [], b'b') => {
                if let Some((ch, _)) = self.last {
                    for _ in 0..n(0).min(self.cols * self.rows) {
                        self.print_char(ch);
                    }
                }
            }
            (0, [], b'c') if p.get(0) == 0 => self.reply(b"\x1b[?62;22c"),
            (b'>', [], b'c') if p.get(0) == 0 => self.reply(b"\x1b[>1;10;0c"),
            (0, [], b'd') => {
                let col = self.cursor.col;
                self.goto(n(0) - 1, col);
            }
            (0, [], b'g') => match p.get(0) {
                0 => {
                    let col = self.cursor.col;
                    self.tabs[col] = false;
                }
                3 => self.tabs.fill(false),
                other => self.unknown_csi(b'g', 0, &[], other),
            },
            (0, [], b'h' | b'l') => {
                let on = csi.final_byte == b'h';
                for &mode in p.values() {
                    match mode {
                        4 => self.modes.insert = on,
                        20 => self.modes.newline = on,
                        _ => self.unknown_csi(csi.final_byte, 0, &[], mode),
                    }
                }
            }
            (b'?', [], b'h' | b'l') => {
                let on = csi.final_byte == b'h';
                for &mode in p.values() {
                    self.set_dec_mode(mode, on);
                }
            }
            (0, [], b'm') => {
                let (pen, faces) = sgr(self.cursor.pen, self.cursor.faces, p.values(), p.parts());
                self.cursor.pen = pen;
                self.cursor.faces = faces;
            }
            (0, [], b'n') => match p.get(0) {
                5 => self.reply(b"\x1b[0n"),
                6 => self.report_cursor(false),
                other => self.unknown_csi(b'n', 0, &[], other),
            },
            (b'?', [], b'n') if p.get(0) == 6 => self.report_cursor(true),
            (0, [], b'r') => self.set_region(p.get(0), p.get(1)),
            (0, [], b's') if p.is_empty() => self.save_cursor(),
            (0, [], b'u') if p.is_empty() => self.restore_cursor(),
            (0, [], b't') => self.window_op(p.get(0)),
            (0, [b'!'], b'p') => self.soft_reset(),
            (b'?', [b'$'], b'p') => self.report_mode(true, p.get(0)),
            (0, [b'$'], b'p') => self.report_mode(false, p.get(0)),
            (0, [b' '], b'q') => self.modes.cursor_shape = p.get(0).min(6) as u8,
            (b'>', [], b'q') => self.reply(b"\x1bP>|Kagiroi\x1b\\"),
            _ => self.unknown_csi(csi.final_byte, csi.private, csi.intermediates, p.get(0)),
        }
    }

    fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
        match (intermediates, final_byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.linefeed(),
            ([], b'E') => {
                self.linefeed();
                self.cursor.col = 0;
            }
            ([], b'M') => self.reverse_index(),
            ([], b'H') => {
                let col = self.cursor.col;
                self.tabs[col] = true;
            }
            ([], b'c') => self.full_reset(),
            ([], b'=') => self.modes.app_keypad = true,
            ([], b'>') => self.modes.app_keypad = false,
            // ST on its own, after a string the parser ended.
            ([], b'\\') => {}
            ([b'(' | b')'], set) => {
                let slot = usize::from(intermediates[0] == b')');
                self.graphics[slot] = set == b'0';
            }
            // G2 and G3 are never shifted in.
            ([b'*' | b'+'], _) => {}
            // UTF-8 chosen or left: it is always UTF-8.
            ([b'%'], b'G' | b'@') => {}
            ([b'#'], b'8') => {
                self.reach(0);
                let fill = GridCell::written('E', Pen::PLAIN, Faces::NONE, 0);
                for row in 0..self.rows {
                    let line = &mut self.buffer_mut()[row];
                    line.cells.fill(fill);
                    line.marks.clear();
                    line.wrapped = false;
                }
                self.top = 0;
                self.bottom = self.rows - 1;
                self.mark_all();
                self.home();
            }
            _ => {
                self.stats.esc = self.stats.esc.saturating_add(1);
                let mut kept = [0u8; 2];
                for (slot, b) in kept.iter_mut().zip(intermediates) {
                    *slot = *b;
                }
                self.stats.note(Seen {
                    kind: b'E',
                    intermediates: kept,
                    final_byte,
                    ..Seen::default()
                });
            }
        }
    }

    fn osc(&mut self, data: &[u8], cut: bool) {
        self.osc_dispatch(data, cut);
    }

    fn skipped(&mut self, what: Skip) {
        let count = match what {
            Skip::Dcs => &mut self.stats.dcs,
            Skip::String => &mut self.stats.strings,
            Skip::Malformed => &mut self.stats.malformed,
            Skip::TooLong => &mut self.stats.too_long,
            Skip::Cancelled => &mut self.stats.cancelled,
            Skip::Unended => &mut self.stats.unended,
            Skip::BadUtf8 => &mut self.stats.bad_utf8,
        };
        *count = count.saturating_add(1);
    }
}

/// Puts `row` in `lines` as output, after what they hold: its characters
/// up to the blanks at its end, a wide one once, a hidden one as a blank.
/// A row that wrapped goes on in the next one; any other ends its line.
/// Combining characters are left out: a cell of the lines has no room for
/// them.
pub fn commit_row(lines: &mut Lines, row: &Row) {
    let end = if row.wrapped {
        row.cells.len()
    } else {
        row.text_end()
    };
    for cell in &row.cells[..end] {
        if cell.spacer() {
            continue;
        }
        let ch = if cell.faces().has(Faces::CONCEAL) {
            ' '
        } else {
            cell.ch
        };
        lines.put(Cell::written(ch, cell.wide(), cell.pen()));
    }
    if !row.wrapped {
        lines.newline();
    }
}

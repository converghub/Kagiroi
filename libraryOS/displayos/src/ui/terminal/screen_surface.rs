//! The screen of a program that draws, shown on the terminal's grid.
//!
//! A program started to draw (`run --tty`) marks the terminal's output
//! (`pty::Mark`): from that place on, what it writes goes to a
//! `screen::Screen` of the size it was told instead of to the lines. Each
//! draw takes in a bounded part of the output and draws again only the
//! cells that changed, as many as a bounded number per draw, so that a
//! program that writes a great deal does not keep the terminal from
//! answering keys. Rows that scroll off the top of the program's screen
//! join the lines and the history above the grid as they go; when the
//! program ends, what it left on its screen joins the lines too, and the
//! grid is drawn again from them, so the terminal's blocks, history,
//! search and selection go on as before.
//!
//! While the screen is shown there is no edit line: keys go to the program
//! (`key_bytes`), and the cursor drawn is the program's.

use super::ansi::Pen;
use super::backing::{CellBox, CellChanges};
use super::keys::{self, Key, Mods};
use super::layout::{
    CUR_COL, CUR_ROW, DIRTY, EDIT_ACTIVE, EDIT_ROW, LAST_CARET_SHOWN, LAST_INPUT_CUR,
    LAST_INPUT_LEN, LAST_INPUT_ROW, LAST_INPUT_ROWS, REPAINT_FROM_LINES, RoleColors,
    TerminalPaintArea, clear_paint_row_rgba, draw_cell, scroll_up_one,
};
use super::lines::{Cell, Lines};
use super::screen::{GridCell, Modes, Row, Screen, Stats, commit_row};
use super::vt::Parser;
use crate::drivers::framebuffer as fb;
use crate::drivers::keyboard::KeyEvent;
use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

/// Output bytes read into the screen in one draw.
pub(super) const READ_BUDGET: usize = 16 * 1024;
/// Cells drawn again in one draw; the rest are drawn in the next.
pub(super) const DRAW_BUDGET: usize = 3 * 1024;
/// How long a frame the program draws whole (mode 2026) may hold back what
/// is shown.
const SYNC_HOLD_MS: u64 = 150;

/// A program's screen and what reads its output into it.
pub(super) struct ScreenMode {
    screen: Screen,
    parser: Parser,
    /// Since when the program has been drawing a frame it shows whole.
    sync_since: Option<u64>,
    /// Where the cursor was drawn, to draw that cell plainly again.
    cursor_at: Option<(usize, usize)>,
    /// Whether the terminal had the keyboard when last told (mode 1004).
    focused: Option<bool>,
}

/// The active terminal's program screen, while one is shown. Lock after
/// `layout::SGR`.
pub(super) static SCREEN: Mutex<Option<ScreenMode>> = Mutex::new(None);
/// Whether the active terminal shows a program's screen: `SCREEN` without
/// its lock, for what may run while the terminal is drawn.
pub(super) static SHOWN: AtomicBool = AtomicBool::new(false);
/// What the screens of programs read and did not act on, over every
/// terminal since the system started.
static SKIPPED: Mutex<Stats> = Mutex::new(Stats::EMPTY);

/// Whether the active terminal shows a program's screen.
pub fn screen_shown() -> bool {
    SHOWN.load(Ordering::Acquire)
}

/// The grid's rows the program's screen takes, for drawing the lines
/// around it: all of them while one is shown.
pub(super) fn rows_reserved(rows: usize) -> usize {
    if screen_shown() { rows } else { 0 }
}

/// What the program in the active terminal asked for, while its screen is
/// shown.
pub fn program_modes() -> Option<Modes> {
    if !screen_shown() {
        return None;
    }
    SCREEN.lock().as_ref().map(|mode| mode.screen.modes())
}

/// What the screens read and did not act on: the active one's and, before
/// it, all that ended.
pub fn skipped_report() -> alloc::string::String {
    let mut total = *SKIPPED.lock();
    if let Some(mode) = SCREEN.lock().as_ref() {
        total.add(mode.screen.stats());
    }
    let mut text = alloc::format!(
        "not acted on: {} CSI, {} ESC, {} OSC, {} modes, {} DCS, {} other strings\n\
         given up: {} malformed, {} too long, {} cancelled, {} unended, {} bytes not UTF-8\n\
         dropped: {} answers, {} combining characters, {} rows\n",
        total.csi,
        total.esc,
        total.osc,
        total.modes,
        total.dcs,
        total.strings,
        total.malformed,
        total.too_long,
        total.cancelled,
        total.unended,
        total.bad_utf8,
        total.replies_dropped,
        total.marks_dropped,
        total.rows_lost,
    );
    let mut seen: Vec<_> = total.seen.iter().filter(|(_, n)| *n > 0).collect();
    seen.sort_by(|a, b| b.1.cmp(&a.1));
    for (sequence, count) in seen {
        text.push_str(&alloc::format!("  {} x{count}\n", sequence.describe()));
    }
    text
}

/// Where a draw puts the screen: the grid's pixels, the rows it changed,
/// and the colors of the look.
pub(super) struct Canvas<'a> {
    pub(super) buf: &'a mut [u32],
    pub(super) stride: usize,
    pub(super) area: &'a mut TerminalPaintArea,
    pub(super) cells: &'a mut CellChanges,
    pub(super) colors: &'a RoleColors,
    pub(super) ground: [u8; 3],
    pub(super) caret: [u8; 3],
    /// The first and last row drawn on, `usize::MAX` and 0 for none.
    pub(super) changed: (usize, usize),
}

impl Canvas<'_> {
    fn touched(&mut self, first: usize, last: usize) {
        self.changed = (self.changed.0.min(first), self.changed.1.max(last));
    }

    fn whole(&mut self) {
        let rows = self.area.rows;
        self.cells.add(CellBox {
            x: 0,
            y: 0,
            w: self.area.cols,
            h: rows,
        });
        self.touched(0, rows.saturating_sub(1));
    }
}

fn width(ch: char) -> usize {
    super::unicode::char_display_width(ch, super::unicode::nerd_font_mode())
}

/// A program that draws starts at this place of the output: the edit line
/// leaves the grid, and the screen begins on the row below what was
/// written, the rows above it the terminal's own.
pub(super) fn start(
    slot: &mut Option<ScreenMode>,
    (cols, rows): (u16, u16),
    lines: &mut Lines,
    canvas: &mut Canvas<'_>,
) {
    if slot.is_some() {
        finish(slot, lines, canvas);
    }
    let grid_rows = canvas.area.rows.max(1);
    unsafe {
        if EDIT_ACTIVE {
            // The line being typed (the prompt the shell drew for the
            // program) is not the program's.
            let _ = lines.withdraw_edit();
            let row = EDIT_ROW.min(grid_rows - 1);
            let count = if LAST_INPUT_ROW == row {
                LAST_INPUT_ROWS.max(1)
            } else {
                grid_rows - row
            };
            let last = (row + count).min(grid_rows) - 1;
            for r in row..=last {
                clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, r, canvas.ground);
            }
            canvas.touched(row, last);
            CUR_ROW = row;
            CUR_COL = 0;
            EDIT_ACTIVE = false;
            LAST_INPUT_ROW = usize::MAX;
            LAST_INPUT_LEN = 0;
            LAST_INPUT_CUR = usize::MAX;
            LAST_CARET_SHOWN = false;
        }
        if CUR_COL > 0 {
            // What was written last did not end its row: the program
            // starts on the next one.
            lines.newline();
            CUR_COL = 0;
            CUR_ROW += 1;
            if CUR_ROW >= grid_rows {
                scroll_up_one(canvas.buf, canvas.stride, canvas.area, canvas.ground);
                CUR_ROW = grid_rows - 1;
                canvas.whole();
            }
        }
    }
    let foreign = unsafe { CUR_ROW };
    let Some(mut screen) = Screen::new(usize::from(cols), usize::from(rows), foreign, width) else {
        crate::serial_println!("[TERM] screen not started: no memory for {cols}x{rows}");
        return;
    };
    let ground = canvas.colors.ground();
    screen.set_colors(canvas.colors.ink(), ground);
    screen.set_cell_px(fb::GLYPH_W as u16, fb::GLYPH_H as u16);
    // The system keeps no line discipline for the program: a line feed
    // returns to the first column as with its defaults (ONLCR).
    screen.set_onlcr(true);
    *slot = Some(ScreenMode {
        screen,
        parser: Parser::new(),
        sync_since: None,
        cursor_at: None,
        focused: None,
    });
    SHOWN.store(true, Ordering::Release);
}

/// Reads `bytes` of the program's output into its screen; what the
/// program asked is answered.
pub(super) fn feed(mode: &mut ScreenMode, bytes: &[u8]) {
    mode.parser.advance(&mut mode.screen, bytes);
    let replies = mode.screen.take_replies();
    if !replies.is_empty() {
        let taken = crate::pty::answer(&replies);
        if taken < replies.len() {
            crate::serial_println!(
                "[TERM] {} bytes of answers to the program found no room",
                replies.len() - taken
            );
        }
    }
}

/// Rows that scrolled off the program's screen: the program's own join the
/// lines, and all of them go into the history above the grid. Returns
/// whether every cell is to be drawn again.
fn take_scrolls(mode: &mut ScreenMode, lines: &mut Lines, canvas: &mut Canvas<'_>) -> bool {
    let scrolls = mode.screen.take_scrolls();
    let count = scrolls.count();
    if count == 0 {
        return false;
    }
    for row in &scrolls.rows {
        commit_row(lines, row);
    }
    let (cols, rows) = mode.screen.size();
    let area_rows = canvas.area.rows;
    if rows == area_rows && !mode.screen.alt_active() && count <= area_rows {
        // The rows move up on the grid as on the screen: each leaves the
        // top for the history, drawn as it was when it left.
        for _ in 0..scrolls.foreign {
            scroll_up_one(canvas.buf, canvas.stride, canvas.area, canvas.ground);
        }
        for row in &scrolls.rows {
            draw_row(canvas, 0, row, cols, None);
            scroll_up_one(canvas.buf, canvas.stride, canvas.area, canvas.ground);
        }
        for _ in 0..scrolls.lost {
            clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, 0, canvas.ground);
            scroll_up_one(canvas.buf, canvas.stride, canvas.area, canvas.ground);
        }
        canvas.whole();
        // The cursor drawn moved up with its row: that cell is drawn again
        // as it is.
        if let Some((row, col)) = mode.cursor_at.take()
            && let Some(row) = row.checked_sub(count)
        {
            mode.screen.touch(row, col);
        }
        return false;
    }
    // Too many at once, or not one screen with the grid: the rows above
    // the program's go into the history as the grid shows them, the
    // program's own as many as the history keeps, and the grid is drawn
    // again whole.
    let keep = super::backing::history_room(canvas.stride);
    for row in 0..scrolls.foreign.min(area_rows) {
        let physical = canvas.area.backing_row(row);
        let start = physical * fb::GLYPH_H * canvas.stride;
        super::backing::remember_row(&canvas.buf[start..start + fb::GLYPH_H * canvas.stride]);
    }
    let skipped = scrolls.rows.len().saturating_sub(keep) + scrolls.lost;
    super::backing::add_history_deep(skipped);
    let mut scratch = Vec::new();
    if scratch
        .try_reserve_exact(canvas.stride * fb::GLYPH_H)
        .is_ok()
    {
        scratch.resize(canvas.stride * fb::GLYPH_H, 0u32);
        let from = scrolls.rows.len().saturating_sub(keep);
        let mut one_row = TerminalPaintArea {
            rows: 1,
            row_offset_rows: 0,
            ..*canvas.area
        };
        // Cells drawn here are not the grid's.
        let mut elsewhere = CellChanges::default();
        for row in scrolls.rows.iter().skip(from) {
            let mut one = Canvas {
                buf: &mut scratch,
                stride: canvas.stride,
                area: &mut one_row,
                cells: &mut elsewhere,
                colors: canvas.colors,
                ground: canvas.ground,
                caret: canvas.caret,
                changed: (usize::MAX, 0),
            };
            draw_row(&mut one, 0, row, cols, None);
            super::backing::remember_row(&scratch);
        }
    } else {
        super::backing::add_history_deep(scrolls.rows.len().min(keep));
    }
    true
}

/// Draws a whole row of the screen on grid row `at`, clearing it first.
fn draw_row(canvas: &mut Canvas<'_>, at: usize, row: &Row, cols: usize, cursor: Option<usize>) {
    clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, at, canvas.ground);
    let visible = cols.min(canvas.area.cols);
    let cells = row.cells();
    let mut col = 0;
    while col < visible {
        draw_one(canvas, at, col, cells[col], cursor == Some(col));
        col += 1;
    }
}

/// Draws one cell on grid row `row`: a wide character's left half draws
/// both, its right half nothing of its own.
fn draw_one(canvas: &mut Canvas<'_>, row: usize, col: usize, cell: GridCell, cursor: bool) {
    if cell.spacer() && !cursor {
        return;
    }
    let cols = canvas.area.cols;
    // A wide character cut by the grid's edge is shown as a blank.
    let (ch, wide) = if cell.spacer() || (cell.wide() && col + 1 >= cols) {
        (' ', false)
    } else {
        (cell.ch, cell.wide())
    };
    let shown = Cell::written(ch, wide, cell.pen());
    let (mut ink, mut ground) = canvas.colors.cell(shown);
    if cell.faces().has(super::ansi::Faces::CONCEAL) {
        ink = ground;
    }
    if cursor {
        ink = ground;
        ground = canvas.caret;
    }
    let shown = if cursor {
        Cell::written(ch, wide, Pen::PLAIN)
    } else {
        shown
    };
    draw_cell(
        canvas.buf,
        canvas.stride,
        col,
        canvas.area.backing_row(row),
        shown,
        ink,
        ground,
        None,
    );
    canvas.cells.add(CellBox {
        x: col,
        y: canvas.area.backing_row(row),
        w: if wide { 2 } else { 1 },
        h: 1,
    });
    canvas.touched(row, row);
}

/// Draws what changed on the program's screen, as much as one draw takes.
/// Returns whether more is left to draw.
pub(super) fn render(
    mode: &mut ScreenMode,
    lines: &mut Lines,
    canvas: &mut Canvas<'_>,
    now_ms: u64,
    budget: usize,
) -> bool {
    // A frame the program draws whole is shown once it is whole, or once
    // it took too long.
    if mode.screen.modes().synchronized {
        let since = *mode.sync_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) < SYNC_HOLD_MS {
            return true;
        }
    } else {
        mode.sync_since = None;
    }
    let mut all = take_scrolls(mode, lines, canvas);
    if mode.screen.take_switched() {
        all = true;
    }
    if all {
        mode.screen.mark_all();
        // What the screen does not cover is the ground.
        let (cols, rows) = mode.screen.size();
        for row in rows.min(canvas.area.rows)..canvas.area.rows {
            clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, row, canvas.ground);
        }
        if cols < canvas.area.cols {
            for row in 0..rows.min(canvas.area.rows) {
                clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, row, canvas.ground);
            }
        }
        canvas.whole();
        mode.cursor_at = None;
    }
    let (cols, rows) = mode.screen.size();
    let shown_rows = rows.min(canvas.area.rows);
    let shown_cols = cols.min(canvas.area.cols);
    let foreign = mode.screen.foreign();
    let mut spans = Vec::new();
    mode.screen
        .take_dirty(budget, |row, first, last| spans.push((row, first, last)));
    let (cursor_row, cursor_col) = mode.screen.cursor();
    let cursor_shown = mode.screen.modes().cursor_visible;
    let mut under_cursor = false;
    for (row, first, last) in spans {
        if row < foreign || row >= shown_rows || first >= shown_cols {
            continue;
        }
        let cells = mode.screen.row(row).cells();
        // A change that starts on a right half starts on its left half.
        let first = if first > 0 && cells[first].spacer() {
            first - 1
        } else {
            first
        };
        for col in first..=last.min(shown_cols - 1) {
            let cursor = cursor_shown && (row, col) == (cursor_row, cursor_col);
            under_cursor |= cursor;
            draw_one(canvas, row, col, cells[col], cursor);
        }
    }
    draw_cursor(mode, canvas, shown_rows, shown_cols, under_cursor);
    mode.screen.is_dirty()
}

/// Puts the cursor where it is now, and the cell it left back as it is;
/// `drawn` when the cell under it was just drawn with it.
fn draw_cursor(
    mode: &mut ScreenMode,
    canvas: &mut Canvas<'_>,
    rows: usize,
    cols: usize,
    drawn: bool,
) {
    let (row, col) = mode.screen.cursor();
    let now = (mode.screen.modes().cursor_visible
        && row < rows
        && col < cols
        && row >= mode.screen.foreign())
    .then_some((row, col));
    // Where it was drawn already, nothing changes.
    if now == mode.cursor_at {
        return;
    }
    if drawn && now.is_some() && mode.cursor_at.is_none() {
        mode.cursor_at = now;
        return;
    }
    if let Some((old_row, old_col)) = mode.cursor_at
        && Some((old_row, old_col)) != now
        && old_row < rows
        && old_col < cols
        && old_row >= mode.screen.foreign()
    {
        let cell = mode.screen.row(old_row).cells()[old_col];
        draw_one(canvas, old_row, old_col, cell, false);
        // The left half of a wide character draws its right half too.
        if cell.spacer() && old_col > 0 {
            let lead = mode.screen.row(old_row).cells()[old_col - 1];
            draw_one(canvas, old_row, old_col - 1, lead, false);
        }
    }
    if let Some((row, col)) = now {
        let cell = mode.screen.row(row).cells()[col];
        draw_one(canvas, row, col, cell, true);
    }
    mode.cursor_at = now;
}

/// The program ended at this place of the output: what it left on its
/// screen joins the lines, and from here on the terminal shows its lines
/// again, drawn anew from them.
pub(super) fn finish(slot: &mut Option<ScreenMode>, lines: &mut Lines, canvas: &mut Canvas<'_>) {
    let Some(mut mode) = slot.take() else {
        return;
    };
    SHOWN.store(false, Ordering::Release);
    let _ = take_scrolls(&mut mode, lines, canvas);
    let foreign = mode.screen.foreign();
    let written = mode.screen.written_rows();
    for row in written {
        commit_row(lines, row);
    }
    if written.last().is_some_and(|row| row.wrapped) {
        lines.newline();
    }
    // The lines go on below what the program wrote; the grid is drawn
    // again from them before anything else is shown.
    let grid_rows = canvas.area.rows.max(1);
    unsafe {
        CUR_ROW = (foreign + written.len()).min(grid_rows - 1);
        CUR_COL = 0;
    }
    let stats = *mode.screen.stats();
    if stats.total() > 0 {
        crate::serial_println!(
            "[TERM] program screen ended; not acted on: {} sequences ({} CSI, {} modes, {} OSC, {} ESC, {} strings)",
            stats.total(),
            stats.csi,
            stats.modes,
            stats.osc,
            stats.esc,
            stats.dcs + stats.strings
        );
    }
    SKIPPED.lock().add(&stats);
    REPAINT_FROM_LINES.store(true, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    canvas.whole();
}

/// The grid was made anew (a new size, or drawn again from the lines)
/// while the program's screen is shown: the screen is all the program's
/// now, and is drawn again whole over it. The program keeps the size it
/// was told: the grid shows as much of it as fits.
pub(super) fn redrawn(mode: &mut ScreenMode, lines: &mut Lines, canvas: &mut Canvas<'_>) {
    mode.screen.claim();
    let scrolls = mode.screen.take_scrolls();
    for row in &scrolls.rows {
        commit_row(lines, row);
    }
    for row in 0..canvas.area.rows {
        clear_paint_row_rgba(canvas.buf, canvas.stride, *canvas.area, row, canvas.ground);
    }
    mode.screen.mark_all();
    mode.cursor_at = None;
    canvas.whole();
}

/// The bytes a key sends to the program whose screen is shown, with the
/// modes it set; `None` for a key it is not sent (one of the desktop's, a
/// switch of Japanese input). `shift` is whether Shift is held.
pub fn key_bytes(event: &KeyEvent, shift: bool, modes: Modes) -> Option<Vec<u8>> {
    let plain = Mods {
        shift,
        ..Mods::NONE
    };
    let ctrl = Mods {
        ctrl: true,
        ..Mods::NONE
    };
    let alt = Mods {
        alt: true,
        ..Mods::NONE
    };
    let (key, mods) = match *event {
        KeyEvent::Char(ch) => (Key::Char(ch), Mods::NONE),
        KeyEvent::Tab => (Key::Tab, plain),
        KeyEvent::Enter => (Key::Enter, Mods::NONE),
        KeyEvent::Esc => (Key::Esc, Mods::NONE),
        KeyEvent::Backspace => (Key::Backspace, Mods::NONE),
        KeyEvent::Delete => (Key::Delete, Mods::NONE),
        KeyEvent::Left => (Key::Left, plain),
        KeyEvent::Right => (Key::Right, plain),
        KeyEvent::Up => (Key::Up, plain),
        KeyEvent::Down => (Key::Down, plain),
        KeyEvent::WordLeft => (Key::Left, ctrl),
        KeyEvent::WordRight => (Key::Right, ctrl),
        KeyEvent::CtrlUp => (Key::Up, ctrl),
        KeyEvent::CtrlDown => (Key::Down, ctrl),
        KeyEvent::Home => (Key::Home, plain),
        KeyEvent::End => (Key::End, plain),
        KeyEvent::PageUp => (Key::PageUp, plain),
        KeyEvent::PageDown => (Key::PageDown, plain),
        KeyEvent::F1 => (Key::F(1), plain),
        KeyEvent::F2 => (Key::F(2), plain),
        KeyEvent::F3 => (Key::F(3), plain),
        KeyEvent::F4 => (Key::F(4), plain),
        KeyEvent::F5 => (Key::F(5), plain),
        KeyEvent::F6 => (Key::F(6), plain),
        KeyEvent::F7 => (Key::F(7), plain),
        KeyEvent::F8 => (Key::F(8), plain),
        KeyEvent::F9 => (Key::F(9), plain),
        KeyEvent::CtrlA => (Key::Char('a'), ctrl),
        KeyEvent::CtrlC => (Key::Char('c'), ctrl),
        KeyEvent::CtrlD => (Key::Char('d'), ctrl),
        KeyEvent::CtrlE => (Key::Char('e'), ctrl),
        KeyEvent::CtrlF => (Key::Char('f'), ctrl),
        KeyEvent::CtrlK => (Key::Char('k'), ctrl),
        KeyEvent::CtrlL => (Key::Char('l'), ctrl),
        KeyEvent::CtrlN => (Key::Char('n'), ctrl),
        KeyEvent::CtrlO => (Key::Char('o'), ctrl),
        KeyEvent::CtrlP => (Key::Char('p'), ctrl),
        KeyEvent::CtrlR => (Key::Char('r'), ctrl),
        KeyEvent::CtrlS => (Key::Char('s'), ctrl),
        KeyEvent::CtrlU => (Key::Char('u'), ctrl),
        KeyEvent::CtrlV => (Key::Char('v'), ctrl),
        KeyEvent::CtrlW => (Key::Char('w'), ctrl),
        KeyEvent::CtrlX => (Key::Char('x'), ctrl),
        KeyEvent::CtrlY => (Key::Char('y'), ctrl),
        KeyEvent::CtrlZ | KeyEvent::CtrlShiftZ => (Key::Char('z'), ctrl),
        KeyEvent::AltB => (Key::Char('b'), alt),
        KeyEvent::AltF => (Key::Char('f'), alt),
        KeyEvent::AltD => (Key::Char('d'), alt),
        KeyEvent::Chord { ch, ctrl, alt } => (
            Key::Char(ch),
            Mods {
                shift: false,
                alt,
                ctrl,
            },
        ),
        KeyEvent::FnKey(n) => (Key::F(n), plain),
        KeyEvent::Insert => (Key::Insert, plain),
        KeyEvent::AltTab
        | KeyEvent::AltShiftTab
        | KeyEvent::AltDigit(_)
        | KeyEvent::AltF4
        | KeyEvent::PrintScreen { .. }
        | KeyEvent::CtrlF5
        | KeyEvent::ImeToggle
        | KeyEvent::ImeOn
        | KeyEvent::ImeOff
        | KeyEvent::ImeConvert
        | KeyEvent::ImeNonConvert
        | KeyEvent::Unknown => return None,
    };
    let mut out = Vec::new();
    keys::encode(key, mods, modes.app_cursor, &mut out);
    Some(out)
}

/// The active terminal has the keyboard (`focused`) or lost it: a program
/// that asked for it (mode 1004) is told, once per change.
pub fn program_focus(focused: bool) {
    if !screen_shown() {
        return;
    }
    let mut shown = SCREEN.lock();
    let Some(mode) = shown.as_mut() else {
        return;
    };
    let was = mode.focused.replace(focused);
    if was == Some(focused) || !mode.screen.modes().focus_events {
        return;
    }
    let _ = crate::pty::answer(if focused { b"\x1b[I" } else { b"\x1b[O" });
}

/// What the pointer did at grid row `row`, column `col` of the active
/// terminal: reported to the program whose screen is shown when it asked
/// for the mouse. False when it did not, and the pointer does what it does
/// on the terminal otherwise.
pub(super) fn program_pointer(event: keys::Pointer, (row, col): (usize, usize)) -> bool {
    if !screen_shown() {
        return false;
    }
    let shown = SCREEN.lock();
    let Some(mode) = shown.as_ref() else {
        return false;
    };
    let modes = mode.screen.modes();
    if modes.mouse == 0 {
        return false;
    }
    let (cols, rows) = mode.screen.size();
    drop(shown);
    let mut out = Vec::new();
    keys::mouse(
        event,
        (col.min(cols - 1), row.min(rows - 1)),
        modes.mouse,
        modes.mouse_sgr,
        &mut out,
    );
    if !out.is_empty() {
        let _ = crate::pty::answer(&out);
    }
    true
}

/// What pasting `text` sends to the program whose screen is shown.
pub fn paste_bytes(text: &str, modes: Modes) -> Vec<u8> {
    let mut out = Vec::new();
    keys::paste(text, modes.bracketed_paste, &mut out);
    out
}

/// Whether the program showed that it reads keys one by one and draws on
/// its own: it took the alternate screen, the cursor keys' own sequences,
/// marked pastes, hid the cursor or asked for the keypad. One that did
/// none of these is read as one that takes lines, for which Ctrl+C and
/// Ctrl+D also do what a terminal's line discipline does.
pub fn draws_on_its_own(modes: &Modes, alt_active: bool) -> bool {
    alt_active
        || modes.app_cursor
        || modes.app_keypad
        || modes.bracketed_paste
        || !modes.cursor_visible
        || modes.mouse != 0
}

/// Whether the program's screen is the alternate one now.
pub fn program_alt_active() -> bool {
    screen_shown()
        && SCREEN
            .lock()
            .as_ref()
            .is_some_and(|mode| mode.screen.alt_active())
}

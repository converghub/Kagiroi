use super::{cell_bounds, marks};
use crate::drivers::framebuffer as fb;
use crate::drivers::keyboard::KeyEvent;
use crate::pty;
use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};
#[path = "pixel_cell.rs"]
pub(super) mod pixel_cell;

use super::ansi::{Palette, Sgr};
use super::lines::{Cell, Lines, Role, Tone, Visit};
use super::prompt::Prompt;
// Block rows are drawn by the painters at the end of this file.

use super::unicode::{char_display_width, nerd_font_mode};

// Terminal surface target policy. Dedicated dev panels still use window #1; product
// Dawn boots show the console inside window #6: in the shell's work area, or
// as a compact pane at the bottom when the surface is too small for the shell.
pub const TERMINAL_SURFACE_TARGET_SCHEMA: &str = "kagiroi.displayos.terminal_surface_target.v1";
pub const TERMINAL_PRIMARY_WINDOW_ID: u16 = 1;
pub const TERMINAL_DAWN_FALLBACK_WINDOW_ID: u16 = 6;
const DAWN_CONSOLE_MIN_ROWS: usize = 4;
const DAWN_CONSOLE_MAX_ROWS: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalSurfaceTargetKind {
    DedicatedWindow,
    DawnConsolePane,
    /// A terminal opened after the first, in a window of its own: drawn in
    /// the shell's colors over the window's client area (`session`).
    SessionWindow,
    HiddenPtyOnly,
}

impl TerminalSurfaceTargetKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DedicatedWindow => "dedicated_window",
            Self::DawnConsolePane => "dawn_console_pane",
            Self::SessionWindow => "session_window",
            Self::HiddenPtyOnly => "hidden_pty_only",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalSurfaceTargetReceiptV1 {
    pub schema: &'static str,
    pub target_kind: &'static str,
    pub target_window_id: u16,
    pub terminal_window_present: bool,
    pub dawn_window_present: bool,
    pub console_visible: bool,
    pub recoverable_toggle: bool,
    pub first_viewport_owner: &'static str,
    pub diagnostic_only: bool,
    pub development_evidence_only: bool,
    pub screenshot_is_proof: bool,
    pub serial_log_is_proof: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TerminalSurfaceTarget {
    pub(super) window_id: u16,
    pub(super) kind: TerminalSurfaceTargetKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TerminalPaintArea {
    pub(super) cols: usize,
    pub(super) rows: usize,
    pub(super) row_offset_rows: usize,
    /// Left inset of the text grid inside the surface, in pixels.
    pub(super) x_pad_px: usize,
}

impl TerminalPaintArea {
    /// Cell write coordinates inside the tightly packed circular backing.
    /// Placement on the window is calculated separately from its screen inset.
    pub(super) fn backing_row(self, row: usize) -> usize {
        (self.row_offset_rows + row) % self.rows
    }
}

/// Horizontal inset of the compact Dawn console pane so its text does not
/// touch the screen edge.
pub const DAWN_CONSOLE_PAD_X_PX: usize = 24;
/// The left and right inset of a terminal in a window of its own.
pub const SESSION_WINDOW_PAD_X_PX: usize = 12;

/// Console text colors. The Dawn console sits inside the shell's work area,
/// so it draws in the shell's look (`theme.card`, `theme.term_ink`) instead
/// of a raw black slab.
pub(super) fn pane_fg(kind: TerminalSurfaceTargetKind) -> [u8; 3] {
    match kind {
        TerminalSurfaceTargetKind::DawnConsolePane | TerminalSurfaceTargetKind::SessionWindow => {
            crate::ui::shell::shell_terminal_colors().ink
        }
        _ => [220, 220, 220],
    }
}

pub(super) fn pane_bg(kind: TerminalSurfaceTargetKind) -> [u8; 3] {
    match kind {
        TerminalSurfaceTargetKind::DawnConsolePane | TerminalSurfaceTargetKind::SessionWindow => {
            crate::ui::shell::shell_terminal_colors().ground
        }
        _ => [0, 0, 0],
    }
}

/// Prompt and caret accents; the Dawn console uses the shell's quiet prompt
/// and its live accent.
pub(super) fn pane_prompt_fg(kind: TerminalSurfaceTargetKind) -> [u8; 3] {
    match kind {
        TerminalSurfaceTargetKind::DawnConsolePane | TerminalSurfaceTargetKind::SessionWindow => {
            crate::ui::shell::shell_terminal_colors().prompt
        }
        _ => [220, 220, 220],
    }
}

pub(super) fn pane_caret(kind: TerminalSurfaceTargetKind) -> [u8; 3] {
    match kind {
        TerminalSurfaceTargetKind::DawnConsolePane | TerminalSurfaceTargetKind::SessionWindow => {
            crate::ui::shell::shell_terminal_colors().caret
        }
        _ => [255, 100, 0],
    }
}

/// Sixteenths of the theme's accent under the selected text of the edit
/// line: deeper than a match of the search, in the ink of the line.
pub(super) const SELECTION_WASH: u32 = 6;
/// IME composition in the edit line, on the terminal's ground.
fn pane_composing(kind: TerminalSurfaceTargetKind) -> [u8; 3] {
    match kind {
        TerminalSurfaceTargetKind::DawnConsolePane | TerminalSurfaceTargetKind::SessionWindow => {
            crate::ui::shell::shell_terminal_colors().composing
        }
        _ => [255, 230, 96],
    }
}

/// Ink and ground of each role and of the ANSI colors output picks, read
/// once for a whole redraw.
pub(super) struct RoleColors {
    ground: [u8; 3],
    ink: [u8; 3],
    /// The ink of each part of the prompt, by its tone (`Tone::ALL`): the
    /// prompt's own color, and the block marks' colors of the theme.
    prompt: [[u8; 3]; Tone::ALL.len()],
    composing: [u8; 3],
    /// The grounds of a match of the search and of the one it stands on.
    found: [[u8; 3]; 2],
    selected: [u8; 3],
    palette: Palette,
}

/// Sixteenths of the accent under a match of the search (`.dawn-low`), and
/// under the one it stands on.
pub(super) const FOUND_WASH: u32 = 3;
pub(super) const FOUND_NOW_WASH: u32 = 8;

/// `ground` with `sixteenths` of `rgb` over it.
pub(super) fn washed(ground: [u8; 3], rgb: [u8; 3], sixteenths: u32) -> [u8; 3] {
    let mix =
        |a: u8, b: u8| ((u32::from(a) * (16 - sixteenths) + u32::from(b) * sixteenths) / 16) as u8;
    [
        mix(ground[0], rgb[0]),
        mix(ground[1], rgb[1]),
        mix(ground[2], rgb[2]),
    ]
}

impl RoleColors {
    pub(super) fn of(kind: TerminalSurfaceTargetKind) -> Self {
        let ground = pane_bg(kind);
        let ink = pane_fg(kind);
        let marks = crate::ui::shell::shell_block_colors();
        Self {
            ground,
            ink,
            prompt: Tone::ALL.map(|tone| match tone {
                Tone::Plain => pane_prompt_fg(kind),
                Tone::Ok => marks.ok,
                Tone::Attention => marks.attention,
                Tone::Accent => marks.accent,
                Tone::Faint => marks.faint,
            }),
            composing: pane_composing(kind),
            found: [
                washed(ground, marks.accent, FOUND_WASH),
                washed(ground, marks.accent, FOUND_NOW_WASH),
            ],
            selected: washed(ground, marks.accent, SELECTION_WASH),
            palette: Palette::new(ground, ink),
        }
    }

    /// The terminal's ground.
    pub(super) fn ground(&self) -> [u8; 3] {
        self.ground
    }

    /// The terminal's ink.
    pub(super) fn ink(&self) -> [u8; 3] {
        self.ink
    }

    pub(super) fn get(&self, role: Role) -> ([u8; 3], [u8; 3]) {
        match role {
            Role::Ink => (self.ink, self.ground),
            Role::Prompt(tone) => (self.prompt[tone as usize], self.ground),
            Role::Selected => (self.ink, self.selected),
            Role::Composing => (self.composing, self.ground),
            Role::Found => (self.ink, self.found[0]),
            Role::FoundNow => (self.ink, self.found[1]),
        }
    }

    /// Ink and ground of `cell`: output in the colors it was written in,
    /// the edit line in those of its role.
    pub(super) fn cell(&self, cell: Cell) -> ([u8; 3], [u8; 3]) {
        match cell.role {
            Role::Ink => self.palette.colors(cell.pen()),
            // A match keeps the ink output wrote it in, on the search's ground.
            Role::Found | Role::FoundNow => {
                let (fg, _) = self.palette.colors(cell.pen());
                (fg, self.get(cell.role).1)
            }
            role => self.get(role),
        }
    }
}

/// Reads the escape sequences in output; its pen colors what is written.
/// Lock after `LINES`.
pub(super) static SGR: Mutex<Sgr> = Mutex::new(Sgr::new());

/// The look changed: the grid is drawn again from the kept lines, so text
/// written in ANSI colors takes the colors fitted to the new ground.
pub(super) static REPAINT_FROM_LINES: AtomicBool = AtomicBool::new(false);

/// What the terminal wrote, as logical lines: the grid and its history are
/// drawn again from these when the column count changes. Lock after
/// `backing::GRID` and before `backing::HISTORY`.
pub(super) static LINES: Mutex<Lines> = Mutex::new(Lines::new());

/// Sizes the retained grid for the backing `area` (no inset, no offset). A
/// new column count wraps the kept lines again and draws every row; a new
/// row count only moves the rows, keeping the cursor's row in view. Returns
/// `Some(true)` when rows were moved or drawn again, so every row is to be
/// presented, and `None` when the grid cannot be sized.
pub(super) fn fit_grid(
    grid: &mut super::backing::Grid,
    area: TerminalPaintArea,
    kind: TerminalSurfaceTargetKind,
) -> Option<bool> {
    let fitted = fit_grid_rows(grid, area, kind);
    if fitted == Some(true) {
        draw_deep_view(grid, &LINES.lock(), area, kind);
    }
    fitted
}

/// While the view is back among the rows kept as text only, draws all of
/// it from the lines.
pub(super) fn draw_deep_view(
    grid: &super::backing::Grid,
    lines: &Lines,
    area: TerminalPaintArea,
    kind: TerminalSurfaceTargetKind,
) {
    let (cols, rows, stride) = (area.cols, area.rows, grid.width);
    let mut history = super::backing::HISTORY.lock();
    let back = history.offset;
    let Some(mut view) = history.take_view(stride * rows * fb::GLYPH_H) else {
        return;
    };
    drop(history);
    let colors = RoleColors::of(kind);
    let [r, g, b] = pane_bg(kind);
    view.resize(
        stride * rows * fb::GLYPH_H,
        u32::from_be_bytes([255, r, g, b]),
    );
    let cursor = lines.shape(cols).cursor.0;
    let top = if super::screen_surface::screen_shown() {
        // A program's screen takes the grid: the lines lie above it.
        cursor + 1
    } else {
        cursor.saturating_sub(unsafe { CUR_ROW })
    };
    let from = top.saturating_sub(back);
    let mark = super::selection::marked();
    let mut now = 0;
    let look = BlockLook::of(kind);
    let mut limit = RowLimit::NONE;
    let mut tint: Option<[u8; 3]> = None;
    let mut changed: Option<[u8; 3]> = None;
    let mut dot: Option<[u8; 3]> = None;
    lines.visit_marked(cols, from, from + rows, mark, |seen| match seen {
        Visit::Row(row) => {
            now = row - from;
            limit = RowLimit::NONE;
            tint = None;
            changed = None;
            dot = None;
        }
        Visit::Tint(kind) => {
            let ground = look.tint_ground(kind);
            clear_row_rgba(&mut view, stride, now, cols, ground);
            tint = Some(ground);
        }
        Visit::Head(head) => {
            clear_row_rgba(&mut view, stride, now, cols, colors.ground());
            limit = draw_head_row(&mut view, stride, now, cols, &head, &look);
        }
        Visit::Fold(hidden) => {
            clear_row_rgba(&mut view, stride, now, cols, colors.ground());
            draw_fold_row(&mut view, stride, now, cols, hidden, &look);
        }
        Visit::Gutter(numbers) => draw_gutter(&mut view, stride, now, numbers, &look),
        Visit::Changed(kind) => changed = Some(look.strong_ground(kind)),
        Visit::Dot(kind) => dot = Some(look.dot(kind)),
        Visit::Note(note) => {
            limit = draw_note_row(&mut view, stride, now, cols, note, &look);
        }
        Visit::Cell(col, cell) => {
            if limit.admits(&mut view, stride, now, col, cell.width(), &look) {
                let (fg, bg) = colors.cell(cell);
                let fg = limit.fg(cell, fg);
                let bg = limit.bg(&look, look.on_changed(tint, changed.take(), bg));
                draw_cell(&mut view, stride, col, now, cell, fg, bg, dot.take());
            }
        }
    });
    super::backing::HISTORY.lock().put_view(view);
}

fn fit_grid_rows(
    grid: &mut super::backing::Grid,
    area: TerminalPaintArea,
    kind: TerminalSurfaceTargetKind,
) -> Option<bool> {
    let size = (area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H);
    if grid.size() == size {
        if REPAINT_FROM_LINES.swap(false, Ordering::AcqRel) {
            reflow(grid, area, kind);
            return Some(true);
        }
        return Some(false);
    }
    let bg = pane_bg(kind);
    // A program's screen is drawn again whole over a grid drawn again from
    // the lines, which then all lie above it.
    if grid.size().0 == size.0 && !super::screen_surface::screen_shown() {
        // Same columns: no line wraps differently, the rows only move.
        let skip = unsafe { (CUR_ROW + 1).saturating_sub(area.rows) };
        // The rows move: what the list of words covers comes back first.
        let _ = super::assist::undraw(grid);
        if !grid.fit_keeping(area, bg, skip) {
            return None;
        }
        let last = area.rows - 1;
        unsafe {
            CUR_ROW = (CUR_ROW - skip.min(CUR_ROW)).min(last);
            CUR_COL = CUR_COL.min(area.cols - 1);
            EDIT_ROW = EDIT_ROW.saturating_sub(skip).min(last);
            CARET_ROW = CARET_ROW.saturating_sub(skip).min(last);
            LAST_INPUT_ROW = usize::MAX;
            SCROLLED_SINCE_LAST_INPUT = true;
        }
        return Some(true);
    }
    if !grid.fit(area, bg) {
        return None;
    }
    reflow(grid, area, kind);
    Some(true)
}

/// Draws the grid and its history again from the kept lines wrapped at
/// `area.cols`, with the cursor's row at the bottom at most, and puts the
/// output cursor, the edit row and the caret where the lines now lie.
fn reflow(
    grid: &mut super::backing::Grid,
    area: TerminalPaintArea,
    kind: TerminalSurfaceTargetKind,
) {
    let (cols, rows) = (area.cols, area.rows);
    let stride = grid.width;
    let colors = RoleColors::of(kind);
    super::assist::forget_drawn();
    // Every row is drawn from the top of the grid again.
    grid.first_row = 0;
    grid.dirty.add(super::backing::CellBox {
        x: 0,
        y: 0,
        w: cols,
        h: rows,
    });
    let ground = pane_bg(kind);
    let mut lines = LINES.lock();
    lines.cols = cols;
    let shape = lines.shape(cols);
    // While a program's screen is shown it takes every row of the grid:
    // the lines all lie above it.
    let below = super::screen_surface::rows_reserved(rows);
    let top = (shape.cursor.0 + 1 + below).saturating_sub(rows);
    let back = super::backing::restart_history();
    // Rows above the grid go to the history, oldest first, as many as it
    // holds. Without a row to draw them in, the history stays empty.
    let mut scratch = Vec::new();
    let mut kept = top.min(super::backing::history_room(stride));
    if kept > 0 && scratch.try_reserve_exact(stride * fb::GLYPH_H).is_ok() {
        scratch.resize(stride * fb::GLYPH_H, 0);
    } else {
        kept = 0;
    }
    let pixels = grid.pixels.as_mut_slice();
    // The grid starts over at its first row.
    let grid_area = TerminalPaintArea {
        row_offset_rows: 0,
        x_pad_px: 0,
        ..area
    };
    let mut now = usize::MAX;
    let mark = super::selection::marked();
    let look = BlockLook::of(kind);
    let mut limit = RowLimit::NONE;
    let mut tint: Option<[u8; 3]> = None;
    let mut changed: Option<[u8; 3]> = None;
    let mut dot: Option<[u8; 3]> = None;
    lines.visit_marked(cols, top - kept, top + rows, mark, |seen| match seen {
        Visit::Row(row) => {
            if now < top {
                super::backing::remember_row(&scratch);
            }
            now = row;
            limit = RowLimit::NONE;
            tint = None;
            changed = None;
            dot = None;
            if row < top {
                clear_row_rgba(&mut scratch, stride, 0, cols, ground);
            } else {
                clear_row_rgba(pixels, stride, row - top, cols, ground);
            }
        }
        Visit::Head(head) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            limit = draw_head_row(buf, stride, row, cols, &head, &look);
        }
        Visit::Fold(hidden) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            draw_fold_row(buf, stride, row, cols, hidden, &look);
        }
        Visit::Tint(kind) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            let ground = look.tint_ground(kind);
            clear_row_rgba(buf, stride, row, cols, ground);
            tint = Some(ground);
        }
        Visit::Gutter(numbers) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            draw_gutter(buf, stride, row, numbers, &look);
        }
        Visit::Changed(kind) => changed = Some(look.strong_ground(kind)),
        Visit::Dot(kind) => dot = Some(look.dot(kind)),
        Visit::Note(note) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            limit = draw_note_row(buf, stride, row, cols, note, &look);
        }
        Visit::Cell(col, cell) => {
            let (buf, row) = if now < top {
                (&mut scratch[..], 0)
            } else {
                (&mut pixels[..], now - top)
            };
            if limit.admits(buf, stride, row, col, cell.width(), &look) {
                let (fg, bg) = colors.cell(cell);
                let fg = limit.fg(cell, fg);
                let bg = limit.bg(&look, look.on_changed(tint, changed.take(), bg));
                draw_cell(buf, stride, col, row, cell, fg, bg, dot.take());
            }
        }
    });
    drop(lines);
    super::backing::set_history_deep(top - kept);
    super::backing::set_history_back(back);
    let edit_row = shape.open_row.saturating_sub(top).min(rows - 1);
    unsafe {
        CUR_ROW = shape.cursor.0.saturating_sub(top);
        CUR_COL = shape.cursor.1;
        EDIT_ROW = edit_row;
        LAST_INPUT_ROW = usize::MAX;
        SCROLLED_SINCE_LAST_INPUT = true;
        LAST_CARET_SHOWN = false;
        if let Some((row, col)) = shape
            .caret
            .filter(|(row, _)| (top..top + rows).contains(row))
        {
            CARET_ROW = row - top;
            CARET_COL = col;
            if CARET_VISIBLE {
                draw_caret(pixels, stride, grid_area, row - top, col, pane_caret(kind));
            }
        }
    }
    if kind == TerminalSurfaceTargetKind::DawnConsolePane {
        super::backing::colors_drawn_in([
            ground,
            pane_fg(kind),
            pane_prompt_fg(kind),
            pane_caret(kind),
        ]);
    }
}

/// Puts the terminal's kept pixels back on the shell's surface at `rect`.
/// When the look changed since they were drawn, they are brought to the new
/// colors first and the edit line is painted again.
pub(crate) fn restore_shell_grid(
    dest: &mut [u32],
    stride: usize,
    rect: crate::ui::shell::ShellRect,
) {
    // The shell's pane shows the first terminal, also while another one is
    // active: its kept pixels are then parked with it.
    let colors = crate::ui::shell::shell_terminal_colors();
    if super::session::active_session() != 0 {
        super::session::restore_parked_primary(
            dest,
            stride,
            rect,
            [colors.ground, colors.ink, colors.prompt, colors.caret],
        );
        return;
    }
    if super::backing::follow_colors([colors.ground, colors.ink, colors.prompt, colors.caret]) {
        unsafe {
            LAST_INPUT_ROW = usize::MAX;
            LAST_INPUT_LEN = 0;
        }
        REPAINT_FROM_LINES.store(true, Ordering::Release);
        DIRTY.store(true, Ordering::Release);
    }
    super::backing::restore_shell_grid(dest, stride, rect);
}

/// The shell's layout on Dawn's surface for this terminal's cell size, or
/// `None` when the surface is too small for the shell. `console` says
/// whether the console is shown inside Dawn. The shell renderer and
/// `term_paint_area_from_window` both read the terminal's place from here.
pub fn dawn_shell_layout(
    surface_w: usize,
    surface_h: usize,
    console: bool,
) -> Option<crate::ui::shell::ShellLayoutV1> {
    crate::ui::shell::shell_viewport_layout(
        surface_w,
        surface_h,
        &crate::ui::shell::shell_config(),
        console,
        fb::GLYPH_W,
        fb::GLYPH_H,
    )
}

fn dawn_console_pane_rows(total_rows: usize) -> usize {
    core::cmp::max(DAWN_CONSOLE_MIN_ROWS, total_rows / 4)
        .min(DAWN_CONSOLE_MAX_ROWS)
        .min(total_rows)
        .max(1)
}

pub fn resolve_terminal_surface_target_kind(
    terminal_window_present: bool,
    dawn_window_present: bool,
    console_visible: bool,
) -> TerminalSurfaceTargetKind {
    if terminal_window_present {
        TerminalSurfaceTargetKind::DedicatedWindow
    } else if dawn_window_present && console_visible {
        TerminalSurfaceTargetKind::DawnConsolePane
    } else {
        TerminalSurfaceTargetKind::HiddenPtyOnly
    }
}

pub fn terminal_surface_target_receipt(
    terminal_window_present: bool,
    dawn_window_present: bool,
    console_visible: bool,
) -> TerminalSurfaceTargetReceiptV1 {
    let kind = resolve_terminal_surface_target_kind(
        terminal_window_present,
        dawn_window_present,
        console_visible,
    );
    TerminalSurfaceTargetReceiptV1 {
        schema: TERMINAL_SURFACE_TARGET_SCHEMA,
        target_kind: kind.as_str(),
        target_window_id: match kind {
            TerminalSurfaceTargetKind::DedicatedWindow => TERMINAL_PRIMARY_WINDOW_ID,
            TerminalSurfaceTargetKind::DawnConsolePane => TERMINAL_DAWN_FALLBACK_WINDOW_ID,
            // Not a resolved kind: a session's window is its own.
            TerminalSurfaceTargetKind::SessionWindow | TerminalSurfaceTargetKind::HiddenPtyOnly => {
                0
            }
        },
        terminal_window_present,
        dawn_window_present,
        console_visible,
        recoverable_toggle: dawn_window_present,
        first_viewport_owner: "dawn_reactor",
        diagnostic_only: true,
        development_evidence_only: true,
        screenshot_is_proof: false,
        serial_log_is_proof: false,
        release_proof: false,
    }
}

static CONSOLE_VISIBLE: AtomicBool = AtomicBool::new(true);

pub(super) static mut ENABLED: bool = true;
pub(super) static DIRTY: AtomicBool = AtomicBool::new(true);
pub(super) static mut SURF_MODE: bool = true; // true=draw into window surface; false=overlay
pub(super) static mut CUR_COL: usize = 0;
pub(super) static mut CUR_ROW: usize = 0;
pub(super) static mut TBUF: [u8; 512] = [0; 512];
pub(super) static mut TLEN: usize = 0;

// Editing session state: when a shell prompt is active we render the prompt
// and the current input line at `EDIT_ROW`. This makes the prompt appear at
// the logical end of output instead of being pinned to the bottom.
pub(super) static mut EDIT_ACTIVE: bool = false;
pub(super) static mut EDIT_ROW: usize = 0; // row where prompt starts
pub(super) static mut EDIT_PROMPT_LEN: usize = 0; // cached prompt length (chars)
// Set when output scrolls the surface; forces next input-line redraw
pub(super) static mut SCROLLED_SINCE_LAST_INPUT: bool = false;
// Cached prompt bytes and current input line (to restore row without caret)
pub(super) static mut CUR_PROMPT_CHARS: [char; 64] = ['\0'; 64];
pub(super) static mut CUR_PROMPT_LEN: usize = 0;
pub(super) static mut CUR_EDIT_LINE: [char; 256] = ['\0'; 256];
pub(super) static mut CUR_EDIT_LEN: usize = 0;
// Visible caret position for overlay (surface does not contain caret)
pub(super) static mut CARET_ROW: usize = 0;
pub(super) static mut CARET_COL: usize = 0; // column in cells (0..cols-1)
pub(super) static mut CARET_VISIBLE: bool = true;
// Input redraw cache (module-scope so other fns can reset safely)
pub(super) static mut LAST_INPUT_BUF: [char; 256] = ['\0'; 256];
pub(super) static mut LAST_INPUT_LEN: usize = 0;
pub(super) static mut LAST_INPUT_CUR: usize = 0;
pub(super) static mut LAST_INPUT_PROMPT_LEN: usize = 0;
// What the prompt last drawn said, in which tones (`Prompt::signature`).
pub(super) static mut LAST_INPUT_PROMPT_SIG: u64 = 0;
pub(super) static mut LAST_INPUT_ROW: usize = usize::MAX;
pub(super) static mut LAST_INPUT_CARET_VISIBLE: bool = true;
pub(super) static mut SURF_UTF8_TAIL: [u8; 4] = [0; 4];
pub(super) static mut SURF_UTF8_TAIL_LEN: usize = 0;
const POINTER_INPUT_TERMINAL_DRAIN_MIN_PENDING: usize = 1024;
pub(super) static mut IME_PREEDIT_BUF: [char; 96] = ['\0'; 96];
pub(super) static mut IME_PREEDIT_LEN: usize = 0;
/// Where the caret is in the preedit, and the phrase of it that is being
/// converted: from here, up to there.
pub(super) static mut IME_PREEDIT_CARET: usize = 0;
pub(super) static mut IME_PREEDIT_FOCUS: (usize, usize) = (0, 0);
pub(super) static mut LAST_INPUT_FOCUS: (usize, usize) = (0, 0);
pub(super) static mut INPUT_SEL_START: usize = usize::MAX;
pub(super) static mut INPUT_SEL_END: usize = usize::MAX;
pub(super) static mut LAST_INPUT_SEL_START: usize = usize::MAX;
pub(super) static mut LAST_INPUT_SEL_END: usize = usize::MAX;
pub(super) static mut LAST_INPUT_PREEDIT_LEN: usize = 0;
// Rows the edit line took when last drawn from `LAST_INPUT_ROW`, and how many
// of its rows lay above the grid then (when it is longer than the grid).
pub(super) static mut LAST_INPUT_ROWS: usize = 0;
pub(super) static mut LAST_INPUT_SKIP: usize = 0;
// The caret last drawn, if it is still on the grid: its row counted from
// `LAST_INPUT_ROW`, its column and the cell it stands on.
pub(super) static mut LAST_CARET_SHOWN: bool = false;
pub(super) static mut LAST_CARET_ROW: usize = 0;
pub(super) static mut LAST_CARET_COL: usize = 0;
pub(super) static mut LAST_CARET_CELL: Option<Cell> = None;

#[inline]
pub(super) fn gpu_perf_visual_quiet_mode() -> bool {
    option_env!("KAGIROI_GPU_PERF_MODE").is_some()
}

pub fn init() {
    // Nothing to initialize yet; keep for future PTY hookup
    unsafe {
        ENABLED = true;
    }
    DIRTY.store(true, Ordering::Release);
    unsafe {
        SURF_MODE = true;
        CUR_COL = 0;
        CUR_ROW = 0;
    }
    // Disable legacy framebuffer text console when using surface terminal
    crate::drivers::framebuffer::text_console_set_enabled(false);
}

pub fn surface_console_visible() -> bool {
    CONSOLE_VISIBLE.load(Ordering::Acquire)
}

pub fn surface_console_set_visible(on: bool) {
    let prev = CONSOLE_VISIBLE.swap(on, Ordering::AcqRel);
    if prev == on {
        return;
    }
    DIRTY.store(true, Ordering::Release);
    if !on {
        crate::ui::compositor::force_full_next_tag("terminal_console_off");
    }
    crate::ui::compositor::mark_dirty();
}

pub fn surface_console_toggle() -> bool {
    let next = !surface_console_visible();
    surface_console_set_visible(next);
    next
}

pub fn current_terminal_surface_target_receipt() -> TerminalSurfaceTargetReceiptV1 {
    terminal_surface_target_receipt(
        crate::ui::compositor::get_window_rect(TERMINAL_PRIMARY_WINDOW_ID).is_some(),
        crate::ui::compositor::get_window_rect(TERMINAL_DAWN_FALLBACK_WINDOW_ID).is_some(),
        surface_console_visible(),
    )
}

static SURFACE_HELD: AtomicBool = AtomicBool::new(false);

/// Before the active terminal is parked: its whole grid is put on its
/// surface and it stops being drawn from its cells, so its window goes on
/// showing it as the window's own pixels.
pub(super) fn settle_on_surface() {
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let area = term_paint_area_from_window(target, w);
        let mut grid = super::backing::GRID.lock();
        if grid.size() != (area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H) {
            return false;
        }
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        if !grid.present(surface, w.surf_w as usize, area, 0, area.rows - 1) {
            return false;
        }
        grid.release_cells();
        let cr = w.client_rect();
        crate::ui::compositor::damage_rect(
            cr.x + area.x_pad_px as i32,
            cr.y + (area.row_offset_rows * fb::GLYPH_H) as i32,
            (area.cols * fb::GLYPH_W) as i32,
            (area.rows * fb::GLYPH_H) as i32,
        );
        true
    });
}

/// After a terminal became active: its grid is put on its surface whole
/// and its edit line drawn again, as its window may have changed size or
/// been drawn over while it was parked.
pub(super) fn repaint_after_switch() {
    unsafe {
        LAST_INPUT_ROW = usize::MAX;
        LAST_INPUT_LEN = 0;
    }
    PRESENT_WHOLE.store(true, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    crate::ui::compositor::mark_dirty();
}

/// While held, nothing draws the terminal on its surface, which something
/// else owns for the moment: the boot scene until the desktop is revealed,
/// a window arriving or leaving, a slide of the layout, another view. The
/// terminal still takes its output and what is typed and entered into its
/// grid and its lines (`backing::hold_presents`), as long as the grid keeps
/// its size; output that would need another size waits in the PTY.
/// Releasing presents the whole grid and repaints the edit line.
pub fn surface_hold(on: bool) {
    let was = SURFACE_HELD.swap(on, Ordering::AcqRel);
    let unpresented = super::backing::hold_presents(on);
    if was && !on {
        unsafe {
            LAST_INPUT_ROW = usize::MAX;
            LAST_INPUT_LEN = 0;
        }
        if unpresented {
            PRESENT_WHOLE.store(true, Ordering::Release);
        }
        DIRTY.store(true, Ordering::Release);
    }
}

/// The grid changed while the surface was held: the next drain presents
/// every row of it.
pub(super) static PRESENT_WHOLE: AtomicBool = AtomicBool::new(false);

/// While the surface is held the grid is drawn only at the size it has: one
/// that would have to change size (a layout on its way) waits.
pub(super) fn held_without_room(grid: &super::backing::Grid, area: TerminalPaintArea) -> bool {
    surface_held() && grid.size() != (area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H)
}

/// Where the terminal's caret row is inside its grid, in pixels from the
/// grid's top left: the middle of the row's height, a little in from its
/// start. What the user asked for was asked for here.
pub fn surface_caret_px() -> (i32, i32) {
    let (col, row) = unsafe { (CUR_COL, CUR_ROW) };
    (
        (col.min(24) * fb::GLYPH_W) as i32,
        (row * fb::GLYPH_H + fb::GLYPH_H / 2) as i32,
    )
}

pub fn surface_held() -> bool {
    SURFACE_HELD.load(Ordering::Acquire) || primary_out_of_view()
}

/// True while the active terminal is the first one and the work area shows
/// something else in its place: it has no place on the shell's surface to be
/// drawn in. Other terminals draw in their own windows then, and the first
/// one is made the active one between them to take what is written to it.
pub(super) fn primary_out_of_view() -> bool {
    super::session::active_session() == 0
        && crate::ui::shell::shell_ui().view != crate::ui::shell::ShellViewV1::Terminal
}

/// Where the terminal draws. While the surface is held it is still there:
/// the grid is drawn, only the presents wait (`surface_hold`).
pub(super) fn current_terminal_surface_target() -> Option<TerminalSurfaceTarget> {
    // A terminal opened after the first draws over the whole of its own
    // window (`session`).
    if let Some(window_id) = super::session::active_window() {
        return Some(TerminalSurfaceTarget {
            window_id,
            kind: TerminalSurfaceTargetKind::SessionWindow,
        });
    }
    primary_surface_target()
}

/// Where the first terminal draws.
pub(super) fn primary_surface_target() -> Option<TerminalSurfaceTarget> {
    let receipt = current_terminal_surface_target_receipt();
    match resolve_terminal_surface_target_kind(
        receipt.terminal_window_present,
        receipt.dawn_window_present,
        receipt.console_visible,
    ) {
        TerminalSurfaceTargetKind::DedicatedWindow => Some(TerminalSurfaceTarget {
            window_id: TERMINAL_PRIMARY_WINDOW_ID,
            kind: TerminalSurfaceTargetKind::DedicatedWindow,
        }),
        TerminalSurfaceTargetKind::DawnConsolePane => Some(TerminalSurfaceTarget {
            window_id: TERMINAL_DAWN_FALLBACK_WINDOW_ID,
            kind: TerminalSurfaceTargetKind::DawnConsolePane,
        }),
        TerminalSurfaceTargetKind::SessionWindow | TerminalSurfaceTargetKind::HiddenPtyOnly => None,
    }
}

/// Begin a new editing session at the current output cursor row. The prompt is
/// not drawn here; call `surface_draw_input` after this to render the current
/// input buffer.
pub fn surface_begin_edit(prompt: &Prompt) {
    // A program's screen has no edit line: keys go to the program.
    if super::screen_surface::screen_shown() {
        return;
    }
    unsafe {
        EDIT_ACTIVE = true;
        EDIT_ROW = CUR_ROW; // start where the next output would appear
        EDIT_PROMPT_LEN = prompt.chars().len();
    }
    LINES.lock().begin_edit();
}

#[inline]
fn push_byte(b: u8) {
    unsafe {
        let n = TLEN.min(512);
        if n < 512 {
            TBUF[n] = b;
            TLEN = n + 1;
        } else {
            // scroll left by one
            let sz = 512;
            for i in 1..sz {
                TBUF[i - 1] = TBUF[i];
            }
            TBUF[sz - 1] = b;
            TLEN = sz;
        }
    }
}

pub fn on_key_event(e: &KeyEvent) {
    unsafe {
        if !ENABLED {
            return;
        }
    }
    // In SURF_MODE (integrated terminal), the shell manages echo/line editing.
    // Avoid feeding PTY to prevent double echo.
    let surf = unsafe { SURF_MODE };
    if !surf {
        match e {
            KeyEvent::Char(ch) => {
                let c = *ch as u32;
                if (0x20..=0x7E).contains(&c) {
                    let b = [c as u8];
                    pty::write_input(&b);
                }
            }
            KeyEvent::Backspace => {
                let b = [0x08u8];
                pty::write_input(&b);
            }
            KeyEvent::Enter => {
                let b = [b'\n'];
                pty::write_input(&b);
            }
            _ => {}
        }
        DIRTY.store(true, Ordering::Release);
    }
}

#[inline]
pub fn mark_dirty() {
    DIRTY.store(true, Ordering::Release);
}

// ----------------- Surface rendering path -----------------

pub(super) fn term_geom_from_window(w: &crate::ui::window::Window) -> (usize, usize) {
    let cols = (w.surf_w.max(0) as usize) / fb::GLYPH_W;
    let rows = (w.surf_h.max(0) as usize) / fb::GLYPH_H;
    (cols.max(1), rows.max(1))
}

pub(super) fn term_paint_area_from_window(
    target: TerminalSurfaceTarget,
    w: &crate::ui::window::Window,
) -> TerminalPaintArea {
    let (cols, total_rows) = term_geom_from_window(w);
    if target.kind == TerminalSurfaceTargetKind::SessionWindow {
        // Inset from the frame as the first terminal is in its card.
        let pad = SESSION_WINDOW_PAD_X_PX;
        let inner_w = (w.surf_w.max(0) as usize).saturating_sub(pad * 2);
        return TerminalPaintArea {
            cols: (inner_w / fb::GLYPH_W).max(1).min(cols),
            rows: total_rows,
            row_offset_rows: 0,
            x_pad_px: pad,
        };
    }
    if target.kind != TerminalSurfaceTargetKind::DawnConsolePane {
        return TerminalPaintArea {
            cols,
            rows: total_rows,
            row_offset_rows: 0,
            x_pad_px: 0,
        };
    }
    let shell_grid = crate::ui::window::shell_painted_terminal(w.surf_w, w.surf_h);
    if let Some(grid) = shell_grid {
        // The grid is a whole number of cells whose top sits on a cell row.
        return TerminalPaintArea {
            cols: (grid.w.max(0) as usize / fb::GLYPH_W).max(1),
            rows: (grid.h.max(0) as usize / fb::GLYPH_H).max(1),
            row_offset_rows: grid.y.max(0) as usize / fb::GLYPH_H,
            x_pad_px: grid.x.max(0) as usize,
        };
    }
    let rows = dawn_console_pane_rows(total_rows);
    let pad = DAWN_CONSOLE_PAD_X_PX;
    let inner_w = (w.surf_w.max(0) as usize).saturating_sub(pad * 2);
    TerminalPaintArea {
        cols: (inner_w / fb::GLYPH_W).max(1).min(cols),
        rows,
        row_offset_rows: total_rows.saturating_sub(rows),
        x_pad_px: pad,
    }
}

#[inline]
fn utf8_seq_len(b0: u8) -> usize {
    if b0 < 0x80 {
        1
    } else if (b0 & 0b1110_0000) == 0b1100_0000 {
        2
    } else if (b0 & 0b1111_0000) == 0b1110_0000 {
        3
    } else if (b0 & 0b1111_1000) == 0b1111_0000 {
        4
    } else {
        0
    }
}

#[inline]
pub(super) fn draw_cell_rgba(
    buf: &mut [u32],
    stride: usize,
    col: usize,
    row: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    let origin = (
        col.saturating_mul(fb::GLYPH_W),
        row.saturating_mul(fb::GLYPH_H),
    );
    let size = (fb::GLYPH_W, fb::GLYPH_H);
    // Set in the shell's monospace face like the rest of the UI; the
    // bitmap face only draws what that face does not have.
    if !crate::ui::text::vector::draw_terminal_cell(buf, stride, origin, size, fg, bg, ch) {
        pixel_cell::draw_at(buf, stride, origin, size, fg, bg, ch);
    }
}

/// Draws `cell` at `col`, `row` in `fg` on `bg`; a mark of a `--stat` bar
/// (`dot`) as a dot of that color instead of its glyph, unless the cell is
/// selected.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_cell(
    buf: &mut [u32],
    stride: usize,
    col: usize,
    row: usize,
    cell: Cell,
    fg: [u8; 3],
    bg: [u8; 3],
    dot: Option<[u8; 3]>,
) {
    match dot {
        Some(color) if cell.role == Role::Ink => {
            draw_terminal_glyph(buf, stride, col, row, cell.width(), fg, bg, ' ');
            let center = (
                (col * fb::GLYPH_W + fb::GLYPH_W / 2) as i32,
                (row * fb::GLYPH_H + fb::GLYPH_H / 2) as i32,
            );
            draw_disc(buf, stride, center, 3, 0, color);
        }
        _ => draw_terminal_glyph(buf, stride, col, row, cell.width(), fg, bg, cell.ch),
    }
    draw_cell_lines(buf, stride, col, row, cell, fg);
}

/// The rows of a cell its underline and its line through take (SGR 4 and
/// 9): one pixel each, in the ink, across every column the cell takes.
pub(super) const fn cell_line_rows() -> (usize, usize) {
    (fb::GLYPH_H - 2, fb::GLYPH_H / 2)
}

fn draw_cell_lines(
    buf: &mut [u32],
    stride: usize,
    col: usize,
    row: usize,
    cell: Cell,
    ink: [u8; 3],
) {
    let pen = cell.pen();
    let (under, through) = cell_line_rows();
    let [r, g, b] = ink;
    let px = u32::from_be_bytes([255, r, g, b]);
    let x0 = col * fb::GLYPH_W;
    let width = cell.width() * fb::GLYPH_W;
    for (on, dy) in [(pen.underline(), under), (pen.strike(), through)] {
        if !on {
            continue;
        }
        let base = (row * fb::GLYPH_H + dy) * stride + x0;
        if let Some(line) = buf.get_mut(base..base + width) {
            line.fill(px);
        }
    }
}

pub(super) fn draw_terminal_glyph(
    buf: &mut [u32],
    stride: usize,
    col: usize,
    row: usize,
    cells: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    pixel_cell::draw_glyph(
        buf,
        stride,
        (
            col.saturating_mul(fb::GLYPH_W),
            row.saturating_mul(fb::GLYPH_H),
        ),
        (fb::GLYPH_W, fb::GLYPH_H),
        cells,
        fg,
        bg,
        ch,
    );
}

pub(super) fn clear_row_rgba(buf: &mut [u32], stride: usize, row: usize, cols: usize, bg: [u8; 3]) {
    let (br, bg2, bb) = (bg[0] as u32, bg[1] as u32, bg[2] as u32);
    let bgpx = (0xFFu32 << 24) | (br << 16) | (bg2 << 8) | bb;
    let y0 = row * fb::GLYPH_H;
    for dy in 0..fb::GLYPH_H {
        let py = y0 + dy;
        let base = py * stride;
        for x in 0..(cols * fb::GLYPH_W) {
            buf[base + x] = bgpx;
        }
    }
}

pub(super) fn clear_paint_row_rgba(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    row: usize,
    bg: [u8; 3],
) {
    clear_row_rgba(buf, stride, area.backing_row(row), area.cols, bg);
}

pub(super) fn clear_paint_area_rgba(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    bg: [u8; 3],
) {
    for row in 0..area.rows {
        clear_paint_row_rgba(buf, stride, area, row, bg);
    }
}

/// Draws rows `skip..skip + count` of an edit line laid out at `area.cols`
/// on rows `row..row + count` of the grid, clearing those rows first. With
/// `ink` every cell is drawn in the terminal's ink, as an entered line is.
pub(super) fn draw_edit_rows(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    (row, skip, count): (usize, usize, usize),
    cells: &[Cell],
    colors: &RoleColors,
    ink: bool,
) {
    for r in row..row + count {
        clear_paint_row_rgba(buf, stride, area, r, colors.ground());
    }
    super::lines::place(cells, area.cols, |r, col, index| {
        if r < skip || r >= skip + count {
            return;
        }
        let cell = cells[index];
        let (fg, bg) = if ink {
            colors.get(Role::Ink)
        } else {
            colors.cell(cell)
        };
        let at = area.backing_row(row + r - skip);
        draw_terminal_glyph(buf, stride, col, at, cell.width(), fg, bg, cell.ch);
    });
}

/// The caret in the shape the composition gives it (`cursor`): a line one
/// pixel wide at the left edge of its cell, two pixels under it, or the
/// whole cell with the character on it (`LAST_CARET_CELL`) in the color of
/// the ground it stood on, so it still reads.
pub(super) fn draw_caret(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    row: usize,
    col: usize,
    color: [u8; 3],
) {
    let (shape, _) = crate::ui::shell::shell_cursor();
    let under = unsafe { LAST_CARET_CELL };
    let at_row = area.backing_row(row);
    let (x, y) = (col * fb::GLYPH_W, at_row * fb::GLYPH_H);
    let cells = under.map_or(1, |cell| cell.width());
    let (dx, dy, w, h) = caret_rect(shape, cells);
    let [r, g, b] = color;
    let px = u32::from_be_bytes([255, r, g, b]);
    // The ground the caret covers, for the character on a block.
    let ground = buf
        .get(y * stride + x)
        .map(|px| {
            let [_, r, g, b] = px.to_be_bytes();
            [r, g, b]
        })
        .unwrap_or([0, 0, 0]);
    for line in dy..dy + h {
        let base = (y + line) * stride + x + dx;
        if let Some(span) = buf.get_mut(base..base + w) {
            span.fill(px);
        }
    }
    if shape == crate::ui::shell::ShellCursorV1::Block
        && let Some(cell) = under.filter(|cell| cell.ch != ' ')
    {
        draw_terminal_glyph(buf, stride, col, at_row, cells, ground, color, cell.ch);
    }
}

/// The pixels of a cell the caret takes in `shape`, over `cells` columns:
/// left, top, width and height.
pub(super) const fn caret_rect(
    shape: crate::ui::shell::ShellCursorV1,
    cells: usize,
) -> (usize, usize, usize, usize) {
    match shape {
        crate::ui::shell::ShellCursorV1::Bar => (0, 0, 1, fb::GLYPH_H),
        crate::ui::shell::ShellCursorV1::Underline => (0, fb::GLYPH_H - 2, cells * fb::GLYPH_W, 2),
        crate::ui::shell::ShellCursorV1::Block => (0, 0, cells * fb::GLYPH_W, fb::GLYPH_H),
    }
}

/// Puts out a caret drawn at `row`, `col`: the cell it stood on is drawn
/// again, or the ground where there was none.
pub(super) fn erase_caret(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    (row, col): (usize, usize),
    cell: Option<Cell>,
    colors: &RoleColors,
) {
    match cell {
        Some(cell) => {
            let (fg, bg) = colors.cell(cell);
            let at = area.backing_row(row);
            draw_cell(buf, stride, col, at, cell, fg, bg, None);
        }
        None => {
            let ground = colors.ground();
            draw_terminal_glyph(
                buf,
                stride,
                col,
                area.backing_row(row),
                1,
                ground,
                ground,
                ' ',
            );
        }
    }
}

pub(super) fn draw_cell_in_area_rgba(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    col: usize,
    row: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    ch: char,
) {
    draw_cell_rgba(buf, stride, col, area.backing_row(row), fg, bg, ch);
}

pub(super) fn scroll_up_one(
    buf: &mut [u32],
    stride: usize,
    area: &mut TerminalPaintArea,
    bg: [u8; 3],
) {
    if area.rows == 0 {
        return;
    }
    let first = area.row_offset_rows * fb::GLYPH_H * stride;
    let count = fb::GLYPH_H * stride;
    super::backing::remember_row(&buf[first..first + count]);
    area.row_offset_rows = (area.row_offset_rows + 1) % area.rows;
    clear_paint_row_rgba(buf, stride, *area, area.rows - 1, bg);
    // The cached input row moved up with its content. Leaving it in place
    // made the next caret-erase redraw the old command over fresh output.
    unsafe {
        LAST_INPUT_ROW = match LAST_INPUT_ROW {
            usize::MAX | 0 => usize::MAX,
            row => row - 1,
        };
    }
}

pub fn terminal_drain_deferred_during_pointer_input(pointer_input_critical: bool) -> bool {
    pointer_input_critical && pty::output_pending_len() < POINTER_INPUT_TERMINAL_DRAIN_MIN_PENDING
}

pub fn surface_drain_and_render_budgeted(pointer_input_critical: bool) -> bool {
    unsafe {
        if !ENABLED || !SURF_MODE {
            return false;
        }
    }
    if terminal_drain_deferred_during_pointer_input(pointer_input_critical) {
        return false;
    }
    if gpu_perf_visual_quiet_mode() {
        let _ = pty::drain_output(|_| {});
        DIRTY.store(false, Ordering::Release);
        return false;
    }
    let Some(target) = current_terminal_surface_target() else {
        return false;
    };
    // get terminal window mutably, then mutate its surface
    let changed_any = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let area = term_paint_area_from_window(target, w);
        let (cols, rows) = (area.cols, area.rows);
        let mut changed = false;
        let mut cells_only = false;
        let mut min_row: usize = usize::MAX;
        let mut max_row: usize = 0;
        if let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) {
            let placement = area;
            let mut area = TerminalPaintArea {
                row_offset_rows: 0,
                x_pad_px: 0,
                ..placement
            };
            let mut grid = super::backing::GRID.lock();
            if held_without_room(&grid, area) {
                return false;
            }
            if LINES.lock().take_reshaped() {
                REPAINT_FROM_LINES.store(true, Ordering::Release);
            }
            // Output goes on the rows: what the list of words covers comes
            // back first, and the list is drawn again with the next step.
            // A program's screen starting or ending takes them away too.
            let uncovered = if pty::output_pending_len() > 0
                || pty::marks_wait(super::session::active_session() as u8)
            {
                super::assist::undraw(&mut grid)
            } else {
                None
            };
            let Some(new_grid) = fit_grid(&mut grid, area, target.kind) else {
                return false;
            };
            if target.kind == TerminalSurfaceTargetKind::SessionWindow {
                // The shell's colors changed: the kept pixels follow, and
                // everything is drawn again.
                let colors = crate::ui::shell::shell_terminal_colors();
                drop(grid);
                let recolored = super::backing::follow_colors([
                    colors.ground,
                    colors.ink,
                    colors.prompt,
                    colors.caret,
                ]);
                grid = super::backing::GRID.lock();
                if recolored {
                    unsafe {
                        LAST_INPUT_ROW = usize::MAX;
                        LAST_INPUT_LEN = 0;
                    }
                    PRESENT_WHOLE.store(true, Ordering::Release);
                }
                // The window's ground around the grid.
                if new_grid || recolored || PRESENT_WHOLE.load(Ordering::Acquire) {
                    let [r, g, b] = pane_bg(target.kind);
                    surface.fill(u32::from_be_bytes([255, r, g, b]));
                    PRESENT_WHOLE.store(true, Ordering::Release);
                }
            }
            let stride = grid.width;
            grid.bind_cells(target.window_id, placement);
            let mut cells = core::mem::take(&mut grid.dirty);
            area.row_offset_rows = grid.first_row;
            let buf = grid.pixels.as_mut_slice();
            let fg = pane_fg(target.kind);
            let bg = pane_bg(target.kind);
            // Hide mouse cursor if it intersects client rect to prevent XOR flicker
            let cr = w.client_rect();
            let guard = fb::cursor_guard_rect_begin(cr.x, cr.y, cr.w, cr.h);
            if new_grid {
                changed = true;
                min_row = 0;
                max_row = rows - 1;
                unsafe {
                    CUR_ROW = CUR_ROW.min(rows - 1);
                    CUR_COL = CUR_COL.min(cols - 1);
                    EDIT_ROW = EDIT_ROW.min(rows - 1);
                    SCROLLED_SINCE_LAST_INPUT = true;
                }
            }
            if let Some((lo, hi)) = uncovered {
                changed = true;
                min_row = min_row.min(lo);
                max_row = max_row.max(hi);
            }
            // What was drawn while the surface was held comes out whole.
            if !surface_held() && PRESENT_WHOLE.swap(false, Ordering::AcqRel) {
                changed = true;
                min_row = 0;
                max_row = rows - 1;
            }
            // drain PTY output; output uses the full client rows (no reserved
            // bottom). 編集行は後段で同じ行に再描画する。
            // Every cell drawn is also kept as text, for wrapping again.
            let mut lines = LINES.lock();
            let mut sgr = SGR.lock();
            // While a program draws (`run --tty`), its output goes to its
            // screen, drawn on the grid (`screen_surface`).
            let mut shown = super::screen_surface::SCREEN.lock();
            let look = RoleColors::of(target.kind);
            let caret = pane_caret(target.kind);
            macro_rules! screen_canvas {
                () => {
                    super::screen_surface::Canvas {
                        buf: &mut *buf,
                        stride,
                        area: &mut area,
                        cells: &mut cells,
                        colors: &look,
                        ground: bg,
                        caret,
                        changed: (usize::MAX, 0),
                    }
                };
            }
            macro_rules! fold_changed {
                ($canvas:expr) => {
                    let (lo, hi) = $canvas.changed;
                    if lo <= hi {
                        changed = true;
                        min_row = min_row.min(lo);
                        max_row = max_row.max(hi);
                    }
                };
            }
            if new_grid && let Some(mode) = shown.as_mut() {
                let mut canvas = screen_canvas!();
                super::screen_surface::redrawn(mode, &mut lines, &mut canvas);
                fold_changed!(canvas);
            }
            let budget =
                if shown.is_some() || pty::marks_wait(super::session::active_session() as u8) {
                    super::screen_surface::READ_BUDGET
                } else {
                    usize::MAX
                };
            let _ = pty::drain_pieces(budget, |piece| {
                let chunk = match piece {
                    pty::Piece::Bytes(bytes) => bytes,
                    pty::Piece::Mark(mark) => {
                        let mut canvas = screen_canvas!();
                        match mark {
                            pty::Mark::Screen { cols, rows } => super::screen_surface::start(
                                &mut shown,
                                (cols, rows),
                                &mut lines,
                                &mut canvas,
                            ),
                            pty::Mark::Lines => {
                                super::screen_surface::finish(&mut shown, &mut lines, &mut canvas)
                            }
                        }
                        fold_changed!(canvas);
                        changed = true;
                        return;
                    }
                };
                if let Some(mode) = shown.as_mut() {
                    super::screen_surface::feed(mode, chunk);
                    changed = true;
                    return;
                }
                let colors = RoleColors::of(target.kind);
                let mut stream = Vec::with_capacity(unsafe { SURF_UTF8_TAIL_LEN } + chunk.len());
                unsafe {
                    if SURF_UTF8_TAIL_LEN > 0 {
                        let tail_len = SURF_UTF8_TAIL_LEN.min(4);
                        stream.extend_from_slice(&SURF_UTF8_TAIL[..tail_len]);
                        SURF_UTF8_TAIL_LEN = 0;
                    }
                }
                stream.extend_from_slice(chunk);

                let mut i = 0usize;
                while i < stream.len() {
                    let b = stream[i];
                    // Escape sequences are not text: SGR picks the colors
                    // of what follows, the others are left out.
                    if sgr.take(b) {
                        i += 1;
                        // Moves and erases within the cursor's row act on
                        // the lines and the grid alike.
                        if let Some((op, param)) = sgr.take_action() {
                            let at = unsafe { CUR_COL.min(cols - 1) };
                            let n = usize::from(param.max(1));
                            let to_col = match op {
                                b'G' | b'`' => Some((n - 1).min(cols - 1)),
                                b'C' => Some((at + n).min(cols - 1)),
                                b'D' => Some(at.saturating_sub(n)),
                                _ => None,
                            };
                            if let Some(col) = to_col {
                                lines.seek_col(col);
                                unsafe {
                                    CUR_COL = col;
                                }
                            }
                            // The columns erased on the cursor's row.
                            let erased = match op {
                                b'K' => {
                                    lines.erase_in_row(param);
                                    match param {
                                        0 => Some((at, cols)),
                                        1 => Some((0, at + 1)),
                                        2 => Some((0, cols)),
                                        _ => None,
                                    }
                                }
                                b'X' => {
                                    let n = n.min(cols - at);
                                    lines.erase_cells(n);
                                    Some((at, at + n))
                                }
                                _ => None,
                            };
                            if let Some((from, to)) = erased {
                                let row = unsafe { CUR_ROW };
                                for col in from..to {
                                    draw_cell_in_area_rgba(
                                        buf, stride, area, col, row, fg, bg, ' ',
                                    );
                                }
                                cells.add(super::backing::CellBox {
                                    x: from,
                                    y: area.backing_row(row),
                                    w: to - from,
                                    h: 1,
                                });
                                min_row = min_row.min(row);
                                max_row = max_row.max(row);
                                unsafe {
                                    if LAST_INPUT_ROW != usize::MAX
                                        && (LAST_INPUT_ROW..LAST_INPUT_ROW + LAST_INPUT_ROWS.max(1))
                                            .contains(&row)
                                    {
                                        LAST_INPUT_ROW = usize::MAX;
                                    }
                                }
                            }
                        }
                        continue;
                    }
                    if b == 0x08 {
                        lines.backspace();
                        unsafe {
                            CUR_COL = CUR_COL.saturating_sub(1);
                            cells.add(super::backing::CellBox {
                                x: CUR_COL,
                                y: area.backing_row(CUR_ROW),
                                w: 1,
                                h: 1,
                            });
                            draw_cell_in_area_rgba(
                                buf, stride, area, CUR_COL, CUR_ROW, fg, bg, ' ',
                            );
                        }
                        let r = unsafe { CUR_ROW };
                        if r < min_row {
                            min_row = r;
                        }
                        if r > max_row {
                            max_row = r;
                        }
                        i += 1;
                        continue;
                    }
                    if b == b'\r' {
                        lines.carriage_return();
                        unsafe {
                            CUR_COL = 0;
                        }
                        i += 1;
                        continue;
                    }
                    if b == b'\n' {
                        lines.newline();
                        unsafe {
                            CUR_COL = 0;
                            CUR_ROW += 1;
                            if CUR_ROW >= rows {
                                scroll_up_one(buf, stride, &mut area, bg);
                                cells.add(super::backing::CellBox {
                                    x: 0,
                                    y: area.backing_row(rows - 1),
                                    w: cols,
                                    h: 1,
                                });
                                CUR_ROW = rows - 1;
                                if EDIT_ACTIVE && EDIT_ROW > 0 {
                                    EDIT_ROW -= 1;
                                }
                                SCROLLED_SINCE_LAST_INPUT = true;
                                min_row = 0;
                                max_row = rows.saturating_sub(1);
                            } else {
                                let r = CUR_ROW;
                                if r < min_row {
                                    min_row = r;
                                }
                                if r > max_row {
                                    max_row = r;
                                }
                            }
                            if EDIT_ACTIVE {
                                EDIT_ROW = CUR_ROW;
                            }
                        }
                        i += 1;
                        continue;
                    }
                    if b < 0x20 {
                        i += 1;
                        continue;
                    }

                    let ch = if b < 0x80 {
                        i += 1;
                        b as char
                    } else {
                        let need = utf8_seq_len(b);
                        if need == 0 {
                            i += 1;
                            '\u{FFFD}'
                        } else if i + need > stream.len() {
                            unsafe {
                                let rem = stream.len() - i;
                                SURF_UTF8_TAIL[..rem].copy_from_slice(&stream[i..]);
                                SURF_UTF8_TAIL_LEN = rem;
                            }
                            break;
                        } else {
                            match core::str::from_utf8(&stream[i..i + need]) {
                                Ok(s) => {
                                    i += need;
                                    s.chars().next().unwrap_or('\u{FFFD}')
                                }
                                Err(_) => {
                                    i += 1;
                                    '\u{FFFD}'
                                }
                            }
                        }
                    };

                    let nerd = nerd_font_mode();
                    let width = char_display_width(ch, nerd);
                    if width == 0 {
                        continue;
                    }
                    let pen = sgr.pen;
                    let (ink, ground) = colors.cell(Cell::written(ch, width > 1, pen));
                    lines.put(Cell::written(ch, width > 1, pen));
                    unsafe {
                        if CUR_COL + width > cols {
                            CUR_COL = 0;
                            CUR_ROW += 1;
                        }
                        if CUR_ROW >= rows {
                            scroll_up_one(buf, stride, &mut area, bg);
                            cells.add(super::backing::CellBox {
                                x: 0,
                                y: area.backing_row(rows - 1),
                                w: cols,
                                h: 1,
                            });
                            CUR_ROW = rows - 1;
                            if EDIT_ACTIVE && EDIT_ROW > 0 {
                                EDIT_ROW -= 1;
                            }
                            SCROLLED_SINCE_LAST_INPUT = true;
                            min_row = 0;
                            max_row = rows.saturating_sub(1);
                        }
                        min_row = min_row.min(CUR_ROW);
                        max_row = max_row.max(CUR_ROW);
                        cells.add(super::backing::CellBox {
                            x: CUR_COL,
                            y: area.backing_row(CUR_ROW),
                            w: width.min(cols - CUR_COL),
                            h: 1,
                        });
                        draw_cell(
                            buf,
                            stride,
                            CUR_COL,
                            area.backing_row(CUR_ROW),
                            Cell::written(ch, width > 1, pen),
                            ink,
                            ground,
                            None,
                        );
                        // Output now owns the cached input row; restoring the
                        // old prompt line there would erase this output.
                        if LAST_INPUT_ROW != usize::MAX
                            && (LAST_INPUT_ROW..LAST_INPUT_ROW + LAST_INPUT_ROWS.max(1))
                                .contains(&CUR_ROW)
                        {
                            LAST_INPUT_ROW = usize::MAX;
                        }
                        CUR_COL += width;
                        if CUR_COL >= cols {
                            CUR_COL = 0;
                            CUR_ROW += 1;
                        }
                        if CUR_ROW >= rows {
                            scroll_up_one(buf, stride, &mut area, bg);
                            cells.add(super::backing::CellBox {
                                x: 0,
                                y: area.backing_row(rows - 1),
                                w: cols,
                                h: 1,
                            });
                            CUR_ROW = rows - 1;
                            if EDIT_ACTIVE && EDIT_ROW > 0 {
                                EDIT_ROW -= 1;
                            }
                            SCROLLED_SINCE_LAST_INPUT = true;
                            min_row = 0;
                            max_row = rows.saturating_sub(1);
                        }
                        let r = CUR_ROW;
                        if r < min_row {
                            min_row = r;
                        }
                        if r > max_row {
                            max_row = r;
                        }
                    }
                }
                changed = true;
            });
            if let Some(mode) = shown.as_mut() {
                let mut canvas = screen_canvas!();
                let more = super::screen_surface::render(
                    mode,
                    &mut lines,
                    &mut canvas,
                    crate::orchestrator::monotonic_ms(),
                    super::screen_surface::DRAW_BUDGET,
                );
                fold_changed!(canvas);
                // What is left is drawn in the next draws: the shell comes
                // back for it soon, and answers keys in between.
                if more || pty::output_pending_len() > 0 {
                    DIRTY.store(true, Ordering::Release);
                    crate::ui::compositor::mark_dirty();
                }
            }
            drop(shown);
            drop(sgr);
            grid.first_row = area.row_offset_rows;
            grid.dirty = cells;
            let gone = lines.take_dropped_rows();
            if gone > 0 && super::backing::HISTORY.lock().forget_oldest(gone) {
                draw_deep_view(&grid, &lines, area, target.kind);
            }
            // A command's line became its block's head, or a block's rows
            // changed: the next drain draws everything again from the lines.
            if lines.take_reshaped() {
                REPAINT_FROM_LINES.store(true, Ordering::Release);
                DIRTY.store(true, Ordering::Release);
                crate::ui::compositor::mark_dirty();
            }
            drop(lines);
            if changed && min_row != usize::MAX {
                cells_only = grid.gpu_active && super::backing::HISTORY.lock().offset == 0;
                if cells_only {
                    grid.surface_stale = true;
                } else {
                    grid.present(surface, w.surf_w as usize, placement, min_row, max_row);
                }
            }
            fb::cursor_guard_rect_end(guard);
        }
        if changed {
            let cr = w.client_rect();
            if cells_only {
                crate::ui::compositor::damage_rect(
                    cr.x + area.x_pad_px as i32,
                    cr.y + (area.row_offset_rows * fb::GLYPH_H) as i32,
                    1,
                    1,
                );
                return true;
            }
            // damage only changed rows (plus a small safety margin)
            if min_row == usize::MAX {
                min_row = 0;
                max_row = 0;
            }
            let y =
                cr.y + ((area.row_offset_rows.saturating_add(min_row)) as i32) * fb::GLYPH_H as i32;
            let h = ((max_row.saturating_sub(min_row) + 1) as i32) * fb::GLYPH_H as i32;
            let wpx = core::cmp::min(cr.w, (cols as i32) * fb::GLYPH_W as i32);
            if h > 0 && wpx > 0 {
                crate::ui::compositor::damage_rect(cr.x + area.x_pad_px as i32, y, wpx, h);
            }
        }
        changed
    });
    changed_any
}

pub fn surface_drain_and_render() -> bool {
    surface_drain_and_render_budgeted(false)
}

/// Navigate retained output while the mouse is over the actual terminal.
/// Positive lines go into history, negative lines return to the live view.
pub fn surface_scroll_history(lines: i32, under_pointer: bool) -> bool {
    if !under_pointer && super::backing::HISTORY.lock().offset == 0 {
        return false;
    }
    // A program that asked for the mouse is told of the wheel; the
    // alternate screen of one that did not has no history above it.
    if super::screen_surface::screen_shown() && under_pointer {
        let (x, y) = fb::cursor_xy_px();
        if super::selection::program_wheel(x as i32, y as i32, lines > 0) {
            return true;
        }
    }
    if super::screen_surface::program_alt_active() && lines > 0 {
        return false;
    }
    scroll_history_view(lines, under_pointer)
}

/// Columns and rows of the active terminal's grid.
pub fn surface_cells() -> (usize, usize) {
    let (w, h) = super::backing::GRID.lock().size();
    ((w / fb::GLYPH_W).max(1), (h / fb::GLYPH_H).max(1))
}

/// Lines kept above the grid and how many lines back from the newest the
/// grid shows, for the shell's scrollbar.
pub fn surface_history_lines() -> (usize, usize) {
    let history = super::backing::HISTORY.lock();
    (history.total(), history.offset)
}

/// Shows the grid `back` lines back from the newest, as far as lines are
/// kept: what the shell's scrollbar asks for while it is held.
pub fn surface_scroll_history_to(back: usize) -> bool {
    let shown = super::backing::HISTORY.lock().offset;
    let lines = (back as i64 - shown as i64).clamp(-(i32::MAX as i64), i32::MAX as i64) as i32;
    lines != 0 && scroll_history_view(lines, false)
}

/// Moves the view by `lines` and draws it. With `under_pointer` only while
/// the pointer is over the grid of the topmost terminal. The shell's
/// scrollbar is brought up to date when the view moved.
fn scroll_history_view(lines: i32, under_pointer: bool) -> bool {
    let moved = scroll_history_draw(lines, under_pointer);
    #[cfg(target_os = "none")]
    if moved && under_pointer {
        super::tuning::bench::wheel();
    }
    if moved {
        crate::ui::compositor::refresh_shell_pointer();
    }
    moved
}

fn scroll_history_draw(lines: i32, under_pointer: bool) -> bool {
    // A held terminal is not in view to be scrolled.
    if surface_held() {
        return false;
    }
    let Some(target) = current_terminal_surface_target() else {
        return false;
    };
    let (px, py) = fb::cursor_xy_px();
    if under_pointer
        && crate::ui::compositor::topmost_at(px as i32, py as i32) != Some(target.window_id)
    {
        return false;
    }
    // Inside the shell the wheel also works over the scrollbar beside the
    // text, in the shell surface's coordinates.
    let bar = (target.kind == TerminalSurfaceTargetKind::DawnConsolePane)
        .then(crate::ui::window::shell_shown_layout)
        .flatten()
        .map(|layout| layout.term_scroll());
    let mut handled = false;
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let area = term_paint_area_from_window(target, w);
        let cr = w.client_rect();
        let (x, y) = (
            cr.x + area.x_pad_px as i32,
            cr.y + (area.row_offset_rows * fb::GLYPH_H) as i32,
        );
        let (width, height) = (
            (area.cols * fb::GLYPH_W) as i32,
            (area.rows * fb::GLYPH_H) as i32,
        );
        let (px, py) = (px as i32, py as i32);
        let over_text = (x..x + width).contains(&px) && (y..y + height).contains(&py);
        let over_bar = bar.is_some_and(|bar| bar.contains(px - cr.x, py - cr.y));
        if under_pointer && !(over_text || over_bar) {
            return false;
        }
        handled = true;
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        {
            let mut h = super::backing::HISTORY.lock();
            let before = h.offset;
            h.scroll(lines);
            if before == h.offset {
                return false;
            }
        }
        let mut grid = super::backing::GRID.lock();
        // The running block's head kept at the grid's top belongs to the
        // newest rows only: it goes before the view moves.
        super::assist::undraw_pin(&mut grid);
        if grid.size() == (area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H) {
            draw_deep_view(&grid, &LINES.lock(), area, target.kind);
        }
        grid.present(surface, w.surf_w as usize, area, 0, area.rows - 1);
        drop(grid);
        crate::ui::compositor::damage_rect(x, y, width, height);
        true
    });
    handled
}

/// The colors a block's head and fold rows are drawn with, read once for a
/// whole redraw.
#[derive(Clone, Copy)]
pub(super) struct BlockLook {
    ground: [u8; 3],
    removed: [u8; 3],
    ok: [u8; 3],
    bad: [u8; 3],
    run: [u8; 3],
    soft: [u8; 3],
    faint: [u8; 3],
}

impl BlockLook {
    pub(super) fn of(kind: TerminalSurfaceTargetKind) -> Self {
        let colors = crate::ui::shell::shell_block_colors();
        Self {
            ground: pane_bg(kind),
            removed: colors.removed,
            ok: colors.ok,
            bad: colors.attention,
            run: colors.accent,
            soft: colors.soft,
            faint: colors.faint,
        }
    }
}

impl BlockLook {
    /// The ground of a row of a difference: the terminal's ground with a
    /// little of the color that says what the line does.
    pub(super) fn tint_ground(&self, tint: super::lines::Tint) -> [u8; 3] {
        use super::lines::Tint;
        let (rgb, sixteenths) = match tint {
            Tint::Added => (self.ok, 3),
            Tint::Removed => (self.removed, 3),
            Tint::Hunk => (self.run, 2),
            Tint::File => (self.soft, 1),
        };
        let mix = |a: u8, b: u8| {
            ((u32::from(a) * (16 - sixteenths) + u32::from(b) * sixteenths) / 16) as u8
        };
        [
            mix(self.ground[0], rgb[0]),
            mix(self.ground[1], rgb[1]),
            mix(self.ground[2], rgb[2]),
        ]
    }

    /// The ground under a changed word of a removed or added line: the
    /// row's tint, stronger.
    pub(super) fn strong_ground(&self, tint: super::lines::Tint) -> [u8; 3] {
        use super::lines::Tint;
        let (rgb, sixteenths) = match tint {
            Tint::Added => (self.ok, 7),
            Tint::Removed => (self.removed, 7),
            other => return self.tint_ground(other),
        };
        let mix = |a: u8, b: u8| {
            ((u32::from(a) * (16 - sixteenths) + u32::from(b) * sixteenths) / 16) as u8
        };
        [
            mix(self.ground[0], rgb[0]),
            mix(self.ground[1], rgb[1]),
            mix(self.ground[2], rgb[2]),
        ]
    }

    /// The terminal's ground with `sixteenths` of `rgb` over it, as a row
    /// washed in that color is drawn.
    pub(super) fn wash(&self, rgb: [u8; 3], sixteenths: u32) -> [u8; 3] {
        let mix = |a: u8, b: u8| {
            ((u32::from(a) * (16 - sixteenths) + u32::from(b) * sixteenths) / 16) as u8
        };
        [
            mix(self.ground[0], rgb[0]),
            mix(self.ground[1], rgb[1]),
            mix(self.ground[2], rgb[2]),
        ]
    }

    /// The color of a dot of a `--stat` bar.
    pub(super) fn dot(&self, tint: super::lines::Tint) -> [u8; 3] {
        match tint {
            super::lines::Tint::Removed => self.removed,
            _ => self.ok,
        }
    }

    /// `on`, with the ground of a changed word (`changed`) where the row's
    /// tint would be.
    pub(super) fn on_changed(
        &self,
        tint: Option<[u8; 3]>,
        changed: Option<[u8; 3]>,
        bg: [u8; 3],
    ) -> [u8; 3] {
        let bg = self.on(tint, bg);
        match changed {
            Some(strong) if Some(bg) == tint => strong,
            _ => bg,
        }
    }

    /// `bg` as drawn on a row grounded in `tint`: the terminal's own ground
    /// takes the tint, a color output chose stays.
    pub(super) fn on(&self, tint: Option<[u8; 3]>, bg: [u8; 3]) -> [u8; 3] {
        match tint {
            Some(ground) if bg == self.ground => ground,
            _ => bg,
        }
    }
}

/// How far the cells of the row being drawn may go: a head row stops its
/// command before the facts at its right, with an ellipsis where it was
/// cut.
#[derive(Clone, Copy)]
pub(super) struct RowLimit {
    col: usize,
    cut: bool,
    /// The ink of the row's text, when it is said quietly.
    ink: Option<[u8; 3]>,
    /// The row's ground, when the row is washed in a color (a chosen head,
    /// a note that asks): cells on the terminal's own ground take it.
    ground: Option<[u8; 3]>,
}

impl RowLimit {
    pub(super) const NONE: Self = Self {
        col: usize::MAX,
        cut: false,
        ink: None,
        ground: None,
    };

    /// The ground a cell of the row is drawn on: the row's wash where the
    /// cell would show the terminal's own ground.
    pub(super) fn bg(&self, look: &BlockLook, bg: [u8; 3]) -> [u8; 3] {
        match self.ground {
            Some(washed) if bg == look.ground => washed,
            _ => bg,
        }
    }

    /// The ink a cell of the row is drawn in: its own, unless the row is
    /// said quietly and the cell is plain text.
    pub(super) fn fg(&self, cell: Cell, fg: [u8; 3]) -> [u8; 3] {
        match self.ink {
            Some(ink) if cell.role == Role::Ink => ink,
            _ => fg,
        }
    }

    /// Whether a cell `width` columns wide at `col` is drawn. The first one
    /// past the limit leaves an ellipsis in its place.
    pub(super) fn admits(
        &mut self,
        buf: &mut [u32],
        stride: usize,
        row: usize,
        col: usize,
        width: usize,
        look: &BlockLook,
    ) -> bool {
        if col + width <= self.col {
            return true;
        }
        if !self.cut {
            self.cut = true;
            let x = self.col.min(col) * fb::GLYPH_W + 1;
            let y = row * fb::GLYPH_H + fb::GLYPH_H - 5;
            for dot in 0..3 {
                blend_px(buf, stride, x + dot * 3, y, look.soft, 16);
            }
        }
        false
    }
}

/// Mixes `rgb` over the pixel at (`x`, `y`) by `cover` sixteenths.
fn blend_px(buf: &mut [u32], stride: usize, x: usize, y: usize, rgb: [u8; 3], cover: u32) {
    if x >= stride || cover == 0 {
        return;
    }
    let Some(px) = buf.get_mut(y * stride + x) else {
        return;
    };
    let [_, r, g, b] = px.to_be_bytes();
    let cover = cover.min(16);
    let mix =
        |was: u8, now: u8| ((u32::from(was) * (16 - cover) + u32::from(now) * cover) / 16) as u8;
    *px = u32::from_be_bytes([255, mix(r, rgb[0]), mix(g, rgb[1]), mix(b, rgb[2])]);
}

/// A disc of `radius` pixels centered on the pixel corner (`cx`, `cy`), or
/// a ring `ring` pixels wide when `ring > 0`; edges are covered by 4x4
/// samples, so it stays round at this size.
fn draw_disc(
    buf: &mut [u32],
    stride: usize,
    (cx, cy): (i32, i32),
    radius: i32,
    ring: i32,
    rgb: [u8; 3],
) {
    let outer = (8 * radius) * (8 * radius);
    let inner = if ring > 0 {
        let r = 8 * (radius - ring).max(0);
        r * r
    } else {
        -1
    };
    for y in cy - radius - 1..=cy + radius {
        for x in cx - radius - 1..=cx + radius {
            if x < 0 || y < 0 {
                continue;
            }
            let mut cover = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let dx = 8 * x + 2 * sx + 1 - 8 * cx;
                    let dy = 8 * y + 2 * sy + 1 - 8 * cy;
                    let d = dx * dx + dy * dy;
                    if d <= outer && d > inner {
                        cover += 1;
                    }
                }
            }
            blend_px(buf, stride, x as usize, y as usize, rgb, cover);
        }
    }
}

/// The pixels one arm of a chevron is long: four units of the display's
/// scale. The chevron is one less than twice that across.
const CHEVRON_ARM: usize = unit_px(4) as usize;

/// A small chevron 7 units across with its point at the right
/// (`down == false`) or at the bottom, its box's top left at (`x`, `y`).
fn draw_chevron(buf: &mut [u32], stride: usize, x: usize, y: usize, down: bool, rgb: [u8; 3]) {
    let far = 2 * CHEVRON_ARM - 2;
    for i in 0..CHEVRON_ARM {
        let (a, b) = if down {
            ((x + i, y + 1 + i), (x + far - i, y + 1 + i))
        } else {
            ((x + 1 + i, y + i), (x + 1 + i, y + far - i))
        };
        for (px, py) in [a, b] {
            blend_px(buf, stride, px, py, rgb, 16);
            let (qx, qy) = if down { (px, py + 1) } else { (px + 1, py) };
            blend_px(buf, stride, qx, qy, rgb, 7);
        }
    }
}

/// A length of the terminal's own marks and labels in device pixels: so
/// many units of the display's scale.
const fn unit_px(units: i32) -> i32 {
    fb::UI_SCALE.px(units)
}

fn small_text(color: [u8; 3]) -> crate::ui::text::vector::VectorTextStyle {
    crate::ui::text::vector::VectorTextStyle::new(unit_px(11) as u16, color)
}

/// Sixteenths of the accent a chosen head row is washed in, and of the
/// attention color a note that asks is.
pub(super) const PICKED_WASH: u32 = 3;
const ASKS_WASH: u32 = 2;

/// Draws a block's head row `row` of a grid `cols` wide in `buf`, the row
/// already cleared to the ground: the mark of how it went, an arrow, and
/// at the right its facts and whether it is open. Returns how far the
/// command's cells may go.
pub(super) fn draw_head_row(
    buf: &mut [u32],
    stride: usize,
    row: usize,
    cols: usize,
    view: &super::lines::HeadView,
    look: &BlockLook,
) -> RowLimit {
    use super::lines::Outcome;
    use crate::ui::text::vector;
    let (gw, gh) = (fb::GLYPH_W, fb::GLYPH_H);
    let y0 = row * gh;
    let height = buf.len() / stride.max(1);
    let width = (cols * gw).min(stride);
    if view.picked {
        // Chosen from the keyboard: a wash of the accent and a bar at the
        // left edge.
        for y in y0..(y0 + gh).min(height) {
            for x in 0..width {
                blend_px(buf, stride, x, y, look.run, PICKED_WASH);
            }
            for x in 0..2 {
                blend_px(buf, stride, x, y, look.run, 16);
            }
        }
    }
    // The mark at rest; while it turns or lands its frames are drawn over
    // it (`assist::mark_step`).
    let form = match view.outcome {
        Outcome::Running => super::marks::MarkForm::Spin(0),
        Outcome::Ended(status) => super::marks::MarkForm::at_rest(super::assist::ended(status)),
    };
    super::marks::paint_mark(
        buf,
        stride,
        super::assist::mark_clip(row),
        super::assist::mark_center(row),
        super::assist::MARK_RADIUS,
        form,
        &super::assist::mark_colors(),
    );
    draw_chevron(
        buf,
        stride,
        2 * gw + gw / 2 - 2,
        y0 + gh / 2 - (CHEVRON_ARM - 1),
        false,
        look.faint,
    );
    // The facts at the right, before the open or closed sign.
    let ended = matches!(view.outcome, Outcome::Ended(_));
    let mut right = width as i32 - unit_px(4);
    if ended && view.lines > 0 {
        right -= unit_px(10);
        draw_chevron(
            buf,
            stride,
            right as usize + unit_px(3) as usize,
            y0 + gh / 2 - (CHEVRON_ARM - 1),
            !view.closed,
            look.faint,
        );
    }
    let y_top = y0 as i32 + (gh as i32 - unit_px(13)) / 2;
    let (main, bad) = super::lines::head_facts(view);
    let style = small_text(if ended { look.faint } else { look.run });
    let w = vector::measure(&main, style);
    let mut x = right - unit_px(6) - w;
    vector::draw_text(buf, stride, height, x, y_top, style, &main, w + 2);
    if let Some(bad) = bad {
        let style = small_text(look.bad);
        let w = vector::measure(&bad, style);
        x -= unit_px(12) + w;
        vector::draw_text(buf, stride, height, x, y_top, style, &bad, w + 2);
    }
    // What a chosen or pointed head offers: small faint tags left of its
    // facts, none where the command would have too little room.
    if (view.picked || view.hovered)
        && let Some(spans) = head_act_spans(view, x)
    {
        for (&(key, word), &span) in super::lines::head_acts(view).iter().zip(&spans) {
            draw_act_tag(buf, stride, y0, span, (key, word), look);
        }
        x = spans[0].0;
    }
    let limit = usize::try_from(x - unit_px(12)).unwrap_or(0) / gw;
    RowLimit {
        col: limit.max(super::lines::HEAD_COLS + 6),
        cut: false,
        ink: None,
        ground: view.picked.then(|| look.wash(look.run, PICKED_WASH)),
    }
}

/// Inner room of a head's tag beside its words, and the gap between two.
const ACT_PAD: i32 = unit_px(5);
const ACT_GAP: i32 = unit_px(6);

/// Where the facts of a head row `width` pixels wide start, as
/// `draw_head_row` draws them.
fn facts_left(width: i32, view: &super::lines::HeadView) -> i32 {
    use crate::ui::text::vector;
    let ended = matches!(view.outcome, super::lines::Outcome::Ended(_));
    let mut right = width - unit_px(4);
    if ended && view.lines > 0 {
        right -= unit_px(10);
    }
    let (main, bad) = super::lines::head_facts(view);
    let style = small_text([0; 3]);
    let mut x = right - unit_px(6) - vector::measure(&main, style);
    if let Some(bad) = bad {
        x -= unit_px(12) + vector::measure(&bad, style);
    }
    x
}

/// Where a head's tags stand, left to right, when its facts start at
/// `facts_x`; `None` when the command would keep less than twelve columns.
fn head_act_spans(view: &super::lines::HeadView, facts_x: i32) -> Option<Vec<(i32, i32)>> {
    use crate::ui::text::vector;
    let style = small_text([0; 3]);
    let mut right = facts_x - unit_px(12);
    let mut spans = Vec::new();
    for (key, word) in super::lines::head_acts(view).iter().rev() {
        let w =
            vector::measure(key, style) + unit_px(4) + vector::measure(word, style) + 2 * ACT_PAD;
        spans.push((right - w, right));
        right -= w + ACT_GAP;
    }
    spans.reverse();
    let room = ((super::lines::HEAD_COLS + 12) * fb::GLYPH_W) as i32;
    (spans.first()?.0 >= room).then_some(spans)
}

/// One tag: a faint box, the key and what it does.
fn draw_act_tag(
    buf: &mut [u32],
    stride: usize,
    y0: usize,
    (x0, x1): (i32, i32),
    (key, word): (&str, &str),
    look: &BlockLook,
) {
    use crate::ui::text::vector;
    let height = buf.len() / stride.max(1);
    let gh = fb::GLYPH_H;
    for y in y0 + 2..(y0 + gh - 2).min(height) {
        for x in x0.max(0)..x1.max(0) {
            blend_px(buf, stride, x as usize, y, look.faint, 3);
        }
    }
    let y_top = y0 as i32 + (gh as i32 - unit_px(13)) / 2;
    let style = small_text(look.soft);
    let kw = vector::measure(key, style);
    vector::draw_text(buf, stride, height, x0 + ACT_PAD, y_top, style, key, kw + 2);
    let style = small_text(look.faint);
    let ww = vector::measure(word, style);
    vector::draw_text(
        buf,
        stride,
        height,
        x0 + ACT_PAD + kw + unit_px(4),
        y_top,
        style,
        word,
        ww + 2,
    );
}

/// What a head's tag asks for. The shell does it on its next step: putting
/// the command in the line is its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockAct {
    /// `r`: the command goes into the line, to be run again with Enter.
    Again,
    /// `c`: the output is copied.
    Copy,
    /// Enter: the block opens or closes.
    Toggle,
}

/// A tag pressed with the pointer, for the shell's next step.
static BLOCK_ACT: Mutex<Option<(u64, BlockAct)>> = Mutex::new(None);

/// What a tag pressed since the last call asks for, and on which block.
pub fn surface_take_block_act() -> Option<(u64, BlockAct)> {
    BLOCK_ACT.lock().take()
}

/// A click at column `col` of the head row of line `line`: on one of its
/// tags it asks for what the tag says (`surface_take_block_act`). False
/// elsewhere.
pub fn surface_block_act_click(line: u64, col: usize) -> bool {
    let (cols, _) = surface_cells();
    let Some(view) = LINES.lock().head_view_of(line) else {
        return false;
    };
    if !(view.picked || view.hovered) {
        return false;
    }
    let width = (cols * fb::GLYPH_W) as i32;
    let Some(spans) = head_act_spans(&view, facts_left(width, &view)) else {
        return false;
    };
    let x = (col * fb::GLYPH_W + fb::GLYPH_W / 2) as i32;
    let Some(at) = spans.iter().position(|(x0, x1)| (*x0..*x1).contains(&x)) else {
        return false;
    };
    let act = match super::lines::head_acts(&view)[at].0 {
        "r" => BlockAct::Again,
        "c" => BlockAct::Copy,
        _ => BlockAct::Toggle,
    };
    *BLOCK_ACT.lock() = Some((line, act));
    true
}

/// The pointer is at `(px, py)`: the head it is on shows its tags.
pub fn surface_hover_head(head: Option<u64>) {
    if LINES.lock().hover(head) {
        repaint_blocks();
    }
}

/// The command of block `head`, as it was entered.
pub fn surface_block_command(head: u64) -> Option<alloc::string::String> {
    LINES.lock().block_command(head)
}

/// Copies the output of block `head`; the lines copied, `None` when it
/// wrote nothing.
pub fn surface_copy_block(head: u64) -> Option<usize> {
    let text = LINES.lock().block_text(head)?;
    if text.is_empty() || crate::ui::clipboard::set_text(text.as_str()) == 0 {
        return None;
    }
    Some(text.lines().count())
}

/// Opens or closes block `head`; false when it runs.
pub fn surface_toggle_block(head: u64) -> bool {
    let toggled = LINES.lock().toggle_block(head);
    if toggled {
        repaint_blocks();
    }
    toggled
}

/// The head row of block `head`, as the grid draws it, in a buffer one
/// row high and `stride` wide: what is kept at the grid's top while the
/// block runs and its head is above (`assist`).
pub(super) fn head_row_pixels(
    lines: &Lines,
    cols: usize,
    stride: usize,
    head: u64,
    kind: TerminalSurfaceTargetKind,
) -> Option<Vec<u32>> {
    let row = lines.row_of(
        cols,
        super::lines::Pos {
            line: head,
            index: 0,
        },
    )?;
    let colors = RoleColors::of(kind);
    let look = BlockLook::of(kind);
    let [r, g, b] = pane_bg(kind);
    let mut buf = alloc::vec![u32::from_be_bytes([255, r, g, b]); stride * fb::GLYPH_H];
    let mut limit = RowLimit::NONE;
    let mut head_drawn = false;
    lines.visit_marked(cols, row, row + 1, None, |seen| match seen {
        Visit::Head(view) => {
            head_drawn = true;
            limit = draw_head_row(&mut buf, stride, 0, cols, &view, &look);
        }
        Visit::Cell(col, cell) => {
            if limit.admits(&mut buf, stride, 0, col, cell.width(), &look) {
                let (fg, bg) = colors.cell(cell);
                let fg = limit.fg(cell, fg);
                let bg = limit.bg(&look, bg);
                draw_cell(&mut buf, stride, col, 0, cell, fg, bg, None);
            }
        }
        _ => {}
    });
    head_drawn.then_some(buf)
}

/// Draws the first row of a note, row `row` of a grid `cols` wide, the row
/// already cleared to the ground: its mark, its label, and its facts at the
/// right. Returns how far its text may go and in what ink.
pub(super) fn draw_note_row(
    buf: &mut [u32],
    stride: usize,
    row: usize,
    cols: usize,
    note: &super::lines::Note,
    look: &BlockLook,
) -> RowLimit {
    use super::lines::NoteMark;
    use crate::ui::text::vector;
    let (gw, gh) = (fb::GLYPH_W, fb::GLYPH_H);
    let y0 = row * gh;
    let height = buf.len() / stride.max(1);
    let width = (cols * gw).min(stride);
    let indent = note.indent();
    // Too narrow for the mark and the label: the text alone.
    let roomy = cols >= indent + super::lines::NOTE_TEXT_COLS;
    if note.mark == NoteMark::Asks {
        // Waiting for the user: the row is washed in the color that asks.
        for y in y0..(y0 + gh).min(height) {
            for x in 0..width {
                blend_px(buf, stride, x, y, look.bad, ASKS_WASH);
            }
        }
    }
    if roomy {
        let center = (((note.mark_col() + 1) * gw) as i32, (y0 + gh / 2) as i32);
        let radius = if note.depth < 2 { 4 } else { 3 };
        match note.mark {
            NoteMark::None => {}
            NoteMark::Running => {
                draw_disc(buf, stride, center, radius, 2, look.run);
                draw_disc(buf, stride, center, 1, 0, look.run);
            }
            NoteMark::Done => draw_disc(buf, stride, center, radius, 0, look.ok),
            NoteMark::Failed => draw_disc(buf, stride, center, radius, 2, look.bad),
            NoteMark::Asks => {
                draw_disc(buf, stride, center, radius, 2, look.bad);
                draw_disc(buf, stride, center, 1, 0, look.bad);
            }
            NoteMark::Pending => draw_disc(buf, stride, center, radius, 1, look.faint),
            NoteMark::Declined => {
                draw_disc(buf, stride, center, radius, 1, look.soft);
                for dx in -2..=2 {
                    blend_px(
                        buf,
                        stride,
                        (center.0 + dx) as usize,
                        center.1 as usize,
                        look.soft,
                        16,
                    );
                }
            }
            NoteMark::Unknown => draw_disc(buf, stride, center, 2, 0, look.soft),
        }
    }
    let y_top = y0 as i32 + (gh as i32 - unit_px(13)) / 2;
    if roomy && !note.label.is_empty() {
        let style = small_text(if note.mark == NoteMark::None {
            look.soft
        } else {
            look.faint
        });
        let x = ((note.mark_col() + 3) * gw) as i32;
        let room = (super::lines::NOTE_LABEL_COLS * gw) as i32 - 4;
        vector::draw_text(buf, stride, height, x, y_top, style, note.label, room);
    }
    let mut right = width as i32 - unit_px(6);
    if !note.facts.is_empty() {
        let color = if note.urgent {
            look.bad
        } else if note.mark == NoteMark::Running {
            look.run
        } else {
            look.faint
        };
        let style = small_text(color);
        let w = vector::measure(&note.facts, style);
        right -= w;
        vector::draw_text(buf, stride, height, right, y_top, style, &note.facts, w + 2);
        right -= unit_px(12);
    }
    // Without facts the text goes to the edge (and wraps, if it does).
    let col = if note.facts.is_empty() {
        usize::MAX
    } else {
        let start = if roomy { indent } else { 0 };
        (usize::try_from(right).unwrap_or(0) / gw).max(start + 6)
    };
    RowLimit {
        col,
        cut: false,
        ink: note.quiet.then_some(look.faint),
        ground: (note.mark == NoteMark::Asks).then(|| look.wash(look.bad, ASKS_WASH)),
    }
}

/// Draws a fold row standing for `hidden` lines: the words, then a dotted
/// rule to the right edge.
pub(super) fn draw_fold_row(
    buf: &mut [u32],
    stride: usize,
    row: usize,
    cols: usize,
    hidden: usize,
    look: &BlockLook,
) {
    use crate::ui::text::vector;
    let (gw, gh) = (fb::GLYPH_W, fb::GLYPH_H);
    let y0 = row * gh;
    let height = buf.len() / stride.max(1);
    let width = (cols * gw).min(stride);
    let words = super::lines::fold_words(hidden);
    let style = small_text(look.soft);
    let x = (super::lines::HEAD_COLS * gw) as i32;
    let w = vector::measure(&words, style);
    vector::draw_text(
        buf,
        stride,
        height,
        x,
        y0 as i32 + (gh as i32 - unit_px(13)) / 2,
        style,
        &words,
        w + 2,
    );
    let y = y0 + gh / 2;
    let mut dot = (x + w + 10) as usize;
    while dot + 8 < width {
        blend_px(buf, stride, dot, y, look.faint, 12);
        dot += 4;
    }
    // A short rule before the words, where a head's mark would be.
    for dx in 0..(2 * gw) {
        if dx % 4 == 0 {
            blend_px(buf, stride, gw / 2 + dx, y, look.faint, 12);
        }
    }
}

/// Draws the gutter of a row of a hunk, the row already grounded: the
/// line's numbers before and after the change on its first row, and a
/// rule between the gutter and the text on every row.
pub(super) fn draw_gutter(
    buf: &mut [u32],
    stride: usize,
    row: usize,
    numbers: Option<super::lines::Gutter>,
    look: &BlockLook,
) {
    use crate::ui::text::vector;
    let (gw, gh) = (fb::GLYPH_W, fb::GLYPH_H);
    let y0 = row * gh;
    let height = buf.len() / stride.max(1);
    let rule = super::lines::GUTTER_COLS * gw - 4;
    for y in y0..(y0 + gh).min(height) {
        blend_px(buf, stride, rule, y, look.faint, 6);
    }
    let Some(numbers) = numbers else {
        return;
    };
    // Added lines' numbers in the color of an addition, removed ones' in
    // that of a removal, both of a context line faint.
    let color = match numbers {
        super::lines::Gutter { old: 0, .. } => look.ok,
        super::lines::Gutter { new: 0, .. } => look.removed,
        _ => look.faint,
    };
    let style = small_text(color);
    let y_top = y0 as i32 + (gh as i32 - unit_px(13)) / 2;
    // Each number right-aligned in its half of the gutter.
    let half = (rule as i32) / 2;
    for (number, right) in [(numbers.old, half - 3), (numbers.new, 2 * half - 5)] {
        if number == 0 {
            continue;
        }
        let text = alloc::format!("{number}");
        let w = vector::measure(&text, style);
        let x = (right - w).max(0);
        vector::draw_text(buf, stride, height, x, y_top, style, &text, w + 2);
    }
}

/// The grid is drawn again from the lines on the next drain.
pub(super) fn repaint_blocks() {
    REPAINT_FROM_LINES.store(true, Ordering::Release);
    DIRTY.store(true, Ordering::Release);
    crate::ui::compositor::mark_dirty();
}

/// Enter on a command line: the edit line just committed is the head of a
/// new block in the active terminal. `now_ms` is the shell's monotonic
/// clock, so the block's time is the command's, not the drawing's.
pub fn surface_begin_block(now_ms: u64, command: &[char]) {
    let nerd = nerd_font_mode();
    let cells = command.iter().filter_map(|&ch| {
        let width = char_display_width(ch, nerd);
        (width > 0).then(|| Cell::new(ch, width > 1, Role::Ink))
    });
    LINES.lock().begin_block(now_ms, cells);
}

/// The head of the active terminal's newest block, while it runs.
pub fn surface_running_block() -> Option<u64> {
    LINES
        .lock()
        .blocks()
        .last()
        .filter(|block| block.outcome == super::lines::Outcome::Running)
        .map(|block| block.head)
}

/// Shows `notes` (each its text and what it notes) as the last rows of the
/// block with head `head` in the active terminal, in place of the notes it
/// showed before. False when that block is no longer the newest.
pub fn surface_set_notes(
    head: u64,
    notes: Vec<(alloc::string::String, super::lines::Note)>,
) -> bool {
    let nerd = nerd_font_mode();
    let cells = |text: &str| -> Vec<Cell> {
        text.chars()
            .take(super::lines::MAX_LINE_CELLS)
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .filter_map(|ch| {
                let width = char_display_width(ch, nerd);
                (width > 0).then(|| Cell::new(ch, width > 1, Role::Ink))
            })
            .collect()
    };
    let notes: Vec<_> = notes
        .into_iter()
        .map(|(text, note)| (cells(&text), note))
        .collect();
    let set = LINES.lock().set_notes(head, notes);
    if set {
        repaint_blocks();
    }
    set
}

/// Shows `text` as a note of its own in the active terminal, after its
/// newest output and above the line being edited. False while a command
/// runs there: nothing is put into its output.
pub fn surface_add_note(text: &str, note: super::lines::Note) -> bool {
    let nerd = nerd_font_mode();
    let cells: Vec<Cell> = text
        .chars()
        .take(super::lines::MAX_LINE_CELLS)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .filter_map(|ch| {
            let width = char_display_width(ch, nerd);
            (width > 0).then(|| Cell::new(ch, width > 1, Role::Ink))
        })
        .collect();
    let added = LINES.lock().add_note(cells, note);
    if added {
        repaint_blocks();
    }
    added
}

/// The shell's prompt came back in the active terminal: its newest block,
/// if still running, ended with `status` when the shell knows one.
pub fn surface_end_block(status: Option<i32>, now_ms: u64) {
    if LINES.lock().end_block(status, now_ms) {
        repaint_blocks();
    }
}

/// How the command entered last in the active terminal went, for the
/// prompt after it: its outcome and how many milliseconds it took. `None`
/// before the first command and after the terminal was cleared.
pub fn surface_last_block() -> Option<(super::lines::Outcome, u64)> {
    let last = LINES.lock().last_block()?;
    Some((last.outcome, last.ended_ms.saturating_sub(last.started_ms)))
}

/// Chooses the block before (`back`) or after the chosen one in the
/// active terminal; false when none is chosen afterwards (back at the
/// prompt).
pub fn surface_pick_block(back: bool) -> bool {
    let mut lines = LINES.lock();
    let before = lines.picked();
    let now = lines.pick(back);
    drop(lines);
    if now != before {
        repaint_blocks();
    }
    now.is_some()
}

/// Whether a block is chosen in the active terminal.
pub fn surface_block_picked() -> bool {
    LINES.lock().picked().is_some()
}

/// No block is chosen any more.
pub fn surface_unpick_block() -> bool {
    let was = LINES.lock().unpick();
    if was {
        repaint_blocks();
    }
    was
}

/// Opens or closes the chosen block; false when none is chosen or it is
/// still running.
pub fn surface_toggle_picked_block() -> bool {
    let mut lines = LINES.lock();
    let Some(head) = lines.picked() else {
        return false;
    };
    let toggled = lines.toggle_block(head);
    drop(lines);
    if toggled {
        repaint_blocks();
    }
    toggled
}

/// The output of the chosen block as text, its hidden lines included.
pub fn surface_picked_block_text() -> Option<alloc::string::String> {
    let lines = LINES.lock();
    lines.block_text(lines.picked()?)
}

/// A click on line `line` of the active terminal: on a block's head it
/// opens or closes the block, on a fold row it opens the fold. False when
/// the line is neither.
pub fn surface_block_click(line: u64) -> bool {
    let mut lines = LINES.lock();
    let changed = if lines.is_head(line) {
        lines.toggle_block(line)
    } else if lines.is_fold(line) {
        lines.unfold(line)
    } else {
        return false;
    };
    drop(lines);
    if changed {
        repaint_blocks();
    }
    true
}

/// Scrolls the active terminal back far enough that the chosen block's
/// head is on the grid, a couple of rows below its top; nothing when it is
/// already shown.
pub fn surface_reveal_picked_block() {
    let Some(head) = LINES.lock().picked() else {
        return;
    };
    reveal(super::lines::Pos {
        line: head,
        index: 0,
    });
}

/// Scrolls the active terminal so that `pos` is on the grid, a couple of
/// rows below its top; nothing when it is shown already.
fn reveal(pos: super::lines::Pos) {
    let (cols, rows) = surface_cells();
    let (row, cursor_row) = {
        let lines = LINES.lock();
        (lines.row_of(cols, pos), lines.shape(cols).cursor.0)
    };
    let Some(row) = row else {
        return;
    };
    let back = super::backing::HISTORY.lock().offset;
    if let Some(to) = reveal_back(row, cursor_row, rows, back) {
        surface_scroll_history_to(to);
    }
}

/// How far back the view goes for `row` to be shown, a couple of rows
/// below the grid's top, when the newest row is `cursor_row`, the grid
/// `rows` high and the view `back` rows back; `None` when it is in view.
pub(super) fn reveal_back(
    row: usize,
    cursor_row: usize,
    rows: usize,
    back: usize,
) -> Option<usize> {
    let newest_top = (cursor_row + 1).saturating_sub(rows);
    let top = newest_top.saturating_sub(back);
    if (top..top + rows).contains(&row) {
        return None;
    }
    Some(newest_top.saturating_sub(row.saturating_sub(2)))
}

// ---- searching the output (Ctrl+F, the pager's `/`) ----

/// Searches the active terminal's kept text for `query` from line `from`
/// on (all of it with `None`), not minding case; the number of matches.
/// The matches are shown from the next drawing on.
pub fn surface_find(query: &[char], from: Option<u64>) -> usize {
    let count = LINES.lock().find(query, from.unwrap_or(0));
    repaint_blocks();
    count
}

/// The search ends: no match is shown, a block it opened closes again.
pub fn surface_find_clear() {
    LINES.lock().find_clear();
    repaint_blocks();
}

/// How many matches, and which one the search stands on.
pub fn surface_found() -> (usize, Option<usize>) {
    LINES.lock().found()
}

/// The match nearest above the bottom of the view `back` rows back from
/// the newest (the first below it when none is above).
pub fn surface_find_near(back: usize) -> Option<usize> {
    let (cols, _) = surface_cells();
    let lines = LINES.lock();
    // The view's last row: the newest row, `back` rows up.
    let bottom = lines.shape(cols).cursor.0.saturating_sub(back);
    lines.found_near(cols, bottom)
}

/// Stands on match `at` and scrolls the view to it; a match in a closed or
/// folded block opens that block until the search moves on.
pub fn surface_find_go(at: usize) -> bool {
    let Some(found) = LINES.lock().find_go(at) else {
        return false;
    };
    repaint_blocks();
    reveal(super::lines::Pos {
        line: found.line,
        index: found.from,
    });
    true
}

/// The rows the matches start on and the rows of all the kept lines, for
/// the scrollbar; nothing while nothing is searched.
pub fn surface_found_rows() -> (Vec<usize>, usize) {
    let (cols, _) = surface_cells();
    let lines = LINES.lock();
    if lines.found().0 == 0 {
        return (Vec::new(), 0);
    }
    (lines.found_rows(cols), lines.shape(cols).rows)
}

/// The row of the active terminal's output cursor, counted from the
/// oldest line kept: where what is written next goes.
pub fn surface_cursor_row() -> usize {
    let (cols, _) = surface_cells();
    LINES.lock().shape(cols).cursor.0
}

/// The row line `line` starts on, counted as `surface_cursor_row` is;
/// `None` for a line no longer kept.
pub fn surface_row_of_line(line: u64) -> Option<usize> {
    let (cols, _) = surface_cells();
    LINES
        .lock()
        .row_of(cols, super::lines::Pos { line, index: 0 })
}

/// How far back the view goes for row `row` to stand at the grid's top.
pub fn surface_back_for_top(row: usize) -> usize {
    let (_, rows) = surface_cells();
    (surface_cursor_row() + 1)
        .saturating_sub(rows)
        .saturating_sub(row)
}

/// The number of the line output writes next: what a pager writes from
/// there on is searched from it.
pub fn surface_open_line() -> u64 {
    LINES.lock().open_line()
}

// ---- acting on blocks ----

/// Chooses the failed block before (`back`) or after the chosen one and
/// shows it; false when there is none that way.
pub fn surface_pick_failed(back: bool) -> bool {
    let picked = LINES.lock().pick_failed(back);
    if picked.is_none() {
        return false;
    }
    repaint_blocks();
    surface_reveal_picked_block();
    true
}

/// The chosen block's command, as it was entered.
pub fn surface_picked_command() -> Option<alloc::string::String> {
    let lines = LINES.lock();
    lines.block_command(lines.picked()?)
}

/// Copies the chosen block's output, hidden lines included; the lines
/// copied, or `None` when no block is chosen or nothing was copied.
pub fn surface_copy_picked_block() -> Option<usize> {
    let text = surface_picked_block_text()?;
    if text.is_empty() || crate::ui::clipboard::set_text(text.as_str()) == 0 {
        return None;
    }
    Some(text.lines().count())
}

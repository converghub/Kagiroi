//! The terminal's selection: the text a drag over the grid marks.
//!
//! It is kept as places among the logical lines (`lines::Pos`), not as
//! pixels, so it stays on the same text while output scrolls the rows, the
//! lines are wrapped again at a new width or the view goes back into the
//! history. It is drawn by painting the rows it covers again from the lines
//! in the selection's colors, and copied as the lines' text: a wrapped line
//! comes out as one line.

use super::backing::{CellBox, GRID, HISTORY};
use super::keys::Pointer;
use super::layout::{
    CARET_COL, CARET_ROW, CARET_VISIBLE, CUR_ROW, EDIT_ACTIVE, LINES, RoleColors,
    TerminalPaintArea, clear_row_rgba, current_terminal_surface_target, draw_caret, pane_bg,
    pane_caret, term_paint_area_from_window,
};
use super::lines::{Lines, Pos, Visit};
use crate::drivers::framebuffer as fb;
use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The cell the drag started on and the cell it is over now.
pub(super) static SELECTION: Mutex<Option<(Pos, Pos)>> = Mutex::new(None);
/// The drag left the cell it started on: its release copies.
pub(super) static DRAGGED: AtomicBool = AtomicBool::new(false);

/// What the drag under way selects by: cells, or after a double or triple
/// click whole words or lines, from the one the click took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Unit {
    Cell,
    Word,
    Line,
}

/// The unit of the drag under way and the range its click took.
pub(super) type UnitState = (Unit, Option<(Pos, Pos)>);
/// No drag under way.
pub(super) const UNIT_START: UnitState = (Unit::Cell, None);

pub(super) static UNIT: Mutex<UnitState> = Mutex::new(UNIT_START);

/// While a drag stays above or below the grid the view scrolls a line this
/// often, and the selection follows it.
const AUTOSCROLL_MS: u64 = 60;
/// When the view scrolls next for the drag; 0 while it does not.
pub(super) static AUTOSCROLL_AT: AtomicU64 = AtomicU64::new(0);

/// The word or the whole line around `at`.
fn unit_range(lines: &Lines, unit: Unit, at: Pos) -> Option<(Pos, Pos)> {
    match unit {
        Unit::Cell => Some((at, at)),
        Unit::Word => lines.word(at),
        Unit::Line => lines.whole_line(at),
    }
}

/// The selection, for drawing the lines again (a rewrap keeps it).
pub(super) fn marked() -> Option<(Pos, Pos)> {
    *SELECTION.lock()
}

/// The row of the lines shown at the top of the grid.
fn grid_top(lines: &Lines, cols: usize) -> usize {
    let cursor = lines.shape(cols).cursor.0;
    cursor.saturating_sub(unsafe { CUR_ROW })
}

/// The terminal's area on the screen and its target, for a pointer at
/// `(px, py)`: the view row and column there, `None` off the grid.
fn grid_cell(px: i32, py: i32) -> Option<(usize, usize, usize)> {
    grid_cell_of(current_terminal_surface_target()?, px, py)
}

/// Whether `(px, py)` is on the first terminal's grid, with its window the
/// one in front there: a press there gives it the keyboard back while
/// another terminal has it (`ui::pointer::route`).
pub fn primary_grid_at(px: i32, py: i32) -> bool {
    let Some(target) = super::layout::primary_surface_target() else {
        return false;
    };
    crate::ui::compositor::topmost_at(px, py) == Some(target.window_id)
        && grid_cell_of(target, px, py).is_some()
}

/// Whether `(px, py)` is on the text of the terminal drawn in window `id`.
pub fn window_grid_at(id: u16, px: i32, py: i32) -> bool {
    super::session::session_of_window(id).is_some()
        && grid_cell_of(
            super::layout::TerminalSurfaceTarget {
                window_id: id,
                kind: super::layout::TerminalSurfaceTargetKind::SessionWindow,
            },
            px,
            py,
        )
        .is_some()
}

/// Whether text is selected in the active terminal, on its grid or in its
/// edit line.
pub fn anything_selected() -> bool {
    let line = unsafe {
        super::layout::INPUT_SEL_START != usize::MAX
            && super::layout::INPUT_SEL_START < super::layout::INPUT_SEL_END
    };
    line || SELECTION.lock().is_some_and(|(a, b)| a != b)
}

/// `grid_cell` for the terminal drawn at `target`.
fn grid_cell_of(
    target: super::layout::TerminalSurfaceTarget,
    px: i32,
    py: i32,
) -> Option<(usize, usize, usize)> {
    let mut found = None;
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let cr = w.client_rect();
        if target.kind == super::layout::TerminalSurfaceTargetKind::DawnConsolePane {
            found =
                crate::ui::window::shell_terminal_cell(w.surf_w, w.surf_h, px - cr.x, py - cr.y);
            return false;
        }
        let area = term_paint_area_from_window(target, w);
        let x = cr.x + area.x_pad_px as i32;
        let y = cr.y + (area.row_offset_rows * fb::GLYPH_H) as i32;
        let (width, height) = (
            (area.cols * fb::GLYPH_W) as i32,
            (area.rows * fb::GLYPH_H) as i32,
        );
        if (x..x + width).contains(&px) && (y..y + height).contains(&py) {
            let view_row = ((py - y) as usize) / fb::GLYPH_H;
            let col = ((px - x) as usize) / fb::GLYPH_W;
            found = Some((view_row, col, area.cols));
        }
        false
    });
    found
}

/// Tells the program whose screen is shown what the pointer did at
/// `(px, py)`, when that is on the grid and it asked for the mouse.
fn program_pointer(px: i32, py: i32, event: Pointer) -> bool {
    if !pointer_on_grid(px, py) {
        return false;
    }
    grid_cell(px, py)
        .is_some_and(|(row, col, _)| super::screen_surface::program_pointer(event, (row, col)))
}

/// The wheel turned over the grid at `(px, py)`: the program whose screen
/// is shown is told, when it asked for the mouse.
pub(super) fn program_wheel(px: i32, py: i32, up: bool) -> bool {
    program_pointer(px, py, Pointer::Wheel { up })
}

/// The cell under the pointer at `(px, py)` on the screen, `None` off the
/// terminal's grid.
fn pointer_pos(px: i32, py: i32) -> Option<Pos> {
    let (view_row, col, cols) = grid_cell(px, py)?;
    let lines = LINES.lock();
    // The lines lie as the grid shows them only once wrapped at its width.
    if lines.cols != cols {
        return None;
    }
    let back = HISTORY.lock().offset;
    let row = (grid_top(&lines, cols) + view_row).checked_sub(back)?;
    lines.at(cols, row, col)
}

/// Whether `(px, py)` is on the terminal's grid, with the terminal's window
/// the one in front there.
pub fn pointer_on_grid(px: i32, py: i32) -> bool {
    current_terminal_surface_target()
        .is_some_and(|target| crate::ui::compositor::topmost_at(px, py) == Some(target.window_id))
        && grid_cell(px, py).is_some()
}

/// A press at `(px, py)`, the `clicks`th of a click (1 single, 2 double,
/// 3 triple): the old selection goes. A single click starts a new one at
/// the cell there; a double click selects the word there and a triple
/// click its whole line, and a drag then goes on by words or lines. False
/// off the grid.
pub fn selection_press(px: i32, py: i32, clicks: u8) -> bool {
    // A program's screen is not among the lines until the program ends:
    // nothing on it is selected meanwhile. A program that asked for the
    // mouse is told of the press instead.
    if super::screen_surface::screen_shown() {
        return program_pointer(px, py, Pointer::Press(0));
    }
    let at = pointer_pos(px, py);
    let unit = match clicks {
        2 => Unit::Word,
        3 => Unit::Line,
        _ => Unit::Cell,
    };
    let range = at.and_then(|at| unit_range(&LINES.lock(), unit, at));
    let old = SELECTION.lock().take();
    // A word or a line is a selection already: its release copies it.
    DRAGGED.store(unit != Unit::Cell && range.is_some(), Ordering::Relaxed);
    *UNIT.lock() = (unit, range.filter(|_| unit != Unit::Cell));
    AUTOSCROLL_AT.store(0, Ordering::Relaxed);
    let now = range.map(|(a, b)| (a, b));
    *SELECTION.lock() = now;
    // Locks are taken one at a time: drawing reads the selection again.
    repaint_between(old, now);
    at.is_some()
}

/// The pointer is at `(px, py)` while the button that started the
/// selection is held: the selection reaches the cell there, or the word or
/// line there after a double or triple click. Off the grid it stays as it
/// was.
pub fn selection_drag(px: i32, py: i32) {
    if super::screen_surface::screen_shown() {
        program_pointer(px, py, Pointer::Motion(Some(0)));
        return;
    }
    let Some(at) = pointer_pos(px, py) else {
        return;
    };
    reach(at);
}

/// The selection under way reaches `at`.
fn reach(at: Pos) {
    let before = *SELECTION.lock();
    let Some((anchor, head)) = before else {
        return;
    };
    let unit = *UNIT.lock();
    let after = match unit {
        (Unit::Cell, _) | (_, None) => {
            if head == at {
                return;
            }
            (anchor, at)
        }
        (unit, Some((first, last))) => {
            let (from, to) = unit_range(&LINES.lock(), unit, at).unwrap_or((at, at));
            // From the clicked word or line to the one the pointer is on.
            if to < first {
                (last, from)
            } else {
                (first, to.max(last))
            }
        }
    };
    if Some(after) == before {
        return;
    }
    DRAGGED.store(true, Ordering::Relaxed);
    *SELECTION.lock() = Some(after);
    repaint_between(before, Some(after));
}

/// The button was released at `(px, py)`. A release on the cell the press
/// was on is a click: the selection goes. Otherwise the selected text, or
/// the word or line a double or triple click took, is copied; returns the
/// bytes copied.
pub fn selection_release(px: i32, py: i32) -> usize {
    if super::screen_surface::screen_shown() {
        program_pointer(px, py, Pointer::Release(0));
        return 0;
    }
    selection_drag(px, py);
    AUTOSCROLL_AT.store(0, Ordering::Relaxed);
    *UNIT.lock() = (Unit::Cell, None);
    if !DRAGGED.swap(false, Ordering::Relaxed) {
        selection_clear();
        // A click on a head's tag does what the tag says; elsewhere on a
        // block's head it opens or closes it; on a fold row it shows the
        // lines folded there.
        if let Some(at) = pointer_pos(px, py) {
            let col = grid_cell(px, py).map_or(0, |(_, col, _)| col);
            if !super::layout::surface_block_act_click(at.line, col) {
                super::layout::surface_block_click(at.line);
            }
        }
        return 0;
    }
    selection_copy()
}

/// The pointer is at `(px, py)`: the block head under it shows what it
/// offers (`lines::head_acts`). Nothing is done while it stays still.
pub fn selection_hover(px: i32, py: i32) {
    static LAST: Mutex<(i32, i32)> = Mutex::new((i32::MIN, i32::MIN));
    {
        let mut last = LAST.lock();
        if *last == (px, py) {
            return;
        }
        *last = (px, py);
    }
    if super::screen_surface::screen_shown() {
        program_pointer(px, py, Pointer::Motion(None));
        return;
    }
    let head = if pointer_on_grid(px, py) {
        pointer_pos(px, py).map(|at| at.line)
    } else {
        None
    };
    super::layout::surface_hover_head(head);
}

/// While the button is held with the pointer above or below the grid, the
/// view scrolls a line every `AUTOSCROLL_MS` toward it, and the selection
/// reaches the row at its edge. Returns when to call again; `None` while
/// the pointer is over the grid or no selection is under way.
pub fn selection_autoscroll(px: i32, py: i32, now_ms: u64) -> Option<u64> {
    let Some((top, bottom)) = grid_rows_px() else {
        AUTOSCROLL_AT.store(0, Ordering::Relaxed);
        return None;
    };
    let lines = if py < top {
        1
    } else if py >= bottom {
        -1
    } else {
        0
    };
    if lines == 0 || SELECTION.lock().is_none() {
        AUTOSCROLL_AT.store(0, Ordering::Relaxed);
        return None;
    }
    let due = AUTOSCROLL_AT.load(Ordering::Relaxed);
    if due == 0 || now_ms >= due {
        let back = HISTORY.lock().offset;
        let to = if lines > 0 {
            back + 1
        } else {
            back.saturating_sub(1)
        };
        super::layout::surface_scroll_history_to(to);
        // The edge row the view now shows, under the pointer's column.
        let edge = if lines > 0 { top } else { bottom - 1 };
        if let Some(at) = pointer_pos(px, edge) {
            reach(at);
        }
        AUTOSCROLL_AT.store(now_ms + AUTOSCROLL_MS, Ordering::Relaxed);
    }
    Some(AUTOSCROLL_AT.load(Ordering::Relaxed))
}

/// When the shell should wake for the drag's next scroll.
pub fn selection_autoscroll_deadline() -> Option<u64> {
    let at = AUTOSCROLL_AT.load(Ordering::Relaxed);
    (at != 0).then_some(at)
}

/// The grid's top and bottom on the screen, in pixels.
fn grid_rows_px() -> Option<(i32, i32)> {
    let target = current_terminal_surface_target()?;
    let mut rows = None;
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let area = term_paint_area_from_window(target, w);
        let top = w.client_rect().y + (area.row_offset_rows * fb::GLYPH_H) as i32;
        rows = Some((top, top + (area.rows * fb::GLYPH_H) as i32));
        false
    });
    rows
}

/// Copies the selected text; returns the bytes copied (0 without a
/// selection).
pub fn selection_copy() -> usize {
    let Some((a, b)) = *SELECTION.lock() else {
        return 0;
    };
    let text = LINES.lock().text(a, b);
    if text.is_empty() {
        return 0;
    }
    let copied = crate::ui::clipboard::set_text(text.as_str());
    if copied > 0 {
        crate::serial_println!("[SHELL] clipboard copy kind=terminal bytes={}", copied);
    }
    copied
}

/// Takes the selection away and draws its rows again without it.
pub fn selection_clear() {
    let old = SELECTION.lock().take();
    DRAGGED.store(false, Ordering::Relaxed);
    *UNIT.lock() = (Unit::Cell, None);
    AUTOSCROLL_AT.store(0, Ordering::Relaxed);
    repaint_between(old, None);
}

/// Draws again the rows that `before` or `after` covers, so the rows
/// leaving the selection and those joining it both show it as it is now.
fn repaint_between(before: Option<(Pos, Pos)>, after: Option<(Pos, Pos)>) {
    if before == after {
        return;
    }
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let area = term_paint_area_from_window(target, w);
        let cols = area.cols;
        let mut grid = GRID.lock();
        if grid.width != cols * fb::GLYPH_W || grid.size().1 != area.rows * fb::GLYPH_H {
            return false;
        }
        let lines = LINES.lock();
        if lines.cols != cols {
            return false;
        }
        let rows: Vec<usize> = [before, after]
            .into_iter()
            .flatten()
            .flat_map(|(a, b)| [a, b])
            .filter_map(|pos| lines.row_of(cols, pos))
            .collect();
        let (Some(&from), Some(&to)) = (rows.iter().min(), rows.iter().max()) else {
            return false;
        };
        let top = grid_top(&lines, cols);
        let colors = RoleColors::of(target.kind);
        let ground = pane_bg(target.kind);
        let stride = grid.width;
        let mut scratch = Vec::new();
        if scratch.try_reserve_exact(stride * fb::GLYPH_H).is_err() {
            return false;
        }
        scratch.resize(stride * fb::GLYPH_H, 0);
        let ring = TerminalPaintArea {
            row_offset_rows: grid.first_row,
            x_pad_px: 0,
            ..area
        };
        let mut history = HISTORY.lock();
        let kept = history.kept();
        let mut drawn = None;
        let mut put = |row: usize, scratch: &[u32], grid: &mut super::backing::Grid| {
            if row >= top {
                let physical = ring.backing_row(row - top);
                let at = physical * stride * fb::GLYPH_H;
                if let Some(dest) = grid.pixels.get_mut(at..at + scratch.len()) {
                    dest.copy_from_slice(scratch);
                    grid.dirty.add(CellBox {
                        x: 0,
                        y: physical,
                        w: cols,
                        h: 1,
                    });
                }
            } else if top - row <= kept {
                history.replace_row(top - row, scratch);
            }
        };
        let first = from.max(top.saturating_sub(kept));
        let last = (to + 1).min(top + area.rows);
        let mark = marked();
        let look = super::layout::BlockLook::of(target.kind);
        let mut limit = super::layout::RowLimit::NONE;
        let mut tint: Option<[u8; 3]> = None;
        let mut changed: Option<[u8; 3]> = None;
        let mut dot: Option<[u8; 3]> = None;
        lines.visit_marked(cols, first, last, mark, |seen| match seen {
            Visit::Row(row) => {
                if let Some(done) = drawn.replace(row) {
                    put(done, &scratch, &mut grid);
                }
                limit = super::layout::RowLimit::NONE;
                tint = None;
                changed = None;
                dot = None;
                clear_row_rgba(&mut scratch, stride, 0, cols, ground);
            }
            Visit::Tint(kind) => {
                let row_ground = look.tint_ground(kind);
                clear_row_rgba(&mut scratch, stride, 0, cols, row_ground);
                tint = Some(row_ground);
            }
            Visit::Head(head) => {
                limit = super::layout::draw_head_row(&mut scratch, stride, 0, cols, &head, &look);
            }
            Visit::Fold(hidden) => {
                super::layout::draw_fold_row(&mut scratch, stride, 0, cols, hidden, &look);
            }
            Visit::Gutter(numbers) => {
                super::layout::draw_gutter(&mut scratch, stride, 0, numbers, &look);
            }
            Visit::Changed(kind) => changed = Some(look.strong_ground(kind)),
            Visit::Dot(kind) => dot = Some(look.dot(kind)),
            Visit::Note(note) => {
                limit = super::layout::draw_note_row(&mut scratch, stride, 0, cols, note, &look);
            }
            Visit::Cell(col, cell) => {
                if limit.admits(&mut scratch, stride, 0, col, cell.width(), &look) {
                    let (fg, bg) = colors.cell(cell);
                    let fg = limit.fg(cell, fg);
                    let bg = limit.bg(&look, look.on_changed(tint, changed.take(), bg));
                    super::layout::draw_cell(
                        &mut scratch,
                        stride,
                        col,
                        0,
                        cell,
                        fg,
                        bg,
                        dot.take(),
                    );
                }
            }
        });
        if let Some(done) = drawn {
            put(done, &scratch, &mut grid);
        }
        drop(history);
        super::layout::draw_deep_view(&grid, &lines, area, target.kind);
        drop(lines);
        // The caret stands on the edit line; a row drawn again lost it.
        unsafe {
            let caret = top + CARET_ROW;
            if EDIT_ACTIVE && CARET_VISIBLE && (first..last).contains(&caret) {
                let width = grid.width;
                draw_caret(
                    &mut grid.pixels,
                    width,
                    ring,
                    CARET_ROW,
                    CARET_COL,
                    pane_caret(target.kind),
                );
            }
        }
        if super::layout::surface_held() {
            return false;
        }
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        grid.present(surface, w.surf_w as usize, area, 0, area.rows - 1);
        let cr = w.client_rect();
        crate::ui::compositor::damage_rect(
            cr.x + area.x_pad_px as i32,
            cr.y + (area.row_offset_rows * fb::GLYPH_H) as i32,
            (cols * fb::GLYPH_W) as i32,
            (area.rows * fb::GLYPH_H) as i32,
        );
        true
    });
}

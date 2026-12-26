//! The caret's blink: drawn and put out at the times `blink` gives.
//!
//! Once per shell step `caret_blink_step` puts the caret in the phase it has
//! now, and `caret_blink_deadline` tells the shell's wait when that changes
//! next, so the change is drawn on time without the loop polling. Only the
//! caret's cell is drawn again. It blinks while the terminal has the
//! keyboard, is in view, edits its line and the desktop moves (`motion`);
//! otherwise it stays shown and nothing wakes for it.

use super::backing::{CellBox, GRID, HISTORY};
use super::blink::{CaretPhase, caret_phase};
use super::layout::{
    CARET_COL, CARET_ROW, CARET_VISIBLE, EDIT_ACTIVE, LAST_CARET_CELL, LAST_CARET_SHOWN,
    LAST_INPUT_CARET_VISIBLE, LAST_INPUT_ROW, RoleColors, TERMINAL_DAWN_FALLBACK_WINDOW_ID,
    TERMINAL_PRIMARY_WINDOW_ID, TerminalPaintArea, TerminalSurfaceTarget,
    TerminalSurfaceTargetKind, current_terminal_surface_target, draw_caret, erase_caret,
    pane_caret, surface_held, term_paint_area_from_window,
};
use crate::drivers::framebuffer as fb;
use core::sync::atomic::{AtomicU64, Ordering};

/// When the caret last moved, or its line was drawn again.
pub(super) static MOVED_MS: AtomicU64 = AtomicU64::new(0);
/// When the caret's phase next changes; 0 when it does not.
pub(super) static NEXT_MS: AtomicU64 = AtomicU64::new(0);

/// The edit line was drawn again: the caret is shown with it, and blinks
/// again from now.
pub(super) fn caret_moved() {
    MOVED_MS.store(crate::orchestrator::monotonic_ms(), Ordering::Relaxed);
    unsafe {
        CARET_VISIBLE = true;
    }
}

/// Whether the caret blinks now. As the Windows panel says, the terminal
/// has the keyboard while no other window does.
fn blinks(target: TerminalSurfaceTarget) -> bool {
    if !crate::ui::shell::shell_config().motion {
        return false;
    }
    if unsafe { !EDIT_ACTIVE || LAST_INPUT_ROW == usize::MAX } {
        return false;
    }
    let keyboard = match crate::ui::compositor::focused_id() {
        None => true,
        Some(id) => {
            id == target.window_id
                || id == TERMINAL_PRIMARY_WINDOW_ID
                || id == TERMINAL_DAWN_FALLBACK_WINDOW_ID
        }
    };
    let in_view = target.kind != TerminalSurfaceTargetKind::DawnConsolePane
        || crate::ui::shell::shell_ui().view == crate::ui::shell::ShellViewV1::Terminal;
    keyboard && in_view && HISTORY.lock().offset == 0
}

/// Puts the caret in the phase it has at `now_ms`. Called once per shell
/// step, after the edit line is drawn.
pub fn caret_blink_step(now_ms: u64) {
    let Some(target) = current_terminal_surface_target() else {
        NEXT_MS.store(0, Ordering::Relaxed);
        return;
    };
    // Off in the composition, the caret stays shown.
    let phase = if blinks(target) && crate::ui::shell::shell_cursor().1 {
        caret_phase(now_ms, MOVED_MS.load(Ordering::Relaxed))
    } else {
        CaretPhase::STEADY
    };
    NEXT_MS.store(phase.next_ms.unwrap_or(0), Ordering::Relaxed);
    if unsafe { CARET_VISIBLE } != phase.shown {
        show_caret(target, phase.shown);
    }
}

/// Before the terminal is parked: its caret is shown, as it stays while
/// the terminal does not have the keyboard.
pub(super) fn show_before_park() {
    NEXT_MS.store(0, Ordering::Relaxed);
    if unsafe { CARET_VISIBLE } {
        return;
    }
    if let Some(target) = current_terminal_surface_target() {
        show_caret(target, true);
    }
}

/// When the shell should wake for the caret's next phase.
pub fn caret_blink_deadline() -> Option<u64> {
    let next = NEXT_MS.load(Ordering::Relaxed);
    (next != 0).then_some(next)
}

/// Draws the caret in its cell, or the cell again without it. Without a
/// drawn edit line there is no caret to draw: it is only marked shown, and
/// the line's next drawing puts it there.
fn show_caret(target: TerminalSurfaceTarget, shown: bool) {
    if unsafe { !EDIT_ACTIVE || LAST_INPUT_ROW == usize::MAX } {
        unsafe {
            CARET_VISIBLE = shown;
        }
        return;
    }
    crate::ui::compositor::with_window_mut(target.window_id, |w| {
        let placement = term_paint_area_from_window(target, w);
        let (row, col) = unsafe { (CARET_ROW, CARET_COL) };
        let mut grid = GRID.lock();
        if grid.width != placement.cols * fb::GLYPH_W
            || grid.size().1 != placement.rows * fb::GLYPH_H
            || row >= placement.rows
            || col >= placement.cols
        {
            return false;
        }
        let ring = TerminalPaintArea {
            row_offset_rows: grid.first_row,
            x_pad_px: 0,
            ..placement
        };
        let stride = grid.width;
        if shown {
            draw_caret(
                &mut grid.pixels,
                stride,
                ring,
                row,
                col,
                pane_caret(target.kind),
            );
        } else {
            let cell = unsafe { LAST_CARET_CELL };
            erase_caret(
                &mut grid.pixels,
                stride,
                ring,
                (row, col),
                cell,
                &RoleColors::of(target.kind),
            );
        }
        grid.dirty.add(CellBox {
            x: col,
            y: ring.backing_row(row),
            w: 1,
            h: 1,
        });
        unsafe {
            CARET_VISIBLE = shown;
            LAST_INPUT_CARET_VISIBLE = shown;
            LAST_CARET_SHOWN = shown;
        }
        // The grid holds the caret either way; the surface takes it when
        // its presents go on, or the view comes back from the history.
        if surface_held() || HISTORY.lock().offset != 0 {
            return false;
        }
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        let cr = w.client_rect();
        let (x, y) = (
            cr.x + placement.x_pad_px as i32 + (col * fb::GLYPH_W) as i32,
            cr.y + ((placement.row_offset_rows + row) * fb::GLYPH_H) as i32,
        );
        let guard = fb::cursor_guard_rect_begin(x, y, fb::GLYPH_W as i32, fb::GLYPH_H as i32);
        grid.present(surface, w.surf_w as usize, placement, row, row);
        fb::cursor_guard_rect_end(guard);
        crate::ui::compositor::damage_rect(x, y, fb::GLYPH_W as i32, fb::GLYPH_H as i32);
        true
    });
}

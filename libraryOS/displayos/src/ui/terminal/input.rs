use core::sync::atomic::Ordering;

use crate::drivers::framebuffer as fb;
use crate::pty;
use crate::ui::compositor;
use alloc::vec::Vec;

use super::layout::*;
use super::lines::{Cell, Role, Tone};
use super::prompt::Prompt;
use super::unicode::{clusters, display_cols_until, nerd_font_mode};

/// Append bytes to terminal output (surface mode). Thin wrapper for PTY out.
pub fn surface_print_bytes(bytes: &[u8]) {
    if gpu_perf_visual_quiet_mode() {
        return;
    }
    // Output on its way into a pipe is not the terminal's to show.
    if crate::shell::pipe::keep(bytes) {
        return;
    }
    pty::write_output(bytes);
    DIRTY.store(true, Ordering::Release);
    compositor::mark_dirty();
}

#[inline]
fn normalized_selection() -> Option<(usize, usize)> {
    unsafe {
        if INPUT_SEL_START == usize::MAX || INPUT_SEL_END == usize::MAX {
            return None;
        }
        let start = INPUT_SEL_START.min(INPUT_SEL_END);
        let end = INPUT_SEL_START.max(INPUT_SEL_END);
        if end > start {
            Some((start, end))
        } else {
            None
        }
    }
}

pub fn set_input_selection(range: Option<(usize, usize)>) {
    let mut changed = false;
    unsafe {
        if let Some((start, end)) = range {
            if INPUT_SEL_START != start || INPUT_SEL_END != end {
                INPUT_SEL_START = start;
                INPUT_SEL_END = end;
                changed = true;
            }
        } else {
            if INPUT_SEL_START != usize::MAX || INPUT_SEL_END != usize::MAX {
                INPUT_SEL_START = usize::MAX;
                INPUT_SEL_END = usize::MAX;
                changed = true;
            }
        }
    }
    if changed {
        DIRTY.store(true, Ordering::Release);
        compositor::mark_dirty();
    }
}

pub fn clear_input_selection() {
    set_input_selection(None);
}

/// What is composed at the caret of the edit line, where the caret stands in
/// it, and the phrase of it that is being converted.
pub fn ime_set_preedit(chars: &[char], caret: usize, focus: Option<core::ops::Range<usize>>) {
    let n = chars.len().min(unsafe { IME_PREEDIT_BUF.len() });
    let caret = caret.min(n);
    let focus = focus.map_or((0, 0), |range| (range.start.min(n), range.end.min(n)));
    let changed = unsafe {
        let changed = IME_PREEDIT_LEN != n
            || IME_PREEDIT_BUF[..n] != chars[..n]
            || IME_PREEDIT_CARET != caret
            || IME_PREEDIT_FOCUS != focus;
        if changed {
            IME_PREEDIT_BUF[..n].copy_from_slice(&chars[..n]);
            IME_PREEDIT_LEN = n;
            IME_PREEDIT_CARET = caret;
            IME_PREEDIT_FOCUS = focus;
        }
        changed
    };
    if changed {
        DIRTY.store(true, Ordering::Release);
        compositor::mark_dirty();
    }
}

pub fn ime_clear_preedit() {
    let mut changed = false;
    unsafe {
        if IME_PREEDIT_LEN != 0 {
            IME_PREEDIT_LEN = 0;
            changed = true;
        }
    }
    if changed {
        DIRTY.store(true, Ordering::Release);
        compositor::mark_dirty();
    }
}

pub fn input_char_index_at_pointer(line: &[char], px: i32, py: i32) -> Option<usize> {
    if super::backing::HISTORY.lock().offset > 0 {
        return None;
    }
    unsafe {
        if !ENABLED || !SURF_MODE {
            return None;
        }
    }
    let mut out: Option<usize> = None;
    let Some(target) = current_terminal_surface_target() else {
        return None;
    };
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let area = term_paint_area_from_window(target, w);
        let cr = w.client_rect();
        let pane_y = cr.y + (area.row_offset_rows as i32) * fb::GLYPH_H as i32;
        let pane_h = (area.rows as i32) * fb::GLYPH_H as i32;
        let grid_x = cr.x + area.x_pad_px as i32;
        if px < grid_x || py < pane_y || px >= cr.x + cr.w || py >= pane_y + pane_h {
            return false;
        }
        let (cols, rows) = (area.cols, area.rows);
        let row = ((py - pane_y).max(0) as usize / fb::GLYPH_H).min(rows.saturating_sub(1));
        // The rows the edit line was drawn on, and those of it above the grid.
        let (first, count, skip) = unsafe {
            let first = EDIT_ROW.min(rows.saturating_sub(1));
            if LAST_INPUT_ROW == first {
                (first, LAST_INPUT_ROWS.max(1), LAST_INPUT_SKIP)
            } else {
                (first, 1, 0)
            }
        };
        if !(first..first + count).contains(&row) {
            return false;
        }
        let col = ((px - grid_x).max(0) as usize / fb::GLYPH_W).min(cols.saturating_sub(1));
        let nerd = nerd_font_mode();
        // The prompt and the line as cells, each line cell with where its
        // characters start.
        let prompt: &[char] = unsafe { &CUR_PROMPT_CHARS[..CUR_PROMPT_LEN] };
        let mut cells = Vec::new();
        let mut starts = Vec::new();
        let plain = Role::Prompt(Tone::Plain);
        cells.extend(
            clusters(prompt, nerd).map(|(_, _, ch, width)| Cell::new(ch, width.max(1) > 1, plain)),
        );
        let prompt_cells = cells.len();
        for (li, _, ch, width) in clusters(line, nerd).filter(|c| c.3 > 0) {
            starts.push(li);
            cells.push(Cell::new(ch, width > 1, Role::Ink));
        }
        let at = super::lines::hit(&cells, cols, row - first + skip, col);
        out = Some(match at.checked_sub(prompt_cells) {
            Some(n) => starts.get(n).copied().unwrap_or(line.len()),
            None => 0,
        });
        false
    });
    out
}

/// Pixel geometry of the edit row, as `input_char_index_at_pointer` maps a
/// pointer to a line index: the left edge of the first line cell (after the
/// prompt), the top of the row, and one cell's width and height. Read-only.
pub fn input_row_geometry() -> Option<(i32, i32, u32, u32)> {
    unsafe {
        if !ENABLED || !SURF_MODE {
            return None;
        }
    }
    let target = current_terminal_surface_target()?;
    let mut out = None;
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let area = term_paint_area_from_window(target, w);
        let cr = w.client_rect();
        let pane_y = cr.y + (area.row_offset_rows as i32) * fb::GLYPH_H as i32;
        let grid_x = cr.x + area.x_pad_px as i32;
        let input_row = unsafe { EDIT_ROW.min(area.rows.saturating_sub(1)) };
        let nerd = nerd_font_mode();
        let prompt_cols = unsafe {
            display_cols_until(&CUR_PROMPT_CHARS[..CUR_PROMPT_LEN], CUR_PROMPT_LEN, nerd)
        };
        out = Some((
            grid_x + (prompt_cols * fb::GLYPH_W) as i32,
            pane_y + (input_row * fb::GLYPH_H) as i32,
            fb::GLYPH_W as u32,
            fb::GLYPH_H as u32,
        ));
        false
    });
    out
}

/// Draw the interactive input line at the reserved bottom row of the terminal
/// window. Clears the row, renders `prompt` (each part in its tone) +
/// `line` and a thin caret.
pub fn surface_draw_input(prompt: &Prompt, line: &[char], cursor: usize) {
    unsafe {
        if !ENABLED || !SURF_MODE {
            return;
        }
    }
    // A program's screen has no edit line: keys go to the program.
    if super::screen_surface::screen_shown() {
        return;
    }
    if unsafe { !EDIT_ACTIVE } {
        surface_begin_edit(prompt);
    }
    let nerd = nerd_font_mode();
    let cursor = cursor.min(line.len());
    let preedit_len = unsafe { IME_PREEDIT_LEN.min(IME_PREEDIT_BUF.len()) };
    let preedit_caret = unsafe { IME_PREEDIT_CARET.min(preedit_len) };
    let focus = if preedit_len > 0 {
        unsafe { (cursor + IME_PREEDIT_FOCUS.0, cursor + IME_PREEDIT_FOCUS.1) }
    } else {
        (0, 0)
    };
    let mut composed: Vec<char> = Vec::with_capacity(line.len().saturating_add(preedit_len));
    composed.extend_from_slice(&line[..cursor]);
    unsafe {
        if preedit_len > 0 {
            composed.extend_from_slice(&IME_PREEDIT_BUF[..preedit_len]);
        }
    }
    composed.extend_from_slice(&line[cursor..]);
    let composed_cursor = cursor.saturating_add(preedit_caret).min(composed.len());
    let prompt_chars = prompt.chars();
    let prompt_cols = display_cols_until(prompt_chars, prompt_chars.len(), nerd);
    let prompt_sig = prompt.signature();
    let sel = normalized_selection().map(|(start, end)| {
        let mut s = start.min(line.len());
        let mut e = end.min(line.len());
        if s >= cursor {
            s = s.saturating_add(preedit_len);
        }
        if e >= cursor {
            e = e.saturating_add(preedit_len);
        }
        (s.min(composed.len()), e.min(composed.len()))
    });
    let sel_start = sel.map(|(s, _)| s).unwrap_or(usize::MAX);
    let sel_end = sel.map(|(_, e)| e).unwrap_or(usize::MAX);
    let same = unsafe {
        if SCROLLED_SINCE_LAST_INPUT
            || composed.len() > LAST_INPUT_BUF.len()
            || LAST_INPUT_CUR != composed_cursor
            || LAST_INPUT_PROMPT_LEN != prompt_cols
            || LAST_INPUT_PROMPT_SIG != prompt_sig
            || LAST_INPUT_LEN != composed.len()
            || LAST_INPUT_ROW != EDIT_ROW
            || LAST_INPUT_CARET_VISIBLE != CARET_VISIBLE
            || LAST_INPUT_SEL_START != sel_start
            || LAST_INPUT_SEL_END != sel_end
            || LAST_INPUT_PREEDIT_LEN != preedit_len
            || LAST_INPUT_FOCUS != focus
            || super::assist::extras_changed(line)
        {
            false
        } else {
            let mut ok = true;
            let cached = core::cmp::min(LAST_INPUT_LEN, LAST_INPUT_BUF.len());
            for i in 0..cached {
                if LAST_INPUT_BUF[i] != composed[i] {
                    ok = false;
                    break;
                }
            }
            ok
        }
    };
    if same {
        return;
    }
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    // Typing or a move shows the caret, and its blink starts again.
    super::caret::caret_moved();
    // The edit line as cells: the prompt in its tones, then what is typed
    // in the roles that color it. The caret stands before cell `caret_cell`.
    let role_at = |li: usize, next: usize| match sel {
        Some((lo, hi)) if li < hi && next > lo => Role::Selected,
        // The phrase the next key acts on.
        _ if li < focus.1 && next > focus.0 => Role::Selected,
        None if preedit_len > 0 && li >= cursor && li < cursor + preedit_len => Role::Composing,
        _ => Role::Ink,
    };
    let mut cells: Vec<Cell> = Vec::new();
    if cells
        .try_reserve(prompt_chars.len() + composed.len())
        .is_err()
    {
        return;
    }
    cells.extend(
        clusters(prompt_chars, nerd).map(|(at, _, ch, width)| {
            Cell::new(ch, width.max(1) > 1, Role::Prompt(prompt.tone(at)))
        }),
    );
    let caret_cell = cells.len()
        + clusters(&composed, nerd)
            .filter(|(li, _, _, width)| *width > 0 && *li < composed_cursor)
            .count();
    cells.extend(
        clusters(&composed, nerd)
            .filter(|(_, _, _, width)| *width > 0)
            .map(|(li, next, ch, width)| Cell::new(ch, width > 1, role_at(li, next))),
    );
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        let colors = RoleColors::of(target.kind);
        let bg = colors.ground();
        let placement = term_paint_area_from_window(target, w);
        let mut area = TerminalPaintArea {
            row_offset_rows: 0,
            x_pad_px: 0,
            ..placement
        };
        let mut grid = super::backing::GRID.lock();
        if held_without_room(&grid, area) {
            return false;
        }
        // The line may move or grow: what the list of words covers comes
        // back first, and the list is drawn where it stands afterwards.
        let uncovered = super::assist::undraw(&mut grid);
        let Some(redrawn) = fit_grid(&mut grid, area, target.kind) else {
            return false;
        };
        let stride = grid.width;
        grid.bind_cells(target.window_id, placement);
        area.row_offset_rows = grid.first_row;
        let buf = grid.pixels.as_mut_slice();
        let (cols, rows) = (area.cols, area.rows);
        // Wrapped like output: as many rows as it takes.
        let place = super::lines::place_edit(&cells, cols, caret_cell);
        let cr = w.client_rect();
        let guard = fb::cursor_guard_rect_begin(cr.x, cr.y, cr.w, cr.h);
        // Past the bottom the grid scrolls as it does for output, the edit
        // line's first row at most to the top.
        let mut scrolled = false;
        let edit_row = unsafe {
            EDIT_ROW = EDIT_ROW.min(rows - 1);
            while EDIT_ROW > 0 && EDIT_ROW + place.rows > rows {
                scroll_up_one(buf, stride, &mut area, bg);
                EDIT_ROW -= 1;
                scrolled = true;
            }
            EDIT_ROW
        };
        // Longer than the grid: the rows above the caret's leave the view
        // first.
        let skip = (edit_row + place.rows)
            .saturating_sub(rows)
            .min(place.caret.0);
        let shown = (place.rows - skip).min(rows - edit_row);
        let (mut lo, mut hi) = (edit_row, edit_row + shown - 1);
        unsafe {
            let old = LAST_INPUT_ROW;
            if old == edit_row {
                // Rows the line no longer reaches (after Backspace or a
                // shorter line from the history) are cleared.
                for row in edit_row + shown..(old + LAST_INPUT_ROWS).min(rows) {
                    clear_paint_row_rgba(buf, stride, area, row, bg);
                    hi = hi.max(row);
                }
            } else if old != usize::MAX && LAST_CARET_SHOWN && old + LAST_CARET_ROW < rows {
                // The line moved on below output: its caret is put out where
                // it stood.
                let row = old + LAST_CARET_ROW;
                erase_caret(
                    buf,
                    stride,
                    area,
                    (row, LAST_CARET_COL),
                    LAST_CARET_CELL,
                    &colors,
                );
                (lo, hi) = (lo.min(row), hi.max(row));
            }
        }
        draw_edit_rows(
            buf,
            stride,
            area,
            (edit_row, skip, shown),
            &cells,
            &colors,
            false,
        );
        let caret_row = edit_row + place.caret.0 - skip;
        // The faint rest, the word a fix put in and the busy bar.
        let prompt_cells = clusters(prompt_chars, nerd).count();
        super::assist::draw_extras(
            buf,
            stride,
            area,
            (edit_row, skip, shown),
            &cells,
            prompt_cells,
            (caret_row, place.caret.1),
            if preedit_len > 0 { &[] } else { line },
            target.kind,
        );
        unsafe {
            // Output continues after the line; the caret is where typing goes.
            CUR_ROW = (edit_row + place.end.0).saturating_sub(skip).min(rows - 1);
            CUR_COL = place.end.1;
            CARET_ROW = caret_row;
            CARET_COL = place.caret.1;
            LAST_CARET_SHOWN = CARET_VISIBLE;
            LAST_CARET_ROW = place.caret.0 - skip;
            LAST_CARET_COL = place.caret.1;
            LAST_CARET_CELL = cells.get(caret_cell).copied();
            if CARET_VISIBLE {
                draw_caret(
                    buf,
                    stride,
                    area,
                    caret_row,
                    place.caret.1,
                    pane_caret(target.kind),
                );
            }
        }
        grid.first_row = area.row_offset_rows;
        unsafe {
            LAST_INPUT_ROW = edit_row;
            LAST_INPUT_ROWS = shown;
        }
        let now = crate::orchestrator::monotonic_ms();
        for (a, b) in [
            uncovered,
            super::assist::menu_into(&mut grid, area, target.kind, now),
        ]
        .into_iter()
        .flatten()
        {
            (lo, hi) = (lo.min(a), hi.max(b));
        }
        if scrolled || redrawn {
            (lo, hi) = (0, rows - 1);
        }
        crate::ui::compositor::damage_rect(
            cr.x + placement.x_pad_px as i32,
            cr.y + ((placement.row_offset_rows + lo) * fb::GLYPH_H) as i32,
            (cols * fb::GLYPH_W) as i32,
            ((hi - lo + 1) * fb::GLYPH_H) as i32,
        );
        grid.present_input(surface, w.surf_w as usize, placement, lo, hi);
        fb::cursor_guard_rect_end(guard);
        // Cache what was drawn and clear the scroll flag.
        unsafe {
            LAST_INPUT_LEN = composed.len().min(LAST_INPUT_BUF.len());
            LAST_INPUT_CUR = composed_cursor;
            LAST_INPUT_PROMPT_LEN = prompt_cols;
            LAST_INPUT_PROMPT_SIG = prompt_sig;
            LAST_INPUT_ROW = edit_row;
            LAST_INPUT_ROWS = shown;
            LAST_INPUT_SKIP = skip;
            LAST_INPUT_CARET_VISIBLE = CARET_VISIBLE;
            let cached = core::cmp::min(composed.len(), LAST_INPUT_BUF.len());
            LAST_INPUT_BUF[..cached].copy_from_slice(&composed[..cached]);
            EDIT_PROMPT_LEN = prompt_cols;
            SCROLLED_SINCE_LAST_INPUT = false;
            CUR_PROMPT_LEN = prompt_chars.len().min(64);
            for (i, ch) in prompt_chars.iter().take(CUR_PROMPT_LEN).enumerate() {
                CUR_PROMPT_CHARS[i] = *ch;
            }
            CUR_EDIT_LEN = cached.min(256);
            CUR_EDIT_LINE[..CUR_EDIT_LEN].copy_from_slice(&composed[..CUR_EDIT_LEN]);
            LAST_INPUT_SEL_START = sel_start;
            LAST_INPUT_SEL_END = sel_end;
            LAST_INPUT_PREEDIT_LEN = preedit_len;
            LAST_INPUT_FOCUS = focus;
        }
        // Keep the edit line as text, for drawing it again elsewhere.
        LINES.lock().set_edit(cells.iter().copied(), caret_cell);
        true
    });
}

/// Clear the entire terminal surface and reset the cursor (output area).
pub fn surface_clear_all() {
    unsafe {
        if !ENABLED || !SURF_MODE {
            return;
        }
    }
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        if let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h) {
            let bg = pane_bg(target.kind);
            let cr = w.client_rect();
            let placement = term_paint_area_from_window(target, w);
            let mut area = TerminalPaintArea {
                row_offset_rows: 0,
                x_pad_px: 0,
                ..placement
            };
            let mut grid = super::backing::GRID.lock();
            if held_without_room(&grid, area) {
                return false;
            }
            LINES.lock().clear();
            super::assist::forget_drawn();
            if fit_grid(&mut grid, area, target.kind).is_none() {
                return false;
            }
            super::backing::clear_history();
            let stride = grid.width;
            grid.bind_cells(target.window_id, placement);
            area.row_offset_rows = grid.first_row;
            let buf = grid.pixels.as_mut_slice();
            let guard = fb::cursor_guard_rect_begin(cr.x, cr.y, cr.w, cr.h);
            clear_paint_area_rgba(buf, stride, area, bg);
            unsafe {
                CUR_COL = 0;
                CUR_ROW = 0;
                // Reset edit session and all caches to avoid stale redraw
                EDIT_ACTIVE = false;
                EDIT_ROW = 0;
                EDIT_PROMPT_LEN = 0;
                SCROLLED_SINCE_LAST_INPUT = false;
                CUR_PROMPT_LEN = 0;
                CUR_EDIT_LEN = 0;
                LAST_INPUT_ROW = usize::MAX;
                LAST_INPUT_ROWS = 0;
                LAST_INPUT_SKIP = 0;
                LAST_CARET_SHOWN = false;
                LAST_INPUT_LEN = 0;
                LAST_INPUT_CUR = 0;
                LAST_INPUT_PROMPT_LEN = 0;
                LAST_INPUT_PROMPT_SIG = 0;
                SURF_UTF8_TAIL_LEN = 0;
                INPUT_SEL_START = usize::MAX;
                INPUT_SEL_END = usize::MAX;
                LAST_INPUT_SEL_START = usize::MAX;
                LAST_INPUT_SEL_END = usize::MAX;
                IME_PREEDIT_LEN = 0;
                LAST_INPUT_PREEDIT_LEN = 0;
            }
            let cr = w.client_rect();
            crate::ui::compositor::damage_rect(
                cr.x + placement.x_pad_px as i32,
                cr.y + (placement.row_offset_rows as i32) * fb::GLYPH_H as i32,
                (area.cols * fb::GLYPH_W) as i32,
                (area.rows * fb::GLYPH_H) as i32,
            );
            grid.present_input(surface, w.surf_w as usize, placement, 0, area.rows - 1);
            fb::cursor_guard_rect_end(guard);
            return true;
        }
        false
    });
}

/// Erase the current caret by redrawing the edit line in the terminal's ink
/// without the caret and marking its rows as damaged. Use this before
/// emitting a newline so that the caret is never present during a scroll
/// operation.
pub fn erase_caret_now() {
    unsafe {
        if !ENABLED || !SURF_MODE || !EDIT_ACTIVE || CUR_PROMPT_LEN == 0 {
            return;
        }
    }
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        let colors = RoleColors::of(target.kind);
        let placement = term_paint_area_from_window(target, w);
        let mut area = TerminalPaintArea {
            row_offset_rows: 0,
            x_pad_px: 0,
            ..placement
        };
        let mut grid = super::backing::GRID.lock();
        if held_without_room(&grid, area) {
            return false;
        }
        let uncovered = super::assist::undraw(&mut grid);
        let Some(redrawn) = fit_grid(&mut grid, area, target.kind) else {
            return false;
        };
        let stride = grid.width;
        grid.bind_cells(target.window_id, placement);
        area.row_offset_rows = grid.first_row;
        let buf = grid.pixels.as_mut_slice();
        let (cols, rows) = (area.cols, area.rows);
        let row = unsafe { EDIT_ROW.min(rows - 1) };
        let mut lines = LINES.lock();
        let (lo, hi) = if let Some(cells) = lines.edit() {
            // The whole line again, in ink: what stays once it is entered.
            let skip = unsafe {
                if LAST_INPUT_ROW == row {
                    LAST_INPUT_SKIP
                } else {
                    0
                }
            };
            let place = super::lines::place_edit(cells, cols, cells.len());
            let shown = (place.rows - skip.min(place.rows - 1)).min(rows - row);
            draw_edit_rows(buf, stride, area, (row, skip, shown), cells, &colors, true);
            (row, row + shown - 1)
        } else {
            unsafe {
                let caret_row = LAST_INPUT_ROW.saturating_add(LAST_CARET_ROW);
                if LAST_INPUT_ROW == usize::MAX || !LAST_CARET_SHOWN || caret_row >= rows {
                    return false;
                }
                let at = (caret_row, LAST_CARET_COL);
                erase_caret(buf, stride, area, at, LAST_CARET_CELL, &colors);
                (caret_row, caret_row)
            }
        };
        unsafe {
            LAST_CARET_SHOWN = false;
        }
        lines.commit_edit();
        drop(lines);
        let (lo, hi) = uncovered.map_or((lo, hi), |(a, b)| (lo.min(a), hi.max(b)));
        if redrawn {
            present_all(&mut grid, surface, w, placement);
        } else {
            let cr = w.client_rect();
            crate::ui::compositor::damage_rect(
                cr.x + placement.x_pad_px as i32,
                cr.y + ((placement.row_offset_rows + lo) * fb::GLYPH_H) as i32,
                (cols * fb::GLYPH_W) as i32,
                ((hi - lo + 1) * fb::GLYPH_H) as i32,
            );
            grid.present_input(surface, w.surf_w as usize, placement, lo, hi);
        }
        true
    });
}

/// Takes the line being edited off the grid, with its prompt: what is
/// written next starts where it stood, and the shell draws the line again
/// below that. For output that arrives while a line is being typed. False
/// when the terminal cannot be drawn now (`held_without_room`): nothing may
/// be written over the line then.
pub fn surface_withdraw_edit() -> bool {
    unsafe {
        if !ENABLED || !SURF_MODE || !EDIT_ACTIVE {
            return true;
        }
    }
    let Some(target) = current_terminal_surface_target() else {
        return true;
    };
    let mut withdrawn = true;
    let _ = crate::ui::compositor::with_window_mut(target.window_id, |w| {
        if w.surf_w <= 0 || w.surf_h <= 0 {
            return false;
        }
        let bg = pane_bg(target.kind);
        let placement = term_paint_area_from_window(target, w);
        let mut area = TerminalPaintArea {
            row_offset_rows: 0,
            x_pad_px: 0,
            ..placement
        };
        let mut grid = super::backing::GRID.lock();
        if held_without_room(&grid, area) {
            withdrawn = false;
            return false;
        }
        let uncovered = super::assist::undraw(&mut grid);
        let Some(surface) = crate::ui::window::surf_slice_mut(w.surf_off, w.surf_w, w.surf_h)
        else {
            return false;
        };
        let Some(redrawn) = fit_grid(&mut grid, area, target.kind) else {
            return false;
        };
        let mut lines = LINES.lock();
        if !lines.withdraw_edit() {
            return false;
        }
        drop(lines);
        let stride = grid.width;
        grid.bind_cells(target.window_id, placement);
        area.row_offset_rows = grid.first_row;
        let (cols, rows) = (area.cols, area.rows);
        let row = unsafe { EDIT_ROW.min(rows - 1) };
        let count = unsafe {
            if LAST_INPUT_ROW == row {
                LAST_INPUT_ROWS.max(1)
            } else {
                // Not where it was last drawn (the grid was drawn again from
                // the lines): it reaches to the bottom at most.
                rows - row
            }
        };
        let last = (row + count).min(rows) - 1;
        let buf = grid.pixels.as_mut_slice();
        for row in row..=last {
            clear_paint_row_rgba(buf, stride, area, row, bg);
        }
        let (first, last) = uncovered.map_or((row, last), |(a, b)| (row.min(a), last.max(b)));
        unsafe {
            CUR_ROW = row;
            CUR_COL = 0;
            LAST_INPUT_ROW = usize::MAX;
            LAST_INPUT_LEN = 0;
            LAST_INPUT_CUR = usize::MAX;
            LAST_CARET_SHOWN = false;
            EDIT_ACTIVE = false;
        }
        if redrawn {
            present_all(&mut grid, surface, w, placement);
        } else {
            let cr = w.client_rect();
            crate::ui::compositor::damage_rect(
                cr.x + placement.x_pad_px as i32,
                cr.y + ((placement.row_offset_rows + first) * fb::GLYPH_H) as i32,
                (cols * fb::GLYPH_W) as i32,
                ((last - first + 1) * fb::GLYPH_H) as i32,
            );
            grid.present_input(surface, w.surf_w as usize, placement, first, last);
        }
        true
    });
    withdrawn
}

/// The columns of the active terminal as it was last drawn.
pub fn columns() -> usize {
    LINES.lock().cols
}

/// Presents every row of the grid and damages the whole grid: the rows
/// were moved or drawn again for a new size.
fn present_all(
    grid: &mut super::backing::Grid,
    surface: &mut [u32],
    w: &crate::ui::window::Window,
    placement: TerminalPaintArea,
) {
    let cr = w.client_rect();
    crate::ui::compositor::damage_rect(
        cr.x + placement.x_pad_px as i32,
        cr.y + (placement.row_offset_rows * fb::GLYPH_H) as i32,
        (placement.cols * fb::GLYPH_W) as i32,
        (placement.rows * fb::GLYPH_H) as i32,
    );
    grid.present_input(surface, w.surf_w as usize, placement, 0, placement.rows - 1);
}

//! What the terminal draws of the shell's help while a line is typed, and
//! the marks of the blocks while they move.
//!
//! - The list of words Tab opens, over the rows next to the edit line
//!   (`assist_paint`). What it covers is kept and put back when it moves
//!   or closes; whatever moves or draws the grid's rows again first puts
//!   it back (`undraw`) or forgets it when every row is drawn anew.
//! - The faint rest of the line behind the caret, the word a fix put in,
//!   lit for a moment, and a bar at the left of the edit line while a
//!   program takes what is typed. These are drawn with the edit line and
//!   are never part of its cells, so an entered line keeps none of them.
//! - The newest block's mark: its ring turns while the command runs, and
//!   lands once when it ends (`marks`).
//!
//! Everything moves on the motion clock, only while `motion` is on, and
//! only while something moves: `deadline` asks for the next frame then
//! and for nothing at rest. With motion off the final look is drawn at
//! once.

use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use super::assist_paint::{self, MenuFrame, MenuLook, MenuPlace, MenuRow, mix};
use super::backing::{CellBox, GRID, Grid, HISTORY};
use super::layout::*;
use super::lines::{Cell, Outcome, Pos};
use super::marks::{self, Ended, MarkColors, MarkForm};
use super::unicode::{char_display_width, nerd_font_mode};
use crate::drivers::framebuffer as fb;
use crate::ui::shell::motion;
use crate::util::sync::Mutex;

/// The list as the shell asks for it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuView {
    /// The rows in view: each word and what it does.
    pub rows: Vec<(String, String)>,
    /// The chosen row among them.
    pub chosen: usize,
    /// The first row in view among all, and how many there are.
    pub first: usize,
    pub total: usize,
    /// The widest word of the whole list, in characters.
    pub word_chars: usize,
}

/// The list's pixels on the grid, and what they cover.
struct Drawn {
    /// The grid it was drawn on, as its pixels' address and size: a parked
    /// terminal's grid swapped in is not touched.
    grid: (usize, usize, usize),
    first_row: usize,
    place: MenuPlace,
    under: Vec<u32>,
    /// What the frame drawn showed.
    key: (u64, u32, u32, i32),
}

struct State {
    menu: Option<MenuView>,
    /// A list on its way out, and when it began to close.
    closing: Option<(MenuView, u64)>,
    opened_ms: u64,
    /// Where the chosen row's wash slid from, and when.
    slide: (f32, u64),
    drawn: Option<Drawn>,
    /// The faint rest, and the line it belongs to.
    rest: Vec<char>,
    rest_line: Vec<char>,
    /// The cells a fix put in (of the typed text), the line it was put in
    /// and when.
    mend: Option<(Range<usize>, Vec<char>, u64)>,
    /// A program takes what is typed, since when.
    busy: (bool, u64),
    /// What the edit line was last drawn with: its rows, the cells of its
    /// prompt and whether its extras were drawn for its line.
    line_place: Option<(usize, usize, usize)>,
    prompt_cells: usize,
    extras_key: u64,
    /// The block mark drawn last: its head and frame.
    mark: Option<(u64, u64)>,
    /// The running block's head kept at the grid's top row, once output
    /// pushed it above the grid.
    pin: Option<Pin>,
    /// The head last kept there: it fades from there when its block ends.
    pinned: Option<u64>,
}

/// The head row drawn over the grid's top row, and what it covers.
struct Pin {
    grid: (usize, usize, usize),
    first_row: usize,
    head: u64,
    /// What the drawing showed: its strength and the mark's frame.
    key: u64,
    under: Vec<u32>,
}

static STATE: Mutex<State> = Mutex::new(State {
    menu: None,
    closing: None,
    opened_ms: 0,
    slide: (0.0, 0),
    drawn: None,
    rest: Vec::new(),
    rest_line: Vec::new(),
    mend: None,
    busy: (false, 0),
    line_place: None,
    prompt_cells: 0,
    extras_key: 0,
    mark: None,
    pin: None,
    pinned: None,
});

/// How long the word a fix put in stays lit (`.mend`).
pub const MEND_MS: u64 = 700;
/// Sixteenths of the accent under the word a fix put in, when it is put.
const MEND_WASH: u32 = 3;
/// A frame while something moves.
const FRAME_MS: u64 = 16;

/// `x` to the nearest whole number, none below 0.
fn whole(x: f32) -> u32 {
    (x.max(0.0) + 0.5) as u32
}

fn moving() -> bool {
    crate::ui::shell::shell_config().motion
}

fn now() -> u64 {
    crate::orchestrator::monotonic_ms()
}

fn grid_id(grid: &Grid) -> (usize, usize, usize) {
    let (w, h) = grid.size();
    (grid.pixels.as_ptr() as usize, w, h)
}

/// Shows `view` as the list, or closes it (`None`).
pub fn set_menu(view: Option<MenuView>) {
    let now = now();
    let motion = moving();
    let mut state = STATE.lock();
    match (&state.menu, &view) {
        (None, Some(_)) => {
            state.opened_ms = if motion { now } else { 0 };
            state.closing = None;
            state.slide = (view.as_ref().map_or(0, |v| v.chosen) as f32, 0);
        }
        (Some(was), None) => {
            state.closing = motion.then(|| (was.clone(), now));
        }
        (Some(was), Some(new)) if was.chosen != new.chosen || was.first != new.first => {
            // The wash slides from where it stands now; a scroll moves the
            // rows under it, so it starts at its new row then.
            let from = if was.first == new.first && motion {
                wash_at(&state, was, now)
            } else {
                new.chosen as f32
            };
            state.slide = (from, if motion { now } else { 0 });
        }
        _ => {}
    }
    state.menu = view;
    crate::ui::compositor::mark_dirty();
}

/// Where the chosen row's wash stands at `now`, in rows.
fn wash_at(state: &State, view: &MenuView, now: u64) -> f32 {
    let (from, at) = state.slide;
    if at == 0 {
        return view.chosen as f32;
    }
    let t = motion::ease_out(motion::progress(now.saturating_sub(at), motion::TOUCH_MS));
    from + (view.chosen as f32 - from) * t
}

/// The faint rest to show behind the caret of `line`; empty for none.
/// True when that changed what the line shows.
pub fn set_rest(line: &[char], rest: &[char]) -> bool {
    let mut state = STATE.lock();
    if state.rest == rest && (rest.is_empty() || state.rest_line == line) {
        return false;
    }
    state.rest = rest.to_vec();
    state.rest_line = line.to_vec();
    true
}

/// The characters `range` of `line` were put in by a fix: they are lit
/// for a moment. `None` puts the light out.
pub fn set_mend(fix: Option<(Range<usize>, &[char])>) {
    let at = now();
    let mut state = STATE.lock();
    state.mend = match fix {
        Some((range, line)) if moving() => Some((range, line.to_vec(), at)),
        _ => None,
    };
}

/// Whether a program takes what is typed in the active terminal. True
/// when that changed.
pub fn set_busy(busy: bool) -> bool {
    let mut state = STATE.lock();
    if state.busy.0 == busy {
        return false;
    }
    state.busy = (busy, if moving() { now() } else { 0 });
    true
}

/// A key of what the edit line's extras look like for `line` at `now`:
/// the line is drawn again when it changes.
pub(super) fn extras_key(line: &[char]) -> u64 {
    let state = STATE.lock();
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    if state.rest_line == line {
        for ch in &state.rest {
            feed(*ch as u64);
        }
    }
    feed(0xff);
    if let Some((range, mended, _)) = &state.mend
        && mended == line
    {
        feed(range.start as u64);
        feed(range.end as u64);
    }
    feed(u64::from(state.busy.0));
    h
}

/// Whether the edit line was last drawn with other extras than `line`
/// has now.
pub(super) fn extras_changed(line: &[char]) -> bool {
    extras_key(line) != STATE.lock().extras_key
}

/// The busy bar's strength at `now`, in sixteenths.
fn busy_strength(state: &State, now: u64) -> u32 {
    let (on, at) = state.busy;
    let t = if at == 0 {
        1.0
    } else {
        motion::progress(now.saturating_sub(at), motion::MOVE_MS)
    };
    let s = if on { t } else { 1.0 - t };
    whole(s * 16.0)
}

/// The lit word's ground at `now`, in sixteenths of the accent; `None`
/// once its light is out.
fn mend_strength(state: &State, now: u64) -> Option<u32> {
    let (_, _, at) = state.mend.as_ref()?;
    let elapsed = now.saturating_sub(*at);
    if elapsed >= MEND_MS {
        return None;
    }
    let t = motion::ease_out(motion::progress(elapsed, MEND_MS));
    Some(whole((1.0 - t) * MEND_WASH as f32))
}

/// Draws the edit line's extras over it, the line already drawn on rows
/// `place` (`draw_edit_rows`) from `cells`, of which the first
/// `prompt_cells` are the prompt, with the caret before cell `caret_cell`
/// at `caret`. `line` is the typed text without what is composed.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_extras(
    buf: &mut [u32],
    stride: usize,
    area: TerminalPaintArea,
    place: (usize, usize, usize),
    cells: &[Cell],
    prompt_cells: usize,
    caret: (usize, usize),
    line: &[char],
    kind: TerminalSurfaceTargetKind,
) {
    let now = now();
    let key = extras_key(line);
    let mut state = STATE.lock();
    state.extras_key = key;
    state.line_place = Some(place);
    state.prompt_cells = prompt_cells;
    let colors = crate::ui::shell::shell_block_colors();
    let ground = pane_bg(kind);
    let (row0, skip, shown) = place;
    // The word a fix put in: in the accent, on a ground that fades.
    if let Some(strength) = mend_strength(&state, now)
        && let Some((range, mended, _)) = &state.mend
        && mended == line
    {
        let from = prompt_cells + range.start;
        let to = prompt_cells + range.end;
        let bg = mix(ground, colors.accent, strength);
        super::lines::place(cells, area.cols, |r, col, index| {
            if r < skip || r >= skip + shown || index < from || index >= to {
                return;
            }
            let cell = cells[index];
            let at = area.backing_row(row0 + r - skip);
            draw_terminal_glyph(
                buf,
                stride,
                col,
                at,
                cell.width(),
                colors.accent,
                bg,
                cell.ch,
            );
        });
    }
    // The faint rest, on the caret's row as far as it goes.
    if state.rest_line == line && !state.rest.is_empty() && caret.0 < area.rows {
        let nerd = nerd_font_mode();
        let mut col = caret.1;
        let at = area.backing_row(caret.0);
        for &ch in &state.rest {
            let width = char_display_width(ch, nerd);
            if width == 0 {
                continue;
            }
            if col + width > area.cols {
                break;
            }
            draw_terminal_glyph(buf, stride, col, at, width, colors.faint, ground, ch);
            col += width;
        }
    }
    // While a program takes what is typed, a bar at the left of the line.
    let strength = busy_strength(&state, now);
    if strength > 0 {
        for r in row0..row0 + shown {
            let y0 = area.backing_row(r) * fb::GLYPH_H;
            for y in y0..y0 + fb::GLYPH_H {
                for x in 0..2 {
                    if let Some(px) = buf.get_mut(y * stride + x) {
                        let [_, pr, pg, pb] = px.to_be_bytes();
                        let rgb = mix([pr, pg, pb], colors.accent, strength);
                        *px = u32::from_be_bytes([255, rgb[0], rgb[1], rgb[2]]);
                    }
                }
            }
        }
    }
}

/// Puts back what the list covers, on `grid` as it was drawn. The rows
/// put back, to be presented; nothing when the list is not drawn there.
/// When the grid moved under it since, every row is drawn again from the
/// lines instead.
pub(super) fn undraw(grid: &mut Grid) -> Option<(usize, usize)> {
    let pinned = undraw_pin(grid).then_some((0, 0));
    let menu = undraw_menu(grid);
    match (pinned, menu) {
        (Some(_), Some((_, hi))) => Some((0, hi)),
        (a, b) => a.or(b),
    }
}

/// Puts back the grid's top row under the head kept there; true when it
/// was there, on this grid as it was drawn. On a grid that moved since,
/// the head is forgotten: its row was drawn again or scrolled away.
pub(super) fn undraw_pin(grid: &mut Grid) -> bool {
    let mut state = STATE.lock();
    let Some(pin) = state.pin.as_ref() else {
        return false;
    };
    let id = grid_id(grid);
    if pin.grid.0 != id.0 {
        // Another terminal's grid, swapped in for a moment.
        return false;
    }
    let Some(pin) = state.pin.take() else {
        return false;
    };
    let rows = pin.grid.2 / fb::GLYPH_H;
    if pin.grid != id || pin.first_row != grid.first_row || rows == 0 {
        return false;
    }
    let band = fb::GLYPH_H * grid.width;
    let at = pin.first_row % rows;
    grid.pixels[at * band..(at + 1) * band].copy_from_slice(&pin.under);
    grid.dirty.add(CellBox {
        x: 0,
        y: at,
        w: grid.width / fb::GLYPH_W,
        h: 1,
    });
    true
}

fn undraw_menu(grid: &mut Grid) -> Option<(usize, usize)> {
    let mut state = STATE.lock();
    let drawn = state.drawn.as_ref()?;
    let id = grid_id(grid);
    if drawn.grid.0 != id.0 {
        // Another terminal's grid, swapped in for a moment.
        return None;
    }
    let drawn = state.drawn.take()?;
    let rows = drawn.grid.2 / fb::GLYPH_H;
    if drawn.grid != id || drawn.first_row != grid.first_row || rows == 0 {
        drop(state);
        REPAINT_FROM_LINES.store(true, core::sync::atomic::Ordering::Release);
        DIRTY.store(true, core::sync::atomic::Ordering::Release);
        return None;
    }
    let stride = grid.width;
    let band = fb::GLYPH_H * stride;
    for r in 0..drawn.place.rows {
        let at = (drawn.first_row + drawn.place.top + r) % rows;
        let src = &drawn.under[r * band..(r + 1) * band];
        grid.pixels[at * band..(at + 1) * band].copy_from_slice(src);
        grid.dirty.add(CellBox {
            x: 0,
            y: at,
            w: stride / fb::GLYPH_W,
            h: 1,
        });
    }
    Some((drawn.place.top, drawn.place.top + drawn.place.rows - 1))
}

/// Every row of the grid is drawn anew: the list's pixels are gone with
/// what they covered.
pub(super) fn forget_drawn() {
    let mut state = STATE.lock();
    state.drawn = None;
    state.pin = None;
}

/// Before the active terminal is parked: the list is put back and closed,
/// and nothing of the edit line's extras stays for the next one.
pub(super) fn before_park() {
    {
        let mut grid = GRID.lock();
        let _ = undraw(&mut grid);
    }
    let mut state = STATE.lock();
    state.menu = None;
    state.closing = None;
    state.rest.clear();
    state.mend = None;
    state.mark = None;
    state.pinned = None;
}

/// What the list shows at `now`: the view, how much of it is shown and how
/// strong, or `None` when nothing is.
fn menu_frame(state: &mut State, now: u64) -> Option<(MenuView, f32, u32)> {
    if let Some(view) = &state.menu {
        let t = if state.opened_ms == 0 {
            1.0
        } else {
            motion::ease_out(motion::progress(
                now.saturating_sub(state.opened_ms),
                motion::MOVE_MS,
            ))
        };
        return Some((view.clone(), t, whole(t * 16.0)));
    }
    let (view, at) = state.closing.as_ref()?;
    let elapsed = now.saturating_sub(*at);
    if elapsed >= motion::MOVE_MS {
        state.closing = None;
        return None;
    }
    let t = 1.0 - motion::ease_out(motion::progress(elapsed, motion::MOVE_MS));
    Some((view.clone(), t, whole(t * 16.0)))
}

fn view_key(view: &MenuView) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut feed = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    for (word, about) in &view.rows {
        for b in word.bytes() {
            feed(u64::from(b));
        }
        feed(about.as_ptr() as u64);
    }
    feed(view.chosen as u64);
    feed(view.first as u64);
    feed(view.total as u64);
    h
}

/// Draws the list's frame at `now` on `grid` (laid out as `area`, its
/// rows from `grid.first_row`), putting back what an earlier frame
/// covered where it no longer stands. The rows drawn or put back.
pub(super) fn menu_into(
    grid: &mut Grid,
    area: TerminalPaintArea,
    kind: TerminalSurfaceTargetKind,
    now: u64,
) -> Option<(usize, usize)> {
    let mut state = STATE.lock();
    let frame = menu_frame(&mut state, now);
    let edit = unsafe {
        if !EDIT_ACTIVE || LAST_INPUT_ROW == usize::MAX {
            None
        } else {
            Some((LAST_INPUT_ROW, LAST_INPUT_ROWS.max(1)))
        }
    };
    let placed = match (&frame, edit) {
        (Some((view, _, _)), Some((row, count))) => {
            assist_paint::menu_place(row, count, area.rows, view.rows.len())
        }
        _ => None,
    };
    let id = grid_id(grid);
    let mut touched: Option<(usize, usize)> = None;
    let mut widen = |lo: usize, hi: usize| {
        touched = Some(touched.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
    };
    // Where it stood no longer fits: what it covered comes back first.
    let stale = state
        .drawn
        .as_ref()
        .is_some_and(|d| Some(d.place) != placed || d.grid != id || d.first_row != grid.first_row);
    if stale {
        drop(state);
        if let Some((lo, hi)) = undraw(grid) {
            widen(lo, hi);
        }
        state = STATE.lock();
        // A parked grid's list stays where it is.
        if state.drawn.as_ref().is_some_and(|d| d.grid.0 != id.0) {
            return touched;
        }
    }
    let (Some((view, shown, alpha)), Some(place)) = (frame, placed) else {
        return touched;
    };
    if view.rows.is_empty() {
        return touched;
    }
    let wash = wash_at(&state, &view, now);
    let key = (
        view_key(&view),
        (shown * 1000.0) as u32,
        alpha,
        (wash * 100.0) as i32,
    );
    if state.drawn.as_ref().is_some_and(|d| d.key == key) {
        return touched;
    }
    let stride = grid.width;
    let band = fb::GLYPH_H * stride;
    let rows_total = area.rows;
    if state.drawn.is_none() {
        let mut under = Vec::new();
        if under.try_reserve_exact(place.rows * band).is_err() {
            return touched;
        }
        for r in 0..place.rows {
            let at = (grid.first_row + place.top + r) % rows_total;
            under.extend_from_slice(&grid.pixels[at * band..(at + 1) * band]);
        }
        state.drawn = Some(Drawn {
            grid: id,
            first_row: grid.first_row,
            place,
            under,
            key,
        });
    }
    // The rows in view that fit where it stands, the chosen one among them.
    let count = place.rows.min(view.rows.len());
    let skip = view
        .chosen
        .saturating_sub(count - 1)
        .min(view.rows.len() - count);
    let rows: Vec<MenuRow<'_>> = view.rows[skip..skip + count]
        .iter()
        .map(|(word, about)| MenuRow {
            word: word.as_str(),
            about: about.as_str(),
        })
        .collect();
    let colors = crate::ui::shell::shell_block_colors();
    let ground = pane_bg(kind);
    let ink = pane_fg(kind);
    let look = MenuLook {
        ground: mix(ground, ink, 1),
        edge: mix(ground, ink, 3),
        accent: colors.accent,
        word: colors.soft,
        chosen: ink,
        about: colors.faint,
        dots: colors.faint,
    };
    let painted = MenuFrame {
        rows: &rows,
        chosen: view.chosen - skip,
        wash_at: (wash - skip as f32).clamp(0.0, (count - 1) as f32),
        word_cols: view.word_chars,
        first: view.first + skip,
        total: view.total,
    };
    let mut over = Vec::new();
    if over.try_reserve_exact(place.rows * band).is_err() {
        return touched;
    }
    over.resize(place.rows * band, 0);
    let nerd = nerd_font_mode();
    assist_paint::paint_menu(
        &mut over,
        stride,
        area.cols,
        (fb::GLYPH_W, fb::GLYPH_H),
        &painted,
        &look,
        |ch| char_display_width(ch, nerd),
        |buf, col, row, cells, fg, bg, ch| {
            draw_terminal_glyph(buf, stride, col, row, cells, fg, bg, ch)
        },
    );
    let Some(drawn) = state.drawn.as_mut() else {
        return touched;
    };
    drawn.key = key;
    let height = place.rows * fb::GLYPH_H;
    let mut out = alloc::vec![0u32; place.rows * band];
    assist_paint::reveal(
        &drawn.under,
        &over,
        &mut out,
        stride,
        stride,
        height,
        whole(shown * height as f32) as usize,
        alpha,
        !place.below,
    );
    for r in 0..place.rows {
        let at = (grid.first_row + place.top + r) % rows_total;
        grid.pixels[at * band..(at + 1) * band].copy_from_slice(&out[r * band..(r + 1) * band]);
    }
    widen(place.top, place.top + place.rows - 1);
    touched
}

/// Whether the list or the edit line's extras still move at `now`.
fn line_moves(state: &State, now: u64) -> bool {
    let busy_fading = state.busy.1 != 0 && now.saturating_sub(state.busy.1) < motion::MOVE_MS;
    busy_fading || mend_strength(state, now).is_some_and(|s| s > 0)
}

fn menu_moves(state: &State, now: u64) -> bool {
    let opening = state.menu.is_some()
        && state.opened_ms != 0
        && now.saturating_sub(state.opened_ms) < motion::MOVE_MS;
    let sliding = state.slide.1 != 0 && now.saturating_sub(state.slide.1) < motion::TOUCH_MS;
    opening || sliding || state.closing.is_some() || (state.menu.is_some() && state.drawn.is_none())
}

/// Once per shell step: draws the frame of what moves now, and the list
/// where it is not drawn yet.
pub fn assist_step(now: u64) {
    unsafe {
        if !ENABLED || !SURF_MODE {
            return;
        }
    }
    let (menu, line, line_was_lit) = {
        let state = STATE.lock();
        let lit = state.mend.is_some() || state.busy.1 != 0;
        (
            state.menu.is_some() || state.closing.is_some() || state.drawn.is_some(),
            line_moves(&state, now),
            lit,
        )
    };
    if menu {
        with_grid(|grid, area, kind| menu_into(grid, area, kind, now));
    }
    if line || line_was_lit {
        repaint_line(now);
    }
    mark_step(now);
    pin_step(now);
}

/// The head to keep at the grid's top at `now`, how strong (sixteenths)
/// and the key of its frame; `None` when none is kept there.
fn pin_wanted(area: TerminalPaintArea, now: u64) -> Option<(u64, u32, u64)> {
    // A program's screen takes every row: no head is kept over it.
    if HISTORY.lock().offset != 0 || super::screen_surface::screen_shown() {
        return None;
    }
    let lines = LINES.lock();
    let block = lines.last_block()?;
    let head_row = lines.row_of(
        area.cols,
        Pos {
            line: block.head,
            index: 0,
        },
    )?;
    let top = lines
        .shape(area.cols)
        .cursor
        .0
        .checked_sub(unsafe { CUR_ROW })?;
    drop(lines);
    // It fades only where it was kept.
    if block.outcome != Outcome::Running && STATE.lock().pinned != Some(block.head) {
        return None;
    }
    let strength = super::lines::pinned_strength(
        head_row,
        top,
        block.outcome,
        block.ended_ms,
        now,
        motion::MOVE_MS,
        moving(),
    )?;
    let frame = match mark_form(block.outcome, block.ended_ms, now) {
        Some((_, frame)) if block.outcome == Outcome::Running => frame,
        _ => 0,
    };
    Some((block.head, strength, u64::from(strength) << 32 | frame))
}

/// Keeps the running block's head at the grid's top once output pushed it
/// above, and lets it fade when the block ends (`.pin`). What it covers is
/// kept and put back before the grid moves (`undraw`).
fn pin_step(now: u64) {
    let due = STATE.lock().pin.is_some()
        || LINES
            .lock()
            .last_block()
            .is_some_and(|block| block.outcome == Outcome::Running);
    if !due && STATE.lock().pinned.is_none() {
        return;
    }
    with_grid(|grid, area, kind| {
        let want = pin_wanted(area, now);
        {
            let state = STATE.lock();
            match (&state.pin, want) {
                (Some(pin), Some((head, _, key)))
                    if pin.head == head
                        && pin.key == key
                        && pin.grid == grid_id(grid)
                        && pin.first_row == grid.first_row =>
                {
                    return None;
                }
                (None, None) => {
                    drop(state);
                    STATE.lock().pinned = None;
                    return None;
                }
                _ => {}
            }
        }
        let put_back = undraw_pin(grid);
        let Some((head, strength, key)) = want else {
            STATE.lock().pinned = None;
            return put_back.then_some((0, 0));
        };
        let stride = grid.width;
        let Some(row) = head_row_pixels(&LINES.lock(), area.cols, stride, head, kind) else {
            return put_back.then_some((0, 0));
        };
        let band = fb::GLYPH_H * stride;
        let at = area.backing_row(0);
        let Some(target) = grid.pixels.get_mut(at * band..(at + 1) * band) else {
            return put_back.then_some((0, 0));
        };
        let under = target.to_vec();
        let line = mix(pane_bg(kind), mark_colors().ring, 6);
        for (y, (dst, src)) in target
            .chunks_mut(stride)
            .zip(row.chunks(stride))
            .enumerate()
        {
            // A hairline under it says it stands over the output.
            let src_line;
            let src = if y == fb::GLYPH_H - 1 {
                src_line =
                    alloc::vec![u32::from_be_bytes([255, line[0], line[1], line[2]]); stride];
                &src_line[..]
            } else {
                src
            };
            for (d, s) in dst.iter_mut().zip(src) {
                *d = if strength >= 16 {
                    *s
                } else {
                    blend(*d, *s, strength)
                };
            }
        }
        // The mark turns while the command runs.
        if let Some((form, _)) = LINES
            .lock()
            .last_block()
            .filter(|block| block.head == head && block.outcome == Outcome::Running)
            .and_then(|block| mark_form(block.outcome, block.ended_ms, now))
            && strength >= 16
        {
            let clip = mark_clip(at);
            let ground = pane_bg(kind);
            let fill = u32::from_be_bytes([255, ground[0], ground[1], ground[2]]);
            for y in clip.1..clip.3 {
                for x in clip.0..clip.2 {
                    if let Some(px) = grid.pixels.get_mut(y as usize * stride + x as usize) {
                        *px = fill;
                    }
                }
            }
            marks::paint_mark(
                &mut grid.pixels,
                stride,
                clip,
                mark_center(at),
                MARK_RADIUS,
                form,
                &mark_colors(),
            );
        }
        grid.dirty.add(CellBox {
            x: 0,
            y: at,
            w: area.cols,
            h: 1,
        });
        let mut state = STATE.lock();
        state.pinned = Some(head);
        state.pin = Some(Pin {
            grid: grid_id(grid),
            first_row: grid.first_row,
            head,
            key,
            under,
        });
        Some((0, 0))
    });
}

/// `over` on `under` by `sixteenths`.
fn blend(under: u32, over: u32, sixteenths: u32) -> u32 {
    let [_, r0, g0, b0] = under.to_be_bytes();
    let [_, r1, g1, b1] = over.to_be_bytes();
    let mix =
        |a: u8, b: u8| ((u32::from(a) * (16 - sixteenths) + u32::from(b) * sixteenths) / 16) as u8;
    u32::from_be_bytes([255, mix(r0, r1), mix(g0, g1), mix(b0, b1)])
}

/// When the next frame is due; `None` while nothing moves.
pub fn assist_deadline() -> Option<u64> {
    let now = now();
    let state = STATE.lock();
    let mut next: Option<u64> = None;
    let mut at = |t: u64| next = Some(next.map_or(t, |n| n.min(t)));
    if menu_moves(&state, now) || line_moves(&state, now) {
        at(now + FRAME_MS);
    }
    // The head kept at the top fades over a move.
    let fading = state.pinned.is_some() && state.pin.is_some();
    drop(state);
    if fading
        && LINES
            .lock()
            .last_block()
            .is_some_and(|block| block.outcome != Outcome::Running)
    {
        at(now + FRAME_MS);
    }
    if let Some(t) = mark_deadline(now) {
        at(t);
    }
    next
}

/// Runs `draw` on the active terminal's grid, laid out as it is drawn,
/// and presents the rows it gives back.
fn with_grid(
    mut draw: impl FnMut(
        &mut Grid,
        TerminalPaintArea,
        TerminalSurfaceTargetKind,
    ) -> Option<(usize, usize)>,
) {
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
        let placement = term_paint_area_from_window(target, w);
        let mut area = TerminalPaintArea {
            row_offset_rows: 0,
            x_pad_px: 0,
            ..placement
        };
        let mut grid = GRID.lock();
        if held_without_room(&grid, area) {
            return false;
        }
        if grid.size() != (area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H) {
            // The grid is sized again by the next drawing of the line.
            return false;
        }
        grid.bind_cells(target.window_id, placement);
        area.row_offset_rows = grid.first_row;
        let Some((lo, hi)) = draw(&mut grid, area, target.kind) else {
            return false;
        };
        if HISTORY.lock().offset != 0 {
            return true;
        }
        let cr = w.client_rect();
        let guard = fb::cursor_guard_rect_begin(cr.x, cr.y, cr.w, cr.h);
        crate::ui::compositor::damage_rect(
            cr.x + placement.x_pad_px as i32,
            cr.y + ((placement.row_offset_rows + lo) * fb::GLYPH_H) as i32,
            (area.cols * fb::GLYPH_W) as i32,
            ((hi - lo + 1) * fb::GLYPH_H) as i32,
        );
        grid.present_input(surface, w.surf_w as usize, placement, lo, hi);
        fb::cursor_guard_rect_end(guard);
        true
    });
}

/// Draws the edit line again with its extras as they are at `now`: a
/// frame of the lit word or the busy bar.
fn repaint_line(now: u64) {
    if unsafe { !EDIT_ACTIVE || LAST_INPUT_ROW == usize::MAX } {
        return;
    }
    let Some(target) = current_terminal_surface_target() else {
        return;
    };
    let colors = RoleColors::of(target.kind);
    with_grid(|grid, area, kind| {
        let (place, prompt_cells) = {
            let mut state = STATE.lock();
            // Once its light is out and the bar settled, nothing is left to
            // draw after this frame.
            if state.mend.is_some() && mend_strength(&state, now).is_none() {
                state.mend = None;
            }
            if state.busy.1 != 0 && now.saturating_sub(state.busy.1) >= motion::MOVE_MS {
                state.busy.1 = 0;
            }
            (state.line_place?, state.prompt_cells)
        };
        if place.0 != unsafe { LAST_INPUT_ROW } {
            return None;
        }
        let lines = LINES.lock();
        let cells = lines.edit()?;
        let stride = grid.width;
        let buf = grid.pixels.as_mut_slice();
        draw_edit_rows(buf, stride, area, place, cells, &colors, false);
        let typed: Vec<char> = cells
            .iter()
            .skip(prompt_cells)
            .map(|cell| cell.ch)
            .collect();
        let line = typed;
        let (caret_row, caret_col) = unsafe { (CARET_ROW, CARET_COL) };
        draw_extras(
            buf,
            stride,
            area,
            place,
            cells,
            prompt_cells,
            (caret_row, caret_col),
            &line,
            kind,
        );
        unsafe {
            if CARET_VISIBLE {
                draw_caret(buf, stride, area, caret_row, caret_col, pane_caret(kind));
            }
        }
        let (row, _, shown) = place;
        Some((row, row + shown.max(1) - 1))
    });
}

/// The grid row of the newest block's head, its outcome and when it
/// ended, while it is in view.
fn newest_head(area: TerminalPaintArea) -> Option<(u64, usize, Outcome, u64, bool)> {
    if HISTORY.lock().offset != 0 {
        return None;
    }
    let lines = LINES.lock();
    let block = lines.last_block()?;
    let row = lines.row_of(
        area.cols,
        Pos {
            line: block.head,
            index: 0,
        },
    )?;
    let top = lines
        .shape(area.cols)
        .cursor
        .0
        .checked_sub(unsafe { CUR_ROW })?;
    let row = row.checked_sub(top).filter(|row| *row < area.rows)?;
    let picked = lines.picked() == Some(block.head);
    Some((block.head, row, block.outcome, block.ended_ms, picked))
}

/// The form of a mark at `now`, and a key of its frame; `None` at rest
/// (the grid's drawing has it).
fn mark_form(outcome: Outcome, ended_ms: u64, now: u64) -> Option<(MarkForm, u64)> {
    if !moving() {
        return None;
    }
    match outcome {
        Outcome::Running => {
            let (step, _) = marks::spin_step(now);
            Some((MarkForm::Spin(step), step as u64))
        }
        Outcome::Ended(status) => {
            let how = ended(status);
            let elapsed = now.saturating_sub(ended_ms);
            if elapsed >= marks::POP_MS {
                return Some((MarkForm::at_rest(how), u64::MAX));
            }
            let eased = motion::ease_spring(motion::progress(elapsed, marks::POP_MS));
            Some((
                marks::landing_at(how, eased, elapsed),
                1000 + elapsed / FRAME_MS,
            ))
        }
    }
}

pub(super) fn ended(status: Option<i32>) -> Ended {
    match status {
        Some(0) => Ended::Ok,
        Some(_) => Ended::Bad,
        None => Ended::Unknown,
    }
}

/// The colors of the marks in the look now.
pub(super) fn mark_colors() -> MarkColors {
    let colors = crate::ui::shell::shell_block_colors();
    MarkColors {
        run: colors.accent,
        ring: colors.faint,
        ok: colors.ok,
        bad: colors.attention,
        soft: colors.soft,
    }
}

/// Where a head row's mark may draw: from the left bar of a chosen row to
/// before its arrow.
pub(super) fn mark_clip(row: usize) -> (i32, i32, i32, i32) {
    let (gw, gh) = (fb::GLYPH_W as i32, fb::GLYPH_H as i32);
    let y0 = row as i32 * gh;
    (2, y0, 2 * gw + gw / 2 - 3, y0 + gh)
}

/// The radius of a mark at rest.
pub(super) const MARK_RADIUS: i32 = fb::UI_SCALE.px(4);

/// The mark's center on a head row.
pub(super) fn mark_center(row: usize) -> (i32, i32) {
    (
        fb::GLYPH_W as i32,
        (row * fb::GLYPH_H + fb::GLYPH_H / 2) as i32,
    )
}

/// Whether the newest block's mark has a frame to draw at `now`: it runs,
/// it is landing, or it landed and its rest is still to be drawn.
fn mark_due(now: u64) -> bool {
    if !moving() {
        return false;
    }
    let Some(block) = LINES.lock().last_block() else {
        return false;
    };
    match block.outcome {
        Outcome::Running => true,
        Outcome::Ended(_) => {
            now.saturating_sub(block.ended_ms) < marks::POP_MS
                || STATE
                    .lock()
                    .mark
                    .is_some_and(|(head, frame)| head == block.head && frame != u64::MAX)
        }
    }
}

fn mark_step(now: u64) {
    if !mark_due(now) {
        return;
    }
    with_grid(|grid, area, kind| {
        let (head, row, outcome, ended_ms, picked) = newest_head(area)?;
        let (form, frame) = mark_form(outcome, ended_ms, now)?;
        {
            let mut state = STATE.lock();
            if state.mark == Some((head, frame)) {
                return None;
            }
            // At rest it is drawn once, after it moved.
            if frame == u64::MAX && state.mark.is_none_or(|(h, _)| h != head) {
                state.mark = Some((head, frame));
                return None;
            }
            state.mark = Some((head, frame));
        }
        let at = area.backing_row(row);
        let look = BlockLook::of(kind);
        let ground = if picked {
            look.wash(mark_colors().run, PICKED_WASH)
        } else {
            pane_bg(kind)
        };
        let stride = grid.width;
        let clip = mark_clip(at);
        let fill = u32::from_be_bytes([255, ground[0], ground[1], ground[2]]);
        for y in clip.1..clip.3 {
            for x in clip.0..clip.2 {
                if let Some(px) = grid.pixels.get_mut(y as usize * stride + x as usize) {
                    *px = fill;
                }
            }
        }
        marks::paint_mark(
            &mut grid.pixels,
            stride,
            clip,
            mark_center(at),
            MARK_RADIUS,
            form,
            &mark_colors(),
        );
        grid.dirty.add(CellBox {
            x: 0,
            y: at,
            w: 3,
            h: 1,
        });
        Some((row, row))
    });
}

fn mark_deadline(now: u64) -> Option<u64> {
    if !moving() || HISTORY.lock().offset != 0 {
        return None;
    }
    let lines = LINES.lock();
    let block = lines.last_block()?;
    match block.outcome {
        Outcome::Running => Some(marks::spin_step(now).1),
        Outcome::Ended(_) => {
            let elapsed = now.saturating_sub(block.ended_ms);
            if elapsed < marks::POP_MS + FRAME_MS {
                Some(now + FRAME_MS)
            } else {
                None
            }
        }
    }
}

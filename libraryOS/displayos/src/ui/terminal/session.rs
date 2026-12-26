//! More than one terminal: sessions, each drawn in its own window.
//!
//! The terminal's drawing code works on one set of state: the grid and its
//! history, the logical lines, the escape-sequence reader, the selection,
//! the caret's blink and the edit line's caches (the globals of `layout`,
//! `backing`, `selection` and `caret`). That set is the active session's.
//! Every other session keeps its own set here, parked; switching sessions
//! exchanges the two, so the drawing code needs no notion of sessions.
//! The PTY keeps a pair of rings per session and follows the active one.
//!
//! Session 0 is the terminal the shell started with, drawn where it always
//! was (`current_terminal_surface_target`). Another session is drawn in a
//! window of its own over its whole client area.
//!
//! Every per-terminal global is exchanged in `Parked::exchange`; the ones
//! all terminals share are listed in `SHARED`. A host test checks that each
//! global of the terminal module is in one of the two.

use super::ansi::Sgr;
use super::backing::{self, Grid, History, TerminalColors};
use super::lines::{Cell, Lines, Pos};
use super::{caret, layout, screen_surface, selection};
use crate::drivers::framebuffer as fb;
use crate::util::sync::Mutex;
use core::sync::atomic::{AtomicUsize, Ordering};

/// The most terminals at once.
pub const MAX_SESSIONS: usize = 4;

/// The globals every terminal shares: what the terminal is configured to
/// do, and holds the shell places on all of its surfaces at once.
pub(super) const SHARED: &[&str] = &[
    "CONSOLE_VISIBLE",
    "ENABLED",
    "SURF_MODE",
    "SURFACE_HELD",
    "PRESENTS_HELD",
    "UNPRESENTED",
    "NERD_FONT_MODE",
    "PARKED",
    "ACTIVE",
    "WINDOWS",
    // What the screens of programs did not act on, over all terminals.
    "SKIPPED",
    // A head's tag pressed with the pointer: the shell takes it on its next
    // step, before the keyboard can move to another terminal.
    "BLOCK_ACT",
];

/// Declares the edit line's and output position's values a parked session
/// keeps, with the value each starts with, and the `layout` global each
/// stands for.
macro_rules! view {
    ($($field:ident: $ty:ty = $start:expr => $global:ident),* $(,)?) => {
        struct View {
            $($field: $ty,)*
        }

        impl View {
            /// As a new terminal starts.
            const START: View = View { $($field: $start,)* };

            /// Exchanges these values with the globals.
            ///
            /// # Safety
            /// Only from the shell loop, which owns the terminal's globals.
            unsafe fn exchange(&mut self) {
                unsafe {
                    $(core::mem::swap(
                        &mut self.$field,
                        &mut *core::ptr::addr_of_mut!(layout::$global),
                    );)*
                }
            }
        }
    };
}

view! {
    cur_col: usize = 0 => CUR_COL,
    cur_row: usize = 0 => CUR_ROW,
    tbuf: [u8; 512] = [0; 512] => TBUF,
    tlen: usize = 0 => TLEN,
    edit_active: bool = false => EDIT_ACTIVE,
    edit_row: usize = 0 => EDIT_ROW,
    edit_prompt_len: usize = 0 => EDIT_PROMPT_LEN,
    scrolled_since_last_input: bool = false => SCROLLED_SINCE_LAST_INPUT,
    cur_prompt_chars: [char; 64] = ['\0'; 64] => CUR_PROMPT_CHARS,
    cur_prompt_len: usize = 0 => CUR_PROMPT_LEN,
    cur_edit_line: [char; 256] = ['\0'; 256] => CUR_EDIT_LINE,
    cur_edit_len: usize = 0 => CUR_EDIT_LEN,
    caret_row: usize = 0 => CARET_ROW,
    caret_col: usize = 0 => CARET_COL,
    caret_visible: bool = true => CARET_VISIBLE,
    last_input_buf: [char; 256] = ['\0'; 256] => LAST_INPUT_BUF,
    last_input_len: usize = 0 => LAST_INPUT_LEN,
    last_input_cur: usize = 0 => LAST_INPUT_CUR,
    last_input_prompt_len: usize = 0 => LAST_INPUT_PROMPT_LEN,
    last_input_prompt_sig: u64 = 0 => LAST_INPUT_PROMPT_SIG,
    last_input_row: usize = usize::MAX => LAST_INPUT_ROW,
    last_input_caret_visible: bool = true => LAST_INPUT_CARET_VISIBLE,
    surf_utf8_tail: [u8; 4] = [0; 4] => SURF_UTF8_TAIL,
    surf_utf8_tail_len: usize = 0 => SURF_UTF8_TAIL_LEN,
    ime_preedit_buf: [char; 96] = ['\0'; 96] => IME_PREEDIT_BUF,
    ime_preedit_len: usize = 0 => IME_PREEDIT_LEN,
    ime_preedit_caret: usize = 0 => IME_PREEDIT_CARET,
    ime_preedit_focus: (usize, usize) = (0, 0) => IME_PREEDIT_FOCUS,
    last_input_focus: (usize, usize) = (0, 0) => LAST_INPUT_FOCUS,
    input_sel_start: usize = usize::MAX => INPUT_SEL_START,
    input_sel_end: usize = usize::MAX => INPUT_SEL_END,
    last_input_sel_start: usize = usize::MAX => LAST_INPUT_SEL_START,
    last_input_sel_end: usize = usize::MAX => LAST_INPUT_SEL_END,
    last_input_preedit_len: usize = 0 => LAST_INPUT_PREEDIT_LEN,
    last_input_rows: usize = 0 => LAST_INPUT_ROWS,
    last_input_skip: usize = 0 => LAST_INPUT_SKIP,
    last_caret_shown: bool = false => LAST_CARET_SHOWN,
    last_caret_row: usize = 0 => LAST_CARET_ROW,
    last_caret_col: usize = 0 => LAST_CARET_COL,
    last_caret_cell: Option<Cell> = None => LAST_CARET_CELL,
}

/// A session that is not the active one: everything the terminal's
/// globals hold for it while it is.
struct Parked {
    view: View,
    grid: Grid,
    history: History,
    lines: Lines,
    sgr: Sgr,
    drawn_in: Option<TerminalColors>,
    selection: Option<(Pos, Pos)>,
    dragged: bool,
    unit: selection::UnitState,
    autoscroll_at: u64,
    moved_ms: u64,
    next_ms: u64,
    dirty: bool,
    repaint_from_lines: bool,
    present_whole: bool,
    /// The screen of the program that draws in it, while one does.
    screen: Option<super::screen_surface::ScreenMode>,
    screen_shown: bool,
}

impl Parked {
    /// A terminal that has written nothing yet.
    fn start() -> Self {
        Self {
            view: View::START,
            grid: Grid::EMPTY,
            history: History::empty(),
            lines: Lines::new(),
            sgr: Sgr::new(),
            drawn_in: None,
            selection: None,
            dragged: false,
            unit: selection::UNIT_START,
            autoscroll_at: 0,
            moved_ms: 0,
            next_ms: 0,
            // Drawn in full when it first becomes active.
            dirty: true,
            repaint_from_lines: false,
            present_whole: false,
            screen: None,
            screen_shown: false,
        }
    }

    /// Exchanges this state with the terminal's globals: what was parked
    /// becomes the active terminal's, and the active terminal's is parked.
    fn exchange(&mut self) {
        use core::mem::swap;
        // SAFETY: only the shell loop switches sessions, between its uses
        // of the terminal's globals.
        unsafe { self.view.exchange() };
        swap(&mut self.grid, &mut *backing::GRID.lock());
        swap(&mut self.history, &mut *backing::HISTORY.lock());
        swap(&mut self.lines, &mut *layout::LINES.lock());
        swap(&mut self.sgr, &mut *layout::SGR.lock());
        swap(&mut self.drawn_in, &mut *backing::DRAWN_IN.lock());
        swap(&mut self.selection, &mut *selection::SELECTION.lock());
        swap(&mut self.unit, &mut *selection::UNIT.lock());
        self.dragged = selection::DRAGGED.swap(self.dragged, Ordering::Relaxed);
        self.autoscroll_at = selection::AUTOSCROLL_AT.swap(self.autoscroll_at, Ordering::Relaxed);
        self.moved_ms = caret::MOVED_MS.swap(self.moved_ms, Ordering::Relaxed);
        self.next_ms = caret::NEXT_MS.swap(self.next_ms, Ordering::Relaxed);
        self.dirty = layout::DIRTY.swap(self.dirty, Ordering::AcqRel);
        self.repaint_from_lines =
            layout::REPAINT_FROM_LINES.swap(self.repaint_from_lines, Ordering::AcqRel);
        self.present_whole = layout::PRESENT_WHOLE.swap(self.present_whole, Ordering::AcqRel);
        swap(&mut self.screen, &mut *screen_surface::SCREEN.lock());
        self.screen_shown = screen_surface::SHOWN.swap(self.screen_shown, Ordering::AcqRel);
    }
}

/// The sessions not active now, by number.
static PARKED: Mutex<[Option<Parked>; MAX_SESSIONS]> = Mutex::new([None, None, None, None]);
/// The active session's number.
static ACTIVE: AtomicUsize = AtomicUsize::new(0);
/// The window each session draws in; session 0 has none of its own.
static WINDOWS: Mutex<[Option<u16>; MAX_SESSIONS]> = Mutex::new([None; MAX_SESSIONS]);

/// Puts the first terminal's kept pixels on the shell's surface at `rect`
/// while it is parked, in the colors `now`.
pub(super) fn restore_parked_primary(
    dest: &mut [u32],
    stride: usize,
    rect: crate::ui::shell::ShellRect,
    now: TerminalColors,
) {
    if let Some(parked) = PARKED.lock()[0].as_mut() {
        // The look changed while it was parked: its kept pixels follow, and
        // its lines are drawn again in the new colors when it is active next.
        if backing::follow_colors_of(
            &mut parked.drawn_in,
            &mut parked.grid,
            &mut parked.history,
            now,
        ) {
            parked.repaint_from_lines = true;
        }
        backing::blit_shell_rect(&parked.grid, dest, stride, rect);
    }
}

/// The active session's number.
pub fn active_session() -> usize {
    ACTIVE.load(Ordering::Relaxed)
}

/// The window the active session draws in, when it is not session 0.
pub(super) fn active_window() -> Option<u16> {
    WINDOWS.lock()[active_session()]
}

/// The session drawn in window `id`.
pub fn session_of_window(id: u16) -> Option<usize> {
    WINDOWS.lock().iter().position(|w| *w == Some(id))
}

/// The windows the sessions after the first draw in, with their numbers.
pub fn session_windows() -> [Option<u16>; MAX_SESSIONS] {
    *WINDOWS.lock()
}

/// Starts a session drawn in window `id`; returns its number, `None` when
/// all are in use. It becomes active at the next `switch_session`.
pub fn open_session(id: u16) -> Option<usize> {
    let mut windows = WINDOWS.lock();
    if let Some(at) = windows.iter().position(|w| *w == Some(id)) {
        return Some(at);
    }
    let slot = (1..MAX_SESSIONS).find(|&slot| windows[slot].is_none())?;
    windows[slot] = Some(id);
    PARKED.lock()[slot] = Some(Parked::start());
    Some(slot)
}

/// Makes `slot` the active session; returns whether it changed. The active
/// one's grid is first put on its window whole, so its window keeps showing
/// it, drawn as a window's own pixels.
pub fn switch_session(slot: usize) -> bool {
    let from = active_session();
    if slot == from || slot >= MAX_SESSIONS || PARKED.lock()[slot].is_none() {
        return false;
    }
    super::assist::before_park();
    caret::show_before_park();
    layout::settle_on_surface();
    let mut parked = PARKED.lock();
    let Some(mut state) = parked[slot].take() else {
        return false;
    };
    state.exchange();
    parked[from] = Some(state);
    drop(parked);
    ACTIVE.store(slot, Ordering::Relaxed);
    crate::pty::set_active(slot);
    // Its window may have changed size or been drawn over while parked.
    super::layout::repaint_after_switch();
    true
}

/// Ends session `slot` (not session 0), switching to session 0 first when
/// it is the active one.
pub fn close_session(slot: usize) {
    if slot == 0 || slot >= MAX_SESSIONS {
        return;
    }
    if active_session() == slot {
        switch_session(0);
    }
    PARKED.lock()[slot] = None;
    WINDOWS.lock()[slot] = None;
    crate::pty::reset(slot);
}

/// The sessions that are parked while their window's terminal area no
/// longer matches the grid they keep (their window was resized, or put in
/// another pane), or in colors the shell's look no longer has: each is to be
/// drawn again. The first terminal's colors follow on the shell's surface
/// (`restore_parked_primary`).
pub fn parked_needing_repaint() -> heapless::Vec<usize, MAX_SESSIONS> {
    let mut out = heapless::Vec::new();
    let active = active_session();
    let windows = *WINDOWS.lock();
    let colors = crate::ui::shell::shell_terminal_colors();
    let colors = [colors.ground, colors.ink, colors.prompt, colors.caret];
    let parked = PARKED.lock();
    for (slot, state) in parked.iter().enumerate() {
        let Some(state) = state else {
            continue;
        };
        if slot == active {
            continue;
        }
        // The first terminal has no place to be drawn in while the work area
        // shows something else; it is drawn when it is back.
        if slot == 0 && crate::ui::shell::shell_ui().view != crate::ui::shell::ShellViewV1::Terminal
        {
            continue;
        }
        let target = match windows[slot] {
            Some(window_id) => layout::TerminalSurfaceTarget {
                window_id,
                kind: layout::TerminalSurfaceTargetKind::SessionWindow,
            },
            None => match layout::primary_surface_target() {
                Some(target) => target,
                None => continue,
            },
        };
        let mut size = None;
        crate::ui::compositor::with_window_mut(target.window_id, |w| {
            let area = layout::term_paint_area_from_window(target, w);
            size = Some((area.cols * fb::GLYPH_W, area.rows * fb::GLYPH_H));
            false
        });
        // While the surface is held nothing is shown of what is drawn now:
        // it is drawn when that ends.
        let recolored = windows[slot].is_some()
            && state.drawn_in.is_some_and(|drawn| drawn != colors)
            && !layout::surface_held();
        let resized =
            size.is_some_and(|size| size != state.grid.size() && size.0 > 0 && size.1 > 0);
        if resized || recolored {
            let _ = out.push(slot);
        }
    }
    out
}

/// Runs `f` with session `slot` active, then goes back to the one that
/// was. For drawing a session that is not active (its window was resized
/// or drawn over).
pub fn with_session<T>(slot: usize, f: impl FnOnce() -> T) -> Option<T> {
    let was = active_session();
    if slot != was && !switch_session(slot) {
        return None;
    }
    let out = f();
    if slot != was {
        switch_session(was);
    }
    Some(out)
}

/// Replace the visible buffer of this session without switching input focus.
pub(super) fn replace_lines(slot: usize, lines: Lines) -> Option<Lines> {
    if slot == active_session() {
        let old = core::mem::replace(&mut *layout::LINES.lock(), lines);
        layout::REPAINT_FROM_LINES.store(true, Ordering::Release);
        layout::repaint_after_switch();
        Some(old)
    } else {
        let mut all = PARKED.lock();
        let term = all.get_mut(slot)?.as_mut()?;
        term.dirty = true;
        term.repaint_from_lines = true;
        term.present_whole = true;
        Some(core::mem::replace(&mut term.lines, lines))
    }
}

pub(crate) fn dimensions(slot: usize) -> (usize, usize) {
    let size = if slot == active_session() {
        backing::GRID.lock().size()
    } else {
        PARKED
            .lock()
            .get(slot)
            .and_then(Option::as_ref)
            .map(|s| s.grid.size())
            .unwrap_or((0, 0))
    };
    (
        (size.0 / fb::GLYPH_W).max(20),
        (size.1 / fb::GLYPH_H).max(8),
    )
}

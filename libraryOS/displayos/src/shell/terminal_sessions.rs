//! A line editor per terminal session (`ui::terminal::session`).
//!
//! The shell loop's context holds the editing state of the active
//! terminal: the line being typed, its undo, the pager and search, the IME
//! composition. Once per shell step, before the step reads that state,
//! `step` makes the terminal whose window has the keyboard the active one:
//! it parks the context's editing state here, switches the terminal's
//! session, and puts the other terminal's state in the context. A new
//! terminal starts with an empty line and its prompt. A terminal whose
//! window was closed ends.

use crate::runtime::launch_report::Origin;
use crate::runtime::tasks::ShellCtx;
use crate::ui::terminal::{self, MAX_SESSIONS};
use crate::util::sync::Mutex;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// The editing state a terminal keeps while another one is active.
struct Editor {
    line_buf: Vec<char>,
    line_len: usize,
    cursor: usize,
    edits: crate::shell::line_edit::LineEdits,
    prompt_drawn_last: bool,
    pager_state: Option<crate::shell_utils::PagerState>,
    reverse_isearch: Option<crate::shell::commands::ReverseISearchState>,
    tools: crate::shell::term_tools::TermTools,
    composer: crate::ui::ime::Composer,
    line_selection_anchor: Option<usize>,
}

impl Editor {
    /// An empty line.
    fn start() -> Self {
        let mut line_buf = Vec::new();
        crate::shell::ensure_line_storage(&mut line_buf);
        Self {
            line_buf,
            line_len: 0,
            cursor: 0,
            edits: crate::shell::line_edit::LineEdits::new(),
            prompt_drawn_last: true,
            pager_state: None,
            reverse_isearch: None,
            tools: crate::shell::term_tools::TermTools::new(),
            composer: crate::ui::ime::Composer::new(),
            line_selection_anchor: None,
        }
    }

    /// Exchanges this state with the context's.
    fn exchange(&mut self, ctx: &mut ShellCtx) {
        use core::mem::swap;
        swap(&mut self.line_buf, &mut ctx.line_buf);
        swap(&mut self.line_len, &mut ctx.line_len);
        swap(&mut self.cursor, &mut ctx.cursor);
        swap(&mut self.edits, &mut ctx.edits);
        swap(&mut self.prompt_drawn_last, &mut ctx.prompt_drawn_last);
        swap(&mut self.pager_state, &mut ctx.pager_state);
        swap(&mut self.reverse_isearch, &mut ctx.reverse_isearch);
        swap(&mut self.tools, &mut ctx.tools);
        swap(&mut self.composer, &mut ctx.composer);
        swap(
            &mut self.line_selection_anchor,
            &mut ctx.line_selection_anchor,
        );
    }
}

/// The editing state of each terminal that is not active.
static PARKED: Mutex<[Option<Editor>; MAX_SESSIONS]> = Mutex::new([None, None, None, None]);

/// The terminal the keyboard is on: the one whose window has the focus; the
/// first terminal while the shell's own surface (or no window) has it; and
/// otherwise, while another window has it, the terminal active now.
fn wanted() -> usize {
    match crate::ui::compositor::focused_id() {
        None => 0,
        Some(id) => terminal::session_of_window(id).unwrap_or(
            if id == terminal::TERMINAL_DAWN_FALLBACK_WINDOW_ID
                || id == terminal::TERMINAL_PRIMARY_WINDOW_ID
            {
                0
            } else {
                terminal::active_session()
            },
        ),
    }
}

/// Opens another terminal in a window of its own and gives it the
/// keyboard. False when all are open.
pub(crate) fn open_terminal() -> bool {
    open_numbered(None)
}

/// Opens terminal `number` (2 to 4), or the first that is free.
fn open_numbered(number: Option<u16>) -> bool {
    let Some(id) = crate::ui::compositor::open_terminal_window(number) else {
        return false;
    };
    let Some(slot) = terminal::open_session(id) else {
        let _ = crate::ui::compositor::request_window_close(id);
        return false;
    };
    PARKED.lock()[slot] = None;
    true
}

/// Once per shell step, before the step reads the context's editing state.
pub(crate) fn step(ctx: &mut ShellCtx) {
    // A terminal whose window was closed ends.
    for (slot, window) in terminal::session_windows().iter().enumerate().skip(1) {
        let Some(id) = *window else {
            continue;
        };
        if !crate::ui::compositor::window_open(id) {
            if terminal::active_session() == slot {
                // Its editing state is the context's: take the first
                // terminal's back.
                let mut first = PARKED.lock()[0].take().unwrap_or_else(Editor::start);
                first.exchange(ctx);
            }
            terminal::close_session(slot);
            PARKED.lock()[slot] = None;
        }
    }
    // A terminal not active whose window changed size, or whose colors the
    // shell's look changed, is drawn again.
    for slot in terminal::parked_needing_repaint() {
        terminal::with_session(slot, || {
            terminal::surface_drain_and_render();
        });
    }
    if !crate::ui::window::shell_boot_active()
        && let Some(arrangement) = crate::ui::shell::take_shell_arrangement()
    {
        restore(ctx, arrangement);
    }
    // A program that draws and asked for it is told when its terminal
    // gains or loses the keyboard: the one it leaves first, then the one
    // that has it.
    let to = wanted();
    let on_a_terminal = match crate::ui::compositor::focused_id() {
        None => true,
        Some(id) => {
            terminal::session_of_window(id).is_some()
                || id == terminal::TERMINAL_DAWN_FALLBACK_WINDOW_ID
                || id == terminal::TERMINAL_PRIMARY_WINDOW_ID
        }
    };
    terminal::program_focus(on_a_terminal && to == terminal::active_session());
    switch_to(ctx, to);
    terminal::program_focus(on_a_terminal);
}

/// Makes terminal `to` the active one: the active one's editing state is
/// parked and `to`'s is the context's. A terminal that had none starts with
/// its prompt.
fn switch_to(ctx: &mut ShellCtx, to: usize) {
    let from = terminal::active_session();
    if from == to {
        return;
    }
    // What arrived for it meanwhile is drawn above its line first.
    if PARKED_WAITS[to].load(Ordering::Relaxed) {
        draw_parked(to);
    }
    let parked = PARKED.lock()[to].take();
    let fresh = parked.is_none();
    if !terminal::switch_session(to) {
        PARKED.lock()[to] = parked;
        return;
    }
    crate::ui::window::shell_terminal_switched();
    let mut editor = parked.unwrap_or_else(Editor::start);
    editor.exchange(ctx);
    PARKED.lock()[from] = Some(editor);
    if fresh {
        crate::shell::commands::print_prompt();
    }
}

/// How the terminals stand now, for the saved composition: the order of
/// their tabs, and the panes that show one.
pub(crate) fn arrangement() -> crate::ui::shell::ShellArrangementV1 {
    use crate::ui::compositor::{terminal_number, window_open};
    let mut out = crate::ui::shell::ShellArrangementV1::NONE;
    let order = crate::ui::shell_feed::snapshot().tab_order;
    let open = order
        .into_iter()
        .filter(|id| window_open(*id))
        .filter_map(terminal_number);
    for (slot, number) in out.tabs.iter_mut().zip(open) {
        *slot = number;
    }
    out.panes = crate::ui::shell::shell_ui()
        .panes
        .and_then(|panes| panes.renamed(terminal_number));
    out
}

/// Brings the terminals back as a saved composition says they stood. Those
/// that are not open yet are opened, empty, each with its prompt; one that no
/// pane shows waits behind its tab. The keyboard stays where it is.
fn restore(ctx: &mut ShellCtx, saved: crate::ui::shell::ShellArrangementV1) {
    use crate::ui::compositor::{self, terminal_window, window_open};
    let (focused, active) = (compositor::focused_id(), terminal::active_session());
    let mut refused = false;
    for number in saved.terminals() {
        let Some(id) = terminal_window(number) else {
            continue;
        };
        if !window_open(id) {
            if !open_numbered(Some(number)) {
                refused = true;
                continue;
            }
            // Its prompt is written while it is the active one.
            if let Some(slot) = terminal::session_of_window(id) {
                switch_to(ctx, slot);
                terminal::surface_drain_and_render();
            }
        }
        if !saved.in_pane(number) {
            let _ = compositor::minimize_window(id);
        }
    }
    switch_to(ctx, active);
    crate::ui::shell_feed::order_tabs(saved.tabs.into_iter().filter_map(terminal_window));
    let panes = saved.panes.and_then(|panes| {
        panes.renamed(|number| terminal_window(number).filter(|id| window_open(*id)))
    });
    if panes.is_some() {
        crate::ui::shell_palette::arrange_panes(panes);
    }
    compositor::set_focus(focused);
    if refused {
        crate::ui::shell_feed::notify(
            crate::ui::shell::ShellNoticeKindV1::Attention,
            "保存した構成の端末をすべては開けません",
        );
    }
}
/// A parked terminal's output is drawn this often at most: drawing it
/// exchanges the whole terminal twice.
const PARKED_DRAW_MS: u64 = 100;
/// Output was written to a terminal while it was parked.
static PARKED_WAITS: [AtomicBool; MAX_SESSIONS] = [const { AtomicBool::new(false) }; MAX_SESSIONS];
static PARKED_DUE_MS: AtomicU64 = AtomicU64::new(0);

/// Output that answers later than it was asked, for one shell step: what
/// programs wrote, what became of launches. It goes to the terminal that
/// asked, above the line being typed there, which is taken away first and
/// drawn again below.
pub(crate) struct LateOutput<'a> {
    line: &'a [char],
    cursor: usize,
    /// The pager or the search has the terminal: nothing is written to the
    /// active one, and whoever writes waits.
    covered: bool,
    /// The active terminal's line is taken away; false when that could not
    /// be done now.
    withdrawn: Option<bool>,
}

impl<'a> LateOutput<'a> {
    pub(crate) fn new(line: &'a [char], cursor: usize, covered: bool) -> Self {
        Self {
            line,
            cursor,
            covered,
            withdrawn: None,
        }
    }

    fn is_active(origin: Origin) -> bool {
        usize::from(origin.session) == terminal::active_session()
    }

    /// Takes the active terminal's line away, once. What the shell itself
    /// wrote before goes out first.
    fn withdraw(&mut self) -> bool {
        *self.withdrawn.get_or_insert_with(|| {
            terminal::surface_drain_and_render();
            terminal::surface_withdraw_edit()
        })
    }

    /// How much `write` would take for this terminal.
    pub(crate) fn room(&self, origin: Origin) -> usize {
        if Self::is_active(origin) && (self.covered || self.withdrawn == Some(false)) {
            return 0;
        }
        crate::pty::output_room(origin.session, origin.generation)
    }

    /// Writes what there is room for, in whole lines: the line being typed
    /// is drawn again after it and would cover a row begun and not ended.
    /// Returns how much that was.
    pub(crate) fn write(&mut self, origin: Origin, bytes: &[u8]) -> usize {
        let room = self.room(origin);
        let bytes = if bytes.len() <= room {
            bytes
        } else {
            let end = bytes[..room].iter().rposition(|b| *b == b'\n');
            &bytes[..end.map_or(0, |at| at + 1)]
        };
        if bytes.is_empty() || (Self::is_active(origin) && !self.withdraw()) {
            return 0;
        }
        if !Self::is_active(origin) {
            PARKED_WAITS[usize::from(origin.session)].store(true, Ordering::Relaxed);
        }
        crate::pty::write_output_to(origin.session, origin.generation, bytes)
    }

    /// Writes what there is room for, as it is: the output of a program
    /// that draws, which no line being typed stands under (`run --tty`).
    /// Returns how much was taken.
    pub(crate) fn write_raw(&mut self, origin: Origin, bytes: &[u8]) -> usize {
        let room = self.room(origin);
        let bytes = &bytes[..bytes.len().min(room)];
        if bytes.is_empty() || (Self::is_active(origin) && !self.withdraw()) {
            return 0;
        }
        if !Self::is_active(origin) {
            PARKED_WAITS[usize::from(origin.session)].store(true, Ordering::Relaxed);
        }
        crate::pty::write_output_to(origin.session, origin.generation, bytes)
    }

    /// The terminal's line is to be drawn again though nothing is written:
    /// its prompt changed.
    pub(crate) fn touch(&mut self, origin: Origin) {
        if !crate::pty::is_open(origin.session, origin.generation) {
            return;
        }
        if !Self::is_active(origin) {
            PARKED_WAITS[usize::from(origin.session)].store(true, Ordering::Relaxed);
        } else if !self.covered {
            self.withdraw();
        }
    }

    /// Draws what was written and the lines below it.
    pub(crate) fn finish(self, now_ms: u64) {
        if self.withdrawn == Some(true) {
            terminal::surface_drain_and_render();
            terminal::mark_dirty();
            crate::shell::commands::draw_line_again(self.line, self.cursor);
        }
        if now_ms < PARKED_DUE_MS.load(Ordering::Relaxed) {
            return;
        }
        for (slot, waits) in PARKED_WAITS.iter().enumerate() {
            if waits.load(Ordering::Relaxed) && slot != terminal::active_session() {
                PARKED_DUE_MS.store(now_ms.saturating_add(PARKED_DRAW_MS), Ordering::Relaxed);
                draw_parked(slot);
            }
        }
    }
}

/// Draws what was written to a terminal that is not active, above the line
/// kept for it.
fn draw_parked(slot: usize) {
    PARKED_WAITS[slot].store(false, Ordering::Relaxed);
    // A terminal that has not been active yet has no line: its prompt is
    // drawn when it is.
    let line = PARKED.lock()[slot].as_ref().map(|editor| {
        let len = editor.line_len.min(editor.line_buf.len());
        (Vec::from(&editor.line_buf[..len]), editor.cursor.min(len))
    });
    terminal::with_session(slot, || {
        if !terminal::surface_withdraw_edit() {
            PARKED_WAITS[slot].store(true, Ordering::Relaxed);
            return;
        }
        terminal::surface_drain_and_render();
        if let Some((line, cursor)) = line {
            crate::shell::commands::redraw_line_overlay_now(&line, cursor);
        }
    });
}

/// Once per shell step: takes up what programs wrote and what became of
/// launches, and draws it where it was asked for.
pub(crate) fn late_output(now_ms: u64, line: &[char], cursor: usize, covered: bool) {
    let mut out = LateOutput::new(line, cursor, covered);
    crate::runtime::tasks::hello_world_process::terminal_output(&mut out);
    crate::runtime::launch_report::tick(now_ms, &mut out);
    crate::runtime::run_job::tick(now_ms, &mut out);
    crate::runtime::panel_asks::step(now_ms);
    // The supervisor's rollbacks, outside the jobs' lock (it writes to the
    // supervisor's input when done).
    crate::shell::commands::pkg_store_requests();
    crate::shell::commands::pkg_live_step(now_ms);
    crate::runtime::dawn_build::tick(&mut out);
    crate::ui::codex_view::tick(now_ms);
    out.finish(now_ms);
}

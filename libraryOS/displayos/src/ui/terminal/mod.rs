#![allow(dead_code)]

mod ansi;
mod application;
pub(crate) use application::Application;
pub(crate) use session::dimensions;
mod assist;
mod assist_paint;
mod backing;
mod blink;
mod caret;
mod cell_bounds;
mod input;
mod keys;
mod layout;
mod lines;
mod marks;
mod prompt;
mod sample;
mod screen;
mod screen_surface;
mod selection;
mod session;
#[cfg(target_os = "none")]
pub(crate) mod tuning;
mod unicode;
mod vt;

pub use assist::{MenuView, assist_deadline, assist_step, set_busy, set_mend, set_menu, set_rest};
pub(crate) use blink::caret_phase;
pub use caret::{caret_blink_deadline, caret_blink_step};
pub use input::*;
pub use layout::*;
pub use selection::{
    anything_selected, pointer_on_grid, primary_grid_at, selection_autoscroll,
    selection_autoscroll_deadline, selection_clear, selection_copy, selection_drag,
    selection_hover, selection_press, selection_release, window_grid_at,
};
pub use session::{
    MAX_SESSIONS, active_session, close_session, open_session, parked_needing_repaint,
    session_of_window, session_windows, switch_session, with_session,
};
pub use unicode::*;

pub(crate) use backing::{
    cells_submitted, copy_cells, restore_cells_surface, retained_cells, stale_cells_target,
};

pub use lines::edit_reach as input_selection_reach;
pub use lines::{Note, NoteMark, Outcome, found_step, found_tally};
pub use prompt::{Prompt, PromptStyle};
pub use sample::{SAMPLE as ANSI_SAMPLE, SampleCheck};
pub use screen::Modes as ProgramModes;
pub use screen_surface::{
    draws_on_its_own, key_bytes, paste_bytes, program_alt_active, program_focus, program_modes,
    skipped_report,
};

/// The word around `index` of the edit line, as the range a selection of
/// it covers (`lines::chars_word`).
pub fn input_word_bounds(line: &[char], index: usize) -> (usize, usize) {
    lines::chars_word(line, index)
}

/// Whether the terminal kept the `ansi` command's sample: every character
/// of it, in its colors (`sample::check_sample`).
pub fn ansi_sample_check() -> SampleCheck {
    let kept_lines = layout::LINES.lock();
    let kept: alloc::vec::Vec<&[lines::Cell]> = kept_lines.kept().collect();
    sample::check_sample(&kept)
}

pub(crate) fn cells_active() -> bool {
    backing::GRID.lock().gpu_active
}

/// The columns and rows of the active terminal's grid as it was last
/// drawn: the size a program started in it is told.
pub fn surface_size() -> (usize, usize) {
    let (width, height) = backing::GRID.lock().size();
    (
        width / crate::drivers::framebuffer::GLYPH_W,
        height / crate::drivers::framebuffer::GLYPH_H,
    )
}

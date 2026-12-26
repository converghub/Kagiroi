//! What a terminal's prompt keeps beside the line being typed, each
//! terminal its own (`terminal_sessions` parks it with the line): the
//! search of its output (Ctrl+F), a paste of several lines waiting for the
//! choice, the lines being run one by one, and the pieces of a line
//! continued with Shift+Enter.

use alloc::vec::Vec;

#[derive(Default)]
pub(crate) struct TermTools {
    pub(crate) find: Option<crate::shell::find::FindState>,
    /// A paste of several lines, until Enter, Space or Esc says what to do.
    pub(crate) paste: Option<Vec<Vec<char>>>,
    pub(crate) run: crate::shell::paste::RunLines,
    /// What Shift+Enter continued, joined: the next Enter runs it with the
    /// line typed then.
    pub(crate) continued: Vec<char>,
}

impl TermTools {
    pub(crate) const fn new() -> Self {
        Self {
            find: None,
            paste: None,
            run: crate::shell::paste::RunLines::new(),
            continued: Vec::new(),
        }
    }

    /// Whether something here has the keyboard before the line: the search
    /// or the question about a paste.
    pub(crate) fn overlay(&self) -> bool {
        self.find.is_some() || self.paste.is_some()
    }
}

/// How the line run last stands, as the terminal's newest block says.
pub(crate) fn last_line() -> crate::shell::paste::LastLine {
    use crate::shell::paste::LastLine;
    match crate::ui::terminal::surface_last_block() {
        Some((crate::ui::terminal::Outcome::Running, _)) => LastLine::Running,
        Some((crate::ui::terminal::Outcome::Ended(status), _)) => LastLine::Ended(status),
        None => LastLine::Ended(None),
    }
}

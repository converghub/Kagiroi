//! Ctrl+F: searching the terminal's kept output from the bottom bar.
//!
//! What is typed goes to the bar, as with the history search (Ctrl+R),
//! Japanese included. Each change counts the matches ("3 / 17") and moves
//! the view to the one nearest where it stood; Enter and ↓ go to the next,
//! Shift+Enter and ↑ to the one before, Esc puts the view back where it was
//! and ends the search, Ctrl+F again ends it where it is. The matches are
//! drawn on the grid (`ui::terminal`), and lit on the scrollbar.

use crate::drivers::keyboard::{self, KeyEvent};
use crate::ui::runtime as ui_runtime;
use crate::ui::terminal::{found_step as step_match, found_tally as tally};

/// Characters a search can have.
pub(crate) const FIND_QUERY_CHARS: usize = 64;

pub(crate) enum FindStep {
    /// The search goes on; whether a key was taken.
    Pending(bool),
    /// The search ended.
    Done,
}

pub(crate) struct FindState {
    query: heapless::Vec<char, FIND_QUERY_CHARS>,
    composer: crate::ui::ime::Composer,
    /// How far back the view stood when the search began.
    back: usize,
    count: usize,
    now: Option<usize>,
    /// A key for the windows that came while the search had the keyboard.
    desktop_key: Option<KeyEvent>,
}

impl FindState {
    pub(crate) fn new() -> Self {
        Self {
            query: heapless::Vec::new(),
            composer: crate::ui::ime::Composer::new(),
            back: crate::ui::terminal::surface_history_lines().1,
            count: 0,
            now: None,
            desktop_key: None,
        }
    }

    pub(crate) fn take_desktop_key(&mut self) -> Option<KeyEvent> {
        self.desktop_key.take()
    }

    /// What the bottom bar says while the search has the keyboard.
    pub(crate) fn said(&self) -> crate::ui::shell::ShellInputV1 {
        let label = if !self.query.is_empty() && self.count == 0 {
            "出力にありません"
        } else {
            "出力を探す"
        };
        let mut said = crate::ui::shell_feed::composing(&self.composer)
            .with_line(label, &self.query, self.composer.preedit())
            .with_hint("Enter 次　Shift+Enter 前　Esc 戻る");
        if !self.query.is_empty() {
            said = said.with_tally(&tally(self.now, self.count));
        }
        said
    }

    /// The query changed: the matches are counted again, and the view goes
    /// to the one nearest where it stood when the search began.
    fn refresh(&mut self) {
        self.count = crate::ui::terminal::surface_find(&self.query, None);
        self.now = None;
        if self.count == 0 {
            crate::ui::terminal::surface_scroll_history_to(self.back);
            return;
        }
        if let Some(near) = crate::ui::terminal::surface_find_near(self.back) {
            self.go(near);
        }
    }

    fn go(&mut self, at: usize) {
        if crate::ui::terminal::surface_find_go(at) {
            self.now = Some(at);
        }
    }

    fn step_to(&mut self, forward: bool) {
        if let Some(at) = step_match(self.now, self.count, forward) {
            self.go(at);
        }
    }

    /// Takes the keys that came; `Done` once the search ended.
    pub(crate) fn step(&mut self) -> FindStep {
        let mut progressed = false;
        for _ in 0..16 {
            let mut event = ui_runtime::pop_input_key();
            if event.is_none()
                && let Some(ev) = keyboard::poll_event()
            {
                ui_runtime::record_input(ui_runtime::UiInput::Key(ev));
                event = ui_runtime::pop_input_key();
            }
            let Some(ev) = event else { break };
            progressed = true;
            if crate::ui::shell_palette::key(&ev) {
                continue;
            }
            if ev.is_desktop() {
                self.desktop_key = Some(ev);
                break;
            }
            let shift = crate::ui::runtime::key_with_shift();
            let before = self.query.len();
            let query = &mut self.query;
            let taken = crate::ui::text_target::feed(&mut self.composer, &ev, shift, |text| {
                for ch in text {
                    let _ = query.push(*ch);
                }
            });
            if self.query.len() != before {
                self.refresh();
            }
            if taken {
                continue;
            }
            match ev {
                KeyEvent::Esc | KeyEvent::CtrlC => {
                    crate::ui::terminal::surface_find_clear();
                    crate::ui::terminal::surface_scroll_history_to(self.back);
                    return FindStep::Done;
                }
                KeyEvent::CtrlF => {
                    crate::ui::terminal::surface_find_clear();
                    return FindStep::Done;
                }
                KeyEvent::Enter => self.step_to(!shift),
                KeyEvent::Down => self.step_to(true),
                KeyEvent::Up => self.step_to(false),
                KeyEvent::Backspace => {
                    if self.query.pop().is_some() {
                        self.refresh();
                    }
                }
                KeyEvent::Char(ch) if !ch.is_control() => {
                    if self.query.push(ch).is_ok() {
                        self.refresh();
                    }
                }
                _ => {}
            }
        }
        crate::drivers::mouse::flush_coalesced();
        FindStep::Pending(progressed)
    }
}

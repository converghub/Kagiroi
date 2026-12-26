//! The browser supplies edited text and a caret. DisplayOS keeps and reflows
//! the logical lines, using the same cell roles and graphemes as the guest.
use super::{DESKTOP, MAX_TRANSCRIPT, START_PROMPT, lines, shell, unicode};
use lines::{Cell, Lines, Role, Tone, Visit};
use std::collections::VecDeque;

const HISTORY_LIMIT: usize = 512;

struct Recall {
    index: usize,
    draft: String,
    caret: usize,
}

pub(super) struct Editor {
    pub transcript: String,
    pub draft: String,
    pub back: u16,
    pub(super) prepared: Option<(String, super::Request)>,
    pub(super) ticket: u32,
    // Like the grid, the history is local to this open terminal.
    history: VecDeque<String>,
    recall: Option<Recall>,
    caret: usize,
    lines: Lines,
}

impl Default for Editor {
    fn default() -> Self {
        let mut editor = Self {
            transcript: String::new(),
            draft: String::new(),
            back: 0,
            prepared: None,
            ticket: 0,
            history: VecDeque::new(),
            recall: None,
            caret: 0,
            lines: Lines::new(),
        };
        editor.refresh_edit();
        editor
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Glyph {
    pub ch: char,
    pub width: usize,
    pub ink: [u8; 3],
    pub caret: bool,
}

impl Editor {
    pub fn accept(&mut self, line: &str, external: bool) -> bool {
        if self.ticket != 0
            || !self.prepared.as_ref().is_some_and(|(prepared, request)| {
                prepared == line && external == !matches!(request, super::Request::Local)
            })
        {
            return false;
        }
        self.prepared = None;
        true
    }

    pub fn clear_screen(&mut self) {
        let history = std::mem::take(&mut self.history);
        *self = Self::default();
        self.history = history;
    }

    pub fn committed(&mut self, command: &str, output: &str) {
        self.recall = None;
        if !command.trim().is_empty() && !command.chars().any(char::is_control) {
            self.history.retain(|entry| entry != command);
            if self.history.len() == HISTORY_LIMIT {
                self.history.pop_front();
            }
            self.history.push_back(command.to_owned());
        }
        self.draft.clear();
        self.caret = 0;
        self.back = 0;
        self.append(&format!("{START_PROMPT}{command}\n{output}"));
    }

    /// Append only the answer, leaving any in-progress edit and its cursor
    /// exactly where the user left them, even in a background terminal.
    pub fn append_result(&mut self, output: &str) {
        if output.is_empty() || output.ends_with('\n') {
            self.append(output);
        } else {
            self.append(&format!("{output}\n"));
        }
    }

    fn append(&mut self, text: &str) {
        self.transcript.push_str(text);
        if self.transcript.len() > MAX_TRANSCRIPT {
            // Drop whole lines, except for a single oversized line, whose
            // newest suffix still fits the bounded accessibility transcript.
            let min = self.transcript.len() - MAX_TRANSCRIPT;
            let end = self.transcript.as_bytes()[min - 1..]
                .iter()
                .position(|byte| *byte == b'\n')
                .map(|offset| min + offset)
                .filter(|end| *end < self.transcript.len())
                .unwrap_or_else(|| self.transcript.ceil_char_boundary(min));
            self.transcript.drain(..end);
        }
        self.lines.set_edit([], 0);
        for line in text.split_inclusive('\n') {
            let chars: Vec<_> = line.trim_end_matches('\n').chars().collect();
            for (_, _, ch, width) in unicode::clusters(&chars, false).filter(|(_, _, _, w)| *w > 0)
            {
                self.lines.put(Cell::new(ch, width > 1, Role::Ink));
            }
            if line.ends_with('\n') {
                self.lines.newline();
            }
        }
        self.refresh_edit();
    }

    pub fn recall(&mut self, direction: i32) -> bool {
        let len = self.history.len();
        let index = self.recall.as_ref().map_or(len, |r| r.index);
        let next = match direction {
            1 if index > 0 => index - 1,
            -1 if index < len => index + 1,
            _ => return false,
        };
        if next == len {
            let Some(saved) = self.recall.take() else {
                return false;
            };
            self.draft = saved.draft;
            self.caret = saved.caret;
        } else {
            self.recall
                .get_or_insert_with(|| Recall {
                    index: next,
                    draft: std::mem::take(&mut self.draft),
                    caret: self.caret,
                })
                .index = next;
            self.draft.clone_from(&self.history[next]);
            self.caret = self.draft.chars().count();
        }
        self.back = 0;
        self.refresh_edit();
        true
    }

    /// The caret's place in the draft, in characters.
    pub fn caret_at(&self) -> usize {
        self.caret
    }

    pub fn set_draft(&mut self, text: &str, caret: usize) {
        if self.draft != text {
            self.recall = None;
        }
        if self.draft != text || self.caret != caret || self.lines.edit().is_none() {
            self.draft = text.into();
            self.caret = caret;
            self.back = 0;
            self.refresh_edit();
        }
    }

    fn refresh_edit(&mut self) {
        let chars: Vec<_> = self.draft.chars().collect();
        let mut cells: Vec<_> = START_PROMPT
            .chars()
            .map(|c| Cell::new(c, false, Role::Prompt(Tone::Plain)))
            .collect();
        let mut caret = cells.len();
        for (at, _, ch, width) in unicode::clusters(&chars, false).filter(|(_, _, _, w)| *w > 0) {
            caret += usize::from(at < self.caret);
            cells.push(Cell::new(ch, width > 1, Role::Ink));
        }
        self.lines.set_edit(cells, caret);
    }

    pub fn scroll_range(&self, rect: shell::ShellRect) -> shell::ShellTermLinesV1 {
        let kept = self
            .lines
            .shape(rect.w as usize / 8)
            .rows
            .saturating_sub(rect.h as usize / 16) as u16;
        shell::ShellTermLinesV1::new(kept, self.back.min(kept))
    }

    pub fn visit(
        &self,
        rect: shell::ShellRect,
        colors: shell::ShellTerminalColorsV1,
        mut paint: impl FnMut(i32, i32, Glyph) -> bool,
    ) -> bool {
        let cols = rect.w as usize / 8;
        let rows = rect.h as usize / 16;
        let shape = self.lines.shape(cols);
        let start = shape
            .rows
            .saturating_sub(rows)
            .saturating_sub(usize::from(self.back));
        let mut row = start;
        let mut ok = true;
        let mut shown = false;
        self.lines
            .visit(cols, start, start + rows, |visit| match visit {
                Visit::Row(y) => row = y,
                Visit::Cell(x, cell) if ok => {
                    let caret = shape.caret == Some((row, x));
                    shown |= caret;
                    let ink = if matches!(cell.role, Role::Prompt(_)) {
                        colors.prompt
                    } else {
                        colors.ink
                    };
                    ok = paint(
                        rect.x + x as i32 * 8,
                        rect.y + (row - start) as i32 * 16,
                        Glyph {
                            ch: cell.ch,
                            width: cell.width() * 8,
                            ink,
                            caret,
                        },
                    );
                }
                Visit::Cell(..) => {}
                // The browser preview enters no commands: no blocks.
                Visit::Head(_)
                | Visit::Fold(_)
                | Visit::Tint(_)
                | Visit::Gutter(_)
                | Visit::Note(_)
                | Visit::Changed(_)
                | Visit::Dot(_) => {}
            });
        if !shown
            && let Some((y, x)) = shape.caret
            && (start..start + rows).contains(&y)
        {
            ok &= paint(
                rect.x + x as i32 * 8,
                rect.y + (y - start) as i32 * 16,
                Glyph {
                    ch: ' ',
                    width: 8,
                    ink: colors.ink,
                    caret: true,
                },
            );
        }
        ok
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn desktop_scroll(delta: i32) {
    // The wheel turns the terminal that has the keyboard, in its own grid.
    if let Some(rect) = super::desktop_layout(&shell::shell_config())
        .and_then(|layout| super::browser_shell::active_grid(&layout))
    {
        DESKTOP.with_borrow_mut(|d| {
            let range = d.editor.scroll_range(rect);
            d.editor.back = i32::from(range.back)
                .saturating_add(delta)
                .clamp(0, i32::from(range.kept)) as u16;
        });
    }
}

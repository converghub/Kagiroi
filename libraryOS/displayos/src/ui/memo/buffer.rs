//! The text of one document as it is edited: characters, caret, selection
//! and the steps that can be taken back. Pure.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

/// Steps that can be taken back.
const MAX_STEPS: usize = 400;
/// Characters all kept steps may hold together.
const MAX_STEP_CHARS: usize = 256 * 1024;

/// One change: at `at`, `removed` was replaced by `inserted`.
#[derive(Clone, Debug)]
struct Step {
    at: usize,
    removed: Vec<char>,
    inserted: Vec<char>,
    caret: usize,
    anchor: Option<usize>,
    /// What was typed next may still become part of this step.
    open: bool,
}

impl Step {
    fn chars(&self) -> usize {
        self.removed.len() + self.inserted.len()
    }
}

/// What kind of character stands somewhere: a word move goes over the
/// characters of one kind.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Class {
    Blank,
    Break,
    Latin,
    Hiragana,
    Katakana,
    Kanji,
    Other,
}

fn class(ch: char) -> Class {
    match ch {
        '\n' => Class::Break,
        ' ' | '\t' | '\u{3000}' => Class::Blank,
        '\u{3041}'..='\u{309f}' => Class::Hiragana,
        '\u{30a0}'..='\u{30ff}' | '\u{ff66}'..='\u{ff9f}' => Class::Katakana,
        '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '々' => Class::Kanji,
        ch if ch.is_alphanumeric() || ch == '_' => Class::Latin,
        _ => Class::Other,
    }
}

#[derive(Clone)]
pub struct Buffer {
    text: Vec<char>,
    caret: usize,
    /// The other end of the selection.
    anchor: Option<usize>,
    /// How many bytes the text takes on the disk, and how many it may.
    bytes: usize,
    max_bytes: usize,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// Goes up with every change, so that what is shown, kept and saved can
    /// be told apart.
    revision: u64,
}

impl Buffer {
    pub fn new(text: &str, max_bytes: usize) -> Self {
        // Line ends are one character here; anything that cannot be typed
        // and would only draw a box is left as it is.
        let text: Vec<char> = text.chars().filter(|ch| *ch != '\r').collect();
        Self {
            bytes: text.iter().map(|ch| ch.len_utf8()).sum(),
            text,
            caret: 0,
            anchor: None,
            max_bytes,
            undo: VecDeque::new(),
            redo: Vec::new(),
            revision: 1,
        }
    }

    pub fn chars(&self) -> &[char] {
        &self.text
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// How many steps can be taken back, and how many done again.
    #[cfg(feature = "live-sentence-trial")]
    pub fn steps(&self) -> (usize, usize) {
        (self.undo.len(), self.redo.len())
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The selected part, when it is not empty.
    pub fn selection(&self) -> Option<(usize, usize)> {
        let anchor = self.anchor?;
        (anchor != self.caret).then(|| (anchor.min(self.caret), anchor.max(self.caret)))
    }

    pub fn selected(&self) -> Option<String> {
        self.selection()
            .map(|(from, to)| self.text[from..to].iter().collect())
    }

    /// Puts the caret at `at`. With `extend`, the selection goes on from
    /// where it began; otherwise it ends.
    pub fn place(&mut self, at: usize, extend: bool) {
        self.close_step();
        if extend {
            self.anchor.get_or_insert(self.caret);
        } else {
            self.anchor = None;
        }
        self.caret = at.min(self.text.len());
    }

    pub fn select(&mut self, from: usize, to: usize) {
        self.close_step();
        self.anchor = Some(from.min(self.text.len()));
        self.caret = to.min(self.text.len());
    }

    pub fn select_all(&mut self) {
        self.select(0, self.text.len());
    }

    /// What follows is a step of its own for undo.
    pub fn close_step(&mut self) {
        if let Some(step) = self.undo.back_mut() {
            step.open = false;
        }
    }

    /// One character to the left or right, or to the edge of the selection
    /// when it ends with this move.
    pub fn left(&mut self, extend: bool) {
        match (self.selection(), extend) {
            (Some((from, _)), false) => self.place(from, false),
            _ => self.place(self.caret.saturating_sub(1), extend),
        }
    }

    pub fn right(&mut self, extend: bool) {
        match (self.selection(), extend) {
            (Some((_, to)), false) => self.place(to, false),
            _ => self.place(self.caret + 1, extend),
        }
    }

    pub fn word_left(&self, from: usize) -> usize {
        let mut at = from.min(self.text.len());
        while at > 0 && class(self.text[at - 1]) == Class::Blank {
            at -= 1;
        }
        if at > 0 {
            let kind = class(self.text[at - 1]);
            at -= 1;
            while at > 0 && kind != Class::Break && class(self.text[at - 1]) == kind {
                at -= 1;
            }
        }
        at
    }

    pub fn word_right(&self, from: usize) -> usize {
        let mut at = from.min(self.text.len());
        if at < self.text.len() {
            let kind = class(self.text[at]);
            at += 1;
            while at < self.text.len() && kind != Class::Break && class(self.text[at]) == kind {
                at += 1;
            }
        }
        while at < self.text.len() && class(self.text[at]) == Class::Blank {
            at += 1;
        }
        at
    }

    /// The word around `at`, for a double click.
    pub fn word_at(&self, at: usize) -> (usize, usize) {
        let at = at.min(self.text.len());
        let Some(kind) = self
            .text
            .get(at)
            .or_else(|| at.checked_sub(1).and_then(|at| self.text.get(at)))
            .map(|ch| class(*ch))
        else {
            return (at, at);
        };
        let mut from = at;
        while from > 0 && class(self.text[from - 1]) == kind && kind != Class::Break {
            from -= 1;
        }
        let mut to = at;
        while to < self.text.len() && class(self.text[to]) == kind && kind != Class::Break {
            to += 1;
        }
        (from, to)
    }

    /// The line around `at` (up to its line break), for a triple click.
    pub fn line_at(&self, at: usize) -> (usize, usize) {
        let at = at.min(self.text.len());
        let from = self.text[..at]
            .iter()
            .rposition(|ch| *ch == '\n')
            .map_or(0, |at| at + 1);
        let to = self.text[at..]
            .iter()
            .position(|ch| *ch == '\n')
            .map_or(self.text.len(), |n| at + n);
        (from, to)
    }

    /// Position of the checkbox value in this line, in Unicode scalars.
    fn checkbox(line: &[char]) -> Option<usize> {
        let start = line.iter().position(|ch| !matches!(ch, ' ' | '\t'))?;
        match &line[start..] {
            ['-', ' ', '[', ' ' | 'x' | 'X', ']', ..] => Some(start + 3),
            _ => None,
        }
    }

    fn task_mark(&self) -> Option<usize> {
        if self.selection().is_some() {
            return None;
        }
        let (from, to) = self.line_at(self.caret);
        Self::checkbox(&self.text[from..to]).map(|position| from + position)
    }

    pub fn task_done(&self) -> Option<bool> {
        self.task_mark().map(|at| self.text[at] != ' ')
    }

    /// Find the next unchecked task, wrapping once. No saved row positions,
    /// byte offsets or search by label: two identical rows are independent.
    pub fn next_task(&self) -> Option<usize> {
        let mut first = None;
        let mut from = 0;
        for line in self.text.split(|ch| *ch == '\n') {
            if let Some(at) = Self::checkbox(line)
                && line[at] == ' '
            {
                let mark = from + at;
                if mark > self.caret {
                    return Some(mark);
                }
                first.get_or_insert(mark);
            }
            from += line.len() + 1;
        }
        first
    }

    /// One change, even at the document's size limit. Undo restores the
    /// original uppercase/lowercase spelling and the previous caret.
    pub fn toggle_task(&mut self) -> bool {
        let Some(mark) = self.task_mark() else {
            return false;
        };
        let value = if self.text[mark] == ' ' { 'x' } else { ' ' };
        let caret = self.caret;
        if !self.replace(mark, mark + 1, alloc::vec![value], false) {
            return false;
        }
        self.place(caret, false);
        true
    }

    /// Where the caret is for a person: line and column, both from one.
    pub fn line_column(&self) -> (usize, usize) {
        let before = &self.text[..self.caret];
        let line = before.iter().filter(|ch| **ch == '\n').count() + 1;
        (line, self.caret - self.line_at(self.caret).0 + 1)
    }

    /// Puts `new` where the selection is, or at the caret. False, with
    /// nothing changed, when the text would not fit on the disk.
    pub fn insert(&mut self, new: &str) -> bool {
        let (from, to) = self.selection().unwrap_or((self.caret, self.caret));
        let new: Vec<char> = new.chars().filter(|ch| *ch != '\r').collect();
        let joins = new.len() == 1 && from == to && new[0] != '\n';
        self.replace(from, to, new, joins)
    }

    /// Removes the selection, or the character before the caret.
    pub fn backspace(&mut self) {
        let (from, to) = self
            .selection()
            .unwrap_or((self.caret.saturating_sub(1), self.caret));
        self.remove(from, to);
    }

    /// Removes the selection, or the character after the caret.
    pub fn delete(&mut self) {
        let (from, to) = self
            .selection()
            .unwrap_or((self.caret, (self.caret + 1).min(self.text.len())));
        self.remove(from, to);
    }

    pub fn remove(&mut self, from: usize, to: usize) {
        if from < to {
            self.replace(from, to, Vec::new(), false);
        }
    }

    fn replace(&mut self, from: usize, to: usize, new: Vec<char>, joins: bool) -> bool {
        if from == to && new.is_empty() {
            return true;
        }
        let size = |chars: &[char]| chars.iter().map(|ch| ch.len_utf8()).sum::<usize>();
        let bytes = self.bytes - size(&self.text[from..to]) + size(&new);
        if bytes > self.max_bytes && bytes > self.bytes {
            return false;
        }
        let (caret, anchor) = (self.caret, self.anchor);
        let removed: Vec<char> = self.text.splice(from..to, new.iter().copied()).collect();
        self.bytes = bytes;
        self.caret = from + new.len();
        self.anchor = None;
        self.revision += 1;
        self.redo.clear();
        // Letters typed one after another are taken back together, up to
        // and with the blank that ends a word.
        if joins
            && let Some(step) = self.undo.back_mut()
            && step.open
            && step.at + step.inserted.len() == from
        {
            step.open = class(new[0]) != Class::Blank;
            step.inserted.extend(new);
            return true;
        }
        self.close_step();
        let open = joins && class(new[0]) != Class::Blank;
        self.undo.push_back(Step {
            at: from,
            removed,
            inserted: new,
            caret,
            anchor,
            open,
        });
        let mut held: usize = self.undo.iter().map(Step::chars).sum();
        while self.undo.len() > MAX_STEPS || (held > MAX_STEP_CHARS && self.undo.len() > 1) {
            held -= self.undo.pop_front().map_or(0, |step| step.chars());
        }
        true
    }

    fn swap(&mut self, step: &Step, back: bool) {
        let (out, put) = if back {
            (&step.inserted, &step.removed)
        } else {
            (&step.removed, &step.inserted)
        };
        let size = |chars: &[char]| chars.iter().map(|ch| ch.len_utf8()).sum::<usize>();
        self.text
            .splice(step.at..step.at + out.len(), put.iter().copied());
        self.bytes = self.bytes - size(out) + size(put);
        self.revision += 1;
    }

    /// Takes the last step back. False when there is none.
    pub fn undo(&mut self) -> bool {
        let Some(mut step) = self.undo.pop_back() else {
            return false;
        };
        self.swap(&step, true);
        (self.caret, self.anchor) = (step.caret, step.anchor);
        step.open = false;
        self.redo.push(step);
        true
    }

    /// Does the step last taken back again.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        self.swap(&step, false);
        self.caret = step.at + step.inserted.len();
        self.anchor = None;
        self.undo.push_back(step);
        true
    }

    /// Where `query` stands in the text, case aside for ASCII letters.
    pub fn find(&self, query: &[char]) -> Vec<usize> {
        let mut found = Vec::new();
        if query.is_empty() || query.len() > self.text.len() {
            return found;
        }
        let same = |a: &char, b: &char| a == b || a.eq_ignore_ascii_case(b);
        let mut at = 0;
        while at + query.len() <= self.text.len() {
            if self.text[at..at + query.len()]
                .iter()
                .zip(query)
                .all(|(a, b)| same(a, b))
            {
                found.push(at);
                at += query.len();
            } else {
                at += 1;
            }
        }
        found
    }
}

/// Text with one caret at its end: a name, or what is looked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Field {
    text: Vec<char>,
}

impl Field {
    pub fn with(text: &str) -> Self {
        Self {
            text: text.chars().collect(),
        }
    }

    pub fn chars(&self) -> &[char] {
        &self.text
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    pub fn push(&mut self, ch: char, max_bytes: usize) {
        let bytes: usize = self.text.iter().map(|ch| ch.len_utf8()).sum();
        if !ch.is_control() && bytes + ch.len_utf8() <= max_bytes {
            self.text.push(ch);
        }
    }

    pub fn pop(&mut self) {
        self.text.pop();
    }

    pub fn clear(&mut self) {
        self.text.clear();
    }
}

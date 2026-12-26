//! The edit line's text and what editing keeps beside it: the steps that
//! undo and redo go through, and the text the kill keys took (Ctrl+K,
//! Ctrl+U, Ctrl+W, Alt+D), which Ctrl+Y puts back. Pure code: the shell
//! loop holds one `LineEdits` per terminal.

use crate::util::sync::Mutex;
use alloc::collections::VecDeque;
use alloc::vec::Vec;

pub(crate) struct LineState {
    pub line_buf: Vec<char>,
    pub line_len: usize,
    pub cursor: usize,
}

impl Default for LineState {
    fn default() -> Self {
        Self::new()
    }
}

impl LineState {
    pub(crate) const fn new() -> Self {
        Self {
            line_buf: Vec::new(),
            line_len: 0,
            cursor: 0,
        }
    }
}

pub(crate) static LINE_STATE: Mutex<LineState> = Mutex::new(LineState::new());

const LINE_BUF_INIT_CAP: usize = 256;

pub(crate) fn ensure_line_storage(line_buf: &mut Vec<char>) {
    if line_buf.len() < LINE_BUF_INIT_CAP {
        line_buf.resize(LINE_BUF_INIT_CAP, '\0');
    }
}

pub(crate) fn ensure_line_capacity(line_buf: &mut Vec<char>, need: usize) -> bool {
    if need <= line_buf.len() {
        return true;
    }
    let mut new_len = line_buf.len().max(LINE_BUF_INIT_CAP);
    while new_len < need {
        let doubled = new_len.saturating_mul(2);
        new_len = if doubled > new_len { doubled } else { need };
    }
    let add = new_len.saturating_sub(line_buf.len());
    if line_buf.try_reserve(add).is_err() {
        crate::serial_println!(
            "[SHELL][WARN] line_buf reserve failed need={} cur={}",
            need,
            line_buf.len()
        );
        return false;
    }
    line_buf.resize(new_len, '\0');
    true
}

/// Puts `text` into the line at the caret, which ends up behind it. False,
/// with nothing changed, when the line cannot grow that far.
pub(crate) fn insert_text(
    line_buf: &mut Vec<char>,
    line_len: &mut usize,
    cursor: &mut usize,
    text: &[char],
) -> bool {
    let at = (*cursor).min(*line_len);
    if !ensure_line_capacity(line_buf, line_len.saturating_add(text.len())) {
        return false;
    }
    line_buf.copy_within(at..*line_len, at + text.len());
    line_buf[at..at + text.len()].copy_from_slice(text);
    *line_len += text.len();
    *cursor = at + text.len();
    true
}

/// Takes `from..to` out of the line and leaves the caret there.
pub(crate) fn remove_text(
    line_buf: &mut [char],
    line_len: &mut usize,
    cursor: &mut usize,
    from: usize,
    to: usize,
) {
    let to = to.min(*line_len);
    let from = from.min(to);
    line_buf.copy_within(to..*line_len, from);
    *line_len -= to - from;
    *cursor = from;
}

// ---- words ----------------------------------------------------------------------

/// A character of a word: what Ctrl+W, Alt+B, Alt+F and Alt+D go by.
#[inline]
fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '-'
}

/// The start of the word before the caret (Ctrl+←, Alt+B, Ctrl+W).
pub(crate) fn word_left_index(buf: &[char], len: usize, cur: usize) -> usize {
    let mut i = cur.min(len);
    while i > 0 && !is_word_char(buf[i - 1]) {
        i -= 1;
    }
    while i > 0 && is_word_char(buf[i - 1]) {
        i -= 1;
    }
    i
}

/// The start of the word after the caret's (Ctrl+→).
pub(crate) fn word_right_index(buf: &[char], len: usize, cur: usize) -> usize {
    let mut i = cur.min(len);
    while i < len && is_word_char(buf[i]) {
        i += 1;
    }
    while i < len && !is_word_char(buf[i]) {
        i += 1;
    }
    i
}

/// The end of the word the caret is in, or of the next one (Alt+F, Alt+D),
/// as bash has it.
pub(crate) fn word_end_index(buf: &[char], len: usize, cur: usize) -> usize {
    let mut i = cur.min(len);
    while i < len && !is_word_char(buf[i]) {
        i += 1;
    }
    while i < len && is_word_char(buf[i]) {
        i += 1;
    }
    i
}

// ---- undo, redo and the killed text ---------------------------------------------

/// How many steps undo goes back at most.
pub(crate) const UNDO_STEPS: usize = 64;

/// What an edit was, for the steps undo keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditKind {
    /// A typed character: characters typed one after the other are one
    /// step.
    Typing,
    /// Anything else that changes the line: a step of its own.
    Other,
}

/// Where a kill took its text from, seen from the caret.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KillSide {
    /// Before the caret (Ctrl+U, Ctrl+W): a kill right after another goes
    /// in front of what that one took.
    Before,
    /// After it (Ctrl+K, Alt+D): behind what was taken.
    After,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Snapshot {
    line: Vec<char>,
    cursor: usize,
}

/// The line as it was before each of the last edits, the lines undo left,
/// and the text the kill keys took.
#[derive(Debug, Default, Hash)]
pub(crate) struct LineEdits {
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last step was typing and nothing came between: the next typed
    /// character belongs to it.
    typing: bool,
    killed: Vec<char>,
    /// The last key was a kill: the next kill joins its text.
    killing: bool,
}

impl LineEdits {
    pub(crate) const fn new() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            typing: false,
            killed: Vec::new(),
            killing: false,
        }
    }

    /// Before an edit: `line` as it is now, for undo. Characters typed one
    /// after the other are one step; any edit forgets what undo left.
    pub(crate) fn record(&mut self, line: &[char], cursor: usize, kind: EditKind) {
        self.redo.clear();
        let joins = kind == EditKind::Typing && self.typing;
        self.typing = kind == EditKind::Typing;
        if joins {
            return;
        }
        if self.undo.len() == UNDO_STEPS {
            self.undo.pop_front();
        }
        self.undo.push_back(Snapshot {
            line: line.to_vec(),
            cursor: cursor.min(line.len()),
        });
    }

    /// A key that is neither typing nor a kill came: the next character
    /// starts a step of its own, and the next kill takes text of its own.
    pub(crate) fn interrupt(&mut self, typed: bool, killed: bool) {
        if !typed {
            self.typing = false;
        }
        if !killed {
            self.killing = false;
        }
    }

    /// The line before the last step, given `line` as it is now, which redo
    /// brings back. `None` when there is nothing to undo.
    pub(crate) fn undo(&mut self, line: &[char], cursor: usize) -> Option<(Vec<char>, usize)> {
        let before = self.undo.pop_back()?;
        self.redo.push(Snapshot {
            line: line.to_vec(),
            cursor,
        });
        self.typing = false;
        Some((before.line, before.cursor))
    }

    /// The line the last undo left, given `line` as it is now.
    pub(crate) fn redo(&mut self, line: &[char], cursor: usize) -> Option<(Vec<char>, usize)> {
        let after = self.redo.pop()?;
        if self.undo.len() == UNDO_STEPS {
            self.undo.pop_front();
        }
        self.undo.push_back(Snapshot {
            line: line.to_vec(),
            cursor,
        });
        self.typing = false;
        Some((after.line, after.cursor))
    }

    /// Keeps `text`, which a kill key took from the `side` of the caret, for
    /// Ctrl+Y. A kill right after another joins it, as in bash. `keep` is
    /// false on a line that stays out of the history: nothing of it is kept,
    /// and what an earlier kill took is forgotten.
    pub(crate) fn kill(&mut self, text: &[char], side: KillSide, keep: bool) {
        let joins = core::mem::replace(&mut self.killing, true);
        if !keep {
            self.killed.clear();
            return;
        }
        if text.is_empty() {
            return;
        }
        match (joins, side) {
            (true, KillSide::Before) => {
                self.killed.splice(0..0, text.iter().copied());
            }
            (true, KillSide::After) => self.killed.extend_from_slice(text),
            (false, _) => {
                self.killed.clear();
                self.killed.extend_from_slice(text);
            }
        }
    }

    /// What Ctrl+Y puts in.
    pub(crate) fn killed(&self) -> &[char] {
        &self.killed
    }

    /// The line was entered (or given up for another): its steps go. The
    /// killed text stays for the next line, unless `keep` is false.
    pub(crate) fn forget_line(&mut self, keep: bool) {
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
        self.killing = false;
        if !keep {
            self.killed.clear();
        }
    }

    /// How many steps undo can go back.
    pub(crate) fn undo_steps(&self) -> usize {
        self.undo.len()
    }
}

/// A one-step comparison within the same paired DisplayOS library. Keep
/// the editor private, including its digest. Never serialize or log it.
#[cfg(any(test, all(feature = "resident-images", target_arch = "aarch64")))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ResidentInput([u8; 32]);

#[cfg(any(test, all(feature = "resident-images", target_arch = "aarch64")))]
impl ResidentInput {
    pub(crate) fn capture(
        line: &[char],
        cursor: usize,
        selection_anchor: Option<usize>,
        edits: &LineEdits,
        composer: &crate::ui::ime::Composer,
    ) -> Option<Self> {
        use core::hash::{Hash, Hasher};
        use sha2::{Digest, Sha256};

        if cursor > line.len() || selection_anchor.is_some_and(|at| at > line.len()) {
            return None;
        }
        // Stream the owned state without copying potentially large undo
        // buffers. Derived Hash follows new fields in the editor and IME,
        // and compares vector contents independently of allocation address.
        struct Sink(Sha256);
        impl Hasher for Sink {
            fn write(&mut self, bytes: &[u8]) {
                self.0.update(bytes);
            }
            fn finish(&self) -> u64 {
                let digest = self.0.clone().finalize();
                u64::from_le_bytes(digest[..8].try_into().unwrap())
            }
        }
        let mut sink = Sink(Sha256::new());
        (line, cursor, selection_anchor, edits, composer).hash(&mut sink);
        // Hasher::finish is only 64 bits. Compare the complete digest here.
        Some(Self(sink.0.finalize().into()))
    }
}

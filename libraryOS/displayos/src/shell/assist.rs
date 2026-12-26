//! What the shell offers while a line is typed: the list of words Tab
//! opens, the faint rest of a line from the history, the near name of a
//! command that does not exist and the line that Tab fixes with it, and
//! the few words the bottom bar says of them. Pure, so host tests include
//! it by path; `assist_live` holds the state and draws it.

use alloc::string::String;
use alloc::vec::Vec;

use super::completion::{Choice, Offer};

/// Rows the list shows at once; it scrolls past them.
pub(crate) const MENU_ROWS: usize = 6;

fn blank(ch: char) -> bool {
    matches!(ch, ' ' | '\t')
}

fn starts(word: &str, typed: &[char]) -> bool {
    let mut rest = word.chars();
    typed.iter().all(|ch| rest.next() == Some(*ch))
}

/// The list of words Tab opened for the word that starts at `from`. It
/// follows what is typed into that word, and closes when the word ends or
/// no word starts like it any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Menu {
    from: usize,
    all: Vec<Choice>,
    /// The words of `all` that start like what is typed, in order.
    shown: Vec<usize>,
    last_prefix: Option<Vec<char>>,
    widest: usize,
    view_changed: bool,
    /// The chosen one among `shown`.
    chosen: usize,
    /// The first of `shown` in view.
    top: usize,
}

impl Menu {
    /// The list of `offer`, its first word chosen; `None` for fewer than
    /// two words, which Tab completes in place.
    pub(crate) fn open(offer: Offer) -> Option<Self> {
        (offer.choices.len() >= 2).then(|| Self {
            from: offer.from,
            shown: (0..offer.choices.len()).collect(),
            widest: offer
                .choices
                .iter()
                .map(|c| c.word.chars().count())
                .max()
                .unwrap_or(0),
            all: offer.choices,
            last_prefix: None,
            view_changed: true,
            chosen: 0,
            top: 0,
        })
    }

    /// Where the word it completes starts in the line.
    pub(crate) fn from(&self) -> usize {
        self.from
    }

    /// Follows the line after an edit: the words that start like the word
    /// typed now, the chosen one kept when it still does. False when the
    /// list is to close: the caret left the word, a blank ended it, the
    /// first word was erased, or no word starts like it.
    pub(crate) fn follow(&mut self, line: &[char], caret: usize) -> bool {
        if caret < self.from || caret > line.len() {
            return false;
        }
        let typed = &line[self.from..caret];
        if typed.iter().copied().any(blank) || line.get(caret).is_some_and(|ch| !blank(*ch)) {
            return false;
        }
        // A first word typed away leaves no command to offer.
        if typed.is_empty() {
            let piece = super::chain::piece_start(&line[..self.from]);
            if line[piece..self.from].iter().copied().all(blank) {
                return false;
            }
        }
        if self.last_prefix.as_deref() == Some(typed) {
            return !self.shown.is_empty();
        }
        let prefix = self.last_prefix.get_or_insert_with(Vec::new);
        prefix.clear();
        prefix.extend_from_slice(typed);
        self.view_changed = true;
        let was = self.shown.get(self.chosen).copied();
        self.shown.clear();
        self.shown
            .extend((0..self.all.len()).filter(|&at| starts(&self.all[at].word, typed)));
        if self.shown.is_empty() {
            return false;
        }
        self.chosen = was
            .and_then(|was| self.shown.iter().position(|&at| at == was))
            .unwrap_or(0);
        self.top = self.top.min(self.shown.len().saturating_sub(MENU_ROWS));
        self.keep_in_view();
        true
    }

    /// Chooses the next word, or the one before (`back`), around the ends.
    pub(crate) fn step(&mut self, back: bool) {
        let n = self.shown.len();
        if n == 0 {
            return;
        }
        self.view_changed |= n > 1;
        self.chosen = if back {
            (self.chosen + n - 1) % n
        } else {
            (self.chosen + 1) % n
        };
        self.keep_in_view();
    }

    fn keep_in_view(&mut self) {
        if self.chosen < self.top {
            self.top = self.chosen;
        } else if self.chosen >= self.top + MENU_ROWS {
            self.top = self.chosen + 1 - MENU_ROWS;
        }
    }

    /// The chosen word.
    pub(crate) fn chosen(&self) -> &Choice {
        &self.all[self.shown[self.chosen]]
    }

    /// The chosen word's place among the rows in view.
    pub(crate) fn chosen_row(&self) -> usize {
        self.chosen - self.top
    }

    /// The first row in view among all the words shown, and how many are
    /// shown.
    pub(crate) fn window(&self) -> (usize, usize) {
        (self.top, self.shown.len())
    }

    /// The rows in view, top to bottom.
    pub(crate) fn rows(&self) -> impl Iterator<Item = &Choice> {
        self.shown
            .iter()
            .skip(self.top)
            .take(MENU_ROWS)
            .map(|&at| &self.all[at])
    }

    /// The widest word of the list, in characters.
    pub(crate) fn word_chars(&self) -> usize {
        self.widest
    }

    pub(crate) fn take_view_changed(&mut self) -> bool {
        core::mem::take(&mut self.view_changed)
    }

    /// The line with the chosen word in place of the word typed, and the
    /// caret behind it: a blank follows when the word ends the line.
    pub(crate) fn accept(&self, line: &[char], caret: usize) -> (Vec<char>, usize) {
        let caret = caret.min(line.len());
        let from = self.from.min(caret);
        let mut out: Vec<char> = line[..from].to_vec();
        out.extend(self.chosen().word.chars());
        if caret == line.len() {
            out.push(' ');
        }
        let at = out.len();
        out.extend_from_slice(&line[caret..]);
        (out, at)
    }

    /// What the chosen word adds to the word typed: the faint rest shown
    /// behind the caret while the list is open.
    pub(crate) fn rest(&self, line: &[char], caret: usize) -> Vec<char> {
        let typed = caret.saturating_sub(self.from).min(line.len());
        self.chosen().word.chars().skip(typed).collect()
    }
}

/// The rest of the newest line of `history` (oldest first) that starts
/// with `line` and goes on: what is shown faint behind the caret. Nothing
/// for an empty line.
pub(crate) fn history_rest<'a>(
    history: impl DoubleEndedIterator<Item = &'a [char]>,
    line: &[char],
) -> Option<&'a [char]> {
    if line.is_empty() {
        return None;
    }
    history
        .rev()
        .find(|entry| entry.len() > line.len() && entry.starts_with(line))
        .map(|entry| &entry[line.len()..])
}

/// How much of the faint rest one word takes (Ctrl+→, Alt+F): the blanks
/// before the next word and that word.
pub(crate) fn one_word(rest: &[char]) -> usize {
    let blanks = rest.iter().take_while(|ch| blank(**ch)).count();
    blanks + rest[blanks..].iter().take_while(|ch| !blank(**ch)).count()
}

/// What "もしかして" says below the error of a word that names no
/// command, for its near name.
pub(crate) fn near_hint(name: &str) -> String {
    alloc::format!("もしかして {name}\u{3000}Tab で直す")
}

/// The line that Tab puts in place of `line`, whose first word `word`
/// named no command: that word replaced with `name`, and the range the
/// name takes in it. `None` when the line does not start with that word.
pub(crate) fn fixed_line(
    line: &[char],
    word: &[char],
    name: &str,
) -> Option<(Vec<char>, core::ops::Range<usize>)> {
    let start = line.iter().take_while(|ch| blank(**ch)).count();
    let end = start + line[start..].iter().take_while(|ch| !blank(**ch)).count();
    if &line[start..end] != word || word.is_empty() {
        return None;
    }
    let mut out: Vec<char> = line[..start].to_vec();
    out.extend(name.chars());
    let fixed = start..out.len();
    out.extend_from_slice(&line[end..]);
    Some((out, fixed))
}

/// What the bottom bar says of how to go on: with the list open, how to
/// choose; with a faint rest, how to take it; with a fix offered, how to
/// take that. Empty when there is nothing to say.
pub(crate) fn hint(menu: bool, rest: bool, fix: bool) -> &'static str {
    if menu {
        "↑↓ 選ぶ\u{3000}Enter 受け入れる\u{3000}Esc 閉じる"
    } else if fix {
        "Tab で直す"
    } else if rest {
        "→ 受け入れる"
    } else {
        ""
    }
}

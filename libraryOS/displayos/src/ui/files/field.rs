//! A line that is written in the window: what is searched for, or a name.

use crate::drivers::keyboard::KeyEvent;
use crate::ui::ime::Composer;
use crate::ui::text_target;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

/// What a key did to a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Did {
    /// Its text is another.
    Changed,
    /// Its caret or what is composed is another, or nothing is.
    Looked,
    /// It is as the person wants it.
    Entered,
    /// The person wants it away.
    Left,
    Copied(String),
    /// The clipboard's text belongs in here.
    Paste,
    /// The key says nothing to a line.
    Nothing,
}

pub struct Field {
    text: Vec<char>,
    caret: usize,
    /// The other end of what is picked; at the caret when nothing is.
    from: usize,
    pub composer: Composer,
}

/// A line as it is shown, with what is being composed in it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Seen {
    pub text: Vec<char>,
    pub caret: usize,
    pub picked: Range<usize>,
    pub composed: Range<usize>,
    /// The part of it that is being converted.
    pub phrase: Range<usize>,
}

/// No name is longer, and no search needs to be.
const MOST: usize = 255;

impl Field {
    pub fn new(text: &str) -> Self {
        let text: Vec<char> = text.chars().take(MOST).collect();
        Self {
            caret: text.len(),
            from: text.len(),
            text,
            composer: Composer::new(),
        }
    }

    pub fn text(&self) -> String {
        self.text.iter().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty() && self.composer.preedit().is_empty()
    }

    /// Picks the letters from `from` up to `to`.
    pub fn pick(&mut self, from: usize, to: usize) {
        self.from = from.min(self.text.len());
        self.caret = to.min(self.text.len());
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.pick(0, 0);
        self.composer.reset();
    }

    /// Puts what is composed into the text as it stands.
    pub fn finish(&mut self) {
        let mut said = Vec::new();
        text_target::finish(&mut self.composer, |chars| said.extend_from_slice(chars));
        if !said.is_empty() {
            self.insert(&said);
        }
    }

    pub fn insert(&mut self, chars: &[char]) {
        let picked = self.picked();
        let room = MOST - (self.text.len() - picked.len());
        let own = |ch: &char| !ch.is_control();
        let new: Vec<char> = chars.iter().copied().filter(own).take(room).collect();
        let at = picked.start;
        let long = new.len();
        self.text.splice(picked, new);
        self.pick(at + long, at + long);
    }

    fn picked(&self) -> Range<usize> {
        self.from.min(self.caret)..self.from.max(self.caret)
    }

    pub fn seen(&self) -> Seen {
        let preedit = self.composer.preedit();
        let at = self.picked().start;
        if preedit.is_empty() {
            return Seen {
                text: self.text.clone(),
                caret: self.caret,
                picked: self.picked(),
                ..Seen::default()
            };
        }
        let mut text = self.text.clone();
        text.splice(self.picked(), preedit.iter().copied());
        let phrase = self.composer.focused();
        Seen {
            text,
            caret: at + self.composer.caret(),
            picked: 0..0,
            composed: at..at + preedit.len(),
            phrase: at + phrase.start..at + phrase.end,
        }
    }

    /// The caret goes to letter `to`; what lies between is picked with
    /// `more`.
    pub fn go(&mut self, to: usize, more: bool) {
        self.caret = to.min(self.text.len());
        if !more {
            self.from = self.caret;
        }
    }

    /// Where the word beside the caret begins or ends.
    fn word(&self, right: bool) -> usize {
        let blank = |ch: char| ch.is_whitespace() || matches!(ch, '.' | '-' | '_');
        let mut at = self.caret;
        if right {
            while at < self.text.len() && blank(self.text[at]) {
                at += 1;
            }
            while at < self.text.len() && !blank(self.text[at]) {
                at += 1;
            }
        } else {
            while at > 0 && blank(self.text[at - 1]) {
                at -= 1;
            }
            while at > 0 && !blank(self.text[at - 1]) {
                at -= 1;
            }
        }
        at
    }

    fn cut(&mut self, to: usize) -> Did {
        if self.picked().is_empty() {
            self.from = to.min(self.text.len());
        }
        if self.picked().is_empty() {
            return Did::Looked;
        }
        self.insert(&[]);
        Did::Changed
    }

    pub fn key(&mut self, key: &KeyEvent, shift: bool) -> Did {
        let mut said: Option<Vec<char>> = None;
        let taken = text_target::feed(&mut self.composer, key, shift, |chars| {
            said.get_or_insert_default().extend_from_slice(chars);
        });
        if let Some(said) = &said {
            self.insert(said);
        }
        if taken {
            return if said.is_some() {
                Did::Changed
            } else {
                Did::Looked
            };
        }
        let picked = self.picked();
        match key {
            KeyEvent::Char(ch) => {
                self.insert(&[*ch]);
                return Did::Changed;
            }
            KeyEvent::Backspace => return self.cut(self.caret.saturating_sub(1)),
            KeyEvent::Delete => return self.cut(self.caret + 1),
            KeyEvent::CtrlW => return self.cut(self.word(false)),
            KeyEvent::CtrlU => return self.cut(0),
            KeyEvent::CtrlK => return self.cut(self.text.len()),
            KeyEvent::Enter => return Did::Entered,
            KeyEvent::Esc => return Did::Left,
            KeyEvent::CtrlV => return Did::Paste,
            KeyEvent::CtrlC | KeyEvent::CtrlX => {
                if picked.is_empty() {
                    return Did::Looked;
                }
                let text = self.text[picked].iter().collect();
                if matches!(key, KeyEvent::CtrlX) {
                    self.insert(&[]);
                }
                return Did::Copied(text);
            }
            KeyEvent::Left if !shift && !picked.is_empty() => self.go(picked.start, false),
            KeyEvent::Right if !shift && !picked.is_empty() => self.go(picked.end, false),
            KeyEvent::Left => self.go(self.caret.saturating_sub(1), shift),
            KeyEvent::Right => self.go(self.caret + 1, shift),
            KeyEvent::WordLeft => self.go(self.word(false), shift),
            KeyEvent::WordRight => self.go(self.word(true), shift),
            KeyEvent::Home => self.go(0, shift),
            KeyEvent::End | KeyEvent::CtrlE => self.go(self.text.len(), shift),
            KeyEvent::CtrlA => self.pick(0, self.text.len()),
            _ => return Did::Nothing,
        }
        Did::Looked
    }
}

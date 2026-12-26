//! Messages: what happened since the boot, kept after the bar has moved on.
//!
//! The bottom bar shows the newest notice and holds a few more. This ring
//! takes every notice as well and keeps the last `SHELL_HISTORY_MESSAGES` of
//! them, so that a window that closed or a program that did not start can
//! still be read about later. Text is kept as it was shown: cut to a
//! notice's size, without control characters. Nothing is written anywhere;
//! the messages end with the boot.

use super::format::ShellText;
use super::notices::{ShellNoticeKindV1, ShellNoticeV1};

/// Messages kept. The oldest give way.
pub const SHELL_HISTORY_MESSAGES: usize = 128;

/// The kept messages, as a ring.
pub struct ShellMessagesV1 {
    items: [ShellNoticeV1; SHELL_HISTORY_MESSAGES],
    /// Where the next message goes.
    next: usize,
    len: usize,
    /// Messages that gave way since the boot.
    dropped: u32,
    /// Moves on with every message and every clearing.
    generation: u32,
}

impl Default for ShellMessagesV1 {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl ShellMessagesV1 {
    pub const EMPTY: Self = Self {
        items: [ShellNoticeV1::EMPTY; SHELL_HISTORY_MESSAGES],
        next: 0,
        len: 0,
        dropped: 0,
        generation: 0,
    };

    /// Takes a message. One without words is not a message.
    pub fn record(&mut self, message: ShellNoticeV1) {
        if message.text.is_empty() {
            return;
        }
        self.items[self.next] = message;
        self.next = (self.next + 1) % SHELL_HISTORY_MESSAGES;
        if self.len < SHELL_HISTORY_MESSAGES {
            self.len += 1;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
        self.generation = self.generation.wrapping_add(1);
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub const fn dropped(&self) -> u32 {
        self.dropped
    }

    pub const fn generation(&self) -> u32 {
        self.generation
    }

    /// The messages, newest first.
    pub fn newest(&self) -> impl Iterator<Item = &ShellNoticeV1> + '_ {
        (1..=self.len).map(|back| {
            &self.items[(self.next + SHELL_HISTORY_MESSAGES - back) % SHELL_HISTORY_MESSAGES]
        })
    }

    /// The messages, oldest first.
    pub fn oldest(&self) -> impl Iterator<Item = &ShellNoticeV1> + '_ {
        (0..self.len).map(|at| {
            &self.items
                [(self.next + SHELL_HISTORY_MESSAGES - self.len + at) % SHELL_HISTORY_MESSAGES]
        })
    }

    /// The part of the messages that answers `filter`, newest first, from
    /// the `from`th on into `out`. Returns how many there are in all and how
    /// many `out` holds.
    pub fn page(&self, filter: &str, from: usize, out: &mut [ShellNoticeV1]) -> (usize, usize) {
        let (mut total, mut filled) = (0, 0);
        for message in self.newest().filter(|message| answers(message, filter)) {
            if total >= from && filled < out.len() {
                out[filled] = *message;
                filled += 1;
            }
            total += 1;
        }
        (total, filled)
    }
}

/// True when every word of `filter` is in the message, case aside. A word
/// that names a kind of message (`info`, `ok`, `warn`) also finds it by its
/// kind.
pub fn shell_message_answers(message: &ShellNoticeV1, filter: &str) -> bool {
    answers(message, filter)
}

fn answers(message: &ShellNoticeV1, filter: &str) -> bool {
    filter
        .split(' ')
        .filter(|word| !word.is_empty())
        .all(|word| {
            contains_caseless(message.text.as_str(), word)
                || ShellNoticeKindV1::from_name(lowered(word).as_str()) == Some(message.kind)
        })
}

fn lowered(word: &str) -> ShellText {
    let mut out = ShellText::EMPTY;
    for ch in word.chars() {
        let _ = core::fmt::Write::write_char(&mut out, ch.to_ascii_lowercase());
    }
    out
}

fn contains_caseless(text: &str, word: &str) -> bool {
    let (text, word) = (text.as_bytes(), word.as_bytes());
    text.windows(word.len())
        .any(|part| part.eq_ignore_ascii_case(word))
}

static MESSAGES: spin::Mutex<ShellMessagesV1> = spin::Mutex::new(ShellMessagesV1::EMPTY);

/// Keeps a message.
pub fn record_shell_message(message: ShellNoticeV1) {
    MESSAGES.lock().record(message);
}

/// Reads the kept messages. `read` must not record one.
pub fn with_shell_messages<R>(read: impl FnOnce(&ShellMessagesV1) -> R) -> R {
    read(&MESSAGES.lock())
}

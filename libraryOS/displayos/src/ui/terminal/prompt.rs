//! The prompt of the edit line, in parts each drawn in a tone of its own.
//!
//! The shell's prompt says how the command before it went and how long it
//! took, then the shell's name and an arrow: `✓ 2.3秒 kagi-sh › `. The
//! user chooses the name and the arrow and whether the first two are said
//! (`PromptStyle`, from the composition's `prompt.*` settings). The parts
//! are words with blanks between them, so the prompt reads the same when it
//! is copied. Pure (alloc only), so host tests include it by path.

use super::lines::{Outcome, Tone, took_words};
use alloc::{string::String, vec::Vec};

/// What comes after the shell's name: the arrow, in the accent color.
pub const ARROW: &str = "›";
/// A command that took less than this says nothing of its time, as on its
/// block's head row.
pub const TOOK_SAID_FROM_MS: u64 = 100;

/// What the shell's prompt says, as the user chose it. An empty name or
/// arrow is left out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptStyle<'a> {
    pub name: &'a str,
    pub arrow: &'a str,
    /// How the command before it ended: a check mark or a cross and its
    /// status.
    pub status: bool,
    /// How long the command before took.
    pub time: bool,
    /// Where the terminal is, when that is not home.
    pub folder: Option<&'a str>,
}

impl PromptStyle<'static> {
    pub const DEFAULT: Self = Self {
        name: "kagi-sh",
        arrow: ARROW,
        status: true,
        time: true,
        folder: None,
    };
}

/// A prompt: its characters, each with the tone it is drawn in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prompt {
    chars: Vec<char>,
    tones: Vec<Tone>,
}

impl Prompt {
    /// `text` in the prompt's own color: what a program that takes the
    /// terminal's lines last wrote, say.
    pub fn plain(text: &str) -> Self {
        let mut prompt = Self::default();
        prompt.push(text, Tone::Plain);
        prompt
    }

    /// The shell's prompt in `style`, after a command that ended as `last`
    /// says (its outcome and how many milliseconds it took): a check mark
    /// for status 0, a cross and the status for another one, no mark when
    /// the status is not known, and the time when it was a tenth of a
    /// second or more; then the name, the folder when it is not home, and
    /// the arrow. Before the first command, the name and the arrow.
    pub fn shell(style: &PromptStyle<'_>, last: Option<(Outcome, u64)>) -> Self {
        let mut prompt = Self::default();
        if let Some((Outcome::Ended(status), took_ms)) = last {
            match status {
                Some(0) if style.status => prompt.part("✓", Tone::Ok),
                Some(status) if style.status && status != 0 => {
                    prompt.part(&alloc::format!("× {status}"), Tone::Attention)
                }
                _ => {}
            }
            if style.time && took_ms >= TOOK_SAID_FROM_MS {
                prompt.part(&took_words(took_ms), Tone::Faint);
            }
        }
        for (text, tone) in [
            (style.name, Tone::Plain),
            (style.folder.unwrap_or_default(), Tone::Accent),
            (style.arrow, Tone::Accent),
        ] {
            if !text.is_empty() {
                prompt.part(text, tone);
            }
        }
        prompt
    }

    /// `text` added at the end, in `tone`.
    pub fn push(&mut self, text: &str, tone: Tone) {
        for ch in text.chars() {
            self.chars.push(ch);
            self.tones.push(tone);
        }
    }

    /// `text` in `tone`, and the blank that ends the part.
    fn part(&mut self, text: &str, tone: Tone) {
        self.push(text, tone);
        self.push(" ", Tone::Plain);
    }

    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// The tone of character `index`; past the end, the prompt's own.
    pub fn tone(&self, index: usize) -> Tone {
        self.tones.get(index).copied().unwrap_or_default()
    }

    /// The prompt as text, as it reads when copied.
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    /// A digest of the characters and their tones: the edit line is drawn
    /// again when the prompt changed, even at the same width.
    pub fn signature(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for (ch, tone) in self.chars.iter().zip(&self.tones) {
            for byte in (u32::from(*ch) << 3 | *tone as u32).to_le_bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        hash
    }
}

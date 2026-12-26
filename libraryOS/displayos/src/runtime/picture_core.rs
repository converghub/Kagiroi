//! A picture of the screen on its way into the person's files
//! (`runtime::picture`): the part of the screen that is taken, the bytes its
//! saver is given, and what the saver answers.

use alloc::string::String;
use alloc::vec::Vec;

/// What a hand-over starts with, before the width and the height.
const MARK: &[u8; 4] = b"KPIC";

/// Rows of B, G, R and one unused byte, without gaps, behind the header the
/// saver reads.
pub struct Picture {
    bytes: Vec<u8>,
}

impl Picture {
    /// The `part` (x, y, width, height; `None`: all) of a screen of `size`
    /// whose rows are `pitch` bytes apart in `screen`. `None` when nothing of
    /// the part is on the screen, `screen` is shorter than the size says, or
    /// there is no memory for it.
    pub fn taken(
        screen: &[u8],
        size: (usize, usize),
        pitch: usize,
        part: Option<(i32, i32, i32, i32)>,
    ) -> Option<Self> {
        let (x, y, w, h) = part.unwrap_or((0, 0, i32::MAX, i32::MAX));
        let within = |from: i32, len: i32, all: usize| {
            let end = (i64::from(from) + i64::from(len)).clamp(0, all as i64) as usize;
            let from = (i64::from(from)).clamp(0, all as i64) as usize;
            (from < end).then(|| (from, end - from))
        };
        let (x, w) = within(x, w, size.0)?;
        let (y, h) = within(y, h, size.1)?;
        let row = w * 4;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(12 + row * h).ok()?;
        bytes.extend_from_slice(MARK);
        bytes.extend_from_slice(&(w as u32).to_le_bytes());
        bytes.extend_from_slice(&(h as u32).to_le_bytes());
        for y in y..y + h {
            let at = y * pitch + x * 4;
            bytes.extend_from_slice(screen.get(at..at + row)?);
        }
        Some(Self { bytes })
    }

    /// All the saver is given.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// What the saver said once it was done: the file, or why there is none.
pub fn answer(said: &[u8]) -> Result<String, String> {
    let said = core::str::from_utf8(said).unwrap_or("");
    match (said.strip_prefix('='), said.strip_prefix('!')) {
        (Some(path), _) if path.starts_with('/') => Ok(String::from(path)),
        (_, Some(why)) if !why.is_empty() => Err(String::from(why)),
        _ => Err(String::from("途中で終わりました")),
    }
}

/// What `shot` was asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Asked {
    /// Only the window with the keyboard.
    pub window: bool,
    /// After this many seconds: time to open a menu.
    pub after_s: u64,
}

/// The words behind `shot`: `window`, a number of seconds up to 60, or both.
pub fn asked<'a>(words: impl Iterator<Item = &'a str>) -> Option<Asked> {
    let mut asked = Asked {
        window: false,
        after_s: 0,
    };
    let mut timed = false;
    for word in words {
        match word.parse::<u64>() {
            Ok(s @ 1..=60) if !timed => (asked.after_s, timed) = (s, true),
            Err(_) if word == "window" && !asked.window => asked.window = true,
            _ => return None,
        }
    }
    Some(asked)
}

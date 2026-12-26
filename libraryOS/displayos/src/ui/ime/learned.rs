//! What the person chose, remembered for this boot only: the last words
//! picked are offered first the next time their reading comes up.
//!
//! It never leaves memory, holds a fixed number of words (the one used
//! longest ago gives way), and can be turned off, which forgets it all.
//! One store for the desktop: a word chosen in a terminal is also the first
//! choice in a memo, while the composition itself belongs to its text
//! target alone.

use super::dict::Dict;

pub(super) const WORDS: usize = 128;
/// Longer readings are whole phrases and not worth a place.
pub(super) const READING: usize = 16;
pub(super) const SURFACE: usize = 16;

/// How much nearer a chosen word is than its dictionary cost: enough to
/// pass every homophone, not enough to break a sentence apart for it.
const BONUS: i32 = 2600;

#[derive(Clone, Copy)]
pub(super) struct Word {
    reading: [u8; READING],
    reading_len: u8,
    surface: [char; SURFACE],
    surface_len: u8,
    pub left: u8,
    pub right: u8,
    cost: i32,
    used: u32,
}

impl Word {
    const NONE: Self = Self {
        reading: [0; READING],
        reading_len: 0,
        surface: ['\0'; SURFACE],
        surface_len: 0,
        left: 0,
        right: 0,
        cost: 0,
        used: 0,
    };

    pub fn reading(&self) -> &[u8] {
        &self.reading[..usize::from(self.reading_len)]
    }

    pub fn surface(&self) -> &[char] {
        &self.surface[..usize::from(self.surface_len)]
    }

    pub fn cost(&self) -> i32 {
        self.cost - BONUS
    }
}

pub(super) struct Learned {
    /// Said this way round so that the store starts as zeroes and takes no
    /// room in the image.
    off: bool,
    clock: u32,
    count: usize,
    words: [Word; WORDS],
}

static STORE: spin::Mutex<Learned> = spin::Mutex::new(Learned {
    off: false,
    clock: 0,
    count: 0,
    words: [Word::NONE; WORDS],
});

impl Learned {
    pub fn words(&self) -> &[Word] {
        &self.words[..self.count]
    }

    fn keep(&mut self, word: Word) {
        self.clock = self.clock.wrapping_add(1);
        let same = |old: &Word| {
            old.reading() == word.reading()
                && old.surface() == word.surface()
                && old.left == word.left
                && old.right == word.right
        };
        let place = match self.words().iter().position(same) {
            Some(place) => place,
            None if self.count < WORDS => {
                self.count += 1;
                self.count - 1
            }
            None => (0..WORDS).min_by_key(|&i| self.words[i].used).unwrap_or(0),
        };
        self.words[place] = Word {
            used: self.clock,
            ..word
        };
    }
}

/// Runs `read` on what was learned. A store somebody else is changing at
/// this moment counts as empty: converting never waits for it.
pub(super) fn with<R>(read: impl FnOnce(&[Word]) -> R) -> R {
    match STORE.try_lock() {
        Some(store) if !store.off => read(store.words()),
        _ => read(&[]),
    }
}

/// Remembers a chosen word with the classes and the cost it has in the
/// dictionary. Of the words with this reading and these classes only the
/// one chosen last keeps its advantage, so changing one's mind takes one
/// choice, not several.
pub(super) fn keep(dict: &Dict, reading: &[u8], surface: &[char], classes: (u8, u8), cost: i32) {
    if reading.is_empty()
        || reading.len() > READING
        || surface.is_empty()
        || surface.len() > SURFACE
        || dict.flags(classes.0) & super::dict::WORD == 0
    {
        return;
    }
    let Some(mut store) = STORE.try_lock() else {
        return;
    };
    if store.off {
        return;
    }
    let mut word = Word {
        reading_len: reading.len() as u8,
        surface_len: surface.len() as u8,
        left: classes.0,
        right: classes.1,
        cost,
        ..Word::NONE
    };
    word.reading[..reading.len()].copy_from_slice(reading);
    word.surface[..surface.len()].copy_from_slice(surface);
    let mut i = 0;
    while i < store.count {
        let old = store.words[i];
        if old.reading() == word.reading() && old.surface() != word.surface() {
            store.count -= 1;
            store.words[i] = store.words[store.count];
        } else {
            i += 1;
        }
    }
    store.keep(word);
}

/// Whether choices are remembered.
pub fn learning() -> bool {
    !STORE.lock().off
}

/// Turns remembering on or off; off also forgets.
pub fn set_learning(on: bool) {
    let mut store = STORE.lock();
    store.off = !on;
    if !on {
        store.count = 0;
    }
}

/// Forgets every choice and goes on remembering.
pub fn forget() {
    STORE.lock().count = 0;
}

/// How many words are remembered, and how many fit.
pub fn remembered() -> (usize, usize) {
    (STORE.lock().count, WORDS)
}

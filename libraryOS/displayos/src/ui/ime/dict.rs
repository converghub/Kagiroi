// The word dictionary: one read-only block made by
// `scripts/kagiroi_ime_dictionary.py`, laid out so that a lookup needs no
// parsing and no memory of its own.
//
// ```text
// 0   "KGRIME\0" and a version byte
// 8   u32 size of the block        12  u32 CRC-32 of bytes 16..size
// 16  u32 classes                  20  u32 readings
// 24  u32 entries                  28  u32 surface units
// 32  u32 offset: class flags (one byte each)
// 36  u32 offset: connection costs (u16, right class x left class)
// 40  u32 offset: reading starts (u32 each, one more than readings)
// 44  u32 offset: reading bytes, one per kana, in order
// 48  u32 offset: first entry of each reading (u32, one more)
// 52  u32 offset: entries (8 bytes)
// 56  u32 offset: surfaces (UTF-16, shared between entries)
// 60  u32 offset: notices (UTF-8)  64  u32 size of the notices
// 68  u8 x 8 the classes the engine has to know by name
// ```
//
// An entry is a u32 (surface unit, 24 bits, and its length), the left and
// the right class and a u16 cost. Length 0 is the reading itself, 255 its
// katakana. Everything is little-endian and read byte by byte, so the
// block needs no alignment.

extern crate alloc;

use alloc::vec::Vec;

use super::kana;

static BYTES: &[u8] = include_bytes!("../../../assets/ime/dawn-ime.dict");

pub(super) const VERSION: u8 = 1;
const MAGIC: &[u8; 7] = b"KGRIME\0";
const HEADER: usize = 76;

/// Starts a phrase of its own.
pub(super) const STARTS: u8 = 1;
/// What follows belongs to the same phrase (a prefix, a number).
pub(super) const GLUES: u8 = 2;
/// Worth learning: a word, not a particle or an ending.
pub(super) const WORD: u8 = 4;

/// Connection costs are looked up in bit sets of this many classes.
pub(super) const CLASSES: usize = 64;

const SAME: u8 = 0;
const KATAKANA: u8 = 255;

/// The classes the engine gives to what it makes itself.
#[derive(Clone, Copy, Debug)]
pub(super) struct Known {
    pub edge: u8,
    pub mark: u8,
    pub unknown: u8,
    pub number: u8,
    pub short_number: u8,
    pub letters: u8,
    pub noun: u8,
}

#[derive(Clone, Copy, Debug)]
pub struct Dict {
    bytes: &'static [u8],
    pub classes: usize,
    pub readings: usize,
    pub entries: usize,
    flags: usize,
    costs: usize,
    starts: usize,
    letters: usize,
    firsts: usize,
    rows: usize,
    surfaces: usize,
    pub(super) known: Known,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    surface: u32,
    len: u8,
    pub left: u8,
    pub right: u8,
    pub cost: u16,
}

/// The readings that start with what was narrowed to so far.
#[derive(Clone, Copy, Debug)]
pub(super) struct Cursor {
    low: usize,
    high: usize,
    depth: usize,
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    match bytes.get(at..at + 4) {
        Some(&[a, b, c, d]) => u32::from_le_bytes([a, b, c, d]),
        _ => 0,
    }
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    match bytes.get(at..at + 2) {
        Some(&[a, b]) => u16::from_le_bytes([a, b]),
        _ => 0,
    }
}

/// Reflected IEEE CRC-32. LUT[i][b] is one injected byte followed by
/// i zero bytes. Folding eight lanes keeps independent loads in flight.
/// Dictionary.lean proves this identity for an arbitrary starting word.
/// No alignment, architecture extension or trusted asset is required.
const fn advance_byte(mut x: u32) -> u32 {
    let mut bit = 0;
    while bit < 8 {
        x = (x >> 1) ^ (0xedb8_8320 & (x & 1).wrapping_neg());
        bit += 1;
    }
    x
}

static LUT: [[u32; 256]; 8] = {
    let mut table = [[0; 256]; 8];
    let mut b = 0;
    while b < 256 {
        let mut v = b as u32;
        let mut i = 0;
        while i < 8 {
            v = advance_byte(v);
            table[i][b] = v;
            i += 1;
        }
        b += 1;
    }
    table
};

#[inline]
fn update(mut state: u32, bytes: &[u8]) -> u32 {
    let (blocks, tail) = bytes.as_chunks::<8>();
    for &[a, b, c, d, e, f, g, h] in blocks {
        let [p, q, r, s] = state.to_le_bytes();
        state = LUT[7][(a ^ p) as usize]
            ^ LUT[6][(b ^ q) as usize]
            ^ LUT[5][(c ^ r) as usize]
            ^ LUT[4][(d ^ s) as usize]
            ^ LUT[3][e as usize]
            ^ LUT[2][f as usize]
            ^ LUT[1][g as usize]
            ^ LUT[0][h as usize];
    }
    for &x in tail {
        state = (state >> 8) ^ LUT[0][(state as u8 ^ x) as usize];
    }
    state
}

fn crc32(bytes: &[u8]) -> u32 {
    !update(!0, bytes)
}

/// The dictionary of this build, checked once. `None` when its bytes are
/// not what the generator wrote: typing kana still works then.
pub(super) fn dictionary() -> Option<&'static Dict> {
    static CHECKED: spin::Once<Option<Dict>> = spin::Once::new();
    CHECKED.call_once(|| Dict::open(BYTES)).as_ref()
}

impl Dict {
    /// Checks the block as a whole: version, size, checksum, and that every
    /// table lies inside it.
    pub(super) fn open(bytes: &'static [u8]) -> Option<Self> {
        if bytes.len() < HEADER
            || bytes[..7] != *MAGIC
            || bytes[7] != VERSION
            || u32_at(bytes, 8) as usize != bytes.len()
            || u32_at(bytes, 12) != crc32(&bytes[16..])
        {
            return None;
        }
        let at = |field: usize| u32_at(bytes, field) as usize;
        let known = &bytes[68..75];
        let dict = Self {
            bytes,
            classes: at(16),
            readings: at(20),
            entries: at(24),
            flags: at(32),
            costs: at(36),
            starts: at(40),
            letters: at(44),
            firsts: at(48),
            rows: at(52),
            surfaces: at(56),
            known: Known {
                edge: known[0],
                mark: known[1],
                unknown: known[2],
                number: known[3],
                short_number: known[4],
                letters: known[5],
                noun: known[6],
            },
        };
        let inside = |from: usize, len: usize| {
            from >= HEADER && from.checked_add(len).is_some_and(|end| end <= bytes.len())
        };
        let sound = dict.classes <= CLASSES
            && inside(dict.flags, dict.classes)
            && inside(dict.costs, dict.classes * dict.classes * 2)
            && inside(dict.starts, (dict.readings + 1) * 4)
            && inside(dict.letters, 0)
            && inside(dict.firsts, (dict.readings + 1) * 4)
            && inside(dict.rows, dict.entries * 8)
            && inside(dict.surfaces, at(28) * 2)
            && known.iter().all(|&class| usize::from(class) < dict.classes);
        sound.then_some(dict)
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    pub(super) fn flags(&self, class: u8) -> u8 {
        let class = usize::from(class);
        if class < self.classes {
            self.bytes[self.flags + class]
        } else {
            0
        }
    }

    /// What it costs that `left` follows `right`.
    pub(super) fn connection(&self, right: u8, left: u8) -> i32 {
        let at = usize::from(right) * self.classes + usize::from(left);
        i32::from(u16_at(self.bytes, self.costs + at * 2))
    }

    fn reading(&self, index: usize) -> &'static [u8] {
        let start = u32_at(self.bytes, self.starts + index * 4) as usize;
        let end = u32_at(self.bytes, self.starts + index * 4 + 4) as usize;
        self.bytes
            .get(self.letters + start..self.letters + end)
            .unwrap_or(&[])
    }

    pub(super) fn all(&self) -> Cursor {
        Cursor {
            low: 0,
            high: self.readings,
            depth: 0,
        }
    }

    /// Leaves in `cursor` the readings that go on with `code`; false when
    /// there are none.
    pub(super) fn narrow(&self, cursor: &mut Cursor, code: u8) -> bool {
        let depth = cursor.depth;
        // A reading that ends here sorts before every longer one.
        let edge = |from: usize, past: &dyn Fn(u8) -> bool| {
            let (mut low, mut high) = (from, cursor.high);
            while low < high {
                let middle = low + (high - low) / 2;
                let before = match self.reading(middle).get(depth) {
                    None => true,
                    Some(&found) => past(found),
                };
                if before {
                    low = middle + 1;
                } else {
                    high = middle;
                }
            }
            low
        };
        let low = edge(cursor.low, &|found| found < code);
        let high = edge(low, &|found| found <= code);
        *cursor = Cursor {
            low,
            high,
            depth: depth + 1,
        };
        low < high
    }

    /// The entries whose reading is exactly what was narrowed to.
    pub(super) fn exact(&self, cursor: &Cursor) -> impl Iterator<Item = Entry> + '_ {
        let whole = cursor.low < cursor.high && self.reading(cursor.low).len() == cursor.depth;
        let (from, to) = if whole {
            (
                u32_at(self.bytes, self.firsts + cursor.low * 4) as usize,
                u32_at(self.bytes, self.firsts + cursor.low * 4 + 4) as usize,
            )
        } else {
            (0, 0)
        };
        (from..to.min(self.entries)).map(|row| self.entry(row))
    }

    fn entry(&self, row: usize) -> Entry {
        let at = self.rows + row * 8;
        let place = u32_at(self.bytes, at);
        Entry {
            surface: place & 0x00FF_FFFF,
            len: (place >> 24) as u8,
            left: self.bytes[at + 4],
            right: self.bytes[at + 5],
            cost: u16_at(self.bytes, at + 6),
        }
    }

    /// The characters an entry is written with, given its reading.
    pub(super) fn surface(&self, entry: Entry, reading: &[u8], out: &mut Vec<char>) {
        match entry.len {
            SAME => out.extend(reading.iter().map(|&code| kana::hiragana_of(code))),
            KATAKANA => out.extend(
                reading
                    .iter()
                    .map(|&code| kana::to_katakana(kana::hiragana_of(code))),
            ),
            len => out.extend((0..usize::from(len)).map(|i| self.unit(entry, i))),
        }
    }

    fn unit(&self, entry: Entry, index: usize) -> char {
        let at = self.surfaces + (entry.surface as usize + index) * 2;
        char::from_u32(u32::from(u16_at(self.bytes, at))).unwrap_or('？')
    }

    /// The reading of a written word: how a conversion that was made
    /// earlier, or text from elsewhere, becomes a reading again. Looks at
    /// every entry once; asked for by a key, never while typing.
    pub(super) fn reading_of(&self, word: &[char]) -> Option<&'static [u8]> {
        let mut best: Option<(u16, usize)> = None;
        for index in 0..self.readings {
            let from = u32_at(self.bytes, self.firsts + index * 4) as usize;
            let to = u32_at(self.bytes, self.firsts + index * 4 + 4) as usize;
            for row in from..to.min(self.entries) {
                let entry = self.entry(row);
                if usize::from(entry.len) == word.len()
                    && self.flags(entry.left) & WORD != 0
                    && best.is_none_or(|(cost, _)| entry.cost < cost)
                    && (0..word.len()).all(|i| self.unit(entry, i) == word[i])
                {
                    best = Some((entry.cost, index));
                }
            }
        }
        best.map(|(_, index)| self.reading(index))
    }
}

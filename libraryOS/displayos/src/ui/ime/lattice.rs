//! Every way to write a reading, as a graph of words, and the cheapest
//! ways through it.
//!
//! A word costs its own cost plus the cost of its class following the class
//! before it. The best path is found left to right (Viterbi); the other
//! candidates of a phrase come right to left from the same graph, in order
//! of cost (A* with the exact cost of the way that is left).

extern crate alloc;

use alloc::collections::BinaryHeap;
use alloc::vec::Vec;

use super::dict::{CLASSES, Dict, GLUES, STARTS, WORD};
use super::{kana, learned, number};

/// Kana an unknown word may take: longer ones are cut, and join again as
/// neighbours.
const UNKNOWN: usize = 8;
const FAR: i32 = i32::MAX / 4;
const NONE: u32 = u32::MAX;

/// A part of a reading: the kana number, and the character as typed for
/// what is not kana.
#[derive(Clone, Copy, Debug)]
pub(super) struct Sound {
    pub code: u8,
    pub ch: char,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    start: u16,
    end: u16,
    text: u32,
    len: u16,
    left: u8,
    right: u8,
    cost: i32,
    /// Cheapest way from the start up to and with this word.
    total: i32,
    before: u32,
    /// The next word that ends at the same place.
    sibling: u32,
}

/// One word of a way through the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Piece {
    pub start: u16,
    pub end: u16,
    pub text: u32,
    pub len: u16,
    pub left: u8,
    pub right: u8,
    pub cost: i32,
}

pub(super) struct Lattice<'a> {
    dict: &'a Dict,
    sounds: &'a [Sound],
    chars: Vec<char>,
    nodes: Vec<Node>,
    ends: Vec<u32>,
    before: u8,
    after: u8,
}

impl<'a> Lattice<'a> {
    /// The graph of `sounds`, between a word of class `before` and one of
    /// class `after`, with the cheapest way to every word known.
    pub fn new(dict: &'a Dict, sounds: &'a [Sound], before: u8, after: u8) -> Self {
        let mut lattice = Self {
            dict,
            sounds,
            chars: Vec::new(),
            nodes: Vec::new(),
            ends: alloc::vec![NONE; sounds.len() + 1],
            before,
            after,
        };
        lattice.fill();
        lattice
    }

    pub fn text(&self, piece: &Piece) -> &[char] {
        &self.chars[piece.text as usize..piece.text as usize + usize::from(piece.len)]
    }

    fn push(&mut self, start: usize, end: usize, text: usize, classes: (u8, u8), cost: i32) {
        let len = self.chars.len() - text;
        if len == 0 {
            return;
        }
        self.nodes.push(Node {
            start: start as u16,
            end: end as u16,
            text: text as u32,
            len: len as u16,
            left: classes.0,
            right: classes.1,
            cost,
            total: FAR,
            before: NONE,
            sibling: NONE,
        });
    }

    fn fill(&mut self) {
        let dict = self.dict;
        let count = self.sounds.len();
        let codes: Vec<u8> = self.sounds.iter().map(|sound| sound.code).collect();
        // The cheapest way to each place, by the class it ends with, and
        // the classes there are: what a word that starts there has to ask.
        let mut best = alloc::vec![(FAR, NONE); (count + 1) * CLASSES];
        let mut present = alloc::vec![0u64; count + 1];
        best[usize::from(self.before) % CLASSES] = (0, NONE);
        present[0] = 1 << (self.before % CLASSES as u8);
        learned::with(|words| {
            for start in 0..count {
                if present[start] == 0 {
                    continue;
                }
                let first = self.nodes.len();
                self.words_from(dict, &codes, start, words);
                for index in first..self.nodes.len() {
                    let Node {
                        end,
                        left,
                        right,
                        cost,
                        ..
                    } = self.nodes[index];
                    let (mut total, mut before) = (FAR, NONE);
                    let mut classes = present[start];
                    while classes != 0 {
                        let class = classes.trailing_zeros() as usize;
                        classes &= classes - 1;
                        let (so_far, node) = best[start * CLASSES + class];
                        let sum = so_far + dict.connection(class as u8, left);
                        if sum < total {
                            (total, before) = (sum, node);
                        }
                    }
                    total += cost;
                    let end = usize::from(end);
                    let node = &mut self.nodes[index];
                    node.total = total;
                    node.before = before;
                    node.sibling = self.ends[end];
                    self.ends[end] = index as u32;
                    let class = usize::from(right) % CLASSES;
                    if total < best[end * CLASSES + class].0 {
                        best[end * CLASSES + class] = (total, index as u32);
                        present[end] |= 1 << class;
                    }
                }
            }
        });
    }

    fn words_from(&mut self, dict: &Dict, codes: &[u8], start: usize, words: &[learned::Word]) {
        let known = dict.known;
        if codes[start] == kana::NO_CODE {
            self.typed_from(dict, start);
            return;
        }
        let rest = &codes[start..];
        let mut cursor = dict.all();
        for (depth, &code) in rest.iter().enumerate() {
            if code == kana::NO_CODE || !dict.narrow(&mut cursor, code) {
                break;
            }
            for entry in dict.exact(&cursor) {
                let text = self.chars.len();
                dict.surface(entry, &rest[..=depth], &mut self.chars);
                let classes = (entry.left, entry.right);
                self.push(
                    start,
                    start + depth + 1,
                    text,
                    classes,
                    i32::from(entry.cost),
                );
            }
        }
        for word in words {
            if rest.starts_with(word.reading()) {
                let text = self.chars.len();
                self.chars.extend_from_slice(word.surface());
                let end = start + word.reading().len();
                self.push(start, end, text, (word.left, word.right), word.cost());
            }
        }
        let mut spoken: heapless::Vec<number::Spoken, 16> = heapless::Vec::new();
        number::spoken(rest, |number| {
            let _ = spoken.push(number);
        });
        for number in spoken {
            let class = if number.short {
                known.short_number
            } else {
                known.number
            };
            // A short number word is also a common particle or verb ending:
            // only a counter after it, or more words, make it a number.
            let cost = 4200 - 500 * (number.words.min(4) as i32 - 1);
            let text = self.chars.len();
            number::push_amount(&mut self.chars, number.value);
            self.push(start, start + number.len, text, (class, class), cost);
            let text = self.chars.len();
            number::push_kanji(&mut self.chars, number.value);
            self.push(start, start + number.len, text, (class, class), cost + 400);
        }
        // A word the dictionary does not have. A long mark inside says it
        // is written in katakana.
        let mut long = false;
        for (depth, &code) in rest.iter().enumerate().take(UNKNOWN) {
            if code == kana::NO_CODE {
                break;
            }
            long |= kana::hiragana_of(code) == 'ー' && depth > 0;
            let length = depth as i32 + 1;
            let end = start + depth + 1;
            let text = self.chars.len();
            for &code in &rest[..=depth] {
                self.chars.push(kana::hiragana_of(code));
            }
            let cost = 9500 + 1900 * length + if long { 4000 } else { 0 };
            self.push(start, end, text, (known.unknown, known.unknown), cost);
            if depth > 0 {
                let text = self.chars.len();
                for &code in &rest[..=depth] {
                    self.chars.push(kana::to_katakana(kana::hiragana_of(code)));
                }
                let cost = if long {
                    5200 + 700 * length
                } else {
                    9900 + 1950 * length
                };
                self.push(start, end, text, (known.unknown, known.unknown), cost);
            }
        }
    }

    /// Digits, letters and marks: they stay as they are typed, in one piece
    /// as far as they belong together.
    fn typed_from(&mut self, dict: &Dict, start: usize) {
        let known = dict.known;
        let rest = &self.sounds[start..];
        let first = rest[0].ch;
        let run = |belongs: &dyn Fn(char) -> bool| {
            rest.iter()
                .take_while(|s| s.code == kana::NO_CODE && belongs(s.ch))
                .count()
        };
        let digits = run(&|ch| ch.is_ascii_digit());
        let letters = run(&|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'));
        let text = self.chars.len();
        let classes = |class: u8| (class, class);
        if digits > 0 && digits == letters.max(digits) {
            self.push_typed(rest, digits);
            self.push(start, start + digits, text, classes(known.number), 300);
            let text = self.chars.len();
            self.chars
                .extend(rest[..digits].iter().map(|sound| kana::to_wide(sound.ch)));
            self.push(start, start + digits, text, classes(known.number), 2300);
            let value = rest[..digits].iter().take(13).fold(0u64, |value, sound| {
                value * 10 + u64::from(sound.ch.to_digit(10).unwrap_or(0))
            });
            if digits <= 12 && (first != '0' || digits == 1) {
                let text = self.chars.len();
                number::push_kanji(&mut self.chars, value);
                self.push(start, start + digits, text, classes(known.number), 2500);
            }
        } else if first.is_ascii_alphanumeric() {
            // 3.5 and 2026-12-01 are numbers, GTK and e-mail are words.
            let numeric = rest[..letters]
                .iter()
                .all(|sound| !sound.ch.is_ascii_alphabetic());
            let class = if numeric { known.number } else { known.letters };
            self.push_typed(rest, letters);
            self.push(start, start + letters, text, classes(class), 300);
        } else {
            self.push_typed(rest, 1);
            self.push(start, start + 1, text, classes(known.mark), 0);
        }
    }

    fn push_typed(&mut self, rest: &[Sound], count: usize) {
        self.chars
            .extend(rest[..count].iter().map(|sound| sound.ch));
    }

    fn ending(&self, place: usize) -> impl Iterator<Item = u32> + '_ {
        let mut next = self.ends[place];
        core::iter::from_fn(move || {
            let node = next;
            (node != NONE).then(|| {
                next = self.nodes[node as usize].sibling;
                node
            })
        })
    }

    fn piece(&self, node: u32) -> Piece {
        let node = self.nodes[node as usize];
        Piece {
            start: node.start,
            end: node.end,
            text: node.text,
            len: node.len,
            left: node.left,
            right: node.right,
            cost: node.cost,
        }
    }

    /// The cheapest way through, in order. Empty only when there is none.
    pub fn best(&self) -> Vec<Piece> {
        let mut last = NONE;
        let mut least = FAR * 2;
        for node in self.ending(self.sounds.len()) {
            let at = &self.nodes[node as usize];
            let cost = at.total + self.dict.connection(at.right, self.after);
            if cost < least {
                (least, last) = (cost, node);
            }
        }
        let mut out = Vec::new();
        while last != NONE {
            out.push(self.piece(last));
            last = self.nodes[last as usize].before;
        }
        out.reverse();
        out
    }

    /// The ways through in order of cost, each given to `each` until that
    /// says it has enough. The search is cut off after `steps` words, and
    /// at ways that cost `slack` more than the cheapest: those only put
    /// together what nobody writes.
    pub fn others(&self, steps: usize, slack: i32, mut each: impl FnMut(&[Piece]) -> bool) {
        /// Reverse order of cost, so the heap gives the cheapest first.
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        struct Open {
            cheap: core::cmp::Reverse<i32>,
            step: u32,
        }
        struct Step {
            node: u32,
            after: i32,
            next: u32,
        }
        let mut taken: Vec<Step> = Vec::new();
        let mut open = BinaryHeap::new();
        let end = self.sounds.len();
        // What a way costs at least is known before it is followed: those
        // that are out of reach take no room.
        let Some(least) = self
            .ending(end)
            .map(|node| {
                let at = &self.nodes[node as usize];
                at.total + self.dict.connection(at.right, self.after)
            })
            .min()
        else {
            return;
        };
        for node in self.ending(end) {
            let at = &self.nodes[node as usize];
            let after = self.dict.connection(at.right, self.after);
            if at.total + after > least + slack {
                continue;
            }
            open.push(Open {
                cheap: core::cmp::Reverse(at.total + after),
                step: taken.len() as u32,
            });
            taken.push(Step {
                node,
                after,
                next: NONE,
            });
        }
        let mut path = Vec::new();
        for _ in 0..steps {
            let Some(Open { step, .. }) = open.pop() else {
                return;
            };
            let at = self.nodes[taken[step as usize].node as usize];
            if at.start == 0 {
                path.clear();
                let mut next = step;
                while next != NONE {
                    path.push(self.piece(taken[next as usize].node));
                    next = taken[next as usize].next;
                }
                if !each(&path) {
                    return;
                }
                continue;
            }
            let rest = taken[step as usize].after + at.cost;
            for node in self.ending(usize::from(at.start)) {
                let before = &self.nodes[node as usize];
                let after = rest + self.dict.connection(before.right, at.left);
                if before.total + after > least + slack {
                    continue;
                }
                open.push(Open {
                    cheap: core::cmp::Reverse(before.total + after),
                    step: taken.len() as u32,
                });
                taken.push(Step {
                    node,
                    after,
                    next: step,
                });
            }
        }
    }
}

/// Whether the word of class `left` begins a phrase after one of class
/// `right`.
pub(super) fn begins(dict: &Dict, right: u8, left: u8) -> bool {
    dict.flags(left) & STARTS != 0 && dict.flags(right) & GLUES == 0
}

pub(super) fn is_word(dict: &Dict, left: u8) -> bool {
    dict.flags(left) & WORD != 0
}

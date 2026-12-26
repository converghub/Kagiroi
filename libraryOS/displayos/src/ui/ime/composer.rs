//! The composition of one text target: what is being typed, what it is
//! being converted to, and what was committed last.
//!
//! Two states. While **typing**, the preedit is kana (with the letters of a
//! syllable that is not whole yet) and a caret in it. Space or Convert turns
//! it into **phrases**, each with its own candidates and an adjustable end;
//! typing on commits them and starts the next composition.

extern crate alloc;

use alloc::vec::Vec;
use core::ops::Range;

use super::dict::{Dict, dictionary};
use super::lattice::{self, Lattice, Piece, Sound};
use super::romaji::{self, Pending, Unit};
use super::{kana, learned};

/// A key as the composer understands it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeKey {
    Char(char),
    Space,
    Enter,
    Escape,
    Backspace,
    Left,
    Right,
    Up,
    Down,
    /// 0 to 9. While candidates are listed, 1 to 9 picks one.
    Digit(u8),
    Convert,
    Katakana,
    /// Makes the phrase in focus one kana shorter, or longer.
    Shrink,
    Extend,
}

/// What a key did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImeOutcome {
    /// Nothing: the key is the text target's own.
    Ignored,
    /// The preedit, its caret or the candidates changed, or the key was
    /// taken without effect. The target must not act on it.
    Changed,
    /// `committed()` goes into the text at the caret. There may be a preedit
    /// again already: the key that committed can start the next one.
    Commit,
}

/// One way to write the phrase in focus.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Candidate {
    text: Vec<char>,
    words: Vec<Word>,
}

impl Candidate {
    pub fn text(&self) -> &[char] {
        &self.text
    }
}

impl core::ops::Deref for Candidate {
    type Target = [char];

    fn deref(&self) -> &[char] {
        &self.text
    }
}

impl AsRef<[char]> for Candidate {
    fn as_ref(&self) -> &[char] {
        &self.text
    }
}

/// The candidates to list: one page of them.
#[derive(Clone, Copy, Debug)]
pub struct CandidateView<'a> {
    /// The page: `Digit(1)` picks its first.
    pub items: &'a [Candidate],
    /// Which of `items` is the one shown in the preedit.
    pub selected: usize,
    /// How many there are on all pages.
    pub total: usize,
    /// How many there are before this page.
    pub first: usize,
}

/// A dictionary word inside a candidate, kept to learn it when committed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Word {
    start: u16,
    end: u16,
    text: u16,
    len: u16,
    left: u8,
    right: u8,
    cost: i32,
}

#[derive(Clone, Debug, Hash)]
struct Phrase {
    start: usize,
    end: usize,
    list: Vec<Candidate>,
    chosen: usize,
    /// The list holds every candidate, not only the first.
    listed: bool,
    /// Classes of the words around it.
    before: u8,
    after: u8,
    /// The choice is the person's own, so it is worth remembering.
    picked: bool,
}

impl Phrase {
    fn text(&self) -> &[char] {
        self.list
            .get(self.chosen)
            .map_or(&[][..], |candidate| &candidate.text)
    }
}

/// What was committed last, to take it back.
#[derive(Clone, Debug, Hash)]
struct Last {
    units: Vec<Unit>,
    text: Vec<char>,
}

/// Kana one composition holds. The next key commits what there is, as
/// converted, so nothing typed is ever dropped.
pub const COMPOSITION: usize = 64;
/// Candidates on a page: one per digit key.
pub const PAGE: usize = 9;
/// Candidates of a phrase from the dictionary.
const LISTED: usize = 45;
/// Words looked at for them, shared out between the kana of the phrase: a
/// long phrase has more ways through it than anybody reads, and the key that
/// asks for them answers as soon as for a short one.
const STEPS: usize = 12_000;
/// Kana of a phrase that counts as short.
const SHORT: usize = 8;
/// How much worse than the best one a candidate may be.
const SLACK: i32 = 5500;

/// The input method of one text target. Off until it is enabled; takes no
/// memory until something is typed.
#[derive(Clone, Hash)]
pub struct Composer {
    enabled: bool,
    units: Vec<Unit>,
    caret: usize,
    pending: Pending,
    phrases: Vec<Phrase>,
    focus: usize,
    shown: Vec<char>,
    committed: Vec<char>,
    last: Option<Last>,
    /// Text taken back from the target: Escape puts it there again.
    origin: Vec<char>,
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    pub const fn new() -> Self {
        Self {
            enabled: false,
            units: Vec::new(),
            caret: 0,
            pending: Pending::NONE,
            phrases: Vec::new(),
            focus: 0,
            shown: Vec::new(),
            committed: Vec::new(),
            last: None,
            origin: Vec::new(),
        }
    }

    /// Turns the input method on or off. Off ends a composition as Enter
    /// would: `Commit` says there is text to insert.
    pub fn set_enabled(&mut self, on: bool) -> ImeOutcome {
        self.committed.clear();
        if on {
            // The dictionary is checked here, not under a key while typing.
            let _ = dictionary();
        }
        let ended = !on && self.finish();
        self.enabled = on;
        if ended {
            ImeOutcome::Commit
        } else {
            ImeOutcome::Changed
        }
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// The text in composition, as it is to be shown.
    pub fn preedit(&self) -> &[char] {
        &self.shown
    }

    /// Where the caret is in the preedit.
    pub fn caret(&self) -> usize {
        if self.converting() {
            self.focused().end
        } else {
            self.caret + self.pending.as_str().len()
        }
    }

    /// True while the preedit is phrases, not kana.
    pub fn converting(&self) -> bool {
        !self.phrases.is_empty()
    }

    /// The part of the preedit the keys act on: the phrase in focus, or all
    /// of it while typing.
    pub fn focused(&self) -> Range<usize> {
        if !self.converting() {
            return 0..self.shown.len();
        }
        let before: usize = self.phrases[..self.focus]
            .iter()
            .map(|phrase| phrase.text().len())
            .sum();
        before..before + self.phrases[self.focus].text().len()
    }

    /// The text to insert, after a key that gave `Commit` and until the
    /// next key.
    pub fn committed(&self) -> &[char] {
        &self.committed
    }

    /// The candidates of the phrase in focus; `None` while typing.
    pub fn candidates(&self) -> Option<CandidateView<'_>> {
        let phrase = self.phrases.get(self.focus)?;
        let first = phrase.chosen / PAGE * PAGE;
        let end = (first + PAGE).min(phrase.list.len());
        Some(CandidateView {
            items: phrase.list.get(first..end)?,
            selected: phrase.chosen - first,
            total: phrase.list.len(),
            first,
        })
    }

    /// Drops the composition and forgets what was committed last. Stays on
    /// or off.
    pub fn reset(&mut self) {
        self.committed.clear();
        self.last = None;
        self.clear();
    }

    pub fn key(&mut self, key: ImeKey) -> ImeOutcome {
        self.committed.clear();
        if !self.enabled {
            return ImeOutcome::Ignored;
        }
        let outcome = if self.converting() {
            self.converting_key(key)
        } else if self.units.is_empty() && self.pending.is_empty() {
            match key {
                ImeKey::Char(ch) if !ch.is_control() && ch != ' ' => self.type_char(ch),
                ImeKey::Digit(digit) if digit < 10 => self.type_char((b'0' + digit) as char),
                _ => return ImeOutcome::Ignored,
            }
        } else {
            self.typing_key(key)
        };
        self.refresh();
        outcome
    }

    /// Takes text back that stands left of the target's caret, to convert it
    /// again: what was committed last, or else the word the text ends with.
    /// Returns how many characters the target has to remove there, 0 when
    /// there is nothing to take. Escape gives the same text back.
    pub fn reconvert(&mut self, before: &[char]) -> usize {
        self.committed.clear();
        if !self.enabled || !self.shown.is_empty() {
            return 0;
        }
        let Some(dict) = dictionary() else {
            return 0;
        };
        let (units, text) = match self.last.take() {
            Some(last) if before.ends_with(&last.text) => (last.units, last.text),
            _ => match word_before(dict, before) {
                Some(found) => found,
                None => return 0,
            },
        };
        self.units = units;
        self.caret = self.units.len();
        self.convert();
        // As it was written comes first: it is what the person looks at.
        if self.text() != text {
            self.phrases = alloc::vec![single(dict, &self.units, 0, self.units.len(), &text)];
            self.focus = 0;
            self.list_focus();
        }
        self.origin = text;
        self.refresh();
        self.origin.len()
    }

    fn clear(&mut self) {
        self.units.clear();
        self.caret = 0;
        self.pending = Pending::NONE;
        self.phrases.clear();
        self.focus = 0;
        self.shown.clear();
        self.origin.clear();
    }

    /// Rebuilds what is shown.
    fn refresh(&mut self) {
        self.shown.clear();
        if self.converting() {
            for phrase in &self.phrases {
                self.shown.extend_from_slice(phrase.text());
            }
            return;
        }
        let caret = self.caret.min(self.units.len());
        let (before, after) = self.units.split_at(caret);
        self.shown.extend(before.iter().map(|unit| unit.ch));
        self.shown.extend(self.pending.as_str().chars());
        self.shown.extend(after.iter().map(|unit| unit.ch));
    }

    fn text(&self) -> Vec<char> {
        self.phrases
            .iter()
            .flat_map(|phrase| phrase.text().iter().copied())
            .collect()
    }

    // ---- typing -------------------------------------------------------

    fn type_char(&mut self, ch: char) -> ImeOutcome {
        let mut outcome = ImeOutcome::Changed;
        if self.units.len() >= COMPOSITION {
            self.convert();
            if self.finish() {
                outcome = ImeOutcome::Commit;
            }
        }
        let before = self.caret.checked_sub(1).map(|at| self.units[at].ch);
        let given = self.pending.take(ch, before);
        self.insert(&given);
        outcome
    }

    fn insert(&mut self, given: &[Unit]) {
        for &unit in given {
            self.units.insert(self.caret, unit);
            romaji::settle_decimal(&mut self.units, self.caret);
            self.caret += 1;
        }
    }

    /// Letters that wait for their syllable end here.
    fn settle(&mut self) {
        let given = self.pending.finish();
        self.insert(&given);
    }

    fn typing_key(&mut self, key: ImeKey) -> ImeOutcome {
        match key {
            ImeKey::Char(' ') | ImeKey::Space | ImeKey::Convert | ImeKey::Down => {
                self.settle();
                self.convert();
            }
            ImeKey::Char(ch) if !ch.is_control() => return self.type_char(ch),
            ImeKey::Digit(digit) if digit < 10 => {
                return self.type_char((b'0' + digit) as char);
            }
            ImeKey::Enter => {
                if self.finish() {
                    return ImeOutcome::Commit;
                }
            }
            ImeKey::Escape => self.clear(),
            ImeKey::Backspace => {
                if !self.pending.erase() && self.caret > 0 {
                    self.caret -= 1;
                    let gone = self.units.remove(self.caret);
                    // The syllable lost a part: what stays is spelled anew.
                    let rest = if gone.follows() {
                        self.caret.checked_sub(1)
                    } else {
                        Some(self.caret)
                    };
                    if let Some(unit) = rest.and_then(|at| self.units.get_mut(at))
                        && (gone.follows() || unit.follows())
                        && let Some((letters, _)) = romaji::spell(&[unit.ch])
                    {
                        *unit = Unit::spelled(unit.ch, letters);
                    }
                }
            }
            ImeKey::Left => {
                self.settle();
                self.caret = self.caret.saturating_sub(1);
            }
            ImeKey::Right => {
                self.settle();
                self.caret = (self.caret + 1).min(self.units.len());
            }
            ImeKey::Katakana => {
                self.settle();
                let whole = single(dictionary(), &self.units, 0, self.units.len(), &[]);
                self.phrases = alloc::vec![whole];
                self.focus = 0;
                self.list_focus();
                self.next_form();
            }
            // The target's own keys (history, caret) wait until the
            // composition is over.
            ImeKey::Up | ImeKey::Char(_) | ImeKey::Digit(_) | ImeKey::Shrink | ImeKey::Extend => {}
        }
        ImeOutcome::Changed
    }

    /// Ends the composition as it is shown; false when there was none.
    fn finish(&mut self) -> bool {
        if self.converting() {
            self.committed = self.text();
            self.learn();
        } else {
            self.settle();
            self.committed.clear();
            self.committed.extend(self.units.iter().map(|unit| unit.ch));
        }
        let some = !self.committed.is_empty();
        if some {
            self.last = Some(Last {
                units: core::mem::take(&mut self.units),
                text: self.committed.clone(),
            });
        }
        self.clear();
        some
    }

    // ---- converting ---------------------------------------------------

    fn converting_key(&mut self, key: ImeKey) -> ImeOutcome {
        match key {
            ImeKey::Char(' ') | ImeKey::Space | ImeKey::Convert | ImeKey::Down => self.choose(1),
            ImeKey::Up => self.choose(-1),
            ImeKey::Digit(digit) => return self.pick(digit),
            ImeKey::Char(ch) if ch.is_ascii_digit() => return self.pick(ch as u8 - b'0'),
            ImeKey::Char(ch) if !ch.is_control() => {
                self.finish();
                self.type_char(ch);
                return ImeOutcome::Commit;
            }
            ImeKey::Enter => {
                self.finish();
                return ImeOutcome::Commit;
            }
            ImeKey::Escape if !self.origin.is_empty() => {
                self.committed = core::mem::take(&mut self.origin);
                self.clear();
                return ImeOutcome::Commit;
            }
            ImeKey::Escape | ImeKey::Backspace => {
                self.phrases.clear();
                self.focus = 0;
                self.caret = self.units.len();
            }
            ImeKey::Left => {
                self.focus = match self.focus {
                    0 => self.phrases.len() - 1,
                    at => at - 1,
                };
                self.list_focus();
            }
            ImeKey::Right => {
                self.focus = (self.focus + 1) % self.phrases.len();
                self.list_focus();
            }
            ImeKey::Shrink => self.resize(false),
            ImeKey::Extend => self.resize(true),
            ImeKey::Katakana => self.next_form(),
            ImeKey::Char(_) => {}
        }
        ImeOutcome::Changed
    }

    /// Splits the composition into phrases and shows the best writing.
    fn convert(&mut self) {
        self.settle();
        self.phrases = split(dictionary(), &self.units, 0);
        self.focus = 0;
        self.list_focus();
    }

    /// The candidate `step` places on, around the end of the list.
    fn choose(&mut self, step: isize) {
        let phrase = &mut self.phrases[self.focus];
        let count = phrase.list.len() as isize;
        if count > 0 {
            phrase.chosen = (phrase.chosen as isize + step).rem_euclid(count) as usize;
            phrase.picked = true;
        }
    }

    /// Picks from the page by its number and goes on to the next phrase.
    fn pick(&mut self, digit: u8) -> ImeOutcome {
        let phrase = &mut self.phrases[self.focus];
        let at = phrase.chosen / PAGE * PAGE + usize::from(digit).wrapping_sub(1) % PAGE;
        if (1..=9).contains(&digit) && at < phrase.list.len() {
            phrase.chosen = at;
            phrase.picked = true;
            if self.focus + 1 < self.phrases.len() {
                self.focus += 1;
                self.list_focus();
            }
        }
        ImeOutcome::Changed
    }

    /// The other ways to write the phrase itself, one after the other:
    /// katakana, half-width katakana, the letters typed, wide letters,
    /// hiragana.
    fn next_form(&mut self) {
        let phrase = &self.phrases[self.focus];
        let units = &self.units[phrase.start..phrase.end];
        let forms = forms(units);
        let shown = phrase.text();
        let next = forms
            .iter()
            .position(|form| form == shown)
            .map_or(0, |at| (at + 1) % forms.len());
        // Two forms can look the same (a mark in half width): skip on.
        let want = (0..forms.len())
            .map(|i| &forms[(next + i) % forms.len()])
            .find(|form| form.as_slice() != shown);
        let phrase = &mut self.phrases[self.focus];
        if let Some(want) = want
            && let Some(at) = phrase.list.iter().position(|c| c.text == *want)
        {
            phrase.chosen = at;
            phrase.picked = true;
        }
    }

    /// Moves the end of the phrase in focus by one kana and converts what
    /// follows again. A boundary never falls inside a syllable.
    fn resize(&mut self, longer: bool) {
        let (start, mut end) = {
            let phrase = &self.phrases[self.focus];
            (phrase.start, phrase.end)
        };
        loop {
            end = if longer { end + 1 } else { end - 1 };
            if end <= start || end > self.units.len() {
                return;
            }
            let inside = self
                .units
                .get(end)
                .is_some_and(|unit| "ぁぃぅぇぉゃゅょゎァィゥェォャュョヮー".contains(unit.ch));
            if !inside {
                break;
            }
        }
        let dict = dictionary();
        let before = self.phrases[self.focus].before;
        self.phrases.truncate(self.focus);
        let phrase = whole(dict, &self.units, start, end, before);
        self.phrases.push(phrase);
        // What follows a boundary the person set begins anew, with a word
        // and not with a particle: that is what they set it for.
        let rest = split(dict, &self.units, end);
        if let Some(first) = rest.first()
            && let Some(word) = first.list.first().and_then(|c| c.words.first())
            && let Some(phrase) = self.phrases.last_mut()
        {
            phrase.after = word.left;
        }
        self.phrases.extend(rest);
        self.phrases[self.focus].picked = true;
        self.list_focus();
    }

    /// Completes the candidates of the phrase in focus. The one shown stays
    /// the one shown.
    fn list_focus(&mut self) {
        let Some(phrase) = self.phrases.get_mut(self.focus) else {
            return;
        };
        if phrase.listed {
            return;
        }
        phrase.listed = true;
        let units = &self.units[phrase.start..phrase.end];
        if let Some(dict) = dictionary() {
            let sounds = sounds(units);
            let lattice = Lattice::new(dict, &sounds, phrase.before, phrase.after);
            let list = &mut phrase.list;
            lattice.others(STEPS / units.len().max(SHORT), SLACK, |path| {
                let candidate = candidate(&lattice, path, 0);
                if !list.iter().any(|old| old.text == candidate.text) {
                    list.push(candidate);
                }
                list.len() < LISTED
            });
        }
        for text in forms(units) {
            if !phrase.list.iter().any(|old| old.text == text) {
                phrase.list.push(Candidate {
                    text,
                    words: Vec::new(),
                });
            }
        }
    }

    /// Remembers what was committed. Only phrases the person touched: what
    /// the dictionary said first needs no memory.
    fn learn(&self) {
        let Some(dict) = dictionary() else {
            return;
        };
        for phrase in self.phrases.iter().filter(|phrase| phrase.picked) {
            let Some(candidate) = phrase.list.get(phrase.chosen) else {
                continue;
            };
            let codes: Vec<u8> = self.units[phrase.start..phrase.end]
                .iter()
                .map(|unit| kana::code(unit.ch))
                .collect();
            if codes.contains(&kana::NO_CODE) {
                continue;
            }
            if candidate.words.is_empty() {
                let noun = (dict.known.noun, dict.known.noun);
                learned::keep(dict, &codes, &candidate.text, noun, 5000);
            }
            for word in &candidate.words {
                let reading = &codes[usize::from(word.start)..usize::from(word.end)];
                let text = usize::from(word.text);
                let text = &candidate.text[text..text + usize::from(word.len)];
                learned::keep(dict, reading, text, (word.left, word.right), word.cost);
            }
        }
    }
}

fn sounds(units: &[Unit]) -> Vec<Sound> {
    units
        .iter()
        .map(|unit| Sound {
            code: kana::code(unit.ch),
            ch: unit.ch,
        })
        .collect()
}

/// The words of `path` as one candidate. `base` is where the candidate's
/// phrase starts in the reading the path was found in.
fn candidate(lattice: &Lattice<'_>, path: &[Piece], base: usize) -> Candidate {
    let mut text = Vec::new();
    let words = path
        .iter()
        .map(|piece| {
            let at = text.len() as u16;
            let written = lattice.text(piece);
            text.extend_from_slice(written);
            Word {
                start: piece.start - base as u16,
                end: piece.end - base as u16,
                text: at,
                len: written.len() as u16,
                left: piece.left,
                right: piece.right,
                cost: piece.cost,
            }
        })
        .collect();
    Candidate { text, words }
}

fn plain(units: &[Unit]) -> Candidate {
    Candidate {
        text: units.iter().map(|unit| unit.ch).collect(),
        words: Vec::new(),
    }
}

/// Phrases for `units[from..]`, as if nothing stood before them.
fn split(dict: Option<&'static Dict>, units: &[Unit], from: usize) -> Vec<Phrase> {
    let rest = &units[from..];
    if rest.is_empty() {
        return Vec::new();
    }
    let Some(dict) = dict else {
        return alloc::vec![Phrase {
            start: from,
            end: units.len(),
            list: alloc::vec![plain(rest)],
            chosen: 0,
            listed: false,
            before: 0,
            after: 0,
            picked: false,
        }];
    };
    let edge = dict.known.edge;
    let sounds = sounds(rest);
    let lattice = Lattice::new(dict, &sounds, edge, edge);
    let path = lattice.best();
    let mut phrases: Vec<Phrase> = Vec::new();
    let mut at = 0;
    let mut right = edge;
    while at < path.len() {
        let mut end = at + 1;
        while end < path.len() && !lattice::begins(dict, path[end - 1].right, path[end].left) {
            end += 1;
        }
        let base = usize::from(path[at].start);
        phrases.push(Phrase {
            start: from + base,
            end: from + usize::from(path[end - 1].end),
            list: alloc::vec![candidate(&lattice, &path[at..end], base)],
            chosen: 0,
            listed: false,
            before: right,
            after: path.get(end).map_or(edge, |next| next.left),
            picked: false,
        });
        right = path[end - 1].right;
        at = end;
    }
    phrases
}

/// `units[start..end]` as one phrase, written the best way.
fn whole(
    dict: Option<&'static Dict>,
    units: &[Unit],
    start: usize,
    end: usize,
    before: u8,
) -> Phrase {
    let part = &units[start..end];
    let edge = dict.map_or(0, |dict| dict.known.edge);
    let best = dict.map(|dict| {
        let sounds = sounds(part);
        let lattice = Lattice::new(dict, &sounds, before, edge);
        candidate(&lattice, &lattice.best(), 0)
    });
    Phrase {
        start,
        end,
        list: alloc::vec![best.unwrap_or_else(|| plain(part))],
        chosen: 0,
        listed: false,
        before,
        after: edge,
        picked: false,
    }
}

/// `units[start..end]` as one phrase that already has its writing, or its
/// kana when `text` is empty.
fn single(
    dict: impl Into<Option<&'static Dict>>,
    units: &[Unit],
    start: usize,
    end: usize,
    text: &[char],
) -> Phrase {
    let edge = dict.into().map_or(0, |dict| dict.known.edge);
    let mut first = plain(&units[start..end]);
    if !text.is_empty() {
        first.text = text.to_vec();
    }
    Phrase {
        start,
        end,
        list: alloc::vec![first],
        chosen: 0,
        listed: false,
        before: edge,
        after: edge,
        picked: false,
    }
}

/// The ways to write a reading that need no dictionary, in the order the
/// Katakana key goes through them.
fn forms(units: &[Unit]) -> [Vec<char>; 5] {
    let katakana: Vec<char> = units
        .iter()
        .map(|unit| kana::to_katakana(unit.ch))
        .collect();
    let mut half = Vec::new();
    for unit in units {
        kana::push_half(&mut half, unit.ch);
    }
    // Kana that were not typed in letters have no such form.
    let letters = if units.iter().all(Unit::was_spelled) {
        units
            .iter()
            .flat_map(|unit| unit.letters().chars())
            .collect()
    } else {
        katakana.clone()
    };
    let wide = letters.iter().map(|&ch| kana::to_wide(ch)).collect();
    let hiragana = units
        .iter()
        .map(|unit| kana::to_hiragana(unit.ch))
        .collect();
    [katakana, half, letters, wide, hiragana]
}

/// The word `text` ends with, as units and as it is written: a word of the
/// dictionary and the kana after it (食べ|ました).
fn word_before(dict: &Dict, text: &[char]) -> Option<(Vec<Unit>, Vec<char>)> {
    let is_kana = |ch: &char| kana::code(*ch) != kana::NO_CODE;
    let tail = text.iter().rev().take_while(|ch| is_kana(ch)).count();
    let end = text.len() - tail;
    if end == 0 || tail > 8 {
        return None;
    }
    let longest = text[..end]
        .iter()
        .rev()
        .take(8)
        .take_while(|ch| !ch.is_ascii() && !is_kana(ch))
        .count();
    // The kana that belong to the word say more than the kanji before it:
    // 昨日食べた ends with 食べ, not with 日食.
    for kana_in_word in (0..=tail.min(3)).rev() {
        let cut = end + kana_in_word;
        for start in end - longest..end {
            let Some(reading) = dict.reading_of(&text[start..cut]) else {
                continue;
            };
            let kana = reading
                .iter()
                .map(|&code| kana::hiragana_of(code))
                .chain(text[cut..].iter().copied());
            return Some((spelled(kana.collect()), text[start..].to_vec()));
        }
    }
    None
}

/// Units for kana that were not typed, with the letters that would type
/// them.
fn spelled(kana: Vec<char>) -> Vec<Unit> {
    let mut units = Vec::with_capacity(kana.len());
    while units.len() < kana.len() {
        let rest = &kana[units.len()..];
        match romaji::spell(rest) {
            Some((letters, take)) => {
                units.push(Unit::spelled(rest[0], letters));
                units.extend(rest[1..take].iter().map(|&ch| Unit::following(ch)));
            }
            None => units.push(Unit::of(rest[0])),
        }
    }
    units
}

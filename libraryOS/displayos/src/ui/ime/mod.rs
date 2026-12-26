//! Japanese input: letters to kana, kana to kanji, as pure code with no
//! device, window or clock in it.
//!
//! A text target (a terminal session, a memo, the palette) owns one
//! [`Composer`] and gives it the keys first. `Ignored` keys are its own,
//! after `Commit` it inserts `committed()`, and it draws `preedit()` with
//! the caret at `caret()` and the part in `focused()` marked. `candidates()`
//! is what to list meanwhile.
//!
//! What is shared between composers is read-only (the dictionary, checked
//! once) or the memory of this boot (`learned`).

mod composer;
mod dict;
mod kana;
mod lattice;
mod learned;
mod number;
mod romaji;

#[allow(unused_imports)]
pub use composer::{COMPOSITION, Candidate, CandidateView, Composer, ImeKey, ImeOutcome, PAGE};
#[allow(unused_imports)]
pub use learned::{forget, learning, remembered, set_learning};

/// Size of the dictionary block and how many readings and words it has;
/// `None` when it did not pass its check.
pub fn dictionary_facts() -> Option<(usize, usize, usize)> {
    dict::dictionary().map(|dict| (dict.size(), dict.readings, dict.entries))
}

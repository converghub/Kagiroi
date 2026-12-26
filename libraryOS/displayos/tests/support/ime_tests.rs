//! The Japanese input engine (`ui/ime`): letters to kana, the dictionary it
//! carries, conversion, phrases, learning and taking text back.

use std::sync::{Mutex, MutexGuard};

use sha2::{Digest, Sha256};

use super::ime_engine::{self as ime, Composer, ImeKey, ImeOutcome};
use super::{dict, kana, number, romaji};

const DICT: &[u8] = include_bytes!("../../assets/ime/dawn-ime.dict");
const REPORT: &str = include_str!("../../assets/ime/dawn-ime.report.json");
const CORPUS: &str = include_str!("ime_corpus.tsv");
const FONT: &[u8] = include_bytes!("../../assets/fonts/dawn-jp-16.bin");
const TABLES: [(&str, &[u8]); 6] = [
    (
        "adjectives.tsv",
        include_bytes!("../../assets/ime/words/adjectives.tsv"),
    ),
    (
        "grammar.tsv",
        include_bytes!("../../assets/ime/words/grammar.tsv"),
    ),
    (
        "kanji.tsv",
        include_bytes!("../../assets/ime/words/kanji.tsv"),
    ),
    (
        "names.tsv",
        include_bytes!("../../assets/ime/words/names.tsv"),
    ),
    (
        "nouns.tsv",
        include_bytes!("../../assets/ime/words/nouns.tsv"),
    ),
    (
        "verbs.tsv",
        include_bytes!("../../assets/ime/words/verbs.tsv"),
    ),
];

/// What is learned is one store for the process: the tests that convert run
/// one at a time and start from an empty one.
pub(crate) fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    ime::set_learning(true);
    ime::forget();
    one
}

fn composer() -> Composer {
    let mut composer = Composer::new();
    composer.set_enabled(true);
    composer
}

fn type_in(composer: &mut Composer, text: &str) {
    for ch in text.chars() {
        composer.key(ImeKey::Char(ch));
    }
}

fn text(chars: &[char]) -> String {
    chars.iter().collect()
}

fn preedit(composer: &Composer) -> String {
    text(composer.preedit())
}

fn typed(letters: &str) -> String {
    let mut composer = composer();
    type_in(&mut composer, letters);
    preedit(&composer)
}

fn converted(letters: &str) -> Composer {
    let mut composer = composer();
    type_in(&mut composer, letters);
    composer.key(ImeKey::Space);
    composer
}

#[test]
fn resident_input_checks_unsubmitted_selection_and_both_edit_stacks() {
    use crate::line_edit::{EditKind, KillSide, LineEdits, ResidentInput};
    let _alone = alone();
    let line: Vec<_> = "storage ".chars().collect();
    let mut composer = converted("kanji");
    assert!(composer.candidates().unwrap().total > 1);
    let history = |previous: char, next: char, killed: char| {
        let mut edits = LineEdits::new();
        edits.record(&[previous], 1, EditKind::Other);
        edits.record(&line, line.len(), EditKind::Other);
        let mut later = line.clone();
        later.push(next);
        let (draft, cursor) = edits.undo(&later, later.len()).unwrap();
        assert_eq!((&draft, cursor), (&line, line.len()));
        assert_eq!(edits.undo_steps(), 1);
        edits.kill(&[killed], KillSide::Before, true);
        edits
    };
    let capture = |edits: &LineEdits, input: &Composer, anchor| {
        ResidentInput::capture(&line, line.len(), anchor, edits, input).unwrap()
    };
    let mut edits = history('前', '後', '切');
    let before = capture(&edits, &composer, Some(2));
    assert!(before == capture(&history('前', '後', '切'), &composer, Some(2)));
    assert!(before != capture(&edits, &composer, None));
    assert!(before != capture(&edits, &composer, Some(3)));
    // All three have the same draft, cursor and undo depth as the original.
    for changed in [
        history('別', '後', '切'),
        history('前', '別', '切'),
        history('前', '後', '別'),
    ] {
        assert!(before != capture(&changed, &composer, Some(2)));
    }
    assert!(ResidentInput::capture(&line, 9, None, &edits, &composer).is_none());
    assert!(ResidentInput::capture(&line, 8, Some(9), &edits, &composer).is_none());
    let mut interrupted = history('前', '後', '切');
    interrupted.interrupt(false, false);
    assert!(before != capture(&interrupted, &composer, Some(2)));
    // Observing the editor must leave both the candidate list and redo usable.
    composer.key(ImeKey::Down);
    assert!(before != capture(&edits, &composer, Some(2)));
    let selected = preedit(&composer);
    assert_eq!(composer.key(ImeKey::Enter), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), selected);
    let (redone, cursor) = edits.redo(&line, line.len()).unwrap();
    assert_eq!(text(&redone), "storage 後");
    assert_eq!(cursor, redone.len());
    assert_eq!(
        edits.undo(&redone, cursor),
        Some((line.clone(), line.len()))
    );
    assert_eq!(edits.undo(&line, line.len()), Some((vec!['前'], 1)));
}

#[test]
fn resident_input_distinguishes_equal_preedits_with_different_spelling() {
    use crate::line_edit::{LineEdits, ResidentInput};
    let _alone = alone();
    let line: Vec<_> = "下書き".chars().collect();
    let edits = LineEdits::new();
    let capture =
        |composer: &Composer| ResidentInput::capture(&line, 2, Some(1), &edits, composer).unwrap();
    let a = composer_with("si");
    let b = composer_with("shi");
    assert_eq!(preedit(&a), "し");
    assert_eq!(preedit(&a), preedit(&b));
    assert!(capture(&a) != capture(&b));
    assert!(capture(&a) != capture(&Composer::new()));
    assert!(capture(&a) == capture(&composer_with("si")));

    // A hidden last commit still supports reconversion even when both
    // publicly visible buffers match those of a fresh, enabled IME.
    let mut previous = composer_with("nihongo");
    assert_eq!(previous.key(ImeKey::Enter), ImeOutcome::Commit);
    assert_eq!(previous.key(ImeKey::Enter), ImeOutcome::Ignored);
    assert!(previous.preedit().is_empty() && previous.committed().is_empty());
    assert!(capture(&previous) != capture(&composer()));
}

fn phrases(composer: &mut Composer) -> Vec<String> {
    let mut out = Vec::new();
    loop {
        let part = composer.focused();
        out.push(text(&composer.preedit()[part.clone()]));
        composer.key(ImeKey::Right);
        if part.end >= composer.preedit().len() {
            return out;
        }
    }
}

fn candidates(composer: &mut Composer) -> Vec<String> {
    let total = composer.candidates().expect("a list").total;
    (0..total)
        .map(|_| {
            let view = composer.candidates().expect("a list");
            let shown = text(view.items[view.selected].text());
            composer.key(ImeKey::Space);
            shown
        })
        .collect()
}

fn drawable(ch: char) -> bool {
    (' '..='~').contains(&ch)
        || FONT
            .chunks_exact(35)
            .any(|glyph| u32::from(u16::from_be_bytes([glyph[0], glyph[1]])) == ch as u32)
}

#[test]
fn letters_become_kana() {
    let _alone = alone();
    for (letters, kana) in [
        ("kyou", "きょう"),
        ("gakkou", "がっこう"),
        ("konnnichiha", "こんにちは"),
        ("shin'you", "しんよう"),
        ("kannji", "かんじ"),
        ("kanji", "かんじ"),
        ("sannnin", "さんにn"),
        ("honya", "ほにゃ"),
        ("hon'ya", "ほんや"),
        ("xtu", "っ"),
        ("ltsu", "っ"),
        ("matcha", "まっちゃ"),
        ("shimbun", "しんぶn"),
        ("sampo", "さんぽ"),
        ("jisho", "じしょ"),
        ("zisyo", "じしょ"),
        ("tyotto", "ちょっと"),
        ("chotto", "ちょっと"),
        ("vaiorin", "ヴァいおりn"),
        ("fairu", "ふぁいる"),
        ("thi-", "てぃー"),
        ("wo", "を"),
        ("wi", "うぃ"),
        ("xya", "ゃ"),
        ("la", "ぁ"),
        ("ra-men", "らーめn"),
        ("desu.", "です。"),
        ("hai,", "はい、"),
        ("[a]", "「あ」"),
        ("a/i", "あ・い"),
        ("a~", "あ〜"),
        ("a!?", "あ！？"),
        ("z[z]z/", "『』・"),
        ("n", "n"),
        ("nn", "ん"),
        ("ny", "ny"),
        ("nk", "んk"),
        ("n.", "ん。"),
        ("kk", "っk"),
        ("q", "q"),
        // Letters that can be no syllable are given back, not lost.
        ("ktka", "ktか"),
        ("hwe", "hうぇ"),
    ] {
        assert_eq!(typed(letters), kana, "{letters}");
    }
}

#[test]
fn numbers_and_words_in_letters_keep_their_marks() {
    let _alone = alone();
    for (letters, shown) in [
        ("3ji", "3じ"),
        ("10:30", "10:30"),
        ("2026-12-01", "2026-12-01"),
        ("3.", "3。"),
        ("3.5", "3.5"),
        ("1,000", "1,000"),
        ("1.a", "1。あ"),
        ("GTK", "GTK"),
        ("GTK4wo", "GTK4を"),
        ("a:", "あ："),
        ("a-", "あー"),
        ("C++", "C++"),
    ] {
        assert_eq!(typed(letters), shown, "{letters}");
    }
}

#[test]
fn every_spelling_types_its_kana_and_everything_typed_can_be_drawn() {
    let _alone = alone();
    let rows = romaji::rows();
    assert!(rows.len() > 260, "{} rows", rows.len());
    for &(letters, kana) in rows {
        let mut composer = composer();
        type_in(&mut composer, letters);
        assert_eq!(preedit(&composer), kana, "{letters}");
        for ch in kana.chars() {
            assert!(drawable(ch), "{ch} of {letters} has no cell in the grid");
            let forms = [kana::to_katakana(ch), kana::to_hiragana(ch)];
            assert!(forms.into_iter().all(drawable), "{ch}");
            let mut half = Vec::new();
            kana::push_half(&mut half, ch);
            assert!(!half.is_empty() && half.into_iter().all(drawable), "{ch}");
        }
        // No spelling is the beginning of another one: what is typed is
        // never held back once it is whole.
        for &(other, _) in rows {
            assert!(
                other == letters || !other.starts_with(letters),
                "{letters} and {other}"
            );
        }
    }
    for ch in ' '..='~' {
        let mut composer = composer();
        composer.key(ImeKey::Char(ch));
        assert!(composer.preedit().iter().copied().all(drawable), "{ch}");
        assert!(drawable(kana::to_wide(ch)), "{ch}");
    }
}

#[test]
fn backspace_takes_a_letter_and_then_whole_kana() {
    let _alone = alone();
    let mut composer = composer();
    type_in(&mut composer, "kyokak");
    let mut shown = Vec::new();
    for _ in 0..4 {
        shown.push(preedit(&composer));
        assert_eq!(composer.key(ImeKey::Backspace), ImeOutcome::Changed);
    }
    assert_eq!(shown, ["きょかk", "きょか", "きょ", "き"]);
    assert_eq!(preedit(&composer), "");
    assert_eq!(composer.key(ImeKey::Backspace), ImeOutcome::Ignored);

    // What is left of a syllable still has its letters.
    type_in(&mut composer, "kyo");
    composer.key(ImeKey::Backspace);
    for _ in 0..3 {
        composer.key(ImeKey::Katakana);
    }
    assert_eq!(preedit(&composer), "ki");
}

#[test]
fn the_caret_moves_inside_the_kana_and_typing_goes_there() {
    let _alone = alone();
    let mut composer = composer();
    type_in(&mut composer, "ai");
    assert_eq!(composer.caret(), 2);
    composer.key(ImeKey::Left);
    type_in(&mut composer, "ky");
    assert_eq!(preedit(&composer), "あkyい");
    assert_eq!(composer.caret(), 3);
    type_in(&mut composer, "u");
    assert_eq!(preedit(&composer), "あきゅい");
    assert_eq!(composer.caret(), 3);
    for _ in 0..9 {
        composer.key(ImeKey::Left);
    }
    assert_eq!(composer.caret(), 0);
    assert_eq!(composer.key(ImeKey::Backspace), ImeOutcome::Changed);
    assert_eq!(preedit(&composer), "あきゅい");
    for _ in 0..9 {
        composer.key(ImeKey::Right);
    }
    assert_eq!(composer.caret(), 4);
}

#[test]
fn keys_are_the_targets_own_until_something_is_typed() {
    let _alone = alone();
    let mut off = Composer::new();
    assert_eq!(off.key(ImeKey::Char('a')), ImeOutcome::Ignored);
    let mut composer = composer();
    for key in [
        ImeKey::Space,
        ImeKey::Char(' '),
        ImeKey::Enter,
        ImeKey::Escape,
        ImeKey::Backspace,
        ImeKey::Left,
        ImeKey::Right,
        ImeKey::Up,
        ImeKey::Down,
        ImeKey::Convert,
        ImeKey::Katakana,
        ImeKey::Shrink,
        ImeKey::Extend,
        ImeKey::Char('\n'),
        ImeKey::Char('\t'),
        ImeKey::Char('\u{7f}'),
        ImeKey::Digit(10),
    ] {
        assert_eq!(composer.key(key), ImeOutcome::Ignored, "{key:?}");
        assert!(composer.preedit().is_empty());
        assert!(composer.candidates().is_none());
    }
    // While composing none of them reaches the target.
    type_in(&mut composer, "a");
    for key in [ImeKey::Up, ImeKey::Left, ImeKey::Right, ImeKey::Char('\t')] {
        assert_eq!(composer.key(key), ImeOutcome::Changed, "{key:?}");
    }
    assert_eq!(preedit(&composer), "あ");
}

#[test]
fn enter_commits_the_kana_and_escape_drops_them() {
    let _alone = alone();
    let mut composer = composer();
    type_in(&mut composer, "hon");
    assert_eq!(composer.key(ImeKey::Enter), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), "ほん");
    assert!(composer.preedit().is_empty());
    // Until the next key, whichever that is.
    assert_eq!(composer.key(ImeKey::Enter), ImeOutcome::Ignored);
    assert!(composer.committed().is_empty());
    type_in(&mut composer, "hon");
    assert_eq!(composer.key(ImeKey::Escape), ImeOutcome::Changed);
    assert!(composer.preedit().is_empty() && composer.committed().is_empty());
}

#[test]
fn turning_it_off_ends_the_composition_without_losing_it() {
    let _alone = alone();
    let mut composer = converted("kaigi");
    assert_eq!(composer.set_enabled(false), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), "会議");
    assert!(!composer.enabled());
    assert_eq!(composer.key(ImeKey::Char('a')), ImeOutcome::Ignored);
    assert_eq!(composer.set_enabled(true), ImeOutcome::Changed);
    assert_eq!(composer.set_enabled(false), ImeOutcome::Changed);

    let mut composer = converted("kaigi");
    composer.reset();
    assert!(composer.enabled());
    assert!(composer.preedit().is_empty() && composer.committed().is_empty());
    assert!(composer.candidates().is_none());
    assert_eq!(
        composer.reconvert(&['会', '議']),
        2,
        "the word, not the memory"
    );
}

#[test]
fn composers_do_not_share_a_composition() {
    let _alone = alone();
    let (mut one, mut other) = (composer(), composer());
    type_in(&mut one, "ka");
    type_in(&mut other, "ki");
    one.key(ImeKey::Space);
    assert_eq!(preedit(&other), "き");
    assert!(other.candidates().is_none());
    assert!(one.candidates().is_some());
}

#[test]
fn a_sentence_is_split_into_phrases_with_candidates_for_each() {
    let _alone = alone();
    let mut composer = converted("kyouhaharedesu");
    assert_eq!(preedit(&composer), "今日は晴れです");
    assert_eq!(phrases(&mut composer), ["今日は", "晴れです"]);
    assert_eq!(composer.focused(), 0..3, "the focus came around");
    let view = composer.candidates().expect("candidates");
    assert_eq!((view.selected, view.first), (0, 0));
    assert!(view.total >= view.items.len() && view.items.len() <= ime::PAGE);
    assert_eq!(text(&view.items[0]), "今日は");
    let all = candidates(&mut composer);
    assert!(all.contains(&"キョウハ".to_string()), "{all:?}");
    assert!(all.contains(&"kyouha".to_string()), "{all:?}");
    assert!(all.contains(&"きょうは".to_string()), "{all:?}");
    for (i, one) in all.iter().enumerate() {
        assert!(!all[..i].contains(one), "{one} is listed twice");
    }
    assert_eq!(preedit(&composer), "今日は晴れです", "the list goes around");
    assert_eq!(composer.key(ImeKey::Enter), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), "今日は晴れです");
}

#[test]
fn candidates_are_paged_and_picked_by_digit() {
    let _alone = alone();
    let mut composer = converted("kou");
    let total = composer.candidates().unwrap().total;
    assert!(total > ime::PAGE, "{total}");
    for step in 0..total {
        let view = composer.candidates().unwrap();
        assert_eq!(view.first, step / ime::PAGE * ime::PAGE);
        assert_eq!(view.selected, step % ime::PAGE);
        assert_eq!(view.total, total);
        let shown = text(&view.items[view.selected]);
        assert_eq!(preedit(&composer), shown);
        composer.key(ImeKey::Down);
    }
    assert_eq!(composer.candidates().unwrap().first, 0);
    composer.key(ImeKey::Up);
    let view = composer.candidates().unwrap();
    assert_eq!(view.first + view.selected, total - 1);
    composer.key(ImeKey::Down);
    let third = text(&composer.candidates().unwrap().items[2]);
    assert_eq!(composer.key(ImeKey::Digit(3)), ImeOutcome::Changed);
    assert_eq!(preedit(&composer), third);
    // A digit with nothing behind it changes nothing.
    composer.key(ImeKey::Digit(0));
    assert_eq!(preedit(&composer), third);
    composer.key(ImeKey::Char('1'));
    assert_ne!(preedit(&composer), third);

    // Picking goes on to the next phrase.
    let mut composer = converted("kyouhaharedesu");
    composer.key(ImeKey::Digit(1));
    assert_eq!(composer.focused(), 3..7);
}

#[test]
fn typing_on_commits_and_starts_the_next_composition() {
    let _alone = alone();
    let mut composer = converted("kaigi");
    assert_eq!(composer.key(ImeKey::Char('k')), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), "会議");
    assert_eq!(preedit(&composer), "k");
    assert_eq!(composer.key(ImeKey::Char('a')), ImeOutcome::Changed);
    assert!(composer.committed().is_empty());
    assert_eq!(preedit(&composer), "か");
}

#[test]
fn escape_and_backspace_go_back_to_the_kana() {
    let _alone = alone();
    for key in [ImeKey::Escape, ImeKey::Backspace] {
        let mut composer = converted("kaigi");
        assert_eq!(composer.key(key), ImeOutcome::Changed);
        assert_eq!(preedit(&composer), "かいぎ");
        assert!(composer.candidates().is_none());
        type_in(&mut composer, "ni");
        composer.key(ImeKey::Convert);
        assert_eq!(preedit(&composer), "会議に");
    }
}

#[test]
fn the_end_of_a_phrase_can_be_moved() {
    let _alone = alone();
    // 今日は医者 and 今日歯医者 are the same kana.
    let mut composer = converted("kyouhaisha");
    let before = preedit(&composer);
    let parts = phrases(&mut composer);
    assert_eq!(parts[0], "今日は", "{before}");
    composer.key(ImeKey::Shrink);
    let parts = phrases(&mut composer);
    assert_eq!(parts[0], "今日", "{parts:?}");
    assert_eq!(parts.concat(), "今日歯医者");
    composer.key(ImeKey::Extend);
    let parts = phrases(&mut composer);
    assert_eq!(parts.concat(), "今日は医者", "{parts:?}");
    // A phrase keeps at least one kana and ends at the last one at most,
    // and never inside a syllable.
    for _ in 0..12 {
        composer.key(ImeKey::Shrink);
        assert!(!composer.focused().is_empty());
    }
    let parts = phrases(&mut composer);
    let first = composer.candidates().map(|_| parts[0].clone()).unwrap();
    assert!(!first.is_empty());
    let mut composer = converted("kyou");
    composer.key(ImeKey::Shrink);
    let mut parts = phrases(&mut composer);
    assert_eq!(parts.len(), 2, "{parts:?}");
    composer.key(ImeKey::Shrink);
    parts = phrases(&mut composer);
    assert_eq!(parts.len(), 2, "きょ is one syllable: {parts:?}");
    for _ in 0..12 {
        composer.key(ImeKey::Extend);
    }
    assert_eq!(phrases(&mut composer).len(), 1);
    composer.key(ImeKey::Escape);
    assert_eq!(preedit(&composer), "きょう", "no kana is lost on the way");
}

#[test]
fn the_katakana_key_goes_through_the_forms() {
    let _alone = alone();
    let mut composer = composer();
    type_in(&mut composer, "ga-");
    let forms: Vec<String> = (0..6)
        .map(|_| {
            assert_eq!(composer.key(ImeKey::Katakana), ImeOutcome::Changed);
            preedit(&composer)
        })
        .collect();
    assert_eq!(forms, ["ガー", "ｶﾞｰ", "ga-", "ｇａ-", "がー", "ガー"]);
    composer.key(ImeKey::Escape);
    assert_eq!(preedit(&composer), "がー");
    // While converting it changes the phrase in focus only.
    let mut composer = converted("kyouhaharedesu");
    composer.key(ImeKey::Right);
    composer.key(ImeKey::Katakana);
    assert_eq!(preedit(&composer), "今日はハレデス");
}

#[test]
fn numbers_are_offered_in_digits_and_in_kanji() {
    let _alone = alone();
    for (letters, best, other) in [
        ("3ji", "3時", "三時"),
        ("25niti", "25日", "２５日"),
        ("sanjuugofun", "35分", "三十五分"),
        ("juppunn", "10分", "十分"),
        ("sanman'enn", "3万円", "三万円"),
        ("1000enn", "1000円", "千円"),
    ] {
        let mut composer = converted(letters);
        assert_eq!(preedit(&composer), best, "{letters}");
        let all = candidates(&mut composer);
        assert!(all.contains(&other.to_string()), "{letters}: {all:?}");
    }
    let mut spoken = Vec::new();
    let codes: Vec<u8> = "せんきゅうひゃくきゅうじゅうはちねん"
        .chars()
        .map(kana::code)
        .collect();
    number::spoken(&codes, |number| spoken.push(number.value));
    assert_eq!(spoken, [1000, 1009, 1900, 1909, 1990, 1998]);
    let words = |value: u64| {
        let (mut kanji, mut digits, mut amount) = (Vec::new(), Vec::new(), Vec::new());
        number::push_kanji(&mut kanji, value);
        number::push_digits(&mut digits, value);
        number::push_amount(&mut amount, value);
        (text(&kanji), text(&digits), text(&amount))
    };
    let (kanji, digits, amount) = words(1_203_400_010);
    assert_eq!(kanji, "十二億三百四十万十");
    assert_eq!(
        (digits.as_str(), amount.as_str()),
        ("1203400010", "1203400010")
    );
    assert_eq!(words(0).0, "〇");
    assert_eq!(words(30_000).2, "3万");
}

#[test]
fn what_was_chosen_comes_first_the_next_time_and_can_be_forgotten() {
    let _alone = alone();
    let mut composer = converted("kanji");
    assert_eq!(preedit(&composer), "漢字");
    composer.key(ImeKey::Space);
    assert_eq!(preedit(&composer), "感じ");
    composer.key(ImeKey::Enter);
    // In another text target too, and inside a sentence.
    assert_eq!(preedit(&converted("kanji")), "感じ");
    assert_eq!(preedit(&converted("iikanjidesu")), "いい感じです");
    // Changing one's mind takes one choice.
    let mut composer = converted("kanji");
    let total = composer.candidates().unwrap().total;
    for _ in 0..total {
        if preedit(&composer) == "漢字" {
            break;
        }
        composer.key(ImeKey::Space);
    }
    composer.key(ImeKey::Enter);
    assert_eq!(preedit(&converted("kanji")), "漢字");

    // A word that is in no dictionary.
    let mut composer = composer_with("gogiroi");
    composer.key(ImeKey::Katakana);
    assert_eq!(preedit(&composer), "ゴギロイ");
    composer.key(ImeKey::Enter);
    assert_eq!(preedit(&converted("gogiroiha")), "ゴギロイは");

    // Committed without a choice is nothing to remember.
    let (before, room) = ime::remembered();
    converted("kaigi").key(ImeKey::Enter);
    assert_eq!(ime::remembered(), (before, room));

    ime::set_learning(false);
    assert!(!ime::learning());
    assert_eq!(ime::remembered().0, 0, "off forgets");
    let mut composer = converted("kanji");
    composer.key(ImeKey::Space);
    composer.key(ImeKey::Enter);
    assert_eq!(preedit(&converted("kanji")), "漢字");
    ime::set_learning(true);

    // Bounded: the word used longest ago gives way.
    let kana = [
        "ka", "ki", "ku", "ke", "ko", "sa", "su", "se", "so", "ta", "te", "to", "na",
    ];
    for one in kana {
        for two in kana {
            let mut composer = composer_with(&format!("{one}{two}myo"));
            composer.key(ImeKey::Katakana);
            composer.key(ImeKey::Enter);
        }
    }
    let (count, room) = ime::remembered();
    assert_eq!(count, room);
    assert!(kana.len() * kana.len() > room);
    assert_eq!(preedit(&converted("nanamyo")), "ナナミョ");
    ime::forget();
    assert_eq!(ime::remembered().0, 0);
}

fn composer_with(letters: &str) -> Composer {
    let mut composer = composer();
    type_in(&mut composer, letters);
    composer
}

#[test]
fn committed_text_can_be_converted_again() {
    let _alone = alone();
    let mut composer = converted("kaigiha");
    composer.key(ImeKey::Enter);
    let line: Vec<char> = text(composer.committed()).chars().collect();
    assert_eq!(text(&line), "会議は");
    let before: Vec<char> = "明日の".chars().chain(line).collect();
    assert_eq!(composer.reconvert(&before), 3);
    assert_eq!(preedit(&composer), "会議は");
    assert!(composer.candidates().unwrap().total > 1);
    // Escape puts back exactly what was taken.
    assert_eq!(composer.key(ImeKey::Escape), ImeOutcome::Commit);
    assert_eq!(text(composer.committed()), "会議は");
    assert!(composer.preedit().is_empty());

    // Text from elsewhere: the word it ends with, with what follows it.
    for (line, taken, kana) in [
        ("これは漢字", "漢字", "かんじ"),
        ("昨日食べました", "食べました", "たべました"),
        ("この日本語を", "日本語を", "にほんごを"),
    ] {
        let line: Vec<char> = line.chars().collect();
        assert_eq!(composer.reconvert(&line), taken.chars().count(), "{taken}");
        assert_eq!(preedit(&composer), taken);
        composer.key(ImeKey::Katakana);
        for _ in 0..4 {
            if preedit(&composer) == kana {
                break;
            }
            composer.key(ImeKey::Katakana);
        }
        assert_eq!(preedit(&composer), kana);
        assert_eq!(composer.key(ImeKey::Escape), ImeOutcome::Commit);
        assert_eq!(text(composer.committed()), taken);
    }
    for nothing in ["", "abc", "かなだけ", "漢字 "] {
        let line: Vec<char> = nothing.chars().collect();
        assert_eq!(composer.reconvert(&line), 0, "{nothing:?}");
        assert!(composer.preedit().is_empty());
    }
    // Not while something is being composed.
    type_in(&mut composer, "ka");
    assert_eq!(composer.reconvert(&['漢', '字']), 0);
    assert_eq!(preedit(&composer), "か");
}

#[test]
fn a_full_composition_commits_what_there_is_and_goes_on() {
    let _alone = alone();
    let mut composer = composer();
    let mut out = String::new();
    for _ in 0..ime::COMPOSITION + 5 {
        for ch in "ka".chars() {
            if composer.key(ImeKey::Char(ch)) == ImeOutcome::Commit {
                out += &text(composer.committed());
            }
        }
        assert!(composer.preedit().len() <= ime::COMPOSITION + 4);
    }
    assert!(!out.is_empty());
    // Escaping a committed part is not possible: count kana through the
    // katakana form of the rest.
    composer.key(ImeKey::Katakana);
    assert_eq!(preedit(&composer), "カ".repeat(5));
}

#[test]
fn any_order_of_keys_keeps_the_composition_sound() {
    let _alone = alone();
    let mut seed = 0x2545_F491_4F6C_DD1Du64;
    let mut next = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % below
    };
    let mut composer = composer();
    for step in 0..6000 {
        let letter = b"aiueokstnhmyrwgzdbpj-.,n'3A"[next(27) as usize] as char;
        let key = match next(40) {
            0 | 1 => ImeKey::Space,
            2 => ImeKey::Enter,
            3 => ImeKey::Escape,
            4 | 5 => ImeKey::Backspace,
            6 | 7 => ImeKey::Left,
            8 | 9 => ImeKey::Right,
            10 => ImeKey::Up,
            11 => ImeKey::Down,
            12 => ImeKey::Digit(next(11) as u8),
            13 => ImeKey::Convert,
            14 => ImeKey::Katakana,
            15 => ImeKey::Shrink,
            16 => ImeKey::Extend,
            17 => ImeKey::Char('漢'),
            _ => ImeKey::Char(letter),
        };
        let outcome = composer.key(key);
        assert_eq!(
            outcome == ImeOutcome::Commit,
            !composer.committed().is_empty(),
            "step {step} {key:?}"
        );
        let shown = composer.preedit().len();
        assert!(composer.caret() <= shown, "step {step} {key:?}");
        assert!(composer.focused().end <= shown, "step {step} {key:?}");
        assert!(composer.preedit().iter().all(|ch| !ch.is_control()));
        if let Some(view) = composer.candidates() {
            assert!(view.selected < view.items.len(), "step {step} {key:?}");
            assert!(view.first + view.items.len() <= view.total);
            let part = composer.focused();
            assert_eq!(&composer.preedit()[part], view.items[view.selected].text());
        }
        if shown == 0 {
            assert!(composer.candidates().is_none());
        }
    }
}

#[test]
fn the_dictionary_is_what_the_tables_give_and_fits() {
    let hex = |bytes: &[u8]| -> String {
        Sha256::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    };
    // Built from exactly these tables. A table changed without a rebuild,
    // or a block changed by hand, fails here.
    assert!(
        REPORT.contains(&format!("\"sha256\": \"{}\"", hex(DICT))),
        "run scripts/kagiroi_ime_dictionary.py build"
    );
    for (name, bytes) in TABLES {
        let line = format!(
            "\"name\": \"{name}\",\n      \"sha256\": \"{}\"",
            hex(bytes)
        );
        assert!(REPORT.contains(&line), "{name}: rebuild the dictionary");
    }
    // The guest's own build maps at most 24 MiB of one file, and DisplayOS
    // is one file: 4 MiB is what Japanese input may take of it.
    assert!(DICT.len() <= 4 * 1024 * 1024, "{}", DICT.len());
    let dict = dict::Dict::open(DICT).expect("the dictionary in the tree");
    assert_eq!(
        ime::dictionary_facts(),
        Some((DICT.len(), dict.readings, dict.entries))
    );
    assert!(dict.entries > 20_000, "{}", dict.entries);
    let notice = b"were written for\nthis project";
    assert!(DICT.windows(notice.len()).any(|part| part == notice));
}

#[test]
fn a_damaged_dictionary_is_refused_as_a_whole() {
    let mut bytes = DICT.to_vec();
    for at in (0..bytes.len())
        .step_by(bytes.len() / 40)
        .chain([0, 7, 9, 13, 17, 70])
    {
        bytes[at] ^= 0x10;
        let copy: &'static [u8] = Box::leak(bytes.clone().into_boxed_slice());
        assert!(dict::Dict::open(copy).is_none(), "byte {at}");
        bytes[at] ^= 0x10;
    }
    let dict: &'static [u8] = DICT;
    for len in [0, 1, 75, 76, dict.len() - 1] {
        assert!(dict::Dict::open(&dict[..len]).is_none(), "{len} bytes");
    }
}

#[test]
fn the_readings_are_in_order_and_their_words_can_be_found_and_drawn() {
    let dict = dict::Dict::open(DICT).expect("the dictionary in the tree");
    let u32_at = |at: usize| u32::from_le_bytes(DICT[at..at + 4].try_into().unwrap()) as usize;
    let (starts, letters) = (u32_at(40), u32_at(44));
    let mut before: &[u8] = &[];
    for index in 0..dict.readings {
        let from = u32_at(starts + index * 4);
        let to = u32_at(starts + index * 4 + 4);
        let reading = &DICT[letters + from..letters + to];
        assert!(before < reading, "readings are in order");
        before = reading;
        if index % 16 != 0 {
            continue;
        }
        let mut cursor = dict.all();
        for &code in reading {
            assert!(code <= 0x56);
            assert!(dict.narrow(&mut cursor, code));
        }
        assert!(dict.exact(&cursor).next().is_some());
        for entry in dict.exact(&cursor) {
            let mut surface = Vec::new();
            dict.surface(entry, reading, &mut surface);
            assert!(!surface.is_empty());
            assert!(usize::from(entry.left) < dict.classes);
            assert!(usize::from(entry.right) < dict.classes);
            assert!(surface.iter().copied().all(drawable), "{}", text(&surface));
        }
    }
}

/// How many of the corpus's sentences the first conversion writes as a
/// person would, without one key pressed to correct it. Holds the score:
/// a change of the tables or the costs that makes it worse fails here.
#[test]
fn ordinary_sentences_convert_at_the_first_try() {
    let _alone = alone();
    let (mut right, mut all) = (0, 0);
    let (mut same, mut chars) = (0, 0);
    for line in CORPUS.lines().filter(|line| !line.starts_with('#')) {
        let (kana, wanted) = line.split_once('\t').expect("a reading and its writing");
        let mut composer = composer();
        type_in(&mut composer, kana);
        composer.key(ImeKey::Space);
        let shown = preedit(&composer);
        all += 1;
        if wanted.split('|').any(|writing| writing == shown) {
            right += 1;
        } else {
            println!("{shown}  wanted {wanted}");
        }
        let wanted = wanted.split('|').next().unwrap_or(wanted);
        chars += wanted.chars().count();
        same += shown
            .chars()
            .zip(wanted.chars())
            .filter(|(a, b)| a == b)
            .count();
    }
    println!("sentences {right}/{all}, characters in place {same}/{chars}");
    assert!(all >= 150, "{all} sentences");
    assert!(right * 100 >= all * 96, "{right} of {all}");
}

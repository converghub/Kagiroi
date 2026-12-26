//! The words Japanese input has from Mozc: that the notices that have to go
//! with them are there and can be read (`licences`), and that the engine
//! offers the words a person decided about in the order that was meant
//! (`tools/ime_mozc/reviewed.tsv`).

extern crate alloc;

#[path = "../src/ui/ime/mod.rs"]
#[allow(dead_code)]
pub mod ime;
#[path = "support/memo_routing.rs"]
pub mod memo_routing;
// Compile the editor with the very same dictionary and composition code
// that the input contract tests below exercise.
pub use memo_routing::{drivers, engine, index, scanline, storage, text, text_target, turns, ui};
#[path = "../src/shell/licences.rs"]
mod licences;

use ime::{Composer, ImeKey};
use licences::{LICENCES, print};

const DICT: &[u8] = include_bytes!("../assets/ime/dawn-ime.dict");
const REPORT: &str = include_str!("../assets/ime/dawn-ime.report.json");

/// Whether the dictionary of this tree was built with the words of Mozc.
fn embedded() -> bool {
    REPORT.contains("\"mozc-words.tsv\"")
}

fn printed(words: &[&str]) -> String {
    let words: Vec<Vec<char>> = words.iter().map(|word| word.chars().collect()).collect();
    let tokens: Vec<&[char]> = words.iter().map(Vec::as_slice).collect();
    let mut out = String::new();
    print(&tokens, |text| out.push_str(text));
    out
}

fn text(name: &str) -> &'static str {
    LICENCES
        .iter()
        .find(|licence| licence.name == name)
        .map(|licence| licence.text)
        .expect("a notice")
}

#[test]
fn every_notice_is_listed_and_printed_whole() {
    let list = printed(&["licences"]);
    let all = printed(&["licences", "all"]);
    for (index, licence) in LICENCES.iter().enumerate() {
        assert!(!licence.text.trim().is_empty(), "{}", licence.name);
        assert!(
            LICENCES[..index]
                .iter()
                .all(|other| other.name != licence.name)
        );
        assert!(list.contains(&format!("{}  {}\n", licence.name, licence.of)));
        assert!(all.contains(licence.text), "{}", licence.name);
        assert_eq!(
            printed(&["licences", licence.name]).trim_end(),
            licence.text.trim_end()
        );
    }
    for wrong in [
        &["licences", "none"][..],
        &["licences", "moz"][..],
        &["licences", "all", "extra"][..],
    ] {
        let said = printed(wrong);
        assert!(said.starts_with("licences: "), "{said}");
        assert!(
            said.ends_with("\n使い方: licences [<name>|all]\n"),
            "{said}"
        );
    }
}

#[test]
fn the_dictionary_carries_the_notices_that_are_shown() {
    let u32_at = |at: usize| u32::from_le_bytes(DICT[at..at + 4].try_into().unwrap()) as usize;
    let notices = std::str::from_utf8(&DICT[u32_at(60)..][..u32_at(64)]).expect("text");
    // The words of Mozc never come without their notice.
    if embedded() {
        assert_eq!(notices, format!("{}\n{}", text("ime"), text("mozc")));
    } else {
        assert_eq!(notices, text("ime"));
    }
}

#[test]
fn the_notice_of_mozc_has_its_holders_or_says_what_is_missing() {
    let mozc = text("mozc");
    for part in [
        "Nara Institute of Science\nand Technology.  All Rights Reserved.",
        "NO WARRANTY",
        "ICOT",
        "Public Domain Data",
        "modified version",
    ] {
        assert!(mozc.contains(part), "{part}");
    }
    let (_, rest) = mozc.split_once(" LICENSE\n").expect("the LICENSE");
    let (licence, _) = rest.split_once(" README.txt\n").expect("the README");
    let licence = licence.trim_end_matches('-');
    if licence.starts_with("NOT IN THIS BUILD.\n") {
        assert!(licence.contains("must not be distributed"));
    } else {
        // LICENSE.mozc, with the line feed before the next heading.
        assert_eq!(licence.len(), 5734 + 1);
    }
    assert!(!text("ime").contains("No other dictionary"));
}

/// The candidates of the first phrase, the one shown first.
fn candidates(kana: &str) -> (String, Vec<String>) {
    let mut composer = Composer::new();
    composer.set_enabled(true);
    for ch in kana.chars() {
        composer.key(ImeKey::Char(ch));
    }
    composer.key(ImeKey::Space);
    let best = composer.preedit().iter().collect();
    let total = composer.candidates().map_or(0, |view| view.total);
    let all = (0..total)
        .map(|_| {
            let view = composer.candidates().expect("a list");
            let shown = view.items[view.selected].text().iter().collect();
            composer.key(ImeKey::Space);
            shown
        })
        .collect();
    (best, all)
}

#[test]
fn explicit_words_come_after_the_everyday_word_and_are_still_offered() {
    if !embedded() {
        return;
    }
    for (kana, everyday, explicit) in [
        ("こうもん", "校門", "肛門"),
        ("しゃせい", "写生", "射精"),
        ("しきゅう", "支給", "子宮"),
        ("せいし", "静止", "精子"),
        ("せいこう", "成功", "性交"),
        ("せいき", "世紀", "性器"),
        ("ちかん", "置換", "痴漢"),
        ("どうてい", "同定", "童貞"),
        ("ほうけい", "方形", "包茎"),
        ("だいべん", "代弁", "大便"),
        ("かんちょう", "館長", "浣腸"),
        ("ようじょ", "養女", "幼女"),
        ("きとう", "祈祷", "亀頭"),
    ] {
        let (_, all) = candidates(kana);
        let at = |word: &str| all.iter().position(|one| one == word);
        let (first, then) = (at(everyday), at(explicit));
        assert!(first.is_some() && then.is_some(), "{kana}: {all:?}");
        assert!(first < then, "{kana}: {all:?}");
    }
}

#[test]
fn ordinary_words_that_are_converted_alone_are_not_put_together() {
    if !embedded() {
        return;
    }
    for (kana, word) in [
        ("ことば", "言葉"),
        ("ちょうさ", "調査"),
        ("いけん", "意見"),
        ("おかね", "お金"),
        ("かつどうが", "活動が"),
        ("げんいんが", "原因が"),
        ("かながわ", "神奈川"),
        ("こうもん", "校門"),
        ("さいびょうが", "再描画"),
        ("さんどぼっくす", "サンドボックス"),
    ] {
        assert_eq!(candidates(kana).0, word);
    }
}

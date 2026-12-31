//! Host tests of what the shell offers while a line is typed: the words
//! Tab offers and what they do, the list they open, the faint rest from
//! the history, the near name of a mistyped command and the fix Tab puts
//! in. Included by `shell_input_batch_contract_tests`.

use crate::assist::{self, MENU_ROWS, Menu};
use crate::completion::{self, Names, offer};

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn words(line: &str, names: &Names<'_>) -> Vec<String> {
    let line = chars(line);
    offer(&line, line.len(), names)
        .map(|offer| offer.choices.into_iter().map(|c| c.word).collect())
        .unwrap_or_default()
}

fn about(command: &str, sub: &str) -> &'static str {
    match (command, sub) {
        ("shell", "theme") => "テーマ",
        ("shell", _) => "何か",
        _ => "",
    }
}

fn menu(line: &str) -> Menu {
    let line = chars(line);
    let mut menu = Menu::open(offer(&line, line.len(), &Names::NONE).unwrap()).unwrap();
    assert!(menu.follow(&line, line.len()));
    menu
}

#[test]
fn the_words_tab_offers_come_with_what_they_do() {
    let line = chars("no");
    let got = offer(&line, 2, &Names::NONE).unwrap();
    assert_eq!(got.from, 0);
    let listed: Vec<(&str, &str)> = got
        .choices
        .iter()
        .map(|c| (c.word.as_str(), c.about.as_str()))
        .collect();
    assert_eq!(
        listed,
        [
            ("notify", "下のバーに通知を出す"),
            ("note", "ディスクに名前で残す文。版とゴミ箱つき"),
        ]
    );
    // The words behind a command, with what the table says of them.
    let names = Names {
        sub_about: about,
        ..Names::NONE
    };
    let line = chars("shell th");
    let got = offer(&line, line.len(), &names).unwrap();
    assert_eq!(got.from, 6);
    assert_eq!(
        got.choices
            .iter()
            .map(|c| (c.word.as_str(), c.about.as_str()))
            .collect::<Vec<_>>(),
        [("theme", "テーマ"), ("themes", "何か")]
    );
    // `help` takes a command name; an alias names its command.
    assert_eq!(words("help dm", &Names::NONE), ["dmesg"]);
    assert_eq!(words("gov st", &Names::NONE), ["status"]);
    // Nothing for an empty line, inside a word or behind a word that names
    // no command.
    assert!(offer(&[], 0, &Names::NONE).is_none());
    assert!(offer(&chars("theme"), 2, &Names::NONE).is_none());
    assert!(offer(&chars("nosuch "), 7, &Names::NONE).is_none());
}

#[test]
fn tab_offers_the_fixed_words_further_into_the_line() {
    let none = Names::NONE;
    assert_eq!(words("shell motion o", &none), ["on", "off"]);
    assert_eq!(
        words("shell theme font ", &none),
        ["cantarell", "inter", "mono"]
    );
    assert_eq!(words("shell theme pa", &none), ["paper"]);
    assert_eq!(words("shell side ", &none), ["left", "right", "hidden"]);
    assert_eq!(words("shell frame ", &none), ["auto", "desk", "bench"]);
    assert_eq!(words("shell tool light ", &none), ["on", "off"]);
    assert_eq!(
        words("shell panel frame ", &none),
        ["on", "off", "up", "down"]
    );
    assert_eq!(words("shell prompt time o", &none), ["on", "off"]);
    assert_eq!(words("hud dev t", &none), ["toggle"]);
    assert_eq!(words("term nerd s", &none), ["status"]);
    // A word the table does not follow offers nothing.
    assert!(words("shell custom ", &none).is_empty());
    assert!(words("echo a ", &none).is_empty());
    // Every path of the table starts with a word the command takes.
    let source = include_str!("../../src/shell/completion.rs");
    assert!(
        source
            .contains("(\"shell\", &[\"theme\", \"font\"], &[\"cantarell\", \"inter\", \"mono\"])")
    );
}

#[test]
fn tab_offers_the_names_the_shell_holds_and_quotes_those_with_blanks() {
    let notes = vec![
        "todo".to_string(),
        "旅の メモ".to_string(),
        "tips".to_string(),
    ];
    let trashed = vec!["old".to_string()];
    let files = vec!["a.txt".to_string(), "b.txt".to_string()];
    let names = Names {
        notes: &notes,
        trashed: &trashed,
        files: &files,
        here: &[],
        sub_about: about,
        aliases: &[],
    };
    assert_eq!(words("note show t", &names), ["todo", "tips"]);
    assert_eq!(
        words("note show ", &names),
        ["todo", "\"旅の メモ\"", "tips"]
    );
    assert_eq!(words("note rm \"", &names), ["\"旅の メモ\""]);
    assert_eq!(words("note restore ", &names), ["old"]);
    assert_eq!(words("memo t", &names), ["todo", "tips"]);
    assert_eq!(words("fs cat ", &names), ["a.txt", "b.txt"]);
    assert_eq!(words("fs rm b", &names), ["b.txt"]);
    // Not where a name does not go.
    assert!(words("note add ", &names).is_empty());
    assert!(words("fs write ", &names).is_empty());
}

#[test]
fn the_list_narrows_as_the_word_is_typed_and_closes_when_it_ends() {
    let mut list = menu("no");
    assert_eq!(list.chosen().word, "notify");
    list.step(false);
    assert_eq!(list.chosen().word, "note");
    // Typing narrows it and keeps the chosen word while it still fits.
    assert!(list.follow(&chars("not"), 3));
    assert_eq!(list.chosen().word, "note");
    assert!(list.follow(&chars("noti"), 4));
    assert_eq!(
        list.rows().map(|c| c.word.as_str()).collect::<Vec<_>>(),
        ["notify"]
    );
    assert_eq!(list.chosen().word, "notify");
    // Backspace widens it again.
    assert!(list.follow(&chars("no"), 2));
    assert_eq!(list.rows().count(), 2);
    // A blank ends the word, a word no name starts like closes it, and so
    // does the caret leaving the word.
    assert!(!list.clone().follow(&chars("no "), 3));
    assert!(!list.clone().follow(&chars("nox"), 3));
    assert!(!list.clone().follow(&chars("no"), 1));
    assert!(!list.clone().follow(&chars(""), 0));
}

#[test]
fn choosing_goes_around_the_ends_and_the_view_scrolls_by_six() {
    let mut list = menu("s");
    let (_, total) = list.window();
    assert!(total > MENU_ROWS, "{total}");
    assert_eq!(list.rows().count(), MENU_ROWS);
    list.step(true);
    assert_eq!(list.chosen_row(), MENU_ROWS - 1);
    assert_eq!(list.window(), (total - MENU_ROWS, total));
    list.step(false);
    assert_eq!(list.window().0, 0);
    assert_eq!(list.chosen_row(), 0);
    for _ in 0..MENU_ROWS {
        list.step(false);
    }
    assert_eq!(list.window().0, 1);
    assert_eq!(list.chosen_row(), MENU_ROWS - 1);
}

#[test]
fn accepting_puts_the_chosen_word_in_and_the_rest_shows_what_it_adds() {
    let mut list = menu("no");
    list.step(false);
    let line = chars("no");
    assert_eq!(list.rest(&line, 2), chars("te"));
    let (after, caret) = list.accept(&line, 2);
    assert_eq!(after.iter().collect::<String>(), "note ");
    assert_eq!(caret, 5);
    // What stands behind the caret stays, without a blank put before it.
    let line = chars("s x");
    let mut list = Menu::open(offer(&line, 1, &Names::NONE).unwrap()).unwrap();
    assert!(list.follow(&line, 1));
    let (after, caret) = list.accept(&line, 1);
    assert_eq!(
        after.iter().collect::<String>(),
        format!("{} x", list.chosen().word)
    );
    assert_eq!(caret, list.chosen().word.chars().count());
    // One word does not open a list: Tab completes it in place.
    assert!(Menu::open(offer(&chars("dme"), 3, &Names::NONE).unwrap()).is_none());
}

#[test]
fn the_faint_rest_is_the_newest_line_of_the_history_that_goes_on() {
    let history: Vec<Vec<char>> = ["theme dark", "theme light", "ps", "theme"]
        .iter()
        .map(|line| chars(line))
        .collect();
    let rest = |line: &str| {
        assist::history_rest(history.iter().map(Vec::as_slice), &chars(line))
            .map(|rest| rest.iter().collect::<String>())
    };
    assert_eq!(rest("th").as_deref(), Some("eme"));
    assert_eq!(rest("theme ").as_deref(), Some("light"));
    assert_eq!(rest("theme d").as_deref(), Some("ark"));
    // Nothing that goes on: the whole line, a line no entry starts with,
    // and an empty line.
    assert_eq!(rest("theme light"), None);
    assert_eq!(rest("x"), None);
    assert_eq!(rest(""), None);
    // One word at a time: the blanks before it and the word.
    assert_eq!(assist::one_word(&chars(" light extra")), 6);
    assert_eq!(assist::one_word(&chars("eme dark")), 3);
    assert_eq!(assist::one_word(&chars("")), 0);
}

#[test]
fn a_mistyped_command_gets_its_nearest_name_and_far_words_none() {
    let near = |word: &str| completion::near_name(&chars(word));
    assert_eq!(near("thme"), Some("theme"));
    assert_eq!(near("THME"), Some("theme"));
    assert_eq!(near("hepl"), Some("help"), "two neighbors swapped");
    assert_eq!(near("claer"), Some("clear"));
    assert_eq!(near("dmseg"), Some("dmesg"));
    assert_eq!(near("pss"), Some("ps"));
    // A command's own name before an alias as near (`s` is `spawn`), and
    // of those the first in the table.
    assert_eq!(near("ls"), Some("fs"));
    // Too far, or a short word that would reach every short name.
    assert_eq!(near("zzzzz"), None);
    assert_eq!(near("xyz"), None);
    assert_eq!(near("theeeeme"), None);
    assert_eq!(near("てま"), None);
    assert_eq!(near(""), None);
}

#[test]
fn tab_after_the_error_puts_in_the_line_with_the_near_name() {
    let (line, range) = assist::fixed_line(&chars("thme light"), &chars("thme"), "theme").unwrap();
    assert_eq!(line.iter().collect::<String>(), "theme light");
    assert_eq!(range, 0..5);
    let (line, range) = assist::fixed_line(&chars("  hepl  x"), &chars("hepl"), "help").unwrap();
    assert_eq!(line.iter().collect::<String>(), "  help  x");
    assert_eq!(range, 2..6);
    // Only a line that starts with that word.
    assert!(assist::fixed_line(&chars("echo thme"), &chars("thme"), "theme").is_none());
    assert_eq!(
        crate::outcome::unknown("thme", Some(&assist::near_hint("theme"))),
        "thme というコマンドはありません。\nもしかして theme\u{3000}Tab で直す\n"
    );
}

#[test]
fn the_bar_says_how_to_go_on() {
    assert_eq!(
        assist::hint(true, true, false),
        "↑↓ 選ぶ\u{3000}Enter 受け入れる\u{3000}Esc 閉じる"
    );
    assert_eq!(assist::hint(false, true, false), "→ 受け入れる");
    assert_eq!(assist::hint(false, false, true), "Tab で直す");
    assert_eq!(assist::hint(false, false, false), "");
}

#[test]
fn the_places_a_program_can_be_held_to_say_what_they_allow() {
    assert_eq!(words("run --o", &Names::NONE), ["--only"]);
    assert_eq!(words("pkg run --a", &Names::NONE), ["--allow"]);
    for line in ["run --only ", "pkg run --allow "] {
        assert_eq!(
            words(line, &Names::NONE),
            ["home:ro", "home:rw", "work:ro", "work:rw", "tmp:rw", "none"]
        );
    }
    // Behind a comma, the places not named yet; the whole word is replaced.
    let line = chars("run --only home:ro,t");
    let got = offer(&line, line.len(), &Names::NONE).unwrap();
    assert_eq!(got.from, 11);
    assert_eq!(
        got.choices
            .iter()
            .map(|c| (c.word.as_str(), c.about.as_str()))
            .collect::<Vec<_>>(),
        [(
            "home:ro,tmp:rw",
            "自分のファイル（読むだけ）・一時ファイル（読み書き）"
        )]
    );
    assert!(words("run --only home:ro,h", &Names::NONE).is_empty());
    // The program's own words are its own.
    assert!(words("run --only none ", &Names::NONE).is_empty());
}

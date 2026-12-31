//! Which lines the system's shell runs, and the folder a terminal is in.

use crate::shell_line::{self, folder, folder_from, label, shown};
use crate::{chain, completion};

fn takes(line: &[char]) -> bool {
    shell_line::takes(line, &program)
}

fn takes_all(line: &[char]) -> bool {
    shell_line::takes_all(line, &program)
}

/// The programs of this system.
fn program(name: &str) -> bool {
    ["git", "python3", "date"].contains(&name) || name.contains('/')
}

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

#[test]
fn a_line_of_basic_commands_goes_to_the_shell_whole() {
    for line in [
        "ls",
        "  ls -la *.txt",
        "cd /home && ls | wc -l",
        "ls|wc",
        "git log | head -3",
        "./a.sh && ls",
        "ls > 'a b'",
        "mkdir a; echo x > a/b",
        "grep a f || echo none",
        "cp a b && git status",
        "echo a > folder/file",
    ] {
        assert!(takes(&chars(line)) && takes_all(&chars(line)), "{line}");
        assert_eq!(
            crate::pipe::plan(&chars("ls | sort > a"), false),
            crate::pipe::Plan::Plain
        );
    }
    // Joined with one of the desktop's own, each is run by whom it belongs to.
    for line in [
        "git pull; update",
        "ls; update",
        "cd x && pkg list",
        "ls && ps",
    ] {
        assert!(takes(&chars(line)) && !takes_all(&chars(line)), "{line}");
        let (_, first) = chain::pieces(&chars(line)).remove(0);
        assert!(takes(&chars(line)[first]));
    }
    for line in [
        "",
        "help",
        "fs ls",
        "run ls",
        "echo hi",
        "echo a > name",
        "echo 'a > b/c'",
        "lsx",
        "date",
        "less a",
    ] {
        assert!(!takes(&chars(line)), "{line}");
    }
    assert_eq!(label(&chars(" ls -l")), "ls");
}

/// What Tab and `help` say of them is what the program says of itself.
#[test]
fn the_basic_commands_are_those_of_the_package() {
    let rows: Vec<Vec<&str>> = include_str!("../../../../apps/commands/names.txt")
        .lines()
        .map(|row| row.split('\t').take(3).collect())
        .collect();
    let own = |name: &str| {
        completion::COMMANDS
            .iter()
            .any(|c| c.names().any(|n| n == name))
    };
    let listed: Vec<Vec<&str>> = completion::BASICS
        .iter()
        .filter(|command| !["cd", "pwd"].contains(&command.name))
        .map(|command| vec![command.name, command.about, command.usage])
        .collect();
    let brought: Vec<_> = rows.into_iter().filter(|row| !own(row[0])).collect();
    assert_eq!(listed, brought);
    assert!(completion::help(None).contains("基本の命令: cd pwd ls "));
    // A browser session takes the same words for its Linux terminal.
    for command in completion::BASICS {
        assert!(crate::browser_words::is_basic(command.name));
        let said = crate::browser_words::help(Some(command.name), true);
        assert!(said.contains(&format!("  {}\n", command.about)), "{said}");
    }
    assert_eq!(completion::near_name(&chars("mkdri")), Some("mkdir"));
}

/// Tab behind a basic command completes what lies in the terminal's folder.
#[test]
fn tab_completes_the_names_in_the_folder() {
    let here = [
        ".git/",
        "a b.txt",
        "notes.txt",
        "photos/",
        "photos/x.png",
        "photos/.hid",
    ]
    .map(String::from);
    let names = completion::Names {
        here: &here,
        ..completion::Names::NONE
    };
    let words = |line: &str| -> Vec<String> {
        completion::offer(&chars(line), line.chars().count(), &names)
            .map(|offer| offer.choices.into_iter().map(|c| c.word).collect())
            .unwrap_or_default()
    };
    assert_eq!(words("cat "), ["a\\ b.txt", "notes.txt", "photos/"]);
    assert_eq!(words("cat a\\ b"), ["a\\ b.txt"]);
    assert_eq!(words("cp notes.txt pho"), ["photos/"]);
    assert_eq!(words("ls photos/"), ["photos/x.png"]);
    assert_eq!(words("ls photos/."), ["photos/.hid"]);
    assert_eq!(words("ls ."), [".git/"]);
    assert_eq!(words("cd "), ["photos/"]);
    assert_eq!(words("ls | gr"), ["grep"]);
    assert_eq!(words("ls >no"), ["notes.txt"]);
    assert!(words("echo a").is_empty() && words("cat zz").is_empty());
    let insert = |line: &str| completion::complete_with(&chars(line), line.chars().count(), &names);
    let missing = |text: &str| completion::Completion::Insert(chars(text));
    // Into a folder it goes on; behind a file comes the next word.
    assert_eq!(insert("cd ph"), missing("otos/"));
    assert_eq!(insert("cat no"), missing("tes.txt "));
}

/// What stands behind `files` names a folder as it does behind `cd`.
#[test]
fn a_folder_is_named_from_where_the_terminal_is() {
    for (here, said, folder) in [
        ("/home", "写真", "/home/写真"),
        ("/home/写真", "../絵/", "/home/絵"),
        ("/home/写真", "~", "/home"),
        ("/media", "~/写真/./旅行", "/home/写真/旅行"),
        ("/home/写真", "/media//usb", "/media/usb"),
        ("/home", "../../..", "/"),
        ("/home", "~x", "/home/~x"),
    ] {
        assert_eq!(folder_from(here, said), folder, "{said} in {here}");
    }
}

#[test]
fn the_prompt_says_where_the_terminal_is_when_that_is_not_home() {
    for (place, words) in [
        ("/home", None),
        ("/home/写真", Some("~/写真")),
        ("/home/a/b/c", Some("~/a/b/c")),
        ("/home/a/b/c/d", Some("…/c/d")),
        ("/homes", Some("/homes")),
        ("/", Some("/")),
    ] {
        assert_eq!(shown(place).as_deref(), words, "{place}");
    }
    assert_eq!(folder("/home/a b").as_deref(), Some("/home/a b"));
    assert_eq!(folder("home"), None);
    assert_eq!(folder("/home/\u{1b}[2J"), None);
    assert_eq!(folder(&format!("/{}", "a".repeat(600))), None);
}

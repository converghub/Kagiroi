//! Host tests of the shell's command table, Tab completion, pipes, pages,
//! edit line and the lines `fs cat` numbers. Included by
//! `shell_input_batch_contract_tests`.

use crate::cat_lines::{LineRange, numbered, split_target};
use crate::completion::{self, Completion, complete};
use crate::pager::Pages;
use crate::pipe::{self, Plan, Stage};

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

/// The line after Tab with the caret at `|`, the caret marked again.
fn tab(line: &str) -> String {
    let caret = line.chars().position(|ch| ch == '|').unwrap();
    let mut line = chars(line);
    line.remove(caret);
    match complete(&line, caret) {
        Completion::Nothing => "nothing".to_string(),
        Completion::Choose(options) => options.join(","),
        Completion::Insert(missing) => {
            line.splice(caret..caret, missing.iter().copied());
            line.insert(caret + missing.len(), '|');
            line.into_iter().collect()
        }
    }
}

#[test]
fn tab_completes_the_command_or_its_first_word_and_deletes_nothing() {
    assert_eq!(tab("hu|"), "hud |");
    assert_eq!(tab("  hu|"), "  hud |");
    assert_eq!(tab("th| da"), "theme| da");
    assert_eq!(tab("theme da|"), "theme dark |");
    assert_eq!(tab("shell theme pap|"), "shell theme paper |");
    assert_eq!(tab("shell motion o|"), "on,off");
    assert_eq!(tab("theme| da"), "theme");
    assert_eq!(tab("th|eme da"), "nothing", "inside a word");
    assert_eq!(tab("|"), "nothing");
    assert_eq!(tab("nosuch |"), "nothing");
    assert_eq!(tab("storage persist|"), "storage persist-|");
    assert_eq!(tab("storage persist-|"), "persist-write,persist-read");
    assert_eq!(tab("help dme|"), "help dmesg |");
    // An alias is taken as its command.
    assert_eq!(tab("gov st|"), "gov status |");
    // Every typed character is still there afterwards, wherever the caret is.
    for line in ["theme dark", "s", "fs w", "shell keyboard j", "echo a b"] {
        let typed = chars(line);
        for caret in 0..=typed.len() {
            if let Completion::Insert(missing) = complete(&typed, caret) {
                let mut after = typed.clone();
                after.splice(caret..caret, missing.iter().copied());
                after.drain(caret..caret + missing.len());
                assert_eq!(after, typed);
            }
        }
    }
}

#[test]
fn a_japanese_word_is_no_command_and_completes_to_none() {
    for command in completion::COMMANDS {
        for name in command.names() {
            assert!(completion::named(&chars(name)).is_some());
            // The hiragana and the kanji whose low bytes spell the name.
            for base in [0x3000u32, 0x4e00] {
                let twin: Vec<char> = name
                    .chars()
                    .map(|ch| char::from_u32(base + ch as u32).unwrap())
                    .collect();
                assert!(completion::named(&twin).is_none(), "{name}");
                assert!(!completion::word_is(&twin, name));
                assert!(!completion::word_is_ascii_ci(&twin, name));
                assert_eq!(complete(&twin, twin.len()), Completion::Nothing);
            }
        }
    }
    assert!(completion::word_is_ascii_ci(&chars("StAtUs"), "status"));
    assert!(!completion::word_is(&chars("stat"), "status"));
    assert!(!completion::word_is(&chars("statuses"), "status"));
}

/// Every first word the dispatcher has a branch for.
fn dispatched() -> Vec<String> {
    let sources = [
        include_str!("../../src/shell/commands/dispatch.rs"),
        include_str!("../../src/shell/commands/dispatch_helpers/network_commands.rs"),
        include_str!("../../src/shell/commands/dispatch_helpers/proc_surface_commands.rs"),
        include_str!("../../src/shell/commands/dispatch_helpers/spawn_import_commands.rs"),
        include_str!("../../src/shell/commands/dispatch_helpers/system_ui_commands.rs"),
    ];
    let mut names: Vec<String> = sources
        .iter()
        .flat_map(|source| source.split("token_eq(c0, \"").skip(1))
        // Lines that are a person's own text are read whole before that.
        .chain(
            include_str!("../../src/shell/commands/note_commands.rs")
                .split("root.iter().copied().eq(\"")
                .skip(1),
        )
        .chain(
            include_str!("../../src/shell/commands/dispatch_helpers/run_command.rs")
                .split("command_rest(line, \"")
                .skip(1),
        )
        .map(|rest| rest.split('"').next().unwrap().to_string())
        .filter(|name| !name.ends_with('\\'))
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn the_table_behind_help_and_tab_is_what_the_dispatcher_runs() {
    let mut listed: Vec<String> = completion::COMMANDS
        .iter()
        .flat_map(|command| command.names())
        .map(str::to_string)
        .collect();
    let count = listed.len();
    listed.sort();
    listed.dedup();
    assert_eq!(listed.len(), count, "a word names one command");
    assert_eq!(listed, dispatched());
    let all = completion::help(None);
    for command in completion::COMMANDS {
        let one = completion::help(Some(&chars(command.name)));
        assert!(
            one.starts_with(&format!("使い方: {}", command.name)),
            "{one}"
        );
        // What it does is said in Japanese.
        assert!(
            command.about.chars().any(|ch| ch as u32 > 0x3000),
            "{}",
            command.about
        );
        assert!(
            all.contains(&format!(" {}", command.name)),
            "{}",
            command.name
        );
    }
    assert!(completion::help(Some(&chars("surf2"))).contains("surf2 というコマンドはありません"));
}

#[test]
fn no_word_is_rewritten_into_a_command_but_the_harness_line_that_lost_its_start() {
    // `s` is what the table says it is.
    assert_eq!(completion::named(&['s']).unwrap().name, "spawn");
}

fn plan(line: &str) -> Plan {
    pipe::plan(&chars(line), false)
}

fn grep(text: &str, without: bool, any_case: bool) -> Stage {
    Stage::Grep {
        text: text.to_string(),
        without,
        any_case,
    }
}

#[test]
fn a_pipe_is_read_for_commands_that_print_and_refused_honestly_otherwise() {
    assert_eq!(plan("help | less"), Plan::Piped(5, vec![Stage::Less], None));
    assert_eq!(
        plan("ps | grep -i -v run | less"),
        Plan::Piped(3, vec![grep("run", true, true), Stage::Less], None)
    );
    assert_eq!(
        plan("log stats | grep 'a  b'"),
        Plan::Piped(10, vec![grep("a  b", false, false)], None)
    );
    assert_eq!(plan("echo a b"), Plan::Plain);
    assert_eq!(plan("echo 'a | b'"), Plan::Plain);
    assert_eq!(
        plan("echo it's | less"),
        Plan::Piped(10, vec![Stage::Less], None)
    );
    assert_eq!(
        plan("win list | grep term"),
        Plan::Piped(9, vec![grep("term", false, false)], None)
    );
    for refused in [
        "ps | wc -c",
        "ps | head -n x",
        "ps | grep a | sort | uniq",
        "ps | less > out",
        "ps > a b",
        "ps > note:diary",
        "> out",
        "ps >",
        "poweroff > out",
        "ps |",
        "| less",
        "ps | grep",
        "ps | grep a b",
        "ps | less | grep a",
        "ps | less now",
        "spawn win | less",
        "poweroff | less",
        "win next | less",
        "log stream | grep a",
    ] {
        let Plan::Refused(why) = plan(refused) else {
            panic!("{refused} is not refused");
        };
        assert!(why.starts_with("shell: ") && why.ends_with('\n'), "{why}");
    }
}

#[test]
fn the_new_steps_count_sort_and_cut_and_two_of_them_go_together() {
    assert_eq!(
        plan("ps | grep x | head -n 5"),
        Plan::Piped(3, vec![grep("x", false, false), Stage::Head(5)], None)
    );
    assert_eq!(
        plan("ps | tail -3"),
        Plan::Piped(3, vec![Stage::Tail(3)], None)
    );
    assert_eq!(
        plan("ps | head"),
        Plan::Piped(3, vec![Stage::Head(10)], None)
    );
    assert_eq!(
        plan("ps | sort | uniq | less"),
        Plan::Piped(3, vec![Stage::Sort, Stage::Uniq, Stage::Less], None)
    );
    assert_eq!(
        plan("ps | wc -l"),
        Plan::Piped(3, vec![Stage::Wc { lines: true }], None)
    );
    let text = "b\na\nb\nb\nc\n";
    let run = |stages: &[Stage]| pipe::passed(text, stages).0;
    assert_eq!(run(&[Stage::Head(2)]), "b\na\n");
    assert_eq!(run(&[Stage::Tail(2)]), "b\nc\n");
    assert_eq!(run(&[Stage::Tail(9)]), text);
    assert_eq!(run(&[Stage::Sort]), "a\nb\nb\nb\nc\n");
    assert_eq!(run(&[Stage::Uniq]), "b\na\nb\nc\n");
    assert_eq!(run(&[Stage::Sort, Stage::Uniq]), "a\nb\nc\n");
    assert_eq!(run(&[Stage::Wc { lines: true }]), "5\n");
    assert_eq!(run(&[Stage::Wc { lines: false }]), "5 5 10\n");
    assert_eq!(
        run(&[grep("b", false, false), Stage::Wc { lines: true }]),
        "3\n"
    );
}

#[test]
fn the_output_is_written_to_a_file_without_colors_and_the_block_says_how_much() {
    let to = |name: &str, append: bool| {
        Some(pipe::Target {
            name: name.to_string(),
            append,
        })
    };
    assert_eq!(plan("ps > out"), Plan::Piped(3, vec![], to("out", false)));
    assert_eq!(plan("ps >> out"), Plan::Piped(3, vec![], to("out", true)));
    assert_eq!(plan("ps >out"), Plan::Piped(3, vec![], to("out", false)));
    assert_eq!(
        plan("echo a > 'my.txt'"),
        Plan::Piped(7, vec![], to("my.txt", false))
    );
    assert_eq!(
        plan("ps | grep x | head -n 5 >> log"),
        Plan::Piped(
            3,
            vec![grep("x", false, false), Stage::Head(5)],
            to("log", true)
        )
    );
    // In quotes it is text; behind a command whose words are its own too.
    assert_eq!(plan("echo '>' a"), Plan::Plain);
    assert_eq!(plan("fs write a b > c"), Plan::Plain);
    assert_eq!(plan("run ls > out"), Plan::Plain);
    // `run` reads its own line for the file.
    assert_eq!(
        pipe::redirect_of("ls -l >> list"),
        Ok((String::from("ls -l "), to("list", true)))
    );
    assert_eq!(
        pipe::redirect_of("ls '>' x"),
        Ok((String::from("ls '>' x"), None))
    );
    assert!(pipe::redirect_of("> list").is_err());
    // The colors go; the count is of lines.
    assert_eq!(
        pipe::without_escapes("\u{1b}[1;31mred\u{1b}[0m \u{1b}]0;title\u{7}x\n"),
        "red x\n"
    );
    let target = pipe::Target {
        name: "out".to_string(),
        append: false,
    };
    assert_eq!(
        pipe::written_words(&target, 1204),
        "out に 1,204 行を書きました\n"
    );
    let target = pipe::Target {
        append: true,
        ..target
    };
    assert_eq!(pipe::written_words(&target, 3), "out に 3 行を足しました\n");
    assert_eq!(pipe::WRITE_MAX, 64 * 1024);
}

#[test]
fn a_bar_in_text_of_the_commands_own_is_text() {
    for text in [
        "shell custom load Load | Frames: fps | less",
        "shell app files Files | spawn-elf /bin/files",
        "fs write todo buy | less",
        "notify a | less",
        "storage persist-write x a | less",
        // Commands this build has no branch for are never read for pipes.
        "note add a | less",
        "run git log | less",
        // What is not for `less` or `grep` is a program's own argument.
        "spawn-elf-path /bin/sh a | b",
    ] {
        assert_eq!(plan(text), Plan::Plain, "{text}");
    }
    assert_eq!(pipe::plan(&chars("ps | less"), true), Plan::Plain);
    assert_eq!(
        plan("shell show | less"),
        Plan::Piped(11, vec![Stage::Less], None)
    );
}

#[test]
fn quotes_hold_words_together_and_an_apostrophe_is_one() {
    let words = |line: &str| pipe::unquoted(&chars(line));
    assert_eq!(words("a 'b  c' \"d e\""), ["a", "b  c", "d e"]);
    assert_eq!(words("it's 'open a"), ["it's", "'open", "a"]);
    assert_eq!(words("x\"y z\""), ["x\"y", "z\""]);
    assert_eq!(words("日本 '語 字'"), ["日本", "語 字"]);
    assert_eq!(words("''"), [""]);
    assert!(words("  ").is_empty());
}

#[test]
fn the_steps_narrow_what_was_printed_and_it_is_kept_while_they_run() {
    let printed = pipe::captured(|| {
        // Output knows it goes into a pipe: `fs cat` leaves its colors out.
        assert!(pipe::capturing());
        assert!(pipe::keep("Alpha\nbeta\n日本語\n".as_bytes()));
    });
    assert!(!pipe::capturing());
    assert!(!pipe::keep(b"not any more"));
    let (text, paged) = pipe::passed(&printed, &[grep("a", false, false)]);
    assert_eq!((text.as_str(), paged), ("Alpha\nbeta\n", false));
    let (text, paged) = pipe::passed(&printed, &[grep("A", false, true), Stage::Less]);
    assert_eq!((text.as_str(), paged), ("Alpha\nbeta\n", true));
    let (text, _) = pipe::passed(&printed, &[grep("本", false, false)]);
    assert_eq!(text, "日本語\n");
    let (text, _) = pipe::passed(&printed, &[grep("a", true, false)]);
    assert_eq!(text, "日本語\n");
    // More than is kept says so instead of ending without a sign.
    let long = pipe::captured(|| {
        for _ in 0..300 {
            assert!(pipe::keep(&[b'x'; 1024]));
        }
    });
    assert!(long.ends_with("[the rest of the output was not kept]\n"));
}

#[test]
fn pages_hold_whole_lines_and_every_line_comes_once() {
    let width = |ch: char| if ch.is_ascii() { 1 } else { 2 };
    let text: String = (0..20).map(|n| format!("line {n}\n")).collect();
    let mut pages = Pages::new(chars(&text));
    let mut seen = String::new();
    while !pages.done() {
        let page: String = pages.next(6, 80, width).iter().collect();
        assert!(page.lines().count() <= 6);
        seen.push_str(&page);
    }
    assert_eq!(seen, text);
    assert_eq!(pages.lines(), (20, 20));
    // A line that wraps takes the rows it wraps to.
    let mut pages = Pages::new(chars("aaaaaaaaaa\nb\nc\n"));
    let page: String = pages.next(2, 5, width).iter().collect();
    assert_eq!(page, "aaaaaaaaaa\n");
    // A line taller than the page is still shown, and alone.
    let mut pages = Pages::new(chars("日本語日本語\nx"));
    let page: String = pages.next(1, 4, width).iter().collect();
    assert_eq!(page, "日本語日本語\n");
    assert_eq!(pages.lines(), (1, 2));
    let page: String = pages.next(1, 4, width).iter().collect();
    assert_eq!(page, "x");
    assert!(pages.done());
}

#[test]
fn the_pager_shows_through_a_line_and_finds_and_places_its_lines() {
    use crate::pager::{position_words, view_lines};
    let width = |ch: char| if ch.is_ascii() { 1 } else { 2 };
    let text: String = (1..=30).map(|n| format!("row {n}\n")).collect();
    let mut pages = Pages::new(chars(&text));
    let first: String = pages.next(5, 80, width).iter().collect();
    assert_eq!(first.lines().count(), 5);
    // Through a line further down: the lines up to it, whole, once.
    let more: String = pages.through(11).iter().collect();
    assert_eq!(more.lines().next(), Some("row 6"));
    assert_eq!(more.lines().last(), Some("row 12"));
    assert_eq!(pages.lines(), (12, 30));
    assert!(pages.through(3).is_empty());
    // A search not minding case, every match by its line (from 0).
    let found = Pages::new(chars("Alpha a\nbeta\nALPHA alpha\n")).matches(&chars("alpha"));
    assert_eq!(found, vec![0, 2, 2]);
    assert!(pages.matches(&chars("")).is_empty());
    assert_eq!(
        pages.matches(&chars("row 2")),
        vec![1, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28]
    );
    // The rows of the lines shown, a long one wrapped.
    let mut wrapped = Pages::new(chars("aaaaaaaaaa\nb\n日本語\n"));
    let _ = wrapped.rest();
    assert!(wrapped.done());
    assert_eq!(wrapped.shown_rows(4, width), vec![3, 1, 2]);
    // The lines a view shows, the text starting at row 0.
    let rows = [3, 1, 2, 1];
    assert_eq!(view_lines(&rows, 0, 2), Some((1, 1)));
    assert_eq!(view_lines(&rows, 2, 3), Some((1, 3)));
    assert_eq!(view_lines(&rows, -5, 6), Some((1, 1)));
    assert_eq!(view_lines(&rows, 7, 3), None);
    assert_eq!(position_words(120, 160, 1204), "120–160 / 1,204 行");
}

#[test]
fn the_edit_line_takes_text_in_and_out_at_any_place() {
    use crate::line_edit::{ensure_line_storage, insert_text, remove_text};
    let mut line = Vec::new();
    ensure_line_storage(&mut line);
    let (mut len, mut cursor) = (0, 0);
    let text = |line: &[char], len: usize| line[..len].iter().collect::<String>();
    assert!(insert_text(
        &mut line,
        &mut len,
        &mut cursor,
        &chars("日語")
    ));
    cursor = 1;
    assert!(insert_text(&mut line, &mut len, &mut cursor, &chars("本")));
    assert_eq!((text(&line, len).as_str(), cursor), ("日本語", 2));
    // More than the buffer held, at the end and at once.
    cursor = len;
    let long = vec!['x'; 1000];
    assert!(insert_text(&mut line, &mut len, &mut cursor, &long));
    assert_eq!((len, cursor), (1003, 1003));
    remove_text(&mut line, &mut len, &mut cursor, 3, 5000);
    assert_eq!((text(&line, len).as_str(), cursor), ("日本語", 3));
    remove_text(&mut line, &mut len, &mut cursor, 0, 1);
    assert_eq!((text(&line, len).as_str(), cursor), ("本語", 0));
    remove_text(&mut line, &mut len, &mut cursor, 2, 2);
    assert_eq!((text(&line, len).as_str(), cursor), ("本語", 2));
}

/// A line being edited, as the shell loop holds it, with the caret at `|`.
struct Editing {
    line: Vec<char>,
    cursor: usize,
    edits: crate::line_edit::LineEdits,
}

impl Editing {
    fn new(text: &str) -> Self {
        let cursor = text.chars().position(|ch| ch == '|').unwrap();
        Self {
            line: text.chars().filter(|ch| *ch != '|').collect(),
            cursor,
            edits: crate::line_edit::LineEdits::new(),
        }
    }

    fn shown(&self) -> String {
        let mut text = self.line.clone();
        text.insert(self.cursor, '|');
        text.into_iter().collect()
    }

    /// What step_input does for a typed character.
    fn type_char(&mut self, ch: char) {
        self.edits.interrupt(true, false);
        self.edits
            .record(&self.line, self.cursor, crate::line_edit::EditKind::Typing);
        self.line.insert(self.cursor, ch);
        self.cursor += 1;
    }

    /// What step_input does for a kill key, on a line kept or not.
    fn kill(&mut self, key: &str, keep: bool) {
        use crate::line_edit::{EditKind, KillSide, word_end_index, word_left_index};
        self.edits.interrupt(false, true);
        let len = self.line.len();
        let (from, to, side) = match key {
            "Ctrl+K" => (self.cursor, len, KillSide::After),
            "Ctrl+U" => (0, self.cursor, KillSide::Before),
            "Ctrl+W" => (
                word_left_index(&self.line, len, self.cursor),
                self.cursor,
                KillSide::Before,
            ),
            "Alt+D" => (
                self.cursor,
                word_end_index(&self.line, len, self.cursor),
                KillSide::After,
            ),
            other => panic!("{other}"),
        };
        if to > from {
            self.edits.record(&self.line, self.cursor, EditKind::Other);
        }
        self.edits.kill(&self.line[from..to], side, keep);
        self.line.drain(from..to);
        self.cursor = from;
    }

    fn yank(&mut self) {
        self.edits.interrupt(false, false);
        let text = self.edits.killed().to_vec();
        if !text.is_empty() {
            self.edits
                .record(&self.line, self.cursor, crate::line_edit::EditKind::Other);
            self.line
                .splice(self.cursor..self.cursor, text.iter().copied());
            self.cursor += text.len();
        }
    }

    fn moved(&mut self, to: usize) {
        self.edits.interrupt(false, false);
        self.cursor = to;
    }

    fn undo(&mut self) -> bool {
        self.edits.interrupt(false, false);
        match self.edits.undo(&self.line, self.cursor) {
            Some((line, cursor)) => {
                (self.line, self.cursor) = (line, cursor);
                true
            }
            None => false,
        }
    }

    fn redo(&mut self) -> bool {
        self.edits.interrupt(false, false);
        match self.edits.redo(&self.line, self.cursor) {
            Some((line, cursor)) => {
                (self.line, self.cursor) = (line, cursor);
                true
            }
            None => false,
        }
    }
}

#[test]
fn ctrl_u_takes_only_what_is_before_the_caret_and_ctrl_y_puts_it_back() {
    let mut edit = Editing::new("echo hello| world");
    edit.kill("Ctrl+U", true);
    assert_eq!(edit.shown(), "| world");
    edit.moved(6);
    edit.yank();
    assert_eq!(edit.shown(), " worldecho hello|");
}

#[test]
fn kills_one_after_the_other_are_one_text_and_another_key_starts_anew() {
    // Ctrl+W twice: what the second takes goes in front of the first's.
    let mut edit = Editing::new("fs cat notes.txt|");
    edit.kill("Ctrl+W", true);
    edit.kill("Ctrl+W", true);
    assert_eq!(edit.shown(), "fs cat |");
    assert_eq!(edit.edits.killed().iter().collect::<String>(), "notes.txt");
    // Ctrl+K after Ctrl+U keeps both, in the order of the line.
    let mut edit = Editing::new("abc|def");
    edit.kill("Ctrl+U", true);
    edit.kill("Ctrl+K", true);
    assert_eq!(edit.edits.killed().iter().collect::<String>(), "abcdef");
    // A move between them: the second kill has a text of its own.
    let mut edit = Editing::new("one two |three");
    edit.kill("Ctrl+K", true);
    edit.moved(4);
    edit.kill("Alt+D", true);
    assert_eq!(edit.shown(), "one | ");
    assert_eq!(edit.edits.killed().iter().collect::<String>(), "two");
}

#[test]
fn a_line_that_stays_out_of_the_history_leaves_no_killed_text() {
    let mut edit = Editing::new("echo kept|");
    edit.kill("Ctrl+W", true);
    assert_eq!(edit.edits.killed().iter().collect::<String>(), "kept");
    let mut secret = Editing::new("note add plan secret|");
    secret.edits = core::mem::take(&mut edit.edits);
    secret.kill("Ctrl+W", false);
    assert!(secret.edits.killed().is_empty());
    secret.yank();
    assert_eq!(secret.shown(), "note add plan |");
    // Entered, a line that stays out of the history forgets the killed text
    // too; any other keeps it for the next line.
    let mut edits = crate::line_edit::LineEdits::new();
    edits.kill(&chars("word"), crate::line_edit::KillSide::Before, true);
    edits.forget_line(true);
    assert_eq!(edits.killed(), chars("word").as_slice());
    assert_eq!(edits.undo_steps(), 0);
    edits.forget_line(false);
    assert!(edits.killed().is_empty());
}

#[test]
fn undo_goes_back_step_by_step_and_redo_forward_again() {
    let mut edit = Editing::new("|");
    for ch in "echo".chars() {
        edit.type_char(ch);
    }
    edit.moved(4);
    for ch in " hi".chars() {
        edit.type_char(ch);
    }
    edit.kill("Ctrl+W", true);
    assert_eq!(edit.shown(), "echo |");
    // Each run of typing is one step.
    assert!(edit.undo());
    assert_eq!(edit.shown(), "echo hi|");
    assert!(edit.undo());
    assert_eq!(edit.shown(), "echo|");
    assert!(edit.undo());
    assert_eq!(edit.shown(), "|");
    assert!(!edit.undo());
    assert!(edit.redo());
    assert!(edit.redo());
    assert_eq!(edit.shown(), "echo hi|");
    // An edit after undo forgets what redo had.
    assert!(edit.undo());
    edit.type_char('!');
    assert!(!edit.redo());
    assert_eq!(edit.shown(), "echo!|");
}

#[test]
fn undo_keeps_at_most_its_number_of_steps() {
    use crate::line_edit::{EditKind, LineEdits, UNDO_STEPS};
    let mut edits = LineEdits::new();
    for n in 0..UNDO_STEPS + 10 {
        edits.record(&chars(&n.to_string()), 0, EditKind::Other);
    }
    assert_eq!(edits.undo_steps(), UNDO_STEPS);
    let mut oldest = None;
    let mut line = chars("now");
    while let Some((before, _)) = edits.undo(&line, 0) {
        oldest = Some(before.clone());
        line = before;
    }
    assert_eq!(oldest, Some(chars("10")));
    assert_eq!(UNDO_STEPS, 64);
}

#[test]
fn the_word_keys_go_by_words_as_bash_does() {
    use crate::line_edit::{word_end_index, word_left_index, word_right_index};
    let line = chars("git commit  -m msg");
    let len = line.len();
    assert_eq!(word_left_index(&line, len, 12), 4);
    assert_eq!(word_left_index(&line, len, 0), 0);
    // Alt+F to the end of the word, Ctrl+→ to the start of the next one.
    assert_eq!(word_end_index(&line, len, 3), 10);
    assert_eq!(word_end_index(&line, len, 4), 10);
    assert_eq!(word_right_index(&line, len, 4), 12);
    assert_eq!(word_end_index(&line, len, len), len);
    assert_eq!(word_end_index(&line, len, 99), len);
}

#[test]
fn fs_cat_takes_a_range_after_the_name_and_numbers_the_lines() {
    let lines = |from, to| Some(Ok(LineRange { from, to }));
    assert_eq!(split_target("notes"), ("notes", None));
    assert_eq!(split_target("notes:3-8"), ("notes", lines(3, 8)));
    assert_eq!(split_target("logs/a.txt:5"), ("logs/a.txt", lines(5, 5)));
    // A colon followed by anything but a range is part of the name.
    assert_eq!(split_target("a:b"), ("a:b", None));
    assert_eq!(split_target(":5"), (":5", None));
    for bad in [
        "notes:",
        "notes:0",
        "notes:3-",
        "notes:-3",
        "notes:1-2-3",
        "notes:0-4",
        "notes:99999999999999999999999",
    ] {
        let (name, said) = split_target(bad);
        assert_eq!(name, "notes");
        let why = said.expect(bad).expect_err(bad);
        assert!(!why.contains('\n'), "one line: {why}");
        assert!(why.contains("<name>:<from>-<to>"), "{bad}: {why}");
    }
    let backwards = split_target("notes:8-3").1.unwrap().unwrap_err();
    assert!(
        backwards.contains("8-3") && !backwards.contains('\n'),
        "{backwards}"
    );

    let text = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\nten\neleven\n";
    let range = |from, to| Some(LineRange { from, to });
    assert_eq!(
        numbered(text, range(2, 3), false).unwrap(),
        "2 two\n3 three\n"
    );
    assert_eq!(numbered(text, range(4, 4), false).unwrap(), "4 four\n");
    // Right-aligned to the widest number shown.
    assert_eq!(
        numbered(text, range(9, 11), false).unwrap(),
        " 9 nine\n10 ten\n11 eleven\n"
    );
    // A range that ends past the last line stops there.
    assert_eq!(
        numbered(text, range(10, 40), false).unwrap(),
        "10 ten\n11 eleven\n"
    );
    // Every line without a range, as `fs cat -n` prints them; a last line
    // without a newline is a line too.
    assert_eq!(numbered("a\nb", None, false).unwrap(), "1 a\n2 b\n");
    assert_eq!(numbered("", None, false).unwrap(), "");
    // In the terminal the number is faint and the line in the terminal's ink.
    assert_eq!(
        numbered(text, range(1, 1), true).unwrap(),
        "\x1b[90m1\x1b[39m one\n"
    );
    // A range that starts past the end is refused in one line.
    assert_eq!(
        numbered(text, range(12, 14), false).unwrap_err(),
        "line 12 is past its end; it has 11 lines"
    );
    assert_eq!(
        numbered("only\n", range(2, 2), false).unwrap_err(),
        "line 2 is past its end; it has 1 line"
    );
    assert_eq!(
        numbered("", range(1, 1), false).unwrap_err(),
        "it has no lines"
    );
    // `help fs` tells how.
    assert!(completion::help(Some(&chars("fs"))).contains("cat [-n] <name>[:<from>-<to>]"));
}

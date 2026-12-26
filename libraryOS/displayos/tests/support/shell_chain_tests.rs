//! Host tests of a command line of several commands joined by `;`, `&&`
//! and `||`: where it is cut, what is refused before anything runs, how
//! each command follows the one before, Ctrl+C, and the list Tab opens
//! behind a joint. Included by `shell_input_batch_contract_tests`.

use crate::chain::{Chain, Joint, chain, piece_start, pieces};
use crate::completion::{self, Names};
use crate::paste::{LastLine, RunLines, RunNext};

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn never(_: &[char]) -> bool {
    false
}

fn note_later(line: &[char]) -> bool {
    line.starts_with(&chars("note "))
}

fn many(line: &str) -> (String, Vec<(Joint, String)>) {
    match chain(&chars(line), never) {
        Chain::Many(first, rest) => (
            first.into_iter().collect(),
            rest.into_iter()
                .map(|(joint, text)| (joint, text.into_iter().collect()))
                .collect(),
        ),
        other => panic!("{line}: {other:?}"),
    }
}

#[test]
fn a_line_is_cut_at_its_joints_outside_quotes() {
    assert_eq!(chain(&chars("fs ls"), never), Chain::One);
    assert_eq!(
        many("fs ls && echo ok || echo bad; date"),
        (
            String::from("fs ls"),
            vec![
                (Joint::IfOk, String::from("echo ok")),
                (Joint::IfFailed, String::from("echo bad")),
                (Joint::Always, String::from("date")),
            ]
        )
    );
    // Without blanks around them too.
    assert_eq!(
        many("echo a;echo b&&date"),
        (
            String::from("echo a"),
            vec![
                (Joint::Always, String::from("echo b")),
                (Joint::IfOk, String::from("date")),
            ]
        )
    );
    // In quotes around a word, and alone, the signs are text.
    assert_eq!(chain(&chars("echo \"a && b; c\""), never), Chain::One);
    assert_eq!(chain(&chars("echo 'x || y'"), never), Chain::One);
    assert_eq!(chain(&chars("fs ls | grep a"), never), Chain::One);
    assert_eq!(chain(&chars("run sleep 1 &"), never), Chain::One);
    // A `;` may end the line; the line is then one command.
    assert_eq!(many("date;"), (String::from("date"), vec![]));
    assert_eq!(pieces(&chars("a ; b")).len(), 2);
}

#[test]
fn a_joint_without_a_command_or_behind_a_note_runs_nothing() {
    assert_eq!(
        chain(&chars("&& date"), never),
        Chain::Refused(String::from("shell: && の前にコマンドがありません\n"))
    );
    assert_eq!(
        chain(&chars("date ||"), never),
        Chain::Refused(String::from("shell: || の後にコマンドがありません\n"))
    );
    assert_eq!(
        chain(&chars("date ; ; date"), never),
        Chain::Refused(String::from("shell: ; の後にコマンドがありません\n"))
    );
    // A note's answer comes later: nothing can go by it.
    assert_eq!(
        chain(&chars("note add a hi && echo ok"), note_later),
        Chain::Refused(String::from(
            "shell: note の結果はあとで届くので、&& の先を決められません。何も実行していません\n"
        ))
    );
    // After `;` it needs no status.
    assert!(matches!(
        chain(&chars("note add a hi; echo ok"), note_later),
        Chain::Many(..)
    ));
}

#[test]
fn each_command_follows_the_one_before_as_its_joint_says() {
    let mut run = RunLines::new();
    // `a && b || c; d`: `a` runs now.
    run.chain(vec![
        (Joint::IfOk, chars("b")),
        (Joint::IfFailed, chars("c")),
        (Joint::Always, chars("d")),
    ]);
    assert!(run.active());
    assert_eq!(run.next(LastLine::Running), RunNext::Wait);
    // `a` failed: `b` is skipped, the status stays, `c` runs.
    assert_eq!(
        run.next(LastLine::Ended(Some(1))),
        RunNext::Piece(chars("c"))
    );
    assert_eq!(
        run.next(LastLine::Ended(Some(0))),
        RunNext::Piece(chars("d"))
    );
    assert_eq!(run.next(LastLine::Ended(Some(3))), RunNext::Wait);
    assert!(!run.active());
    // `a && b || c` with `a` done: `b` runs, `c` is skipped.
    run.chain(vec![
        (Joint::IfOk, chars("b")),
        (Joint::IfFailed, chars("c")),
    ]);
    assert_eq!(
        run.next(LastLine::Ended(Some(0))),
        RunNext::Piece(chars("b"))
    );
    assert_eq!(run.next(LastLine::Ended(Some(0))), RunNext::Wait);
    assert!(!run.active());
    // A command that gave no status before `&&`: the rest is not run.
    run.chain(vec![(Joint::IfOk, chars("b")), (Joint::Always, chars("c"))]);
    assert_eq!(
        run.next(LastLine::Ended(None)),
        RunNext::Unsure {
            sign: "&&",
            left: 2
        }
    );
    assert!(!run.active());
    // Ctrl+C: what is left goes.
    run.chain(vec![
        (Joint::Always, chars("b")),
        (Joint::Always, chars("c")),
    ]);
    assert_eq!(run.cancel(), 2);
    assert!(!run.active());
    let step = include_str!("../../src/runtime/loop/shell_task_impl/step_input.rs");
    let interrupt = step
        .split_once("crate::runtime::run_job::interrupt(orchestrator::monotonic_ms())")
        .unwrap()
        .1;
    assert!(interrupt[..400].contains("tools.run.cancel()"));
}

#[test]
fn a_pasted_line_of_several_commands_runs_them_before_the_next_line() {
    let mut run = RunLines::new();
    run.start(vec![chars("false && x"), chars("y")]);
    assert_eq!(
        run.next(LastLine::Ended(None)),
        RunNext::Send(chars("false && x"))
    );
    // The prompt cuts it: `false` runs, `x` waits behind it.
    run.chain(vec![(Joint::IfOk, chars("x"))]);
    assert_eq!(run.next(LastLine::Running), RunNext::Wait);
    // `false` failed: `x` is skipped, and the line's status stops the paste.
    assert_eq!(
        run.next(LastLine::Ended(Some(1))),
        RunNext::Stopped {
            line: 1,
            status: 1,
            left: 1
        }
    );
    run.start(vec![chars("false || true"), chars("y")]);
    let _ = run.next(LastLine::Ended(None));
    run.chain(vec![(Joint::IfFailed, chars("true"))]);
    assert_eq!(
        run.next(LastLine::Ended(Some(1))),
        RunNext::Piece(chars("true"))
    );
    assert_eq!(
        run.next(LastLine::Ended(Some(0))),
        RunNext::Send(chars("y"))
    );
    assert_eq!(run.next(LastLine::Ended(Some(0))), RunNext::Done(2));
}

#[test]
fn tab_and_the_faint_rest_work_behind_a_joint() {
    let line = chars("fs ls && ec");
    assert_eq!(piece_start(&line), 8);
    let offer = completion::offer(&line, line.len(), &Names::NONE).unwrap();
    assert_eq!(offer.from, 9);
    assert_eq!(offer.choices[0].word, "echo");
    // The words behind a command count from the joint on.
    let line = chars("date; shell mot");
    let offer = completion::offer(&line, line.len(), &Names::NONE).unwrap();
    assert_eq!(offer.choices[0].word, "motion");
    // Glued to the sign.
    let line = chars("date;ec");
    let offer = completion::offer(&line, line.len(), &Names::NONE).unwrap();
    assert_eq!((offer.from, offer.choices[0].word.as_str()), (5, "echo"));
    // Right behind a joint nothing is typed yet.
    assert!(completion::offer(&chars("date && "), 8, &Names::NONE).is_none());
    let live = include_str!("../../src/shell/assist_live.rs");
    assert!(live.contains("assist::history_rest(entries(), piece)"));
}

#[test]
fn alias_lines_are_read_as_bash_writes_them() {
    use crate::alias_cmd::{AliasLine, alias_line, alias_row};
    assert_eq!(alias_line("", false), AliasLine::List);
    assert_eq!(alias_line("ll", false), AliasLine::Show(String::from("ll")));
    assert_eq!(
        alias_line("ll=fs ls -l", false),
        AliasLine::Define(String::from("ll"), String::from("fs ls -l"))
    );
    assert_eq!(
        alias_line("ll='fs ls'", false),
        AliasLine::Define(String::from("ll"), String::from("fs ls"))
    );
    assert_eq!(alias_line("ll=", false), AliasLine::Misused);
    assert_eq!(alias_line("a b", false), AliasLine::Misused);
    assert_eq!(
        alias_line("ll", true),
        AliasLine::Remove(String::from("ll"))
    );
    assert_eq!(alias_line("", true), AliasLine::Misused);
    assert_eq!(alias_row("ll", "fs ls"), "alias ll='fs ls'\n");
    assert_eq!(alias_row("d", "date"), "alias d=date\n");
    // The prompt and the dispatcher read the line an alias stands for.
    let dispatch = include_str!("../../src/shell/commands/dispatch.rs");
    assert!(dispatch.contains("let expanded = alias_expanded(cmd);"));
    let step = include_str!("../../src/runtime/loop/shell_task_impl/step_input.rs");
    assert!(step.contains("crate::shell::commands::has_own_admission(line_slice)"));
    // The list Tab opens offers them after the commands, said apart.
    let aliases = [(String::from("ll"), String::from("fs ls"))];
    let names = Names {
        aliases: &aliases,
        ..Names::NONE
    };
    let offer = completion::offer(&chars("l"), 1, &names).unwrap();
    let words: Vec<(&str, &str)> = offer
        .choices
        .iter()
        .map(|c| (c.word.as_str(), c.about.as_str()))
        .collect();
    assert_eq!(words.last(), Some(&("ll", "alias → fs ls")));
}

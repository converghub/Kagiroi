//! Host tests of text of several lines at the prompt: how a paste is cut
//! into lines and asked about, the lines run one by one and stopped at a
//! failure, and a line continued with Shift+Enter or a `\`. Included by
//! `shell_input_batch_contract_tests`. The keys reach these rules only in
//! the guest; what is checked of them there is the source.

use crate::paste::{
    LastLine, RunLines, RunNext, asked, continued, ends_continued, joined, paste_lines,
    paste_question, with_continued,
};

fn chars(text: &str) -> Vec<char> {
    text.chars().collect()
}

fn texts(lines: &[Vec<char>]) -> Vec<String> {
    lines.iter().map(|line| line.iter().collect()).collect()
}

#[test]
fn a_paste_is_cut_at_its_line_ends_and_asked_about_only_with_several_lines() {
    let lines = paste_lines(&chars("ls\r\nfs cat a\tb\rpwd\n"));
    assert_eq!(texts(&lines), ["ls", "fs cat a b", "pwd"]);
    assert_eq!(asked(&lines), Some(3));
    // One line with its line end goes in as one line.
    let one = paste_lines(&chars("echo hi\n"));
    assert_eq!(texts(&one), ["echo hi"]);
    assert_eq!(asked(&one), None);
    // Blank lines are not counted, and one line that says something is
    // not asked about.
    let blank = paste_lines(&chars("a\n\n  \nb"));
    assert_eq!(texts(&blank), ["a", "", "  ", "b"]);
    assert_eq!(asked(&blank), Some(2));
    assert_eq!(asked(&paste_lines(&chars("\n\nls\n\n"))), None);
    // Control characters go; one line joins with spaces.
    assert_eq!(texts(&paste_lines(&chars("a\u{7}b"))), ["ab"]);
    assert_eq!(
        joined(&lines).iter().collect::<String>(),
        "ls fs cat a b pwd"
    );
    assert_eq!(
        paste_question(3),
        "3 行を貼り付けます　Enter 1 行ずつ実行　Space 1 行にまとめる　Esc やめる"
    );
}

#[test]
fn pasted_lines_run_one_after_the_other_and_a_failure_stops_the_rest() {
    let mut run = RunLines::new();
    assert!(!run.active());
    assert_eq!(run.next(LastLine::Ended(Some(0))), RunNext::Wait);
    run.start(vec![
        chars("a"),
        chars(" "),
        chars("b"),
        chars("c"),
        chars("d"),
    ]);
    assert!(run.active());
    // The first goes at once, whatever ran before.
    assert_eq!(
        run.next(LastLine::Ended(Some(3))),
        RunNext::Send(chars("a"))
    );
    // The next waits for it to end.
    assert_eq!(run.next(LastLine::Running), RunNext::Wait);
    assert_eq!(
        run.next(LastLine::Ended(Some(0))),
        RunNext::Send(chars("b"))
    );
    // A command that reports no status goes on.
    assert_eq!(run.next(LastLine::Ended(None)), RunNext::Send(chars("c")));
    assert_eq!(
        run.next(LastLine::Ended(Some(2))),
        RunNext::Stopped {
            line: 3,
            status: 2,
            left: 1
        }
    );
    assert!(!run.active());
    assert_eq!(run.next(LastLine::Ended(Some(0))), RunNext::Wait);
    // Every line ran.
    run.start(vec![chars("x"), chars("y")]);
    assert_eq!(run.next(LastLine::Ended(None)), RunNext::Send(chars("x")));
    assert_eq!(
        run.next(LastLine::Ended(Some(0))),
        RunNext::Send(chars("y"))
    );
    assert_eq!(run.next(LastLine::Ended(Some(0))), RunNext::Done(2));
    assert!(!run.active());
    // Given up: what is left is not run.
    run.start(vec![chars("x"), chars("y"), chars("z")]);
    let _ = run.next(LastLine::Ended(None));
    assert_eq!(run.cancel(), 2);
    assert!(!run.active());
}

#[test]
fn a_line_continued_waits_for_the_next_and_runs_with_it_as_one() {
    assert!(ends_continued(&chars("ls -l \\ ")));
    assert!(!ends_continued(&chars("ls -l")));
    assert!(!ends_continued(&chars("echo \\n x")));
    assert_eq!(continued(&chars("ls -l \\ ")), chars("ls -l"));
    assert_eq!(continued(&chars("echo a")), chars("echo a"));
    let pieces = with_continued(&[], &continued(&chars("fs write a \\")));
    let pieces = with_continued(&pieces, &continued(&chars("hello")));
    assert_eq!(
        with_continued(&pieces, &chars("world")),
        chars("fs write a hello world")
    );
    assert_eq!(with_continued(&[], &chars("ls")), chars("ls"));
    assert_eq!(with_continued(&chars("ls"), &[]), chars("ls"));
}

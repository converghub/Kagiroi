//! Host tests of the exit status a command line ends with, and of the one
//! shape of the shell's errors. Included by
//! `shell_input_batch_contract_tests`.
use crate::outcome::{self, Outcome};

#[test]
fn an_outcome_gives_the_status_and_the_worse_one_wins() {
    assert_eq!(Outcome::Done.status(), Some(0));
    assert_eq!(Outcome::Failed.status(), Some(1));
    assert_eq!(Outcome::Misused.status(), Some(2));
    assert_eq!(Outcome::Unknown.status(), Some(127));
    // A program that ends later gives the status then.
    assert_eq!(Outcome::Later.status(), None);
    assert_eq!(Outcome::Done.and(Outcome::Failed), Outcome::Failed);
    assert_eq!(Outcome::Failed.and(Outcome::Done), Outcome::Failed);
    assert_eq!(Outcome::Later.and(Outcome::Misused), Outcome::Misused);
    assert_eq!(Outcome::Failed.and(Outcome::Misused), Outcome::Misused);
}

#[test]
fn every_error_has_one_shape() {
    assert_eq!(
        outcome::failure("fs", "a はありません"),
        "fs: a はありません\n"
    );
    assert_eq!(
        outcome::misuse("route", outcome::MISUSED, "<0|1>"),
        "route: 書き方が違います\n使い方: route <0|1>\n"
    );
    // A form of several lines keeps them under the first.
    assert_eq!(
        outcome::misuse("note", "x", "list\nnote rm <name>"),
        "note: x\n使い方: note list\n        note rm <name>\n"
    );
    assert_eq!(outcome::misuse("apps", "x", ""), "apps: x\n使い方: apps\n");
    assert_eq!(
        outcome::unknown("lss", None),
        "lss というコマンドはありません。\nhelp でコマンドの一覧を出します。\n"
    );
    // Where a near name is offered, it stands below in place of the hint.
    assert_eq!(
        outcome::unknown("lss", Some("もしかして: ls")),
        "lss というコマンドはありません。\nもしかして: ls\n"
    );
}

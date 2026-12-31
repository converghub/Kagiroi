//! Host tests for what becomes of launches and for programs run from a
//! terminal: the answers and their words, stopping, the command line, the
//! wrapper's frames, the output on its way to the grid, the per-terminal
//! rings and the list of programs.

use crate::launch_report_core::{
    LAUNCHES, Launches, LoginControl, Observed, Opening, Origin, PROGRAM_PAGES, Phase, Reopen,
    STOP_GRACE_MS, STOP_HELPER_MS, STOP_TRIES, Seen, Stop, StopStep, Voice, WINDOW_PAGES,
    WindowEnd, data_words, exit_words, is_crash, old_data_line, refusal_words,
};
use crate::program_list::{Record, find_app, parse_desktop};
use crate::pty;
use crate::run_job_core::{
    ARG_MAX, Frame, Frames, Gate, HELD_MAX, LOADER, PROMPT_MAX, StopMove, Stopping, TYPED_MAX,
    Typed, WORD_MAX, lets_ask, runner_args, runner_args_in, shell_status, split_words,
};
use abi::spawn::*;

/// The runner of programs, as it is sent.
fn runner_source() -> &'static str {
    static SLIM: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let runner = include_str!("../../src/runtime/run_job_wrapper.py");
        libos_common::app_net_grant::dawn_run::slim(runner)
    });
    &SLIM
}

const HERE: Origin = Origin {
    session: 1,
    generation: 7,
};

#[path = "../../src/runtime/codex_terminal.rs"]
mod codex_terminal;

#[test]
fn only_the_registered_clean_terminal_and_retired_wrapper_can_update_the_store() {
    use codex_terminal::{Retirement::*, Ticket, retired};
    let reused = Origin {
        generation: HERE.generation + 1,
        ..HERE
    };
    let mut ticket = Ticket::new(HERE);
    assert_eq!(ticket.finished(HERE, 0, true), Some(false));
    ticket.bind(reused, 5);
    ticket.bind(HERE, 0);
    assert!(ticket.pending(HERE));
    ticket.bind(HERE, 7);
    ticket.bind(HERE, 8);
    assert!(!ticket.pending(HERE));
    assert_eq!(ticket.finished(reused, 7, true), None);
    assert_eq!(ticket.finished(HERE, 8, true), None);
    assert_eq!(ticket.finished(HERE, 7, false), Some(false));
    assert_eq!(ticket.finished(HERE, 7, true), Some(true));
    let running = Phase::Running {
        pid: 4103,
        next_poll_ms: 50,
    };
    assert_eq!(retired(Some(running), 1, 10, false), Wait);
    assert_eq!(retired(Some(running), 10, 10, true), Unconfirmed);
    assert_eq!(retired(None, 1, 10, true), Unconfirmed);
    let refused = Phase::Refused {
        status: 1,
        reason: 2,
    };
    assert_eq!(retired(Some(refused), 1, 10, false), Release);
    for status in [None, Some(1), Some(130), Some(143), Some(0)] {
        let phase = Phase::Ended { pid: 4103, status };
        assert_eq!(retired(Some(phase), 5, 10, false), Unconfirmed);
        let expected = match status {
            None => Unconfirmed,
            Some(0) => Clean,
            Some(_) => Release,
        };
        assert_eq!(retired(Some(phase), 5, 10, true), expected);
    }
    let done = Phase::Ended {
        pid: 4103,
        status: Some(0),
    };
    assert_eq!(retired(Some(done), 11, 10, true), Release);
}

#[test]
fn cancelling_a_restore_drains_the_writer_without_starting_the_cli() {
    let mut guard = codex_terminal::Restore::default();
    assert!(!guard.finished_cancelled(Ok(true)));
    guard.cancel();
    assert!(!guard.finished_cancelled(Ok(false)));
    assert!(guard.finished_cancelled(Ok(true)));
    assert!(guard.finished_cancelled(Err("failed")));
}

fn answer(trace_id: u64, status: u32, reason: u32, pid: u32) -> Seen {
    Seen::Response {
        trace_id,
        status,
        reason,
        pid,
    }
}

#[test]
fn an_accepted_launch_is_said_where_it_was_asked_and_so_is_its_end() {
    let mut launches = Launches::new();
    assert!(launches.register(5, HERE, "git", Voice::Lines));
    let said = launches
        .note(
            answer(5, SPAWN_RESP_STATUS_OK, SPAWN_REASON_NONE, 4103),
            100,
        )
        .expect("started");
    assert_eq!(said.origin, HERE);
    assert_eq!(said.text, "git を始めました（pid 4103）");
    assert_eq!(said.card, None);
    // A second answer to the same request changes nothing.
    assert_eq!(
        launches.note(answer(5, SPAWN_RESP_STATUS_DENIED, 4, 0), 110),
        None
    );
    assert!(launches.poll(101, |_| Observed::Ended(0)).is_empty());
    assert!(launches.poll(1_000, |_| Observed::Running).is_empty());
    assert!(launches.any_open());
    let said = launches.poll(2_000, |pid| {
        assert_eq!(pid, 4103);
        Observed::Ended(0)
    });
    assert_eq!(said.len(), 1);
    assert_eq!(said[0].text, "git が終わりました（終了 0）");
    assert!(!launches.any_open());
    assert_eq!(launches.of_pid(4103).map(|l| l.label.as_str()), Some("git"));
}

#[test]
fn every_refusal_has_words_and_a_notice() {
    for status in [
        SPAWN_RESP_STATUS_DENIED,
        SPAWN_RESP_STATUS_INVALID,
        SPAWN_RESP_STATUS_ERROR,
        SPAWN_RESP_STATUS_TIMEOUT,
        99,
    ] {
        for reason in 0..8 {
            assert!(!refusal_words(status, reason).is_empty());
            let mut launches = Launches::new();
            launches.register(1, HERE, "perl", Voice::Lines);
            let said = launches
                .note(answer(1, status, reason, 0), 0)
                .expect("said");
            assert!(
                said.text.starts_with("perl を起動できません: "),
                "{}",
                said.text
            );
            // The card says it to whoever only pressed a sign.
            let card = said.card.expect("a card");
            assert!(card.starts_with("perl を開けませんでした（"), "{card}");
            assert_eq!(launches.phase(1), Some(Phase::Refused { status, reason }));
        }
    }
    // A full table is said as a shortage the person can act on, not as a
    // failure of the system.
    let full = refusal_words(SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_RESOURCE_EXHAUSTED);
    assert_eq!(
        full,
        "動いているプログラムが多すぎます。どれかを閉じてからもう一度どうぞ"
    );
    assert_ne!(
        full,
        refusal_words(SPAWN_RESP_STATUS_ERROR, SPAWN_REASON_INTERNAL)
    );
    // OK without a process is a service that is ready, not a program.
    let mut launches = Launches::new();
    launches.register(1, HERE, "NetworkOS", Voice::Lines);
    let said = launches.note(answer(1, SPAWN_RESP_STATUS_OK, 0, 0), 0);
    assert_eq!(said.expect("said").text, "NetworkOS は使えます");
}

#[test]
fn a_late_answer_is_said_once_and_the_answer_after_it_still_counts() {
    let mut launches = Launches::new();
    launches.register(2, HERE, "gtk4-demo", Voice::Lines);
    let late = Seen::Overdue { trace_id: 2 };
    assert_eq!(
        launches.note(late, 0).expect("said").text,
        "gtk4-demo はまだ起動しています"
    );
    assert_eq!(launches.note(late, 0), None);
    assert!(launches.note(answer(2, 0, 0, 4200), 0).is_some());
    // Late news of a launch that has been answered says nothing.
    assert_eq!(launches.note(late, 0), None);
    // Nor does news of one nobody follows.
    assert_eq!(launches.note(answer(77, 0, 0, 4201), 0), None);
}

#[test]
fn what_tells_its_own_story_is_followed_in_silence() {
    let mut launches = Launches::new();
    launches.register(3, HERE, "kill", Voice::Owner);
    assert_eq!(launches.note(answer(3, 0, 0, 4300), 0), None);
    assert!(matches!(
        launches.phase(3),
        Some(Phase::Running { pid: 4300, .. })
    ));
    assert!(launches.poll(1_000, |_| Observed::Ended(1)).is_empty());
    assert_eq!(
        launches.phase(3),
        Some(Phase::Ended {
            pid: 4300,
            status: Some(1)
        })
    );
}

#[test]
fn exit_statuses_say_what_they_can_and_no_more() {
    assert_eq!(exit_words(0), "終了 0");
    assert_eq!(exit_words(1), "終了 1");
    assert_eq!(exit_words(128), "終了 128");
    assert_eq!(
        exit_words(139),
        "終了 139（使えないメモリに触れた。または自分で決めた番号）"
    );
    assert_eq!(
        exit_words(143),
        "終了 143（止められた。または自分で決めた番号）"
    );
    assert_eq!(exit_words(255), "終了 255");
    assert!(is_crash(139) && is_crash(134) && is_crash(132));
    assert!(!is_crash(0) && !is_crash(130) && !is_crash(137) && !is_crash(143));
    let mut launches = Launches::new();
    launches.register(1, HERE, "calc", Voice::Lines);
    launches.note(answer(1, 0, 0, 4400), 0);
    let said = launches.poll(1_000, |_| Observed::Unavailable);
    assert!(
        said[0].text.contains("終わり方は分かりません"),
        "{}",
        said[0].text
    );
    assert_eq!(said[0].card, None);
    launches.register(2, HERE, "calc", Voice::Lines);
    launches.note(answer(2, 0, 0, 4401), 0);
    assert_eq!(
        launches.poll(1_000, |_| Observed::Ended(139))[0]
            .card
            .as_deref(),
        Some("calc が止まりました（使えないメモリに触れた）")
    );
}

#[test]
fn a_window_that_fell_can_be_opened_again_and_one_that_was_closed_is_let_go() {
    let ends = |status, by_person: bool| {
        let mut launches = Launches::new();
        launches.register(1, HERE, "memo", Voice::Lines);
        launches.opens_with(1, "pkg run memo");
        launches.note(answer(1, 0, 0, 4400), 0);
        if by_person {
            launches.stops(4400);
        }
        launches.poll(1_000, |_| status)[0].end.clone()
    };
    let end = |fell: Option<&str>| {
        Some(WindowEnd {
            launch: 1,
            fell: fell.map(String::from),
        })
    };
    assert_eq!(ends(Observed::Ended(0), false), end(None));
    // An error of its own is a fall as much as a fault is, and so is an end
    // that nobody here asked for.
    assert_eq!(ends(Observed::Ended(1), false), end(Some("エラー 1")));
    assert_eq!(
        ends(Observed::Ended(139), false),
        end(Some("使えないメモリに触れた"))
    );
    assert_eq!(
        ends(Observed::Ended(137), false),
        end(Some("強制的に止められた"))
    );
    assert_eq!(ends(Observed::Ended(137), true), end(None));
    assert_eq!(ends(Observed::Ended(143), false), end(None));
    // How it ended is not known: nothing is claimed.
    assert_eq!(ends(Observed::Unavailable, false), None);
    // What it wrote last says more than its number, but not more than a fault.
    let last = |status, line: &str| {
        let mut launches = Launches::new();
        launches.register(1, HERE, "memo", Voice::Lines);
        launches.note(answer(1, 0, 0, 4400), 0);
        launches.said_last(4400, "of a program without a window");
        launches.opens_with(1, "pkg run memo");
        assert!(launches.is_window(4400) && launches.windows_run());
        launches.said_last(4401, "of another process");
        launches.said_last(4400, line);
        let said = launches.poll(1_000, |_| Observed::Ended(status))[0].clone();
        assert!(!launches.windows_run());
        (said.end.unwrap().fell.unwrap(), said.text)
    };
    let (why, text) = last(1, " ValueError: no such\u{7} colour\n");
    assert_eq!(why, "最後の言葉「ValueError: no such colour」");
    assert!(
        text.ends_with("最後の言葉: ValueError: no such colour"),
        "{text}"
    );
    assert_eq!(last(134, "gave up").0, "最後の言葉「gave up」");
    assert_eq!(last(139, "gave up").0, "使えないメモリに触れた");
    assert_eq!(last(1, "\n").0, "エラー 1");
    // A program of the terminal is told of there.
    let mut launches = Launches::new();
    launches.register(1, HERE, "git", Voice::Lines);
    launches.note(answer(1, 0, 0, 4400), 0);
    assert_eq!(launches.poll(1_000, |_| Observed::Ended(139))[0].end, None);
}

#[test]
fn a_full_table_gives_up_what_ended_and_never_what_runs() {
    let mut launches = Launches::new();
    for trace in 0..LAUNCHES as u64 {
        assert!(launches.register(trace, HERE, "p", Voice::Lines));
        launches.note(answer(trace, 0, 0, 5_000 + trace as u32), 0);
    }
    assert!(!launches.register(100, HERE, "q", Voice::Lines));
    // Every one of them gets its turn, a few per tick.
    let mut asked = Vec::new();
    for round in 0..LAUNCHES as u64 {
        launches.poll(10_000 + round, |pid| {
            asked.push(pid);
            Observed::Running
        });
    }
    asked.sort_unstable();
    asked.dedup();
    assert_eq!(asked.len(), LAUNCHES);
    launches.poll(20_000, |_| Observed::Ended(0));
    assert!(launches.register(101, HERE, "q", Voice::Lines));
    launches.forget(101);
    assert_eq!(launches.phase(101), None);
}

const RUNNING: Option<Phase> = Some(Phase::Running {
    pid: 4103,
    next_poll_ms: 0,
});
const DONE: Option<Phase> = Some(Phase::Ended {
    pid: 4110,
    status: Some(0),
});

#[test]
fn stopping_says_stopped_only_when_the_end_was_seen() {
    let mut stop = Stop::new(4103, HERE, "sleep");
    assert_eq!(stop.step(0, RUNNING, |_| None), StopStep::Send("-TERM"));
    stop.sent(9, 0);
    assert_eq!(
        stop.step(10, RUNNING, |t| {
            assert_eq!(t, 9);
            Some(Phase::Waiting { overdue: false })
        }),
        StopStep::Wait
    );
    // The helper says done: that is not the program's end.
    assert_eq!(stop.step(20, RUNNING, |_| DONE), StopStep::Wait);
    assert_eq!(stop.step(30, RUNNING, |_| DONE), StopStep::Wait);
    let ended = Some(Phase::Ended {
        pid: 4103,
        status: Some(143),
    });
    let StopStep::Over(text, stopped) = stop.step(40, ended, |_| DONE) else {
        panic!("the end was seen");
    };
    assert!(stopped);
    assert!(
        text.starts_with("sleep（pid 4103）を止めました: 終了 143"),
        "{text}"
    );
}

#[test]
fn a_program_that_does_not_end_is_told_again_then_killed_then_left_and_said_so() {
    let mut stop = Stop::new(4103, HERE, "loop");
    let mut now = 0;
    let mut signals = Vec::new();
    let text = loop {
        now += 100;
        match stop.step(now, RUNNING, |_| DONE) {
            StopStep::Send(signal) => {
                signals.push(signal);
                stop.sent(signals.len() as u64, now);
            }
            StopStep::Wait => {}
            StopStep::Over(text, stopped) => {
                assert!(!stopped);
                break text;
            }
        }
        assert!(now < 100_000, "never over");
    };
    assert_eq!(signals, ["-TERM", "-TERM", "-KILL"]);
    assert_eq!(signals.len(), usize::from(STOP_TRIES));
    assert!(now >= STOP_GRACE_MS * u64::from(STOP_TRIES));
    assert!(
        text.contains("loop（pid 4103）はまだ動いています"),
        "{text}"
    );
}

#[test]
fn a_helper_that_cannot_start_or_never_ends_is_not_a_stop() {
    let refused = Some(Phase::Refused {
        status: SPAWN_RESP_STATUS_DENIED,
        reason: SPAWN_REASON_POLICY_DENY,
    });
    let mut stop = Stop::new(4103, HERE, "x");
    assert!(matches!(stop.step(0, RUNNING, |_| None), StopStep::Send(_)));
    stop.sent(1, 0);
    let StopStep::Over(text, false) = stop.step(1, RUNNING, |_| refused) else {
        panic!("over");
    };
    assert!(
        text.contains("開くことが許されていないプログラムです"),
        "{text}"
    );
    let mut stop = Stop::new(4103, HERE, "x");
    stop.sent(1, 0);
    let slow = Some(Phase::Waiting { overdue: true });
    assert_eq!(
        stop.step(STOP_HELPER_MS - 1, RUNNING, |_| slow),
        StopStep::Wait
    );
    assert!(matches!(
        stop.step(STOP_HELPER_MS, RUNNING, |_| slow),
        StopStep::Over(_, false)
    ));
    assert!(stop.unsent().contains("まだ動いています"));
}

#[test]
fn login_browser_retry_waits_for_its_own_window_to_end() {
    assert!(!LoginControl::browser_in_use(None, |_| panic!(
        "no previous browser"
    )));
    let active = |phase| {
        LoginControl::browser_in_use(Some(41), |trace| {
            assert_eq!(trace, 41);
            Some(phase)
        })
    };
    assert!(active(Phase::Waiting { overdue: true }));
    assert!(active(Phase::Running {
        pid: 4114,
        next_poll_ms: 100
    }));
    assert!(!active(Phase::Ended {
        pid: 4114,
        status: Some(0)
    }));
    assert!(!active(Phase::Refused {
        status: 1,
        reason: 2
    }));
}

#[test]
fn login_interrupt_waits_for_the_exact_child_even_after_the_helper_succeeds() {
    let mut login = LoginControl::default();
    login.cancel();
    let no_send = |_: &str, _: u32, _: Origin| -> Option<u64> { panic!("unexpected signal") };
    let first = login.poll(
        4103,
        HERE,
        0,
        |pid| {
            assert_eq!(pid, 4103);
            Observed::Running
        },
        |_| panic!("helper not sent"),
        |signal, pid, origin| {
            assert_eq!((signal, pid, origin), ("-TERM", 4103, HERE));
            Some(17)
        },
    );
    assert_eq!(first, None);
    login.cancel();
    login.poll(
        4103,
        HERE,
        10,
        |_| Observed::Running,
        |trace| {
            assert_eq!(trace, 17);
            DONE
        },
        no_send,
    );
    assert_eq!(login.exit, None);
    assert!(!login.should_save(true));
    login.poll(4103, HERE, 20, |_| Observed::Ended(0), |_| None, no_send);
    assert_eq!(login.exit, Some(0));
    assert!(!login.should_save(true));
    login.poll(4103, HERE, 40_000, |_| panic!("reaped"), |_| None, no_send);
}

#[test]
fn login_stop_reports_a_failure_once_and_never_replays_an_uncertain_request() {
    let ended = |status| Some(Phase::Ended { pid: 4110, status });
    for (wait, sent, result) in [
        (Observed::Unavailable, None, None),
        (Observed::Running, None, None),
        (Observed::Running, Some(12), None),
        (Observed::Running, Some(12), ended(None)),
        (Observed::Running, Some(12), ended(Some(1))),
    ] {
        let mut login = LoginControl::default();
        login.cancel();
        let mut failures = 0;
        let mut sends = 0;
        for now in [0, 1, 5_000, 30_000, 60_000] {
            login.cancel();
            let message = login.poll(
                4103,
                HERE,
                now,
                |_| if now == 0 { wait } else { Observed::Running },
                |_| result,
                |_, _, _| {
                    sends += 1;
                    sent
                },
            );
            failures += usize::from(message.is_some());
        }
        assert_eq!(failures, 1);
        assert_eq!(sends, usize::from(wait == Observed::Running));
        assert_eq!(login.exit, None);
        assert!(!login.should_save(true));
    }
}

#[test]
fn a_fresh_login_can_save_only_on_confirmed_success() {
    for status in [0, 1] {
        let mut login = LoginControl::default();
        assert!(!login.should_save(true));
        login.poll(
            4103,
            HERE,
            0,
            |_| Observed::Ended(status),
            |_| panic!("no helper"),
            |_, _, _| panic!("not cancelled"),
        );
        assert_eq!(login.should_save(true), status == 0);
        assert!(!login.should_save(false));
    }
}

#[test]
fn the_command_line_is_split_with_quotes() {
    let words = |line| split_words(line).expect("words");
    assert_eq!(words("git  --version\t"), ["git", "--version"]);
    assert_eq!(
        words(r#"python3.11 -c "print('a b')""#),
        ["python3.11", "-c", "print('a b')"]
    );
    assert_eq!(words(r#"a '' "" b"#), ["a", "", "", "b"]);
    assert_eq!(
        words(r#"x 'it is "so" \n' y"#),
        ["x", r#"it is "so" \n"#, "y"]
    );
    assert_eq!(words(r#""a\"b\\c\d""#), [r#"a"b\c\d"#]);
    assert_eq!(words(r"a\ b \'"), ["a b", "'"]);
    assert_eq!(words("ab'cd'\"ef\""), ["abcdef"]);
    assert_eq!(words("日本 '語 テ'"), ["日本", "語 テ"]);
    assert!(words("   ").is_empty());
    for wrong in ["'a", "\"a", "\"a\\", "a\\"] {
        assert!(split_words(wrong).is_err(), "{wrong}");
    }
    assert!(split_words(&"a ".repeat(40)).is_err());
}

#[test]
fn the_wrapper_goes_in_arguments_the_system_takes() {
    let wrapper = runner_source();
    let words: Vec<String> = ["/usr/bin/git", "", "a b"].map(String::from).into();
    let args = runner_args(wrapper, "/run/user/0/kagi-run", &words, None, None).expect("args");
    assert!(
        args.iter()
            .all(|arg| !arg.is_empty() && arg.len() <= ARG_MAX)
    );
    assert_eq!(args[0], LOADER);
    let pieces: usize = args[1].parse().expect("a number");
    assert_eq!(args[2..2 + pieces].concat(), wrapper);
    assert_eq!(
        args[2 + pieces..],
        ["/run/user/0/kagi-run", "=/usr/bin/git", "=", "=a b"]
    );
    // A word is no longer held to a piece's size: a prompt or a shell
    // command is one word, up to what an exec carries.
    let prompt = [
        String::from("/usr/local/bin/claude"),
        String::from("-p"),
        "y".repeat(4000),
    ];
    let args = runner_args(wrapper, "s", &prompt, None, None).expect("a long word");
    assert_eq!(args.last().map(String::len), Some(4001));
    let long = [String::from("x"), "y".repeat(WORD_MAX)];
    assert!(runner_args(wrapper, "s", &long, None, None).is_err());
}

#[test]
fn a_program_that_draws_is_given_its_window_size_before_its_words() {
    let wrapper = runner_source();
    let words: Vec<String> = ["/usr/bin/top", "#not-a-size"].map(String::from).into();
    let args = runner_args(wrapper, "sock", &words, Some((24, 80)), None).expect("args");
    let pieces: usize = args[1].parse().expect("a number");
    // A word is marked with `=`: one that starts with `#` stays a word.
    assert_eq!(
        args[2 + pieces..],
        ["sock", "#24x80", "=/usr/bin/top", "=#not-a-size"]
    );
    // One that may ask for panels is told so there, drawn on a terminal or
    // not, and stays the same program to OrchestratorOS.
    use libos_common::app_net_grant::dawn_run;
    for (size, mark) in [(Some((24, 80)), "#24x80/panels"), (None, "#/panels")] {
        let mut args = runner_args(wrapper, dawn_run::SOCKET, &words, size, None).expect("args");
        lets_ask(&mut args);
        assert_eq!(args[3 + pieces..], [mark, "=/usr/bin/top", "=#not-a-size"]);
        let mut argv = vec!["python3.11", "-I", "-S", "-B", "-c"];
        argv.extend(args.iter().map(String::as_str));
        assert_eq!(dawn_run::program(&argv), Some("/usr/bin/top"));
    }
}

#[test]
fn a_program_gives_up_what_it_is_not_to_reach_before_it_starts() {
    use libos_common::app_net_grant::dawn_run;
    let wrapper = runner_source();
    let words: Vec<String> = ["/usr/bin/top", "!7"].map(String::from).into();
    for (size, limits, marks) in [
        (None, "127", &["!127"][..]),
        (Some((24, 80)), "115/memo", &["#24x80", "!115/memo"][..]),
    ] {
        let args =
            runner_args(wrapper, dawn_run::SOCKET, &words, size, Some(limits)).expect("args");
        let pieces: usize = args[1].parse().expect("a number");
        let after = &args[2 + pieces + 1..];
        assert_eq!(after[..marks.len()], *marks);
        assert_eq!(after[marks.len()..], ["=/usr/bin/top", "=!7"]);
        // It is still the wrapper, and the program the same, to OrchestratorOS.
        let mut argv = vec!["python3.11", "-I", "-S", "-B", "-c"];
        argv.extend(args.iter().map(String::as_str));
        assert_eq!(dawn_run::program(&argv), Some("/usr/bin/top"));
    }
}

#[test]
fn a_program_is_not_opened_into_memory_that_is_spoken_for() {
    let mut opening = Opening::new();
    let free = WINDOW_PAGES * 2;
    opening.admit("メモ", WINDOW_PAGES, free, 1_000).unwrap();
    opening.admit("電卓", WINDOW_PAGES, free, 1_100).unwrap();
    // Two are on their way to take most of what still counts as free.
    let why = opening
        .admit("タイマー", WINDOW_PAGES, free, 1_200)
        .unwrap_err();
    assert!(why.contains("タイマー を開けません"), "{why}");
    assert!(why.contains("空き 64 MB"), "{why}");
    opening.admit("git", PROGRAM_PAGES, free, 1_300).unwrap();
    // They have them now: what is free is free.
    opening
        .admit("タイマー", WINDOW_PAGES, WINDOW_PAGES, 9_000)
        .unwrap();
    // One that was not let start takes nothing.
    let mut full = Opening::new();
    for now in 0..40 {
        assert!(full.admit("メモ", WINDOW_PAGES, 3_698, now).is_err());
    }
    full.admit("メモ", WINDOW_PAGES, WINDOW_PAGES, 40).unwrap();
}

#[test]
fn orchestratoros_recognises_the_run_wrapper_and_its_program() {
    use libos_common::app_net_grant::dawn_run;
    use sha2::Digest as _;
    let wrapper = runner_source();
    // The table's copy of the wrapper's identity is this file's.
    assert_eq!(
        sha2::Sha256::digest(wrapper.as_bytes()).as_slice(),
        dawn_run::WRAPPER_SHA256,
        "run_job_wrapper.py changed: update dawn_run::WRAPPER_SHA256"
    );
    assert_eq!(LOADER, dawn_run::LOADER);
    let words: Vec<String> = ["/usr/local/bin/claude", "auth", "login"]
        .map(String::from)
        .into();
    let args = runner_args(wrapper, dawn_run::SOCKET, &words, None, None).expect("args");
    let mut argv = vec!["python3.11", "-I", "-S", "-B", "-c"];
    argv.extend(args.iter().map(String::as_str));
    assert_eq!(dawn_run::program(&argv), Some("/usr/local/bin/claude"));
    // The loader must see the same non-empty pieces as the verifier.
    let mut extra = argv.clone();
    let count = (argv[6].parse::<usize>().unwrap() + 1).to_string();
    extra[6] = &count;
    extra.insert(7, "");
    assert_eq!(dawn_run::program(&extra), None);
    let oversized = [
        "python3.11",
        "-I",
        "-S",
        "-B",
        "-c",
        LOADER,
        "1",
        wrapper,
        dawn_run::SOCKET,
        "=/usr/local/bin/claude",
    ];
    assert_eq!(dawn_run::program(&oversized), None);
    // Another wrapper text is not the wrapper.
    let mut changed: Vec<String> = args.clone();
    changed[2].push(' ');
    let mut other = vec!["python3.11", "-I", "-S", "-B", "-c"];
    other.extend(changed.iter().map(String::as_str));
    assert_eq!(dawn_run::program(&other), None);
    // The row DisplayOS adds for the program is the one OrchestratorOS
    // decides on.
    let row = libos_common::app_net_grant::row_for_run("/usr/local/bin/claude").expect("a row");
    assert_eq!(row.id, "claude-code");
    assert!(libos_common::app_net_grant::row_for_run("/usr/bin/git").is_none());
}

#[test]
fn terminal_restore_enqueues_once_and_never_after_cancel_or_failure() {
    use crate::run_job_core::resume_terminal;
    let never = |_| panic!("no process should start");
    let mut pending = Some(vec![1, 2]);
    assert_eq!(resume_terminal(&mut pending, Ok(false), never), Ok(None));
    let result = resume_terminal(&mut pending, Ok(true), |payload| {
        assert_eq!(payload, [1, 2]);
        Some(77)
    });
    assert_eq!(result, Ok(Some(77)));
    assert!(resume_terminal(&mut pending, Ok(true), never).is_err());
    for reason in ["start cancelled", "owner disk unavailable"] {
        let mut pending = Some(vec![3]);
        assert_eq!(
            resume_terminal(&mut pending, Err(reason), never),
            Err(reason)
        );
        assert!(resume_terminal(&mut pending, Ok(true), never).is_err());
    }
    let mut pending = Some(vec![4]);
    assert!(resume_terminal(&mut pending, Ok(true), |_| None).is_err());
    assert!(pending.is_none());
}

#[test]
fn codex_peer_binds_both_the_fixed_client_and_the_exact_cli_request() {
    use libos_common::app_net_grant::{dawn_run, decide_run_wrapper};
    use libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH as CLI;
    let peer = include_str!("../../src/runtime/codex_peer_launcher.py");
    assert!(peer.contains(dawn_run::CODEX_PEER));
    let script = "ab".repeat(32);
    let plain = runner_source();
    let env = dawn_run::terminal_env(80, 24, false, Some([7; 32]));
    let env = env.iter().map(String::as_str).collect::<Vec<_>>();
    let grant = |wrapper: &str, words: &[&str], size, supplied: &[&str], digest| {
        let words = words.iter().map(|s| String::from(*s)).collect::<Vec<_>>();
        let args = runner_args(wrapper, dawn_run::SOCKET, &words, size, None).unwrap();
        let mut argv = vec!["python3.11", "-I", "-S", "-B", "-c"];
        argv.extend(args.iter().map(String::as_str));
        // Same startup-string ceiling as IOOS's Linux loader.
        let total: usize = argv.iter().chain(supplied).map(|s| s.len() + 1).sum();
        assert!(
            total
                <= abi::image_replacement::MAX_ARGV_BYTES_V2
                    + abi::image_replacement::MAX_ENV_BYTES_V1
        );
        decide_run_wrapper(Some(dawn_run::PYTHON), &argv, supplied, |p| {
            if p == dawn_run::CODEX_PEER {
                return Some([0xab; 32]);
            }
            assert_eq!(p, CLI);
            Some([digest; 32])
        })
    };
    for flag in [
        "--guest-index",
        "--guest-index-probe",
        "--guest-index-offline",
        "--guest-update",
        "--guest-update-probe",
        "--guest-update-offline",
    ] {
        let ok = &[CLI, flag, script.as_str()];
        let allowed = grant(peer, ok, None, &env, 7);
        if cfg!(debug_assertions) {
            assert_eq!(allowed.unwrap().unwrap().id, "openai-codex");
        } else {
            assert!(allowed.is_err());
        }
        assert!(grant(plain, ok, None, &env, 7).is_err());
        assert!(grant(&format!("{peer} "), ok, None, &env, 7).is_err());
        assert!(grant(peer, ok, Some((24, 80)), &env, 7).is_err());
        assert!(grant(peer, ok, None, &env, 9).is_err());
        assert!(grant(peer, ok, None, &env[..env.len() - 1], 7).is_err());
        assert!(grant(peer, &[CLI, flag, "X"], None, &env, 7).is_err());
        assert!(grant(peer, &[CLI, flag], None, &env, 7).is_err());
        assert!(grant(peer, &[CLI, flag, &"ac".repeat(32)], None, &env, 7).is_err());
        assert!(grant(peer, &[CLI, flag, &script, "extra"], None, &env, 7).is_err());
        assert!(grant(peer, &["/bin/sh", flag], None, &env, 7).is_err());
    }
    assert!(grant(peer, &[CLI], None, &env, 7).is_err());
    assert!(grant(peer, &[CLI, "--guest-hello"], None, &env, 7).is_err());
}

#[test]
fn only_the_recorded_codex_child_with_a_known_terminal_mode_receives_its_grant() {
    use libos_common::app_net_grant::{dawn_run, decide_run_wrapper};
    use libos_common::spawn_policy::OFFICIAL_CODEX_AARCH64_PATH as CLI;
    let wrapper = runner_source();
    let digest = Some([0xab; 32]);
    let launch = dawn_run::terminal_env(80, 24, false, digest);
    let mut env = launch.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(env[4], "HOME=/root");
    assert_eq!(env[10], "KAGIROI_CODEX_NET=app");
    assert_eq!(env[11], "KAGIROI_CODEX_APP_ID=tech.kagiroi.codex");
    let grant = |words: &[&str], size, env: &[&str], hash| {
        let words: Vec<_> = words.iter().map(|s| String::from(*s)).collect();
        let args = runner_args(wrapper, dawn_run::SOCKET, &words, size, None).unwrap();
        let mut argv = vec!["python3.11", "-I", "-S", "-B", "-c"];
        argv.extend(args.iter().map(String::as_str));
        decide_run_wrapper(Some(dawn_run::PYTHON), &argv, env, |path| {
            assert_eq!(path, CLI);
            hash
        })
    };
    let row = grant(&[CLI], None, &env, digest).unwrap().unwrap();
    assert_eq!(row.id, "openai-codex");
    assert_eq!(row.slot, libos_common::spawn_policy::NET_SLOT_USER_APP);
    let hello = &[CLI, "--guest-hello"];
    assert_eq!(
        grant(hello, None, &env, digest).unwrap().unwrap().id,
        row.id
    );
    assert!(grant(hello, None, &env[..10], digest).unwrap().is_none());
    assert!(grant(hello, Some((24, 80)), &env, digest).is_err());
    assert!(grant(hello, None, &env, Some([0xcd; 32])).is_err());
    for words in [
        &[CLI, "exec"][..],
        &[CLI, "--guest-hello", "-c", "anything"],
        &[CLI, "--guest-hello", "--guest-hello"],
        &[CLI, "--guest-hello=other"],
        &[CLI, ""],
        &[dawn_run::PYTHON, CLI],
        &["/usr/bin/git"],
        &["/opt/kagiroi/codex/other/bin/codex"],
    ] {
        assert!(grant(words, None, &env, digest).is_err());
    }
    assert!(grant(&[CLI], Some((24, 80)), &env, digest).is_err());
    assert!(grant(&[CLI], None, &env, None).is_err());
    assert!(grant(&[CLI], None, &env, Some([0xcd; 32])).is_err());
    assert!(grant(&[CLI], None, &env[..10], digest).unwrap().is_none());
    for (index, word) in [
        (4, "HOME=/tmp"),
        (8, "COLUMNS=0"),
        (10, "KAGIROI_CODEX_NET=slot1"),
        (11, "KAGIROI_CODEX_APP_ID=other"),
        (12, "SSL_CERT_FILE=/tmp/ca"),
    ] {
        let mut changed = env.clone();
        changed[index] = word;
        assert!(grant(&[CLI], None, &changed, digest).is_err());
        assert!(grant(hello, None, &changed, digest).is_err());
    }
    env.push("KAGIROI_APP_NET=claude-code");
    assert!(grant(&[CLI], None, &env, digest).is_err());
}

/// What the frames in `bytes` are, fed `step` bytes at a time.
fn frames(bytes: &[u8], step: usize) -> Result<Vec<String>, &'static str> {
    let mut all = Frames::new();
    let mut seen: Vec<String> = Vec::new();
    for part in bytes.chunks(step) {
        all.feed(part, |frame| match frame {
            Frame::Output(out) => {
                let text = format!("O{}", String::from_utf8_lossy(out));
                match seen.last_mut().filter(|last| last.starts_with('O')) {
                    Some(last) => last.push_str(&text[1..]),
                    None => seen.push(text),
                }
            }
            other => seen.push(format!("{other:?}")),
        })?;
    }
    Ok(seen)
}

#[test]
fn the_wrapper_s_frames_come_out_whole_however_they_arrive() {
    let mut bytes = Vec::new();
    for (kind, body) in [
        (b'P', &b"4104"[..]),
        (b'O', b"hello\n"),
        (b'O', b""),
        (b'V', b"77 1"),
        (b'X', b"-15 1"),
    ] {
        bytes.push(kind);
        bytes.extend((body.len() as u16).to_be_bytes());
        bytes.extend(body);
    }
    let want = [
        "Started(4104)",
        "Ohello\n",
        "Whose { pid: 77, own: true }",
        "Ended { code: -15, held: true }",
    ];
    for step in 1..=bytes.len() {
        assert_eq!(frames(&bytes, step).expect("frames"), want, "{step}");
    }
    assert_eq!(
        frames(b"E\x00\x05nosuc", 3).expect("frames"),
        [r#"Failed("nosuc")"#]
    );
    // Anything else on the connection ends it.
    for wrong in [
        &b"Z\x00\x01a"[..],
        b"P\x00\x01x",
        b"X\x00\x01a",
        b"X\x00\x030 2",
        b"X\x00\x020 ",
        b"P\xff\xff",
    ] {
        assert!(frames(wrong, 1).is_err(), "{wrong:?}");
    }
    assert_eq!(shell_status(0), 0);
    assert_eq!(shell_status(7), 7);
    assert_eq!(shell_status(-9), 137);
}

fn narrow(_: char) -> usize {
    1
}

/// The gate's output for `parts`, each followed by a look at the prompt.
fn gated(gate: &mut Gate, parts: &[&str], cols: usize) -> (String, Vec<String>) {
    let (mut out, mut prompts) = (Vec::new(), Vec::new());
    for part in parts {
        gate.take(part.as_bytes(), cols, narrow, &mut out);
        prompts.push(gate.prompt());
    }
    (String::from_utf8(out).expect("text"), prompts)
}

#[test]
fn an_unfinished_line_waits_as_the_prompt_and_comes_out_whole() {
    let mut gate = Gate::new();
    let (out, prompts) = gated(&mut gate, &["one\ntw", "o\n>>> "], 40);
    assert_eq!(out, "one\ntwo\n");
    assert_eq!(prompts, ["tw", ">>> "]);
    let mut rest = Vec::new();
    gate.flush(&mut rest);
    assert_eq!(rest, b">>> ");
    assert!(gate.is_empty() && gate.prompt().is_empty());
    // Colors are no part of the prompt, and a progress line shows its last
    // state.
    let (_, prompts) = gated(&mut Gate::new(), &["\x1b[1;31m$ \x1b[0m"], 40);
    assert_eq!(prompts, ["$ "]);
    let (_, prompts) = gated(&mut Gate::new(), &["10%\r20%", "\r"], 40);
    assert_eq!(prompts[0], "20%");
    // Only the end of a long one fits.
    let long = "x".repeat(100) + "end";
    let (_, prompts) = gated(&mut Gate::new(), &[&long], 400);
    assert_eq!(prompts[0].chars().count(), PROMPT_MAX);
    assert!(prompts[0].ends_with("end"));
}

#[test]
fn tabs_become_blanks_up_to_the_next_stop() {
    let (out, _) = gated(&mut Gate::new(), &["a\tb\n\tc\n12345678\t9\n"], 40);
    assert_eq!(out, "a       b\n        c\n12345678        9\n");
}

#[test]
fn a_line_too_long_to_hold_comes_out_in_whole_rows_and_nothing_is_lost() {
    let text: String = (0..20_000u32)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let mut gate = Gate::new();
    let mut out = Vec::new();
    for part in text.as_bytes().chunks(700) {
        gate.take(part, 37, narrow, &mut out);
        assert_eq!(out.len() % 37, 0, "the cursor is at the start of a row");
        assert!(gate.prompt().chars().count() <= PROMPT_MAX);
    }
    assert!(out.len() > HELD_MAX);
    gate.flush(&mut out);
    assert_eq!(String::from_utf8(out).expect("text"), text);
    // Wide characters fill whole rows of an even width. On an odd one no row
    // is filled to its edge: a break is put between two of them.
    let wide = "日".repeat(HELD_MAX);
    for (cols, breaks) in [(6, false), (5, true)] {
        let mut out = Vec::new();
        let mut gate = Gate::new();
        gate.take(wide.as_bytes(), cols, |_| 2, &mut out);
        gate.flush(&mut out);
        let text = String::from_utf8(out).expect("no character is cut");
        assert_eq!(text.contains('\n'), breaks);
        assert_eq!(text.replace('\n', ""), wide);
    }
}

#[test]
fn what_is_typed_is_sent_in_frames_as_far_as_it_goes() {
    let mut typed = Typed::new();
    assert!(typed.input("héllo\n".as_bytes()));
    assert!(typed.end());
    assert!(!typed.end());
    assert!(!typed.input(b"too late\n"));
    typed.signal(15);
    let mut sent = Vec::new();
    let mut quota = 0;
    for _ in 0..64 {
        quota += 1;
        let _ = typed.flush(|bytes| {
            if quota == 0 {
                return Err(());
            }
            quota -= 1;
            sent.push(bytes[0]);
            Ok(1)
        });
    }
    assert_eq!(sent, b"I\x00\x07h\xc3\xa9llo\nD\x00\x00S\x00\x0215");
    // A program that does not read does not take memory without end.
    let mut typed = Typed::new();
    let mut taken = 0;
    while typed.input(&[b'x'; 1000]) {
        taken += 1000;
        assert!(taken <= TYPED_MAX);
    }
    assert!(taken > TYPED_MAX / 2);
}

#[test]
fn a_document_survives_backpressure_and_one_eof_without_keyboard_interleaving() {
    let text = format!("{}🍊{}", "あ".repeat(341), "k".repeat(65536 - 1027));
    assert_eq!(text.len(), 65536);
    assert!(Typed::document(String::new()).is_none());
    assert!(Typed::document(format!("{text}x")).is_none());
    assert!(Typed::document("hidden\0line".into()).is_none());
    let mut typed = Typed::document(text.clone()).unwrap();
    let mut expected = Vec::new();
    for chunk in text.as_bytes().chunks(1024) {
        expected.extend_from_slice(b"I\x04\x00");
        expected.extend_from_slice(chunk);
    }
    expected.extend_from_slice(b"D\0\0");
    let mut sent = Vec::new();
    for _ in 0..256 {
        assert!(!typed.input(b"inserted"));
        assert!(!typed.end());
        let mut available = 291;
        typed
            .flush(|bytes| {
                let n = available.min(bytes.len());
                assert!(bytes.len() <= 1024 + 6);
                available -= n;
                sent.extend_from_slice(&bytes[..n]);
                Ok::<_, ()>(n)
            })
            .unwrap();
    }
    assert_eq!(sent, expected);
}

#[test]
fn two_bounded_documents_share_one_stream_and_eof() {
    let code = "a".repeat(65536);
    let input = format!("{}x", "例".repeat(21845));
    assert_eq!(input.len(), 65536);
    for bad in [String::new(), "x\0".into(), "x".repeat(65537)] {
        assert!(Typed::pair(bad.clone(), input.clone()).is_none());
        assert!(Typed::pair(code.clone(), bad).is_none());
    }
    let mut typed = Typed::pair(code.clone(), input.clone()).unwrap();
    let mut sent = Vec::new();
    for _ in 0..512 {
        assert!(!typed.input(b"inserted"));
        let mut available = 293;
        typed
            .flush(|bytes| {
                let n = bytes.len().min(available);
                available -= n;
                sent.extend_from_slice(&bytes[..n]);
                Ok::<_, ()>(n)
            })
            .unwrap();
    }
    let mut expected = Vec::new();
    for chunk in format!("{code}{input}").as_bytes().chunks(1024) {
        expected.extend_from_slice(b"I\x04\x00");
        expected.extend_from_slice(chunk);
    }
    expected.extend_from_slice(b"D\0\0");
    assert_eq!(sent.len(), expected.len());
    assert!(sent == expected);
}

#[test]
fn cancelling_a_partially_written_document_does_not_queue_the_remaining_text() {
    let mut typed = Typed::document("x".repeat(65536)).unwrap();
    let mut sent = Vec::new();
    let mut room = 1;
    typed
        .flush(|bytes| {
            let n = room.min(bytes.len());
            sent.extend_from_slice(&bytes[..n]);
            room -= n;
            Ok::<_, ()>(n)
        })
        .unwrap();
    typed.signal(15);
    typed
        .flush(|bytes| {
            sent.extend_from_slice(bytes);
            Ok::<_, ()>(bytes.len())
        })
        .unwrap();
    assert_eq!(&sent[..3], b"I\x04\x00");
    assert_eq!(&sent[3..1027], &[b'x'; 1024]);
    assert_eq!(&sent[1027..], b"D\0\0S\0\x0215");
}

#[test]
fn the_application_can_answer_while_the_line_ring_is_full() {
    use crate::run_job_core::output_fits;
    assert!(output_fits(true, 0, 2048));
    assert!(!output_fits(false, 16_383, 2048));
    assert!(output_fits(false, 16_384, 2048));
    let mut typed = Typed::new();
    assert!(typed.input(b"a"));
    typed.answer(b"b");
    assert!(typed.input(b"c"));
    let mut sent = Vec::new();
    let mut room = 5;
    assert!(typed.flush_application(|bytes| {
        let n = room.min(bytes.len());
        sent.extend_from_slice(&bytes[..n]);
        room -= n;
        Ok::<_, ()>(n)
    }));
    assert!(typed.reply_pending());
    assert!(!typed.application_exit_note(1, true).is_empty());
    assert!(typed.flush_application(|bytes| {
        sent.extend_from_slice(bytes);
        Ok::<_, ()>(bytes.len())
    }));
    assert_eq!(sent, b"I\x00\x01aI\x00\x01bI\x00\x01c");
    assert!(!typed.reply_pending());
    assert!(typed.application_exit_note(1, true).is_empty());
    assert!(!typed.application_exit_note(1, false).is_empty());
    assert!(typed.application_exit_note(0, false).is_empty());
}

#[test]
fn only_failed_applications_hold_the_grid_and_only_until_the_original_deadline() {
    use crate::run_job_core::ExitPreview;
    let mut preview = ExitPreview::default();
    assert!(!preview.showing(0, 1));
    assert!(preview.showing(1, 10));
    assert!(preview.showing(1, 4009));
    assert!(!preview.showing(1, 4010));
    assert!(!preview.showing(1, 9000));
    let mut preview = ExitPreview::default();
    assert!(preview.showing(-9, 10));
    preview.dismiss();
    assert!(!preview.showing(-9, 11));
}

#[test]
fn output_and_exit_in_one_read_do_not_require_retaining_the_last_line() {
    let mut frames = Frames::new();
    let mut output = false;
    let mut status = None;
    frames
        .feed(
            b"P\x00\x011O\x00\x04textX\x00\x031 0",
            |frame| match frame {
                Frame::Output(_) => output = true,
                Frame::Ended { code, .. } => status = Some(code),
                _ => {}
            },
        )
        .unwrap();
    assert!(output);
    let note = Typed::new().application_exit_note(status.unwrap(), false);
    assert!(!note.is_empty() && !note.contains("text"));
}

#[test]
fn a_refused_reply_or_broken_write_keeps_only_a_fixed_diagnostic() {
    let mut typed = Typed::new();
    typed.answer(&[1; TYPED_MAX]);
    assert!(!typed.reply_pending());
    assert!(!typed.application_exit_note(1, true).is_empty());
    let mut typed = Typed::new();
    typed.answer(b"test response");
    assert!(!typed.flush_application(|_| Err(())));
    assert!(!typed.flush_application::<()>(|_| panic!("broken writer retried")));
    assert!(!typed.input(b"later"));
    let note = typed.application_exit_note(1, false);
    assert!(!note.is_empty() && !note.contains("test response"));
}

#[test]
fn an_interrupt_grows_into_a_kill_and_then_gives_up() {
    let mut stopping = Stopping::new(1_000);
    let mut signals = Vec::new();
    let mut now = 1_000;
    loop {
        match stopping.step(now) {
            StopMove::Signal(signal) => signals.push(signal),
            StopMove::GiveUp => break,
            StopMove::Wait => now += 50,
        }
        assert!(now < 60_000);
    }
    assert_eq!(signals, [2, 15, 15, 9, 9, 9]);
    assert!(now >= 10_000);
}

/// The rings are one set of statics: one test goes through them in order.
#[test]
fn a_terminal_gets_its_own_output_whole_and_never_another_s() {
    pty::set_active(0);
    let mut seen = Vec::new();
    // The shell's own output is drained in the order it was written.
    pty::write_output(b"abc");
    pty::write_output(b"def");
    assert!(pty::drain_output(|part| seen.extend_from_slice(part)));
    assert_eq!(seen, b"abcdef");
    assert!(!pty::drain_output(|_| panic!("nothing left")));

    // A terminal that is not active keeps its own.
    let one = (1u8, pty::generation(1));
    assert_eq!(pty::write_output_to(one.0, one.1, b"for one"), 7);
    assert!(pty::output_waits(1) && !pty::output_waits(0));
    assert!(!pty::drain_output(|_| panic!("not for the active one")));
    pty::set_active(1);
    assert_eq!(pty::origin(), one);
    seen.clear();
    pty::drain_output(|part| seen.extend_from_slice(part));
    assert_eq!(seen, b"for one");

    // Back-pressure: a writer that takes what fits and keeps the rest gets
    // everything through, in order.
    let source: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let (mut at, mut through) = (0, Vec::new());
    while at < source.len() {
        let room = pty::output_room(one.0, one.1);
        let taken = pty::write_output_to(one.0, one.1, &source[at..]);
        assert_eq!(taken, room.min(source.len() - at));
        at += taken;
        pty::drain_output(|part| through.extend_from_slice(part));
    }
    assert_eq!(through, source);

    // The shell's own writer cannot wait: what does not fit is counted and
    // said where it would have been.
    let room = pty::output_room(one.0, one.1);
    pty::write_output(&vec![b'x'; room + 1234]);
    seen.clear();
    pty::drain_output(|part| seen.extend_from_slice(part));
    let text = String::from_utf8(seen.clone()).expect("text");
    assert!(text.starts_with("xxx"));
    assert!(
        text.ends_with("\n[1234 bytes of output did not fit and are lost]\n"),
        "{}",
        &text[room..]
    );
    assert!(!pty::drain_output(|_| panic!("said once")));

    // The terminal closes: what was meant for it does not reach the next.
    pty::write_output_to(one.0, one.1, b"left over");
    pty::set_active(0);
    pty::reset(1);
    assert!(!pty::is_open(one.0, one.1));
    assert_eq!(pty::write_output_to(one.0, one.1, b"late"), 0);
    assert_eq!(pty::output_room(one.0, one.1), 0);
    pty::set_active(1);
    assert!(!pty::drain_output(|_| panic!("another terminal's output")));
    let next = pty::origin();
    assert_ne!(next, one);
    assert_eq!(pty::write_output_to(next.0, next.1, b"new"), 3);
    pty::set_active(0);
    // No such terminal.
    assert_eq!(pty::write_output_to(9, 1, b"x"), 0);
    assert_eq!(pty::write_output_to(0, 0, b"x"), 0);
}

const RECORD: &str = "# kagiroi rootfs\n\
    0000000000000000000000000000000000000000000000000000000000000001 10 /usr/bin/gtk4-demo\n\
    0000000000000000000000000000000000000000000000000000000000000002 11 /bin/bash\n\
    0000000000000000000000000000000000000000000000000000000000000003 12 /usr/bin/python3.11\n\
    0000000000000000000000000000000000000000000000000000000000000004 13 /usr/lib/x/y\n\
    0000000000000000000000000000000000000000000000000000000000000005 14 /usr/bin/sub/inner\n\
    zz 14 /usr/bin/broken\n\
    0000000000000000000000000000000000000000000000000000000000000006 15 /usr/share/applications/org.gtk.Demo4.desktop\n\
    0000000000000000000000000000000000000000000000000000000000000007 16 /usr/bin/a b";

#[test]
fn windows_menu_needs_the_wsk_command_and_never_opens_a_pe_directly() {
    let (name, title, line) = crate::program_list::TERMINAL_PROGRAMS
        .iter()
        .find(|row| row.0 == "wsk")
        .unwrap();
    assert!(title.contains("Windows"));
    assert_eq!(*line, "wsk");
    let mut record = Record::new();
    for path in [
        "/opt/kagiroi/windows-arm64/chrome.exe",
        "/usr/share/kagiroi/x64/md2html.exe",
    ] {
        record.take(format!("{} 512 {path}\n", "a".repeat(64)).as_bytes());
    }
    record.end();
    for unavailable in [*name, "chrome.exe", "md2html.exe"] {
        assert!(record.find(unavailable).is_none());
    }
    record.take(format!("{} 64 /usr/bin/wsk\n", "b".repeat(64)).as_bytes());
    record.end();
    assert_eq!(record.find(name).unwrap().path, "/usr/bin/wsk");
}

#[test]
fn x64_menu_offers_only_the_installed_runner_and_never_the_foreign_data() {
    let mut record = Record::new();
    let (name, _, line) = crate::program_list::TERMINAL_PROGRAMS
        .iter()
        .find(|row| row.0 == "kapp")
        .unwrap();
    assert_eq!(*line, "run kapp --list");
    record.take(format!("{} 4096 /usr/share/kagiroi/x64/app.exe\n", "a".repeat(64)).as_bytes());
    record.end();
    assert!(record.find(name).is_none());
    assert!(record.find("app.exe").is_none());
    record.take(format!("{} 1048576 /usr/local/bin/kapp\n", "b".repeat(64)).as_bytes());
    record.end();
    assert_eq!(record.find(name).unwrap().path, "/usr/local/bin/kapp");
}

#[test]
fn cpp_aliases_resolve_only_to_the_regular_compiler_in_this_image() {
    let mut record = Record::new();
    let compiler = "/usr/bin/aarch64-linux-gnu-g++-12";
    let names = ["c++", "g++", "g++-12", "/usr/bin/g++"];
    for name in names {
        assert!(record.find(name).is_none());
    }
    record.take(format!("{} 128 {compiler}\n", "a".repeat(64)).as_bytes());
    record.end();
    for name in names {
        assert_eq!(record.find(name).unwrap().path, compiler);
    }
    assert!(record.find("/tmp/g++").is_none());
    assert!(record.find("/usr/bin/other/c++").is_none());
    record.take(format!("{} 256 /usr/bin/g++\n", "b".repeat(64)).as_bytes());
    record.end();
    assert_eq!(record.find("g++").unwrap().size, 256);
}

#[test]
fn the_program_list_is_read_from_the_image_s_record_in_pieces_of_any_size() {
    for step in [1, 7, 64, 4096] {
        let mut record = Record::new();
        for part in RECORD.as_bytes().chunks(step) {
            record.take(part);
        }
        record.end();
        let paths: Vec<&str> = record.programs.iter().map(|p| p.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "/usr/bin/gtk4-demo",
                "/bin/bash",
                "/usr/bin/python3.11",
                "/usr/bin/a b"
            ],
            "{step}"
        );
        assert_eq!(
            record.desktop,
            ["/usr/share/applications/org.gtk.Demo4.desktop"]
        );
        let bash = record.find("bash").expect("bash");
        assert_eq!(
            (bash.path.as_str(), bash.size, bash.digest[31]),
            ("/bin/bash", 11, 2)
        );
        assert_eq!(
            record.find("/usr/bin/python3.11").map(|p| p.name()),
            Some("python3.11")
        );
        // Links of the image are found as what they lead to.
        for (link, target) in [
            ("sh", "/bin/bash"),
            ("/usr/bin/python3", "/usr/bin/python3.11"),
        ] {
            assert_eq!(record.find(link).map(|p| p.path.as_str()), Some(target));
        }
        assert!(record.find("awk").is_none());
        assert!(record.find("broken").is_none() && record.find("").is_none());
        assert!(record.find("/usr/lib/x/y").is_none());
    }
}

#[test]
fn a_desktop_file_becomes_an_application_when_its_program_is_there() {
    let mut record = Record::new();
    record.take(RECORD.as_bytes());
    record.end();
    let path = "/usr/share/applications/org.gtk.Demo4.desktop";
    let text = "[Desktop Entry]\nName=GTK Demo\nExec=gtk4-demo %f\nTerminal=false\nType=Application\n\n[Desktop Action x]\nName=Other\nExec=bash\n";
    let app = parse_desktop(path, text, &record).expect("app");
    assert_eq!(app.id, "org.gtk.Demo4");
    assert_eq!(app.title, "GTK Demo");
    assert_eq!(app.path, "/usr/bin/gtk4-demo");
    let apps = [app];
    for name in ["GTK Demo", "gtk demo", "gtk4-demo", "org.gtk.Demo4"] {
        assert!(find_app(&apps, name).is_some(), "{name}");
    }
    assert!(find_app(&apps, "gtk").is_none());
    for (from, to) in [
        ("Exec=gtk4-demo", "Exec=gone"),
        ("Terminal=false", "Terminal=true"),
        ("Type=Application", "Type=Link"),
        ("Terminal=false", "NoDisplay=true"),
    ] {
        assert!(
            parse_desktop(path, &text.replace(from, to), &record).is_none(),
            "{to}"
        );
    }
}

#[test]
fn an_application_is_listed_only_with_the_settings_it_needs() {
    let path = "/usr/share/applications/org.gtk.WidgetFactory4.desktop";
    let text = "[Desktop Entry]\nName=Widget Factory\nExec=gtk4-widget-factory\nType=Application\n";
    let digest = "0".repeat(64);
    let program = format!("{digest} 10 /usr/bin/gtk4-widget-factory\n");
    let schemas = "/usr/share/glib-2.0/schemas";
    for (settings, listed) in [
        (
            format!("{digest} 10 {schemas}/org.gtk.Demo4.gschema.xml\n"),
            false,
        ),
        (format!("{digest} 10 {schemas}/gschemas.compiled\n"), true),
    ] {
        let mut record = Record::new();
        record.take(program.as_bytes());
        record.take(settings.as_bytes());
        record.end();
        assert_eq!(
            parse_desktop(path, text, &record).is_some(),
            listed,
            "{settings}"
        );
    }
}

#[test]
fn nothing_is_drawn_under_the_spawn_transport_s_lock() {
    let source = include_str!("../../src/orchestrator/spawn.rs");
    let (_, body) = source
        .split_once("\nfn handle_spawn_response(")
        .expect("the response handler");
    let (body, _) = body.split_once("\n}\n").expect("its end");
    assert!(body.contains("launch_report::note_response("));
    for drawing in ["framebuffer::", "ui::terminal::", "pty::", "shell_feed::"] {
        assert!(
            !body.contains(drawing),
            "{drawing} in handle_spawn_response"
        );
    }
    // Control traffic and what another owner follows is not a launch.
    let hook = body.find("launch_report::note_response(").expect("hook");
    let before = &body[..hook];
    let condition = &before[before.rfind("if ").expect("condition")..];
    assert!(condition.contains("SpawnServiceKind::Control"));
    assert!(condition.contains("!inflight.tracked"));
}

#[test]
fn tab_only_output_reaches_the_terminal_before_the_line_ends() {
    let mut gate = Gate::new();
    let mut out = Vec::new();
    gate.take(&vec![b'\t'; HELD_MAX], 37, narrow, &mut out);
    assert!(out.len() > HELD_MAX * 7);
    assert_eq!(out.len() % 37, 0);
    gate.flush(&mut out);
    assert_eq!(out, vec![b' '; HELD_MAX * 8]);
}

#[test]
fn open_takes_an_installed_package_by_its_title_or_its_name() {
    use crate::program_list::installed_line;
    let line = |rest: &str| {
        installed_line(
            [
                ("カレンダー", "pkg run calendar"),
                ("2048", "pkg run tiles"),
                ("Paint It", "pkg run paint"),
            ],
            rest,
        )
    };
    for (rest, wanted) in [
        ("calendar", "pkg run calendar"),
        (" Calendar ", "pkg run calendar"),
        ("カレンダー", "pkg run calendar"),
        ("2048", "pkg run tiles"),
        ("paint it a.png", "pkg run paint a.png"),
        ("paint a.png b.png", "pkg run paint a.png b.png"),
    ] {
        assert_eq!(line(rest).as_deref(), Some(wanted), "{rest}");
    }
    // A name that only begins like one, or cuts a character, is another one.
    for rest in ["", "calendars", "cal", "カレンダ", "カレンダー帳", "é"] {
        assert_eq!(line(rest), None, "{rest}");
    }
}

#[test]
fn codex_login_uses_an_installed_browser_with_its_exact_desktop_identity() {
    use crate::program_list::{App, codex_login_browser};
    use libos_common::spawn_policy::{
        DAWN_BROWSER_ELF_PATH, DAWN_FIREFOX_ESR_ELF, GOOGLE_CHROME_STABLE_ELF,
    };

    let browser = |id: &str, path: &str| App {
        title: String::from("Same display name"),
        id: String::from(id),
        path: String::from(path),
    };
    let chrome = browser("google-chrome", GOOGLE_CHROME_STABLE_ELF);
    let chromium = browser("chromium", DAWN_BROWSER_ELF_PATH);
    let firefox = browser("firefox-esr", DAWN_FIREFOX_ESR_ELF);
    for app in [&chrome, &chromium, &firefox] {
        assert_eq!(codex_login_browser(core::slice::from_ref(app)), Some(app));
    }
    assert_eq!(
        codex_login_browser(&[chromium.clone(), chrome.clone()]),
        Some(&chrome)
    );
    assert_eq!(
        codex_login_browser(&[chrome.clone(), firefox.clone()]),
        Some(&firefox)
    );
    assert!(
        codex_login_browser(&[
            browser("local-copy", GOOGLE_CHROME_STABLE_ELF),
            browser("google-chrome", "/tmp/chrome"),
            browser("google-chrome", DAWN_BROWSER_ELF_PATH),
        ])
        .is_none()
    );
}

#[test]
fn redirected_frames_keep_complete_lines_and_refuse_unfinished_or_oversized_output() {
    use crate::run_job_core::RedirectedOutput;
    let mut target = RedirectedOutput::default();
    for chunk in [b"first\nse".as_slice(), b"cond\r\n", b"tail"] {
        target.push(chunk, 18);
    }
    assert_eq!(target.completed(true), Some(&b"first\nsecond\r\ntail"[..]));
    assert!(target.completed(false).is_none());
    target.push(b"X", 18);
    assert!(target.overflowed());
    assert!(target.completed(true).is_none());
}

#[test]
fn a_requested_output_file_never_publishes_a_truncated_or_non_text_result() {
    use crate::run_job_core::OutputFile;
    assert!(OutputFile::new("a\nb".into()).is_err());
    let mut output = OutputFile::new("receipt".into()).unwrap();
    output.push(b"abc");
    output.push(b"def\n");
    assert_eq!(output.text(), Some("abcdef\n"));
    output.push(&[0xff]);
    assert!(output.text().is_none());
    output.push(&[0; abi::storage_channel::STORAGE_CHANNEL_SLOT_DATA_BYTES_V1]);
    output.push(b"appears valid");
    assert!(output.text().is_none());
}

/// `run --emit`: the lines a host tool reads from the serial log. The same
/// vector is checked by `tools/kagiroi_agent/tests/test_kagiroi_guest.py`.
#[test]
fn emitted_lines_fit_one_serial_write_and_carry_the_whole_output() {
    use crate::run_job_core::{
        EMIT_FRAME_BYTES, EMIT_LIMIT, EMIT_LINE_MAX, Emit, base64, crc32, emit_refused,
    };
    assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    assert!(Emit::new("").is_err());
    assert!(Emit::new("a b").is_err());
    assert!(Emit::new(&"x".repeat(25)).is_err());

    let tag = "x".repeat(24);
    let mut emit = Emit::new(&tag).unwrap();
    let mut lines = Vec::new();
    lines.push(emit.started(4103));
    let output: Vec<u8> = (0..1000u32).map(|n| (n * 7 % 256) as u8).collect();
    for piece in output.chunks(97) {
        emit.push(piece, |line| lines.push(String::from(line)));
    }
    emit.end(Some(0), Some(0), None, |line| {
        lines.push(String::from(line))
    });
    let run = format!("[AGENT][RUN] v1 {tag} pid=4103");
    assert_eq!(lines[0], format!("{run} c={:08x}", crc32(run.as_bytes())));
    let frames = output.len().div_ceil(EMIT_FRAME_BYTES);
    assert_eq!(lines.len(), 1 + frames + 1);
    for line in &lines {
        assert!(line.len() + 1 <= EMIT_LINE_MAX + 1, "{}", line.len());
        assert!(line.is_ascii());
    }
    let mut joined = Vec::new();
    for (seq, line) in lines[1..=frames].iter().enumerate() {
        let parts: Vec<&str> = line.split(' ').collect();
        assert_eq!(
            parts[..4],
            ["[AGENT][OUT]", "v1", tag.as_str(), &seq.to_string()]
        );
        let start = seq * EMIT_FRAME_BYTES;
        let piece = &output[start..(start + EMIT_FRAME_BYTES).min(output.len())];
        let mut covered = format!("{tag} {seq} ").into_bytes();
        covered.extend_from_slice(piece);
        assert_eq!(parts[4], format!("{:08x}", crc32(&covered)));
        assert_eq!(parts[5], base64(piece));
        joined.extend_from_slice(piece);
    }
    assert_eq!(joined, output);
    let end = lines.last().unwrap();
    assert!(end.starts_with(&format!(
        "[AGENT][END] v1 {tag} how=exit status=0 code=0 bytes=1000 sent=1000 frames={frames} cut=0 sha256="
    )));
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(&output);
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    let (body, check) = end.rsplit_once(" c=").unwrap();
    assert!(body.ends_with(&hex));
    assert_eq!(check, format!("{:08x}", crc32(body.as_bytes())));

    // A said end, a cut copy, and a refusal.
    let mut emit = Emit::new("t1").unwrap();
    let mut lines = Vec::new();
    let big = vec![b'a'; (EMIT_LIMIT as usize) + 10];
    emit.push(&big, |line| lines.push(String::from(line)));
    emit.end(
        None,
        None,
        Some("止まりました。".repeat(30).as_str()),
        |line| lines.push(String::from(line)),
    );
    let end = lines.last().unwrap();
    assert!(end.contains(" how=said status=- code=- "));
    assert!(end.contains(&format!(" bytes={} sent={EMIT_LIMIT} ", big.len())));
    assert!(end.contains(" cut=1 "));
    let said = &lines[lines.len() - 2];
    assert!(said.starts_with("[AGENT][SAID] v1 t1 "));
    assert!(said.len() <= EMIT_LINE_MAX);
    let refused = emit_refused("t2", false, &"ありません".repeat(40)).unwrap();
    assert!(refused.starts_with("[AGENT][REFUSED] v1 t2 kind=failed why="));
    assert!(refused.len() <= EMIT_LINE_MAX);
    assert!(emit_refused("bad tag", true, "x").is_none());
}

/// The vector shared with the host tool's decoder test.
#[test]
fn emitted_lines_match_the_host_decoders_vector() {
    use crate::run_job_core::Emit;
    let mut emit = Emit::new("vec1").unwrap();
    let mut lines = Vec::new();
    emit.push(b"hello\n", |line| lines.push(String::from(line)));
    emit.end(Some(3), Some(3), None, |line| {
        lines.push(String::from(line))
    });
    assert_eq!(
        lines,
        [
            "[AGENT][OUT] v1 vec1 0 a4ea9e3d aGVsbG8K",
            "[AGENT][END] v1 vec1 how=exit status=3 code=3 bytes=6 sent=6 frames=1 cut=0 sha256=5891b5b522d5df086d0ff0b110fbd9d21bb4fc7163af34d08286a2e846f6be03 c=d08ed0ea",
        ]
    );
}

/// A program that prints a line and then waits (a supervisor) is seen up to
/// its last byte: the held part goes out as a shorter frame, and the end
/// still counts every byte once.
#[test]
fn a_waiting_programs_last_line_is_not_held_back() {
    use crate::run_job_core::{EMIT_FRAME_BYTES, Emit};
    let mut emit = Emit::new("w").unwrap();
    let mut lines = Vec::new();
    let first = vec![b'x'; EMIT_FRAME_BYTES + 5];
    emit.push(&first, |line| lines.push(String::from(line)));
    assert_eq!(lines.len(), 1);
    emit.flush(|line| lines.push(String::from(line)));
    assert_eq!(lines.len(), 2);
    assert!(lines[1].starts_with("[AGENT][OUT] v1 w 1 "));
    // Nothing held: no empty frame.
    emit.flush(|line| lines.push(String::from(line)));
    assert_eq!(lines.len(), 2);
    emit.push(b"hello\n", |line| lines.push(String::from(line)));
    emit.flush(|line| lines.push(String::from(line)));
    emit.end(Some(0), Some(0), None, |line| {
        lines.push(String::from(line))
    });
    assert!(lines[2].starts_with("[AGENT][OUT] v1 w 2 "));
    let end = lines.last().unwrap();
    let total = first.len() + 6;
    assert!(end.contains(&format!(" bytes={total} sent={total} frames=3 ")));
}

#[test]
fn what_had_its_window_open_is_offered_again_after_a_restart() {
    let mut launches = Launches::new();
    for (trace, line) in [
        (1, Some("pkg run files --find 'a'")),
        (2, Some("pkg run files --find 'a'")),
        (3, None),
        (4, Some("open demo")),
        (5, Some("pkg run gone")),
    ] {
        assert!(launches.register(trace, HERE, "it", Voice::Lines));
        if let Some(line) = line {
            launches.opens_with(trace, line);
        }
    }
    let programs = [
        ("ファイル", "pkg run files"),
        ("別", "pkg run file"),
        ("Demo", "open demo"),
    ];
    let open = |launches: &Launches| launches.open_lines(programs.into_iter());
    assert!(open(&launches).is_empty(), "none of them runs yet");
    for trace_id in 1..=5 {
        let pid = 4000 + trace_id as u32;
        launches.note(answer(trace_id, SPAWN_RESP_STATUS_OK, 0, pid), 0);
    }
    // The program's own line, without what was typed behind it.
    assert_eq!(open(&launches), ["pkg run files", "open demo"]);
    launches.stops(4004);
    assert_eq!(open(&launches), ["pkg run files"], "one is being stopped");

    let lines = ["pkg run files", "open demo", "pkg run gone"].map(String::from);
    let again = Reopen::new(&lines, programs.into_iter(), 160).unwrap();
    assert_eq!(again.line, "pkg run files; open demo");
    assert_eq!(
        again.text,
        "前回開いていた「ファイル」「Demo」を開き直せます"
    );
    assert_eq!(again.names, "ファイル、Demo");
    assert!(!again.whole, "one of them is not here, or not known yet");
    assert!(
        Reopen::new(&lines[..2], programs.into_iter(), 160)
            .unwrap()
            .whole
    );
    // Only what fits into one line is promised.
    let short = Reopen::new(&lines, programs.into_iter(), 20).unwrap();
    assert_eq!(short.line, "pkg run files");
    assert!(short.text.contains("「ファイル」を"));
    assert_eq!(Reopen::new(&lines[2..], programs.into_iter(), 160), None);
}

#[test]
fn a_person_is_asked_only_when_there_are_other_data_to_open() {
    let (text, offers) = data_words("=memo 1.0+2", "メモ").expect("words");
    assert!(offers);
    assert_eq!(
        text,
        "メモ 1.0+2 を開きました。前に 1.0+2 を使っていたときのデータにも戻せます"
    );
    for said in ["<memo 1.0", "?memo 1.0", "!memo No space left on device"] {
        let (text, offers) = data_words(said, "メモ").expect("words");
        assert!(!offers && text.contains("メモ"), "{text}");
    }
    for said in ["", "=", "=memo", "xmemo 1.0"] {
        assert_eq!(data_words(said, "メモ"), None, "{said:?}");
    }
    assert_eq!(
        old_data_line("pkg run memo a.txt").as_deref(),
        Some("pkg run --old-data memo a.txt")
    );
    assert_eq!(old_data_line("run --window top"), None);
}

// ---- a program that asks for panels -----------------------------------------------

#[test]
fn a_program_that_asks_is_called_what_the_person_calls_it() {
    let called = |line: &str| {
        let words = split_words(line).expect("words");
        crate::panel_ask_core::asker(&words[0], &words).to_string()
    };
    for (line, name) in [
        ("/usr/local/bin/claude -p x", "claude"),
        ("python3 /home/fixture/ask.py now", "ask.py"),
        ("/usr/bin/python3.11 -I -B ask.py", "ask.py"),
        // Which word is the script is not known here.
        ("python3 -c print", "python3"),
        ("bash", "bash"),
        ("shfmt a.sh", "shfmt"),
    ] {
        assert_eq!(called(line), name, "{line}");
    }
}

/// Tests that start programs of this Mac and talk to them. A check that runs
/// without the rest of the machine (the isolated one of a proposed change)
/// cannot run them, and leaves this module, by its name, for the owner's.
mod outside_isolation {
    use super::*;

    /// The runner itself, started by a system that answers its limits as told:
    /// what it says on its socket. The socket has no listener when it starts,
    /// as when another program floods it.
    #[test]
    fn the_runner_starts_a_program_only_after_the_system_took_its_limits() {
        use std::io::Read;
        use std::os::unix::net::UnixListener;
        let folder = std::env::temp_dir().join(format!("runner-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let (socket, ready) = (folder.join("s"), folder.join("r"));
        let said = |answer: &str, words: &[&str]| {
            let runner = runner_source().replace("ctypes.CDLL(None).syscall(*give)", answer);
            let words: Vec<String> = words.iter().copied().map(String::from).collect();
            let path = socket.to_str().expect("a path");
            let args =
                runner_args(&runner, path, &words, Some((24, 80)), Some("127")).expect("args");
            drop(UnixListener::bind(&socket).expect("a socket nobody listens on"));
            let mut child = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .args(&args)
                .stdin(std::process::Stdio::null())
                .spawn()
                .expect("python3");
            std::thread::sleep(std::time::Duration::from_millis(300));
            let listener = UnixListener::bind(&ready).expect("a listener");
            std::fs::rename(&ready, &socket).expect("the socket");
            let mut text = Vec::new();
            listener.set_nonblocking(true).expect("a wait with an end");
            let mut peer = (0..500)
                .find_map(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    listener.accept().ok()
                })
                .expect("the runner tries again")
                .0;
            peer.set_nonblocking(false)
                .expect("its words are waited for");
            peer.read_to_end(&mut text).expect("what it says");
            child.wait().expect("its end");
            std::fs::remove_file(&socket).expect("the next socket");
            String::from_utf8_lossy(&text).into_owned()
        };
        let started = said("127", &["/bin/echo", "a b", "#1x1"]);
        assert!(started.starts_with('P'), "{started:?}");
        assert!(started.contains("a b #1x1\n"), "{started:?}");
        assert!(started.ends_with("0 0"), "{started:?}");
        // Not taken, or not all of it.
        for answer in ["-1", "63"] {
            let refused = said(answer, &["/bin/echo", "a b"]);
            assert!(refused.starts_with('E'), "{refused:?}");
            assert!(refused.contains("did not take"), "{refused:?}");
            assert!(!refused.contains("a b"), "{refused:?}");
        }
        let _ = std::fs::remove_dir(&folder);
    }

    /// A line of the terminal's shell runs in the folder the terminal is in, and
    /// the runner says where it left it.
    #[test]
    fn a_line_of_the_shell_moves_its_terminal() {
        use std::io::Read;
        use std::os::unix::net::UnixListener;
        let place = std::env::temp_dir().join(format!("shell-line-{}", std::process::id()));
        std::fs::create_dir_all(place.join("a b")).expect("a folder");
        let place = place.canonicalize().expect("a folder");
        let runner = runner_source();
        let ran = |number: usize, folder: &str, line: &str| {
            let socket = place.join(format!("s{number}"));
            let listener = UnixListener::bind(&socket).expect("a socket");
            let words = [
                "/bin/bash",
                "-c",
                crate::shell_line::SCRIPT,
                crate::shell_line::NAME,
                line,
            ]
            .map(String::from);
            let args = runner_args_in(
                runner,
                socket.to_str().expect("a path"),
                &words,
                None,
                None,
                Some(&format!("@{folder}")),
            )
            .expect("args");
            let mut child = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .args(&args)
                .stdin(std::process::Stdio::null())
                .spawn()
                .expect("python3");
            let mut said = Vec::new();
            let mut peer = listener.accept().expect("the runner").0;
            peer.read_to_end(&mut said).expect("what it says");
            child.wait().expect("its end");
            let (mut left, mut code, mut out) = (String::new(), None, String::new());
            let mut names = Vec::new();
            Frames::new()
                .feed(&said, |frame| match frame {
                    Frame::Folder(folder) => left = folder.into(),
                    Frame::Names(some) => names.extend(some.lines().map(String::from)),
                    Frame::Ended { code: with, .. } => code = Some(with),
                    Frame::Output(bytes) => out.push_str(&String::from_utf8_lossy(bytes)),
                    Frame::Failed(why) => panic!("{why}"),
                    _ => {}
                })
                .expect("frames");
            (left, code, out, names)
        };
        let here = place.to_str().expect("a path");
        let (left, code, _, names) = ran(0, here, "cd 'a b' && echo x > made*; false");
        assert_eq!((left, code), (format!("{here}/a b"), Some(1)));
        assert!(place.join("a b/made*").exists());
        assert_eq!(names, ["made*"]);
        let (_, _, _, names) = ran(3, here, "true");
        assert!(names.contains(&"a b/".into()) && names.contains(&"a b/made*".into()));
        let (left, code, out, _) = ran(1, &format!("{here}/a b"), "cat 'made*' | tr x y; exit 3");
        assert_eq!((left, code), (format!("{here}/a b"), Some(3)));
        assert!(out.ends_with("y\n"), "{out}");
        let (left, code, out, _) = ran(4, here, "cd none; cd s0");
        assert_eq!((left.as_str(), code), (here, Some(1)));
        assert!(
            out.contains("none: ありません") && out.contains("s0: フォルダーではありません"),
            "{out}"
        );
        // A folder that is gone.
        let (left, code, out, _) = ran(2, &format!("{here}/gone"), "true");
        assert!(!left.contains("gone") && code == Some(0), "{left}");
        assert!(out.contains("はもうありません"), "{out}");
        let _ = std::fs::remove_dir_all(&place);
    }

    /// A request to end the runner ends its program too, one that does not listen
    /// included. Left alone, `memo` kept running with nobody to answer for it.
    #[test]
    fn a_runner_that_is_asked_to_end_takes_its_program_with_it() {
        use std::io::Read;
        use std::os::unix::net::UnixListener;
        use std::os::unix::process::ExitStatusExt;
        let folder = std::env::temp_dir().join(format!("runner-end-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let runner = runner_source();
        let deaf = "import signal, time; signal.signal(15, signal.SIG_IGN); \
                print('up', flush=True); time.sleep(60)";
        let listens = "import time; print('up', flush=True); time.sleep(60)";
        for (name, program, code) in [("listens", listens, 143), ("deaf", deaf, 137)] {
            let socket = folder.join(name);
            let listener = UnixListener::bind(&socket).expect("a socket");
            let words: Vec<String> = ["/usr/bin/env", "python3", "-c", program]
                .map(String::from)
                .into();
            let path = socket.to_str().expect("a path");
            let args = runner_args(runner, path, &words, None, None).expect("args");
            let mut child = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .args(&args)
                .stdin(std::process::Stdio::null())
                .spawn()
                .expect("python3");
            let mut peer = listener.accept().expect("the runner").0;
            peer.set_read_timeout(Some(std::time::Duration::from_secs(20)))
                .expect("a wait with an end");
            let mut text = Vec::new();
            while !text.ends_with(b"up\n") {
                let mut byte = [0];
                peer.read_exact(&mut byte).expect("the program is up");
                text.push(byte[0]);
            }
            let started = String::from_utf8_lossy(&text[3..]).into_owned();
            let digits: String = started.chars().take_while(char::is_ascii_digit).collect();
            let program: i32 = digits.parse().expect("its pid");
            let signal = |number: &str, pid: String| {
                std::process::Command::new("/bin/kill")
                    .args([number, &pid])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .expect("kill")
                    .success()
            };
            assert!(signal("-TERM", child.id().to_string()));
            peer.read_to_end(&mut text).expect("its last words");
            let end = child.wait().expect("its end");
            assert_eq!((end.code(), end.signal()), (Some(code), None), "{name}");
            assert!(!signal("-0", program.to_string()), "{name} is still there");
        }
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// The runner tells the system which folder is the program's own as
    /// `abi::withheld` reads it, and on anything but the disk that there is none.
    #[test]
    fn the_runner_names_the_folder_of_its_own_as_the_system_reads_it() {
        use abi::withheld;
        let wrapper = include_str!("../../src/runtime/run_job_wrapper.py");
        let (_, rest) = wrapper.split_once("    bits = int(bits)\n").expect("bits");
        let (made, _) = rest.split_once("    give = ").expect("give");
        let script = format!(
            "import sys\n\
         class os:\n    environ = {{}}\n    makedirs = lambda path, exist_ok: None\n\
         \x20   stat = lambda path: type('S', (), dict(st_ino=ino))\n\
         for ino in map(int, sys.argv[1:]):\n    os.environ.clear(); bits, name = 115, 'memo'\n\
         {made}    print(bits, os.environ.get('HOME'))\n"
        );
        let last = 2_704_155u64;
        let numbers = [2, 3, 4, 77, 4_096, 65_535, 1_000_003, last];
        let on_disk = |number: u64| (1u64 << 48 | number).to_string();
        let mut asked: Vec<String> = numbers.iter().map(|&n| on_disk(n)).collect();
        // Past what the bits can tell; and a machine without the disk.
        asked.extend([on_disk(last + 1), String::from("77")]);
        let out = std::process::Command::new("python3")
            .args(["-I", "-S", "-c", &script])
            .args(&asked)
            .output()
            .expect("python3");
        let text = String::from_utf8(out.stdout).expect("text");
        let mut lines = text.lines();
        for number in numbers {
            let own = withheld::own(number).expect("a number the bits can tell");
            assert_eq!(
                lines.next(),
                Some(format!("{} /home/.apps/memo", 115 | own).as_str()),
                "{number}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let none = format!("{} None", 115 | withheld::OWN);
        assert_eq!(lines.collect::<Vec<_>>(), [none.as_str(), &none]);
    }

    /// A program with a window of its own gives up as much as one in a terminal
    /// before it starts, and its end is told as it was.
    #[test]
    fn a_program_with_a_window_gives_up_the_same_before_it_starts() {
        let runner = include_str!("../../src/runtime/run_job_wrapper.py");
        let window = crate::run_job_core::window_wrapper(runner).expect("the part that gives up");
        let run = |answer: &str, words: &[&str]| {
            // The call of the system, answered here with what it was given.
            let script = window.replace(
                "ctypes.CDLL(None).syscall(*give)",
                &format!("(print([n.value for n in give], flush=True), {answer})[1]"),
            );
            assert_ne!(script, window);
            let args = crate::run_job_core::runner_args(
                &script,
                "-",
                &words.iter().copied().map(String::from).collect::<Vec<_>>(),
                None,
                Some("127"),
            )
            .expect("arguments");
            let out = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .args(&args)
                .output()
                .expect("python3");
            (
                out.status.code(),
                String::from_utf8(out.stdout).expect("text"),
            )
        };
        let given = "[674, 25, 127, 0, 0, 0, 0]\n";
        let echo = ["/bin/echo", "a b", ""];
        assert_eq!(run("127", &echo), (Some(0), format!("{given}a b \n")));
        let ends = |how: &str| run("127", &["/bin/sh", "-c", how]).0;
        assert_eq!((ends("exit 3"), ends("kill -9 $$")), (Some(3), Some(137)));
        // Not taken, or not all of it: it does not start.
        assert_eq!(run("-1", &echo), (Some(1), String::from(given)));
        assert_eq!(run("63", &echo), (Some(1), String::from(given)));
    }

    /// The programs of the shelf keep the time of the desktop's clock: with the
    /// time of UTC a calendar in Japan showed the day before until nine o'clock.
    #[test]
    fn a_program_can_keep_the_time_of_the_desktop_s_clock() {
        for (ahead, env, midnight) in [
            (540, "TZ=<+09>-09:00", "1 09:00"),
            (0, "TZ=<+00>-00:00", "1 00:00"),
            (345, "TZ=<+05>-05:45", "1 05:45"),
            (-210, "TZ=<-03>+03:30", "31 20:30"),
            (-15, "TZ=<+00>+00:15", "31 23:45"),
        ] {
            assert_eq!(crate::run_job_core::zone_env(ahead), env);
            let out = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .arg("import time; print(time.strftime('%-d %H:%M', time.localtime(0)))")
                .env("TZ", env.strip_prefix("TZ=").unwrap())
                .output()
                .expect("python3");
            assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), midnight);
        }
    }

    /// The desktop gets the last line a program wrote of errors, only of one that
    /// fell; the rest goes to the console as it did.
    #[test]
    fn a_program_with_a_window_that_fell_says_its_last_words() {
        use std::io::{Read as _, Write as _};
        let runner = include_str!("../../src/runtime/run_job_wrapper.py");
        let window = crate::run_job_core::window_wrapper(runner).expect("the part that gives up");
        let place = std::env::temp_dir().join(format!("kagi-fall-{}", std::process::id()));
        let _ = std::fs::remove_file(&place);
        let desk = std::os::unix::net::UnixListener::bind(&place).expect("a socket");
        let socket = libos_common::app_net_grant::dawn_run::SOCKET;
        assert_eq!(window.matches(socket).count(), 1);
        let window = window.replace(socket, place.to_str().unwrap());
        let (heard, hears) = std::sync::mpsc::channel();
        let listens = std::thread::spawn(move || {
            for peer in desk.incoming() {
                let (mut peer, mut frame) = (peer.unwrap(), [0; 3]);
                peer.read_exact(&mut frame).unwrap();
                let mut line = vec![0; usize::from(u16::from_be_bytes([frame[1], frame[2]]))];
                peer.read_exact(&mut line).unwrap();
                let line = String::from_utf8(line).unwrap();
                let done = line == "done";
                heard.send((frame[0], line)).unwrap();
                if done {
                    break;
                }
            }
        });
        let run = |words: &[&str]| {
            let words = words.iter().copied().map(String::from).collect::<Vec<_>>();
            let args = crate::run_job_core::runner_args(&window, "-", &words, None, None).unwrap();
            let out = std::process::Command::new("python3")
                .args(["-I", "-S", "-B", "-c"])
                .args(&args)
                .output()
                .expect("python3");
            let line = hears.try_recv().ok().map(|(kind, line)| {
                assert_eq!(kind, b'E');
                line
            });
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).into_owned(),
                line,
            )
        };
        let shell = |script: &str| run(&["/bin/sh", "-c", script]);
        let said = |line: &str| Some(String::from(line));
        let two = "Traceback\n  色がありません\n\n";
        assert_eq!(
            shell("printf 'Traceback\\n  色がありません\\n\\n' >&2; exit 3"),
            (Some(3), two.into(), said("色がありません"))
        );
        // It ended well, or without a word: nothing is said.
        assert_eq!(shell("echo late >&2"), (Some(0), "late\n".into(), None));
        assert_eq!(shell("exit 3"), (Some(3), String::new(), None));
        // A child that holds the output does not hold up the end.
        let began = std::time::Instant::now();
        assert_eq!(
            shell("sleep 20 >/dev/null & echo gone >&2; exit 4").2,
            said("gone")
        );
        assert!(began.elapsed().as_secs() < 15);
        let long = shell("printf '%0300d' 7 >&2; exit 5");
        assert_eq!((long.1.len(), long.2.unwrap().len()), (300, 120));
        let (code, _, line) = run(&["/nowhere/at/all"]);
        assert_eq!(code, Some(127));
        assert!(line.unwrap().starts_with("/nowhere/at/all: "));
        let mut last = std::os::unix::net::UnixStream::connect(&place).unwrap();
        last.write_all(b"E\0\x04done").unwrap();
        listens.join().unwrap();
        let _ = std::fs::remove_file(&place);
    }

    /// The runner's `keep` on real folders: what a person has written stays, with
    /// whichever version, and what the version before had can be had back.
    #[test]
    fn the_data_of_a_version_can_be_had_back_and_nothing_written_is_lost() {
        let wrapper = runner_source();
        let (_, rest) = wrapper.split_once("\ndef keep(").expect("keep");
        let (keep, _) = rest.split_once("\ndata = \"\"\n").expect("its end");
        let folder = std::env::temp_dir().join(format!("kept-{}", std::process::id()));
        let script = format!(
            r#"
import os, shutil, sys
def keep({keep}
F = sys.argv[1] + "/"
def write(text, name="note"):
    os.makedirs(F + "memo", exist_ok=True)
    open(F + "memo/" + name, "w").write(text)
def has():
    return "+".join(open(F + "memo/" + name).read() for name in sorted(os.listdir(F + "memo")))
def start(version, back=False):
    said = keep("memo", version, back, F)
    os.makedirs(F + "memo", exist_ok=True)
    print(said, has(), sep="|")
start("1.0"); write("one"); start("1.0"); start("1.1")
write("two"); write("new", "base"); start("1.0")
start("1.0", True); start("1.0", True); start("1.0", True)
start("1.1"); start("1.0"); start("9", True)
# A start that is cut off at each of the three steps of a change.
rename = os.rename
for cut in range(3):
    shutil.rmtree(F); os.makedirs(F)
    keep("memo", "1", False, F); write("one"); keep("memo", "2", False, F)
    write("two"); keep("memo", "1", False, F)
    left = [cut]
    def cut_off(old, new):
        if not left[0]:
            raise KeyboardInterrupt
        left[0] -= 1
        rename(old, new)
    os.rename = cut_off
    try:
        keep("memo", "1", True, F)
    except KeyboardInterrupt:
        pass
    os.rename = rename
    start("1")
    kept = F + ".kept/memo/"
    print(*sorted(open(kept + at + "/note").read() for at in os.listdir(kept) if at[0] == "="))
write("x" * (33 << 20), "big")
print(keep("memo", "2", False, F))
# What a program can make anew is neither kept nor compared.
shutil.rmtree(F); os.makedirs(F + "memo/.cache")
write("one"); write("made", ".cache/fonts")
keep("memo", "1", False, F); keep("memo", "2", False, F)
print(os.listdir(F + ".kept/memo/=1"), repr(keep("memo", "1", False, F)))
# A copy that fails for every file says why once.
def refuse(*_, **__):
    raise OSError(38, "Function not implemented")
shutil.copystat = refuse
print(keep("memo", "2", False, F))
"#
        );
        std::fs::create_dir_all(&folder).expect("a folder");
        let out = std::process::Command::new("python3")
            .args(["-I", "-S", "-c", &script])
            .arg(&folder)
            .output()
            .expect("python3");
        let _ = std::fs::remove_dir_all(&folder);
        let text = String::from_utf8(out.stdout).expect("text");
        let expected = [
            "|",
            "|one",
            "|one",
            // Gone back to, with what the later one left; then with its own.
            "=memo 1.0|new+two",
            "<memo 1.0|one",
            "<memo 1.0|new+two",
            "<memo 1.0|one",
            "=memo 1.1|one",
            "|one",
            "?memo 9|one",
            "|two",
            "one two",
            "|two",
            "one two",
            "|one",
            "two two",
            "!memo 2 files, 34603011 bytes",
            "['note'] ''",
            "!memo [Errno 38] Function not implemented",
        ];
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            expected,
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// The runner itself, on this host: it puts the tool where the program finds
    /// it, loses nothing that was typed meanwhile, and says whose a process is.
    #[test]
    fn the_runner_gives_the_tool_and_says_whose_a_process_is() {
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        let folder = std::env::temp_dir().join(format!("asks-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let (socket, tool) = (folder.join("s"), folder.join("tool"));
        let listener = UnixListener::bind(&socket).expect("a socket");
        // This host has no /proc: what the program starts is the guest's to show.
        let runner = runner_source()
            .replace("/usr/bin/kagiroi-panel", tool.to_str().expect("a path"))
            .replace("*family(p.pid)", "-1");
        assert!(runner.contains("[p.pid, -1]"));
        let line = format!("cat '{}'; read a; echo \"got $a\"; read b", tool.display());
        let words = ["/bin/sh", "-c", &line].map(String::from);
        let path = socket.to_str().expect("a path");
        let mut args = runner_args(&runner, path, &words, None, None).expect("args");
        lets_ask(&mut args);
        let mut child = std::process::Command::new("python3")
            .args(["-I", "-S", "-B", "-c"])
            .args(&args)
            .stdin(std::process::Stdio::null())
            .spawn()
            .expect("python3");
        let mut peer = listener.accept().expect("the runner").0;
        let mut typed = Typed::new();
        typed.tool("TOOL\n");
        assert!(typed.input(b"typed\n"));
        typed.flush(|bytes| peer.write(bytes)).expect("sent");
        let (mut all, mut seen, mut pid) = (Frames::new(), String::new(), 0);
        let mut buf = [0u8; 512];
        while let n @ 1.. = peer.read(&mut buf).expect("its words") {
            let before = seen.len();
            all.feed(&buf[..n], |frame| match frame {
                Frame::Started(it) => pid = it,
                Frame::Output(out) => seen += &String::from_utf8_lossy(out),
                Frame::Whose { pid: of, own } => seen += &format!("{} {own}\n", of == pid),
                Frame::Ended { code, .. } => seen += &format!("end {code}\n"),
                other => panic!("{other:?}"),
            })
            .expect("frames");
            if !seen[..before].contains("got") && seen.contains("got typed\n") {
                typed.whose(pid);
                typed.whose(1);
                typed.end();
                typed.flush(|bytes| peer.write(bytes)).expect("sent");
            }
        }
        child.wait().expect("its end");
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(seen, "TOOL\ngot typed\ntrue true\nfalse false\nend 1\n");
    }

    /// The tool of the guest and the desktop's side of it, over a real socket.
    #[test]
    fn the_tool_carries_a_request_and_brings_the_answer() {
        use crate::panel_ask_core::{Heard, Talk, Went};
        use std::io::{Read, Write};
        use std::os::unix::net::UnixListener;
        let folder = std::env::temp_dir().join(format!("tool-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("a folder");
        let (socket, file) = (folder.join("s"), folder.join("calc.wasm"));
        std::fs::write(&file, b"\0asm\x01\0\0\0").expect("a file");
        let listener = UnixListener::bind(&socket).expect("a socket");
        let tool = include_str!("../../src/runtime/panel_tool.py")
            .replace("/run/user/0/kagi-run", socket.to_str().expect("a path"));
        let file = file.to_str().expect("a path");
        // What the tool is told to do, whether it is let in, and how it ends.
        let ran = |words: &[&str], stranger: bool| {
            let child = std::process::Command::new("python3")
                .args(["-ISB", "-c", &tool])
                .args(words)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("python3");
            let mut peer = listener.accept().expect("the tool").0;
            let (mut talk, mut heard) = (Talk::new((40, 8)), String::new());
            if stranger {
                talk.answer(Went::Stranger, "だめ");
            } else {
                talk.go_on();
            }
            while !talk.is_over() {
                // One byte at a time, as a slow connection gives it.
                assert!(talk.flush(|bytes| peer.write(&bytes[..1])));
                let mut byte = [0];
                if talk.wants() == 0 || peer.read(&mut byte).expect("a byte") == 0 {
                    continue;
                }
                match talk.feed(&byte) {
                    Ok(None) => {}
                    Ok(Some(Heard::Asks(b't'))) => talk.go_on(),
                    Ok(Some(Heard::Asks(_))) => talk.answer(Went::Done, "一覧"),
                    Ok(Some(Heard::Whole)) => {
                        heard = format!("{:?}", talk.panel().expect("a panel"));
                        talk.answer(Went::Wait, "あとで");
                    }
                    Err(why) => talk.answer(Went::Refused, why),
                }
            }
            drop(peer);
            let out = child.wait_with_output().expect("its end");
            let said = [out.stdout, out.stderr].concat();
            (
                out.status.code(),
                String::from_utf8_lossy(&said).into_owned(),
                heard,
            )
        };
        let nothing = String::new();
        let end = |code, said: &str| (Some(code), format!("{said}\n"), nothing.clone());
        assert_eq!(ran(&["sources"], false), end(0, "一覧"));
        assert_eq!(ran(&["sources"], true), end(77, "だめ"));
        let (code, said, heard) = ran(&["try", "a", "題 | X: fps", "--program", file], false);
        assert_eq!((code, said.as_str()), (Some(75), "あとで\n"));
        assert_eq!(
            heard,
            format!("{:?}", ("a", "題 | X: fps", b"\0asm\x01\0\0\0"))
        );
        // More than a request may take is refused before any of it is read.
        assert_eq!(
            ran(&["try", "a", &"x".repeat(40)], false),
            end(1, "定義が長すぎます")
        );
        let _ = std::fs::remove_dir_all(&folder);
    }
}

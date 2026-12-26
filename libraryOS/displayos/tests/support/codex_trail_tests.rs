//! Host tests of the Codex trail (`src/ui/codex_trail`) and of the JSON
//! reader it shares with the guest's `codex exec --json` parser
//! (`src/util/json_cursor.rs`). Included by
//! `wayland_dbus_activation_policy_tests`, which also guards the guest
//! command executor.
//!
//! Fixture lines follow the app-server v2 schema of Codex 0.137.0 as found
//! in its binary: method names, field names and status / decision values.
//! Fields the trail does not read and whose values could not be confirmed
//! (`itemsView`, `source`) are left out of the fixtures.

use crate::codex_trail::model::{ApprovalState, MAX_APPROVALS};
use crate::codex_trail::parse::{
    ChangeKind, ItemDetail, ItemRecord, ItemStatus, MAX_LINE_BYTES, MAX_NESTING, Notification,
    ServerRequest,
};
use crate::codex_trail::{
    Applied, ApprovalDecision, ApprovalKind, CodexTrail, EventKind, EventMark, FOOTER, Message,
    ParseError, RequestId, StepMark, TrailRow, TurnMark, approval_response, duration_text,
    parse_line, refusal_response, rows,
};
use crate::util::json_cursor::{JsonCursor, MAX_DEPTH};

const THREAD: &str = "019a1b2c-0000-7000-8000-00000000c0de";

fn turn_started(turn: &str) -> String {
    format!(
        r#"{{"method":"turn/started","params":{{"threadId":"{THREAD}","turn":{{"id":"{turn}","items":[],"status":"inProgress","error":null,"startedAt":1764633600,"completedAt":null,"durationMs":null}}}}}}"#
    )
}

fn turn_completed(turn: &str, status: &str, duration_ms: &str, error: &str) -> String {
    format!(
        r#"{{"method":"turn/completed","params":{{"threadId":"{THREAD}","turn":{{"id":"{turn}","items":[],"status":"{status}","error":{error},"startedAt":1764633600,"completedAt":1764633665,"durationMs":{duration_ms}}}}}}}"#
    )
}

fn plan(turn: &str, steps: &[(&str, &str)]) -> String {
    let steps: Vec<String> = steps
        .iter()
        .map(|(step, status)| format!(r#"{{"step":"{step}","status":"{status}"}}"#))
        .collect();
    format!(
        r#"{{"method":"turn/plan/updated","params":{{"threadId":"{THREAD}","turnId":"{turn}","explanation":"テストを直します","plan":[{}]}}}}"#,
        steps.join(",")
    )
}

fn command_item(
    id: &str,
    command: &str,
    actions: &str,
    status: &str,
    exit: &str,
    ms: &str,
) -> String {
    format!(
        r#"{{"type":"commandExecution","id":"{id}","command":"{command}","cwd":"/work","processId":null,"status":"{status}","commandActions":{actions},"aggregatedOutput":null,"exitCode":{exit},"durationMs":{ms}}}"#
    )
}

fn item_started(turn: &str, item: &str, at: i64) -> String {
    format!(
        r#"{{"method":"item/started","params":{{"item":{item},"threadId":"{THREAD}","turnId":"{turn}","startedAtMs":{at}}}}}"#
    )
}

fn item_completed(turn: &str, item: &str, at: i64) -> String {
    format!(
        r#"{{"method":"item/completed","params":{{"item":{item},"threadId":"{THREAD}","turnId":"{turn}","completedAtMs":{at}}}}}"#
    )
}

fn unknown_action(command: &str) -> String {
    format!(r#"[{{"type":"unknown","command":"{command}"}}]"#)
}

fn applied(trail: &mut CodexTrail, line: &str, now_ms: u64) -> Applied {
    trail.apply_line(line.as_bytes(), now_ms)
}

fn events(rows: &[TrailRow]) -> Vec<&crate::codex_trail::EventRow> {
    rows.iter()
        .filter_map(|row| match row {
            TrailRow::Event(event) => Some(event),
            _ => None,
        })
        .collect()
}

fn step_rows(rows: &[TrailRow]) -> Vec<&crate::codex_trail::StepRow> {
    rows.iter()
        .filter_map(|row| match row {
            TrailRow::Step(step) => Some(step),
            _ => None,
        })
        .collect()
}

fn header(rows: &[TrailRow]) -> &crate::codex_trail::HeaderRow {
    match rows.first() {
        Some(TrailRow::Header(header)) => header,
        other => panic!("first row is not the header: {other:?}"),
    }
}

// --- JSON-RPC classification -------------------------------------------

#[test]
fn lines_are_classified_as_notification_request_or_response() {
    let notification = parse_line(turn_started("turn-1").as_bytes()).expect("notification");
    assert!(matches!(
        notification,
        Message::Notification(Notification::TurnStarted { .. })
    ));

    let request = parse_line(
        format!(
            r#"{{"id":7,"method":"item/fileChange/requestApproval","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"call_2","startedAtMs":1764633605000,"reason":null,"grantRoot":null}}}}"#
        )
        .as_bytes(),
    )
    .expect("server request");
    assert!(matches!(
        request,
        Message::Request {
            id: RequestId::Integer(7),
            request: ServerRequest::Approval {
                kind: ApprovalKind::FileChange,
                ..
            }
        }
    ));

    assert_eq!(
        parse_line(br#"{"id":"c-1","result":{"thread":{}}}"#),
        Ok(Message::Response {
            id: RequestId::Text(String::from("c-1")),
            is_error: false
        })
    );
    assert_eq!(
        parse_line(br#" {"id":3,"error":{"code":-32600,"message":"no"}} "#),
        Ok(Message::Response {
            id: RequestId::Integer(3),
            is_error: true
        })
    );
    // The app-server omits "jsonrpc"; a client that sends it is still read.
    assert!(matches!(
        parse_line(br#"{"jsonrpc":"2.0","method":"thread/started","params":{}}"#),
        Ok(Message::Notification(Notification::Unknown))
    ));
}

#[test]
fn unknown_methods_and_requests_change_nothing() {
    let mut trail = CodexTrail::new();
    assert_eq!(
        applied(&mut trail, &turn_started("turn-1"), 0),
        Applied::Updated
    );
    let before = trail.clone();
    let unknown = [
        format!(
            r#"{{"method":"thread/tokenUsage/updated","params":{{"threadId":"{THREAD}","turnId":"turn-1","tokenUsage":{{}}}}}}"#
        ),
        format!(
            r#"{{"method":"item/agentMessage/delta","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"m","delta":"直"}}}}"#
        ),
        String::from(r#"{"method":"some/future/method","params":{"x":[1,{"y":null}]}}"#),
        format!(
            r#"{{"id":4,"method":"item/tool/requestUserInput","params":{{"threadId":"{THREAD}"}}}}"#
        ),
        String::from(r#"{"id":5,"result":{}}"#),
        // Another thread on the same connection (a sub-agent).
        turn_started("turn-x").replace(THREAD, "019a1b2c-0000-7000-8000-0000000000ff"),
    ];
    for line in &unknown {
        assert_eq!(applied(&mut trail, line, 10), Applied::Ignored, "{line}");
    }
    assert_eq!(trail, before);
}

#[test]
fn malformed_oversized_and_deep_lines_are_refused_without_panicking() {
    let mut trail = CodexTrail::new();
    let cases: &[(&[u8], ParseError)] = &[
        (b"", ParseError::Empty),
        (b"   \t ", ParseError::Empty),
        (br#"{"method":"turn/started""#, ParseError::Malformed),
        (b"[1,2]", ParseError::Malformed),
        (b"not json", ParseError::Malformed),
        (br#"{"method":"turn/started"} trailing"#, ParseError::Malformed),
        (br#"{"method":"a","method":"b"}"#, ParseError::Malformed),
        (br#"{"method":7}"#, ParseError::Malformed),
        (br#"{"id":1.5,"result":{}}"#, ParseError::Malformed),
        (br#"{"id":1,"result":{},"error":{}}"#, ParseError::NotRpc),
        (br#"{"foo":1}"#, ParseError::NotRpc),
        // A known method without the schema's fields.
        (
            br#"{"method":"turn/started","params":{"threadId":"t"}}"#,
            ParseError::Malformed,
        ),
        (
            br#"{"method":"item/started","params":{"threadId":"t","turnId":"u","item":{"id":"i"}}}"#,
            ParseError::Malformed,
        ),
        // A lone surrogate and a raw control character in a string.
        (br#"{"method":"\ud83d"}"#, ParseError::Malformed),
        (b"{\"method\":\"a\x01b\"}", ParseError::Malformed),
    ];
    for (line, error) in cases {
        assert_eq!(
            trail.apply_line(line, 0),
            Applied::Rejected(*error),
            "{}",
            String::from_utf8_lossy(line)
        );
    }

    let mut long = String::from(r#"{"method":"x","params":{"pad":""#);
    long.push_str(&"a".repeat(MAX_LINE_BYTES));
    long.push_str("\"}}");
    assert_eq!(parse_line(long.as_bytes()), Err(ParseError::TooLong));

    let nested = |depth: usize| {
        format!(
            r#"{{"method":"x","params":{}{}}}"#,
            "[".repeat(depth),
            "]".repeat(depth)
        )
    };
    // The top object counts as one level.
    assert!(parse_line(nested(MAX_NESTING - 1).as_bytes()).is_ok());
    assert_eq!(
        parse_line(nested(MAX_NESTING).as_bytes()),
        Err(ParseError::TooDeep)
    );
    // Far deeper than any stack would take, still refused by counting.
    assert_eq!(
        parse_line(nested(30_000).as_bytes()),
        Err(ParseError::TooDeep)
    );
    // Brackets inside strings are not nesting.
    let quoted = format!(r#"{{"method":"x","params":{{"s":"{}"}}}}"#, "[".repeat(100));
    assert!(parse_line(quoted.as_bytes()).is_ok());

    assert_eq!(trail.rejected(), cases.len() as u32);
    assert!(trail.turn().is_none());
}

// --- Plan, commands, file changes ----------------------------------------

#[test]
fn plan_progress_and_step_marks_follow_the_plan_records() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 1_000);
    let first = plan(
        "turn-1",
        &[
            ("失敗しているテストを探す", "completed"),
            ("原因を直す", "inProgress"),
            ("テストを通す", "pending"),
        ],
    );
    assert_eq!(applied(&mut trail, &first, 2_000), Applied::Updated);
    assert_eq!(trail.progress(), Some((1, 3)));
    assert_eq!(trail.current_step(), Some(1));
    assert_eq!(trail.explanation(), Some("テストを直します"));

    let view = rows(&trail, 14_000, 8);
    let head = header(&view);
    assert_eq!(head.label, "Codex");
    assert_eq!(head.turn, Some(1));
    assert_eq!(head.progress, Some((1, 3)));
    assert_eq!(head.mark, TurnMark::Running);
    assert_eq!(head.facts, "進行中 · 13秒");
    let steps = step_rows(&view);
    let marks: Vec<StepMark> = steps.iter().map(|step| step.mark).collect();
    assert_eq!(
        marks,
        [StepMark::Done, StepMark::Current, StepMark::Pending]
    );
    assert_eq!(steps[1].text, "原因を直す");
    assert_eq!(steps[1].facts, "12秒");
    // A step first seen completed has no start this trail saw.
    assert_eq!(steps[0].facts, "");

    let second = plan(
        "turn-1",
        &[
            ("失敗しているテストを探す", "completed"),
            ("原因を直す", "completed"),
            ("テストを通す", "inProgress"),
        ],
    );
    applied(&mut trail, &second, 67_000);
    assert_eq!(trail.progress(), Some((2, 3)));
    let steps_now = rows(&trail, 70_000, 8);
    let steps = step_rows(&steps_now);
    assert_eq!(steps[1].mark, StepMark::Done);
    assert_eq!(steps[1].facts, "1分05秒");
    assert_eq!(steps[2].mark, StepMark::Current);
    assert_eq!(steps[2].facts, "3秒");

    applied(
        &mut trail,
        &turn_completed("turn-1", "interrupted", "null", "null"),
        80_000,
    );
    let ended = rows(&trail, 90_000, 8);
    assert_eq!(header(&ended).mark, TurnMark::Interrupted);
    assert_eq!(header(&ended).facts, "中断 · 1分19秒");
    assert_eq!(step_rows(&ended)[2].mark, StepMark::Failed);
}

#[test]
fn a_command_runs_and_finishes_with_its_exit_code_and_recorded_duration() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    applied(
        &mut trail,
        &plan("turn-1", &[("テストを走らせる", "inProgress")]),
        0,
    );
    let actions = unknown_action("cargo test -p displayos");
    let running = command_item(
        "call_1",
        "cargo test -p displayos",
        &actions,
        "inProgress",
        "null",
        "null",
    );
    assert_eq!(
        applied(
            &mut trail,
            &item_started("turn-1", &running, 1_764_633_601_000),
            1_000
        ),
        Applied::Updated
    );
    let delta = format!(
        r#"{{"method":"item/commandExecution/outputDelta","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"call_1","delta":"running 3 tests\ntest a ... ok\n"}}}}"#
    );
    assert_eq!(applied(&mut trail, &delta, 2_000), Applied::Updated);

    let view = rows(&trail, 6_000, 8);
    let event = events(&view)[0];
    assert_eq!(event.step, Some(0));
    assert_eq!(event.kind, EventKind::Command);
    assert_eq!(event.kind.label(), "コマンド");
    assert_eq!(event.mark, EventMark::Running);
    assert_eq!(event.text, "cargo test -p displayos");
    assert_eq!(event.facts, "出力 2行 · 5秒");

    let done = command_item(
        "call_1",
        "cargo test -p displayos",
        &actions,
        "failed",
        "101",
        "12345",
    );
    applied(
        &mut trail,
        &item_completed("turn-1", &done, 1_764_633_613_345),
        30_000,
    );
    let item = trail.item("call_1").expect("kept");
    assert_eq!(item.status, ItemStatus::Failed);
    assert_eq!(item.output_lines, 2);
    let view = rows(&trail, 31_000, 8);
    let event = events(&view)[0];
    assert_eq!(event.mark, EventMark::Failed);
    // The record's durationMs wins over the 29 s between the two lines.
    assert_eq!(event.facts, "12秒 · 終了 101");

    // Exit 0 shows no exit code.
    let ok = command_item("call_2", "ls", "[]", "completed", "0", "800");
    applied(
        &mut trail,
        &item_completed("turn-1", &ok, 1_764_633_700_000),
        32_000,
    );
    let view = rows(&trail, 33_000, 8);
    let ok_event = events(&view)[1];
    assert_eq!(ok_event.mark, EventMark::Done);
    assert_eq!(ok_event.facts, "1秒未満");
}

#[test]
fn durations_fall_back_to_record_times_then_receive_times() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    // No durationMs: the record's startedAtMs / completedAtMs.
    let item = command_item("c1", "make", "[]", "inProgress", "null", "null");
    applied(
        &mut trail,
        &item_started("turn-1", &item, 1_764_633_600_000),
        1_000,
    );
    let item = command_item("c1", "make", "[]", "completed", "0", "null");
    applied(
        &mut trail,
        &item_completed("turn-1", &item, 1_764_633_665_000),
        2_000,
    );
    assert_eq!(events(&rows(&trail, 3_000, 8))[0].facts, "1分05秒");

    // Neither: the times this trail received the item, on its own clock.
    let record = |status| ItemRecord {
        id: String::from("c2"),
        status: Some(status),
        detail: ItemDetail::Command {
            command: String::from("make check"),
            actions: Vec::new(),
            exit_code: Some(2),
            duration_ms: None,
        },
    };
    let note = |item, completed: bool| {
        let (thread_id, turn_id) = (String::from(THREAD), String::from("turn-1"));
        Message::Notification(if completed {
            Notification::ItemCompleted {
                thread_id,
                turn_id,
                item,
                at_unix_ms: None,
            }
        } else {
            Notification::ItemStarted {
                thread_id,
                turn_id,
                item,
                at_unix_ms: None,
            }
        })
    };
    trail.apply(note(record(ItemStatus::InProgress), false), 10_000);
    trail.apply(note(record(ItemStatus::Failed), true), 22_000);
    assert_eq!(events(&rows(&trail, 23_000, 8))[1].facts, "12秒 · 終了 2");

    assert_eq!(duration_text(0), "1秒未満");
    assert_eq!(duration_text(999), "1秒未満");
    assert_eq!(duration_text(12_000), "12秒");
    assert_eq!(duration_text(65_000), "1分05秒");
    assert_eq!(duration_text(7_380_000), "2時間03分");
}

#[test]
fn file_changes_show_paths_and_kinds_but_no_invented_line_counts() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let change = r#"{"type":"fileChange","id":"call_2","changes":[{"path":"/work/src/lib.rs","kind":{"type":"update","move_path":null},"diff":"@@ -1,2 +1,2 @@\n-a\n+b\n"},{"path":"/work/src/new.rs","kind":{"type":"add"},"diff":"+x\n"},{"path":"/work/old.rs","kind":{"type":"delete"},"diff":"-y\n"},{"path":"/work/a.rs","kind":{"type":"update","move_path":"/work/b.rs"},"diff":""}],"status":"completed"}"#;
    applied(
        &mut trail,
        &item_started("turn-1", change, 1_764_633_600_000),
        0,
    );
    applied(
        &mut trail,
        &item_completed("turn-1", change, 1_764_633_603_000),
        0,
    );

    match &trail.item("call_2").expect("kept").detail {
        ItemDetail::FileChange {
            changes,
            changes_cut,
        } => {
            assert_eq!(*changes_cut, 0);
            assert_eq!(changes[0].change, ChangeKind::Update);
            assert_eq!(
                changes[3].change,
                ChangeKind::Move {
                    to: String::from("/work/b.rs")
                }
            );
        }
        other => panic!("not a file change: {other:?}"),
    }
    let view = rows(&trail, 0, 8);
    let shown: Vec<(EventKind, &str, &str)> = events(&view)
        .iter()
        .map(|event| (event.kind, event.text.as_str(), event.facts.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (EventKind::Change, "/work/src/lib.rs", "変更"),
            (EventKind::Change, "/work/src/new.rs", "追加"),
            (EventKind::Change, "/work/old.rs", "削除"),
            (EventKind::Change, "/work/a.rs → /work/b.rs", "移動"),
        ]
    );
    assert_eq!(EventKind::Change.label(), "変更");
    // The schema gives a diff, not counts; no row claims a count.
    for event in events(&view) {
        assert!(!event.facts.contains('+') && !event.facts.contains('−'));
    }
}

#[test]
fn command_actions_name_reads_searches_and_listings() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let read = command_item(
        "r",
        "sed -n 1,80p src/lib.rs",
        r#"[{"type":"read","command":"sed -n 1,80p src/lib.rs","name":"lib.rs","path":"/work/src/lib.rs"}]"#,
        "completed",
        "0",
        "40",
    );
    let search = command_item(
        "s",
        "rg -n JsonCursor",
        r#"[{"type":"search","command":"rg -n JsonCursor","query":"JsonCursor","path":null}]"#,
        "completed",
        "0",
        "60",
    );
    let list = command_item(
        "l",
        "ls src",
        r#"[{"type":"listFiles","command":"ls src","path":"src"}]"#,
        "completed",
        "0",
        "10",
    );
    let mixed = command_item(
        "m",
        "cat a | grep b",
        r#"[{"type":"read","command":"cat a","name":"a","path":"a"},{"type":"search","command":"grep b","query":"b","path":null}]"#,
        "completed",
        "0",
        "10",
    );
    for (at, item) in [read, search, list, mixed].iter().enumerate() {
        applied(&mut trail, &item_completed("turn-1", item, 1), at as u64);
    }
    let view = rows(&trail, 10, 8);
    let shown: Vec<(&str, &str)> = events(&view)
        .iter()
        .map(|event| (event.kind.label(), event.text.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            ("読んだ", "/work/src/lib.rs"),
            ("検索", "JsonCursor"),
            ("一覧", "src"),
            ("コマンド", "cat a | grep b"),
        ]
    );
}

#[test]
fn events_nest_under_the_step_in_progress_and_groups_are_capped() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    // Before any plan: the turn's own group.
    let early = command_item("c0", "git status", "[]", "completed", "0", "5");
    applied(&mut trail, &item_completed("turn-1", &early, 1), 1);
    applied(
        &mut trail,
        &plan("turn-1", &[("調べる", "inProgress"), ("直す", "pending")]),
        2,
    );
    for n in 1..=4 {
        let item = command_item(
            &format!("c{n}"),
            &format!("cmd {n}"),
            "[]",
            "completed",
            "0",
            "5",
        );
        applied(&mut trail, &item_completed("turn-1", &item, 1), 2 + n);
    }
    let view = rows(&trail, 10, 2);
    let shape: Vec<String> = view
        .iter()
        .map(|row| match row {
            TrailRow::Header(_) => String::from("header"),
            TrailRow::Step(step) => format!("step {}", step.text),
            TrailRow::Event(event) => format!("  {:?} {}", event.step, event.text),
            TrailRow::More { step, text } => format!("  {step:?} {text}"),
            TrailRow::Message(text) => format!("message {text}"),
            TrailRow::Footer(text) => format!("footer {text}"),
        })
        .collect();
    assert_eq!(
        shape,
        [
            "header",
            "  None git status",
            "step 調べる",
            "  Some(0) ほか 2 件",
            "  Some(0) cmd 3",
            "  Some(0) cmd 4",
            "step 直す",
            "footer 表示は Codex app-server の記録だけです",
        ]
    );

    // The plan is rewritten: events follow their step by its text, and a
    // step the plan dropped leaves its events to the turn.
    applied(
        &mut trail,
        &plan("turn-1", &[("準備", "completed"), ("調べる", "completed")]),
        20,
    );
    assert!(trail.items()[1..].iter().all(|item| item.step == Some(1)));
    applied(
        &mut trail,
        &plan("turn-1", &[("別の手順", "inProgress")]),
        30,
    );
    assert!(trail.items().iter().all(|item| item.step.is_none()));
}

// --- Approvals ---------------------------------------------------------------

#[test]
fn a_file_change_approval_waits_is_answered_and_is_resolved() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    applied(&mut trail, &plan("turn-1", &[("直す", "inProgress")]), 0);
    let change = r#"{"type":"fileChange","id":"call_2","changes":[{"path":"/work/src/lib.rs","kind":{"type":"update","move_path":null},"diff":"@@\n"}],"status":"inProgress"}"#;
    applied(
        &mut trail,
        &item_started("turn-1", change, 1_764_633_600_000),
        1_000,
    );
    let request = format!(
        r#"{{"id":0,"method":"item/fileChange/requestApproval","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"call_2","startedAtMs":1764633600500,"reason":"ファイルを書き換えます","grantRoot":null}}}}"#
    );
    assert_eq!(applied(&mut trail, &request, 1_500), Applied::Updated);
    assert_eq!(trail.approvals()[0].state, ApprovalState::Pending);

    let view = rows(&trail, 2_000, 8);
    assert_eq!(step_rows(&view)[0].mark, StepMark::NeedsApproval);
    let waiting = events(&view)
        .into_iter()
        .find(|event| event.kind == EventKind::Approval)
        .expect("approval row");
    assert_eq!(waiting.kind.label(), "承認");
    assert_eq!(waiting.mark, EventMark::NeedsApproval);
    // The request names no paths; they are its item's.
    assert_eq!(waiting.text, "/work/src/lib.rs");
    assert_eq!(waiting.detail.as_deref(), Some("ファイルを書き換えます"));
    assert_eq!(waiting.facts, "待っています");

    let id = RequestId::Integer(0);
    assert_eq!(
        trail.answer_approval(&id, ApprovalDecision::ApproveOnce, 3_000),
        Some(String::from(r#"{"id":0,"result":{"decision":"accept"}}"#))
    );
    // Answered once; a second answer is not produced.
    assert_eq!(
        trail.answer_approval(&id, ApprovalDecision::Decline, 3_100),
        None
    );
    assert_eq!(
        trail.approvals()[0].state,
        ApprovalState::Answered {
            decision: ApprovalDecision::ApproveOnce,
            at_ms: 3_000
        }
    );
    let view = rows(&trail, 3_200, 8);
    assert_eq!(step_rows(&view)[0].mark, StepMark::Current);

    let resolved = format!(
        r#"{{"method":"serverRequest/resolved","params":{{"threadId":"{THREAD}","requestId":0}}}}"#
    );
    assert_eq!(applied(&mut trail, &resolved, 3_500), Applied::Updated);
    assert_eq!(
        trail.approvals()[0].state,
        ApprovalState::Resolved {
            answered: Some(ApprovalDecision::ApproveOnce),
            at_ms: 3_500
        }
    );
    assert_eq!(applied(&mut trail, &resolved, 3_600), Applied::Ignored);
    let view = rows(&trail, 4_000, 8);
    let settled = events(&view)
        .into_iter()
        .find(|event| event.kind == EventKind::Approval)
        .expect("approval row");
    assert_eq!(
        (settled.mark, settled.facts.as_str()),
        (EventMark::Done, "承認しました")
    );
}

#[test]
fn a_command_approval_offers_only_its_available_decisions() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let request = |id: &str, decisions: &str| {
        format!(
            r#"{{"id":{id},"method":"item/commandExecution/requestApproval","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"call_3","startedAtMs":1764633600000,"approvalId":null,"reason":"ネットワークに接続します","networkApprovalContext":null,"command":"curl https://example.com","cwd":"/work","commandActions":[{{"type":"unknown","command":"curl https://example.com"}}],"additionalPermissions":null,"proposedExecpolicyAmendment":null,"proposedNetworkPolicyAmendments":null,"availableDecisions":{decisions}}}}}"#
        )
    };
    applied(&mut trail, &request("1", r#"["decline","cancel"]"#), 10);
    let view = rows(&trail, 20, 8);
    let waiting = events(&view)[0];
    assert_eq!(waiting.text, "curl https://example.com");
    assert_eq!(waiting.mark, EventMark::NeedsApproval);

    let one = RequestId::Integer(1);
    assert_eq!(
        trail.answer_approval(&one, ApprovalDecision::ApproveOnce, 30),
        None
    );
    assert_eq!(trail.approvals()[0].state, ApprovalState::Pending);
    assert_eq!(
        trail
            .answer_approval(&one, ApprovalDecision::Decline, 40)
            .as_deref(),
        Some(r#"{"id":1,"result":{"decision":"decline"}}"#)
    );
    let view = rows(&trail, 50, 8);
    assert_eq!(
        (events(&view)[0].mark, events(&view)[0].facts.as_str()),
        (EventMark::Declined, "断りました")
    );

    // All decisions offered, then settled by the server without an answer
    // from here (another client answered, or the turn ended).
    applied(
        &mut trail,
        &request(
            r#""req-2""#,
            r#"["accept","acceptForSession",{"acceptWithExecpolicyAmendment":{"execpolicy_amendment":["curl"]}},"decline","cancel"]"#,
        ),
        60,
    );
    let two = RequestId::Text(String::from("req-2"));
    assert!(trail.approvals()[1].record.offers_approve);
    let resolved = format!(
        r#"{{"method":"serverRequest/resolved","params":{{"threadId":"{THREAD}","requestId":"req-2"}}}}"#
    );
    applied(&mut trail, &resolved, 70);
    assert_eq!(
        trail.approvals()[1].state,
        ApprovalState::Resolved {
            answered: None,
            at_ms: 70
        }
    );
    assert_eq!(
        trail.answer_approval(&two, ApprovalDecision::ApproveOnce, 80),
        None
    );
    let view = rows(&trail, 90, 8);
    assert_eq!(events(&view)[1].facts, "解決済み");
}

#[test]
fn older_approval_requests_take_approved_or_denied() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let exec = format!(
        r#"{{"id":"req-7","method":"execCommandApproval","params":{{"conversationId":"{THREAD}","callId":"call_9","approvalId":null,"command":["git","push","origin"],"cwd":"/work","reason":null,"parsedCmd":[]}}}}"#
    );
    assert_eq!(applied(&mut trail, &exec, 1), Applied::Updated);
    assert_eq!(trail.approvals()[0].kind, ApprovalKind::LegacyExec);
    assert_eq!(
        trail.approvals()[0].record.command.as_deref(),
        Some("git push origin")
    );
    let patch = format!(
        r#"{{"id":8,"method":"applyPatchApproval","params":{{"conversationId":"{THREAD}","callId":"call_10","fileChanges":{{"/work/a.rs":{{"type":"update","unified_diff":"@@\n","move_path":null}},"/work/b.rs":{{"type":"add","content":"x"}}}},"reason":null,"grantRoot":null}}}}"#
    );
    assert_eq!(applied(&mut trail, &patch, 2), Applied::Updated);
    let view = rows(&trail, 3, 8);
    assert_eq!(events(&view)[1].text, "/work/a.rs, /work/b.rs");

    assert_eq!(
        trail
            .answer_approval(
                &RequestId::Text(String::from("req-7")),
                ApprovalDecision::ApproveOnce,
                4
            )
            .as_deref(),
        Some(r#"{"id":"req-7","result":{"decision":"approved"}}"#)
    );
    assert_eq!(
        trail
            .answer_approval(&RequestId::Integer(8), ApprovalDecision::Decline, 5)
            .as_deref(),
        Some(r#"{"id":8,"result":{"decision":"denied"}}"#)
    );
}

#[test]
fn approval_responses_echo_the_request_id_as_json() {
    let quoted = RequestId::Text(String::from("a\"b\\c\nd\u{1}é"));
    assert_eq!(
        approval_response(&quoted, ApprovalKind::Command, ApprovalDecision::Decline),
        "{\"id\":\"a\\\"b\\\\c\\nd\\u0001é\",\"result\":{\"decision\":\"decline\"}}"
    );
    assert_eq!(
        approval_response(
            &RequestId::Integer(i64::MIN),
            ApprovalKind::FileChange,
            ApprovalDecision::ApproveOnce
        ),
        r#"{"id":-9223372036854775808,"result":{"decision":"accept"}}"#
    );
    // The response is read back as a response to the same id.
    let line = approval_response(
        &quoted,
        ApprovalKind::LegacyPatch,
        ApprovalDecision::Decline,
    );
    assert_eq!(
        parse_line(line.as_bytes()),
        Ok(Message::Response {
            id: quoted,
            is_error: false
        })
    );
}

#[test]
fn a_request_the_client_does_not_answer_is_refused_with_an_error() {
    let line = br#"{"id":"q-7","method":"item/tool/requestUserInput","params":{}}"#;
    let Ok(Message::Request { id, request }) = parse_line(line) else {
        panic!("a request");
    };
    assert_eq!(request, ServerRequest::Unknown);
    let refusal = refusal_response(&id);
    assert_eq!(
        refusal,
        r#"{"id":"q-7","error":{"code":-32601,"message":"not answered by this client"}}"#
    );
    assert_eq!(
        parse_line(refusal.as_bytes()),
        Ok(Message::Response { id, is_error: true })
    );
    assert_eq!(
        refusal_response(&RequestId::Integer(-3)),
        r#"{"id":-3,"error":{"code":-32601,"message":"not answered by this client"}}"#
    );
}

#[test]
fn waiting_approvals_are_kept_over_settled_ones_and_never_dropped_silently() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let request = |id: usize| {
        format!(
            r#"{{"id":{id},"method":"item/fileChange/requestApproval","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"i{id}","startedAtMs":1,"reason":null,"grantRoot":"/work"}}}}"#
        )
    };
    for id in 0..MAX_APPROVALS {
        assert_eq!(
            applied(&mut trail, &request(id), id as u64),
            Applied::Updated
        );
    }
    assert_eq!(applied(&mut trail, &request(99), 100), Applied::Ignored);
    assert_eq!(trail.approvals_dropped(), 1);
    trail
        .answer_approval(&RequestId::Integer(3), ApprovalDecision::Decline, 101)
        .expect("pending");
    assert_eq!(applied(&mut trail, &request(100), 102), Applied::Updated);
    assert_eq!(trail.approvals().len(), MAX_APPROVALS);
    assert!(
        trail
            .approvals()
            .iter()
            .all(|approval| approval.request_id != RequestId::Integer(3))
    );
    // Without an item, a file change request shows the root it asks for.
    assert_eq!(events(&rows(&trail, 103, 64))[0].text, "/work");
}

// --- Turns, messages, provenance ---------------------------------------------

#[test]
fn a_new_turn_starts_a_new_trail_but_keeps_waiting_requests() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    applied(&mut trail, &plan("turn-1", &[("一", "inProgress")]), 0);
    let item = command_item("c1", "make", "[]", "completed", "0", "5");
    applied(&mut trail, &item_completed("turn-1", &item, 1), 1);
    let message = r#"{"type":"agentMessage","id":"msg_1","text":"直しました。","phase":null,"memoryCitation":null}"#;
    applied(&mut trail, &item_completed("turn-1", message, 2), 2);
    assert_eq!(trail.agent_message(), Some("直しました。"));
    let request = format!(
        r#"{{"id":5,"method":"item/fileChange/requestApproval","params":{{"threadId":"{THREAD}","turnId":"turn-1","itemId":"x","startedAtMs":1,"reason":null,"grantRoot":null}}}}"#
    );
    applied(&mut trail, &request, 3);
    applied(
        &mut trail,
        &turn_completed("turn-1", "completed", "65000", "null"),
        4,
    );
    let view = rows(&trail, 5, 8);
    assert_eq!(header(&view).mark, TurnMark::Done);
    assert_eq!(header(&view).facts, "完了 · 1分05秒");
    assert!(matches!(&view[view.len() - 2], TrailRow::Message(text) if text == "直しました。"));

    applied(&mut trail, &turn_started("turn-2"), 10);
    assert_eq!(trail.turn().map(|turn| turn.ordinal), Some(Some(2)));
    assert!(trail.plan().is_empty() && trail.items().is_empty());
    assert_eq!(trail.agent_message(), None);
    assert_eq!(trail.approvals().len(), 1);
    assert_eq!(trail.approvals()[0].step, None);
    // A late line of the finished turn is not shown in the new one.
    let late = command_item("c9", "late", "[]", "completed", "0", "5");
    assert_eq!(
        applied(&mut trail, &item_completed("turn-1", &late, 1), 11),
        Applied::Ignored
    );

    applied(
        &mut trail,
        &turn_completed(
            "turn-2",
            "failed",
            "null",
            r#"{"message":"usage limit reached","codexErrorInfo":null,"additionalDetails":null}"#,
        ),
        20,
    );
    let view = rows(&trail, 21, 8);
    assert_eq!(header(&view).mark, TurnMark::Failed);
    assert_eq!(header(&view).facts, "失敗 · 1秒未満");
    assert_eq!(header(&view).detail.as_deref(), Some("usage limit reached"));
}

#[test]
fn an_empty_trail_shows_no_activity_only_its_provenance() {
    let trail = CodexTrail::new();
    let view = rows(&trail, 1_000_000, 8);
    assert_eq!(view.len(), 2);
    let head = header(&view);
    assert_eq!(
        (head.turn, head.progress, head.mark, head.facts.as_str()),
        (None, None, TurnMark::Unknown, "")
    );
    assert_eq!(view[1], TrailRow::Footer(FOOTER));
    assert_eq!(FOOTER, "表示は Codex app-server の記録だけです");
}

#[test]
fn long_texts_are_cut_with_a_mark_and_kept_whole_characters() {
    let mut trail = CodexTrail::new();
    applied(&mut trail, &turn_started("turn-1"), 0);
    let text = "あ".repeat(5_000);
    let message = format!(
        r#"{{"type":"agentMessage","id":"m","text":"{text}","phase":null,"memoryCitation":null}}"#
    );
    applied(&mut trail, &item_completed("turn-1", &message, 1), 1);
    let kept = trail.agent_message().expect("message");
    assert_eq!(
        kept.chars().count(),
        crate::codex_trail::parse::MAX_MESSAGE_CHARS
    );
    assert!(kept.ends_with('…'));
}

// --- The shared JSON reader --------------------------------------------------

#[test]
fn json_cursor_decodes_escapes_and_surrogate_pairs_like_the_exec_parser_needs() {
    let escaped = "  \"\\u5bb6\\u65cf\\nrocket \\ud83d\\ude80 \\\"q\\\" \\/ \\\\\"";
    let mut cursor = JsonCursor::new(escaped.as_bytes());
    assert_eq!(
        cursor.parse_string().as_deref(),
        Some("家族\nrocket 🚀 \"q\" / \\")
    );
    assert!(cursor.at_end());
    for bad in [
        &br#""\ud83d""#[..],
        br#""\ude80""#,
        "\"\\ud83d\\u0041\"".as_bytes(),
        br#""\q""#,
        b"\"a\x1fb\"",
        br#""open"#,
        br#""\u12"#,
        b"\"\xff\"",
    ] {
        assert_eq!(
            JsonCursor::new(bad).parse_string(),
            None,
            "{}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn json_cursor_skips_values_with_a_bounded_depth_and_strict_numbers() {
    let nested = |depth: usize| format!("{}{}", "[".repeat(depth), "]".repeat(depth));
    let max = usize::from(MAX_DEPTH);
    assert!(JsonCursor::new(nested(max + 1).as_bytes()).skip_value(0));
    assert!(!JsonCursor::new(nested(max + 2).as_bytes()).skip_value(0));

    for good in [
        "0", "-0", "12", "-3.25", "1e9", "2E-3", "true", "false", "null",
    ] {
        let mut cursor = JsonCursor::new(good.as_bytes());
        assert!(cursor.skip_value(0) && cursor.at_end(), "{good}");
    }
    for bad in [
        "01x", "-", "1.", ".5", "1e", "+1", "tru", "nul", "{\"a\"}", "[1,]",
    ] {
        let mut cursor = JsonCursor::new(bad.as_bytes());
        assert!(!(cursor.skip_value(0) && cursor.at_end()), "{bad}");
    }

    let parse = |raw: &str| JsonCursor::new(raw.as_bytes()).parse_i64();
    assert_eq!(parse(" -42"), Some(-42));
    assert_eq!(parse("9223372036854775807"), Some(i64::MAX));
    assert_eq!(parse("-9223372036854775808"), Some(i64::MIN));
    assert_eq!(parse("9223372036854775808"), None);
    assert_eq!(parse("1.5"), None);
    assert_eq!(parse("1e3"), None);
    assert_eq!(parse("x"), None);
}

#[test]
fn json_cursor_reads_every_line_of_the_exec_parser_vectors() {
    // The JSONL the guest's `codex exec --json` tests feed its parser.
    let lines = [
        r#"{"type":"thread.started","thread_id":"0199a213-81c0-7800-8aa1-bbab2a035a53"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"item.started","item":{"id":"item_1","type":"reasoning","status":"in_progress"}}"#,
        "{\"type\":\"item.completed\",\"item\":{\"id\":\"item_2\",\"type\":\"agent_message\",\"text\":\"家族\\nrocket \\ud83d\\ude80\"}}",
        r#"{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":3}}"#,
    ];
    for line in lines {
        let mut cursor = JsonCursor::new(line.as_bytes());
        assert!(cursor.skip_value(0), "{line}");
        cursor.skip_ws();
        assert!(cursor.at_end(), "{line}");
    }
    let mut truncated = JsonCursor::new(br#"{"type":"turn.started""#);
    assert!(!truncated.skip_value(0));
    // Walking an object the way the exec parser does.
    let mut cursor = JsonCursor::new(br#"{ "type" : "turn.started" }"#);
    assert!(cursor.consume(b'{'));
    assert_eq!(cursor.parse_string().as_deref(), Some("type"));
    assert!(cursor.consume(b':'));
    assert_eq!(cursor.parse_string().as_deref(), Some("turn.started"));
    cursor.skip_ws();
    assert_eq!(cursor.peek(), Some(b'}'));
    cursor.advance();
    assert!(cursor.at_end());
    let offset = cursor.offset();
    cursor.advance();
    assert_eq!(cursor.offset(), offset);
}

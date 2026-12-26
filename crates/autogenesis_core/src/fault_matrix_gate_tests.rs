use super::*;

/// Tests of the first whole-lane gate's subset (#160 E11a review 14, §24.8).
const A: &str = "runner::canonical_verify::lane_sweep::tests::fault::whole::a::every_point_settles";
const B: &str =
    "runner::canonical_verify::lane_sweep::tests::fault::whole::a::one_scenario_settles";
/// A test of the second whole-lane gate's subset.
const C: &str =
    "runner::canonical_verify::lane_sweep::tests::fault::whole::b::every_orphan_point_settles";

/// A test of the payload-partial gate's subset.
const P: &str = "runner::canonical_verify::lane_sweep::tests::fault::payload::partial::every_payload_point_settles";
/// A test of the payload-once gate's subset (#160 E11a review 13, §23.4a).
const O: &str = "runner::canonical_verify::lane_sweep::tests::fault::payload::once::every_payload_point_settles";

/// The three gates' exact commands (§23.4a): the whole lane's skips the
/// payload module; each payload base has its own submodule.
const WHOLE_A_COMMAND: &str = "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::a::";
const WHOLE_B_COMMAND: &str = "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::b::";
const PARTIAL_COMMAND: &str = "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::partial::";
const ONCE_COMMAND: &str = "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::once::";

fn subset(tests: Value) -> Value {
    let digest = fault_gate_digest(tests.as_object().unwrap());
    json!({"sha256": digest, "tests": tests,
        "repeats_unreached": {"sha256": fault_repeats_digest([]), "total": 0}})
}

/// A plan whose first whole-lane subset is `A` (with `cases`) and `B`
/// (none), whose second is `C`, whose payload-partial subset is `P` and
/// whose payload-once subset is `O`.
fn plan(cases: &[&str]) -> Value {
    json!({
        "schema": FAULT_MATRIX_PLAN_SCHEMA,
        "gates": {
            "whole_lane_b": subset(json!({
                C: {"cases": 1, "sha256": fault_case_set_digest(["Case { orphan }"])},
            })),
            "whole_lane_a": subset(json!({
                A: {"cases": cases.len(), "sha256": fault_case_set_digest(cases.iter().copied())},
                B: {"cases": 0, "sha256": fault_case_set_digest([])},
            })),
            "payload_partial": subset(json!({
                P: {"cases": 1, "sha256": fault_case_set_digest(["Case { payload: true }"])},
            })),
            "payload_once": subset(json!({
                O: {"cases": 1, "sha256": fault_case_set_digest(["Case { once: true }"])},
            })),
        },
    })
}

/// The whole-lane gate's coverage.
fn whole(output: &[u8], plan: &Value) -> Value {
    cover(output, plan, "whole_lane_a")
}
/// A gate's coverage of a run written as one text: its combinations' lines
/// are the child's stderr (§28.3), everything else its stdout. Each executed
/// combination gets its firing record (nothing fired, no repeats left;
/// §29.2), as the test binary writes it.
fn cover(output: &[u8], plan: &Value, gate: &str) -> Value {
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    for line in output.split_inclusive(|byte| *byte == b'\n') {
        if line.starts_with(FAULT_CASE_LINE.as_bytes()) {
            stderr.extend_from_slice(line);
            let text = String::from_utf8_lossy(line);
            let mut fields = text.trim_end().splitn(4, '\t').skip(1);
            if let (Some("executed"), Some(test), Some(case)) =
                (fields.next(), fields.next(), fields.next())
            {
                stderr.extend_from_slice(fired(test, case, 0).as_bytes());
            }
        } else {
            stdout.extend_from_slice(line);
        }
    }
    fault_matrix_coverage_value(&stdout, &stderr, plan, gate)
}
/// The firing record of one combination (one fault fired, `repeats` of it
/// left unreached).
fn fired(test: &str, case: &str, repeats: u64) -> String {
    format!(
        "{FAULT_FIRED_LINE}\t{test}\t{case}\t{}\n",
        json!({"fired": [{"point": "x", "after": false}], "repeats_unreached": repeats})
    )
}

fn line(event: &str, test: &str, case: &str) -> String {
    format!("{FAULT_CASE_LINE}\t{event}\t{test}\t{case}\n")
}

/// A run's stdout: the combinations of `A` (planned, then executed), then
/// libtest's lines for the given tests and its summary.
fn run(planned: &[&str], executed: &[&str], results: &[(&str, &str)], summary: &str) -> Vec<u8> {
    let mut out = String::from("\nrunning 2 tests\n");
    for case in planned {
        out.push_str(&line("planned", A, case));
    }
    for case in executed {
        out.push_str(&line("executed", A, case));
    }
    for (test, result) in results {
        out.push_str(&format!("test {test} ... {result}\n"));
    }
    out.push_str(&format!("\ntest result: {summary}. finished in 1.00s\n"));
    out.into_bytes()
}

fn reason(value: &Value) -> &str {
    value["blocking_reason"].as_str().unwrap()
}

const OK: &str = "ok. 2 passed; 0 failed; 0 ignored; 0 measured; 500 filtered out;";

#[test]
fn every_planned_combination_executed_and_every_test_passed_is_covered() {
    let cases = ["Case { a }", "Case { b }"];
    let coverage = whole(
        &run(
            &cases,
            &["Case { b }", "Case { a }"],
            &[(A, "ok"), (B, "ok")],
            OK,
        ),
        &plan(&cases),
    );
    assert_eq!(coverage["acceptance_eligible"], true, "{coverage}");
    assert_eq!(reason(&coverage), "not_applicable");
    assert_eq!(coverage["schema"], FAULT_MATRIX_COVERAGE_SCHEMA);
    assert_eq!(coverage["tests_passed"], 2);
    assert_eq!(coverage["cases_executed"], 2);
}

#[test]
fn a_combination_planned_but_not_executed_is_not_covered() {
    let cases = ["Case { a }", "Case { b }"];
    let coverage = whole(
        &run(&cases, &["Case { a }"], &[(A, "ok"), (B, "ok")], OK),
        &plan(&cases),
    );
    assert_eq!(coverage["acceptance_eligible"], false);
    assert_eq!(reason(&coverage), "FAULT_MATRIX_CASE_SET_MISMATCH");
    assert_eq!(coverage["missing_cases"][A][0], "Case { b }", "{coverage}");
}

#[test]
fn fewer_combinations_than_the_plan_pins_are_not_covered() {
    // Planned and executed agree, but the run planned fewer than pinned.
    let coverage = whole(
        &run(
            &["Case { a }"],
            &["Case { a }"],
            &[(A, "ok"), (B, "ok")],
            OK,
        ),
        &plan(&["Case { a }", "Case { b }"]),
    );
    assert_eq!(
        reason(&coverage),
        "FAULT_MATRIX_PLAN_MISMATCH",
        "{coverage}"
    );
    assert_eq!(coverage["plan_mismatch"][A]["observed_cases"], 1);
    assert_eq!(coverage["plan_mismatch"][A]["planned_cases"], 2);
}

#[test]
fn an_ignored_failed_or_filtered_test_is_not_covered() {
    let cases = ["Case { a }"];
    let ignored = whole(
        &run(
            &cases,
            &cases,
            &[(A, "ok"), (B, "ignored")],
            "ok. 1 passed; 0 failed; 1 ignored; 0 measured; 500 filtered out;",
        ),
        &plan(&cases),
    );
    assert_eq!(
        reason(&ignored),
        "FAULT_MATRIX_TEST_NOT_PASSED",
        "{ignored}"
    );
    let failed = whole(
        &run(
            &cases,
            &cases,
            &[(A, "ok"), (B, "FAILED")],
            "FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 500 filtered out;",
        ),
        &plan(&cases),
    );
    assert_eq!(reason(&failed), "FAULT_MATRIX_TEST_NOT_PASSED", "{failed}");
    // Filtered out (or never run): the test is missing from the run.
    let filtered = whole(
        &run(
            &cases,
            &cases,
            &[(A, "ok")],
            "ok. 1 passed; 0 failed; 0 ignored; 0 measured; 501 filtered out;",
        ),
        &plan(&cases),
    );
    assert_eq!(
        reason(&filtered),
        "FAULT_MATRIX_TEST_SET_MISMATCH",
        "{filtered}"
    );
    assert_eq!(filtered["missing_tests"][0], B);
    // A test the plan does not name ran as well.
    let extra = whole(
        &run(
            &cases,
            &cases,
            &[(A, "ok"), (B, "ok"), ("other::test", "ok")],
            "ok. 3 passed; 0 failed; 0 ignored; 0 measured; 499 filtered out;",
        ),
        &plan(&cases),
    );
    assert_eq!(reason(&extra), "FAULT_MATRIX_TEST_SET_MISMATCH", "{extra}");
    assert_eq!(extra["unexpected_tests"][0], "other::test");
}

#[test]
fn a_duplicated_or_unknown_combination_is_not_covered() {
    let cases = ["Case { a }"];
    let duplicated = whole(
        &run(
            &["Case { a }", "Case { a }"],
            &["Case { a }", "Case { a }"],
            &[(A, "ok"), (B, "ok")],
            OK,
        ),
        &plan(&cases),
    );
    assert_eq!(
        reason(&duplicated),
        "FAULT_MATRIX_CASE_DUPLICATE",
        "{duplicated}"
    );
    let mut stdout = run(&cases, &cases, &[(A, "ok"), (B, "ok")], OK);
    stdout.extend_from_slice(line("planned", "other::test", "Case { z }").as_bytes());
    let unknown = whole(&stdout, &plan(&cases));
    assert_eq!(
        reason(&unknown),
        "FAULT_MATRIX_CASE_SET_MISMATCH",
        "{unknown}"
    );
}

#[test]
fn a_run_without_its_summary_or_with_a_bad_plan_is_not_covered() {
    let cases = ["Case { a }"];
    let mut stdout = run(&cases, &cases, &[(A, "ok"), (B, "ok")], OK);
    let cut = String::from_utf8(stdout.clone())
        .unwrap()
        .find("\ntest result")
        .unwrap();
    stdout.truncate(cut);
    assert_eq!(
        reason(&whole(&stdout, &plan(&cases))),
        "FAULT_MATRIX_SUMMARY_MISSING"
    );
    let mut tampered = plan(&cases);
    tampered["gates"]["payload_partial"]["tests"][P]["cases"] = json!(2);
    let mut overlapping = plan(&cases);
    overlapping["gates"]["payload_once"] = subset(json!({A: {"cases": 1, "sha256": "x"}}));
    // A plan without one of the three gates (§23.4a), or with the old one.
    let mut missing_gate = plan(&cases);
    missing_gate["gates"]
        .as_object_mut()
        .unwrap()
        .remove("payload_once");
    let mut old_gate = plan(&cases);
    let partial = old_gate["gates"]["payload_partial"].take();
    old_gate["gates"]
        .as_object_mut()
        .unwrap()
        .remove("payload_partial");
    old_gate["gates"]["payload"] = partial;
    for bad in [
        json!({}),
        json!({"schema": FAULT_MATRIX_PLAN_SCHEMA, "gates": {}}),
        json!({"schema": FAULT_MATRIX_PLAN_SCHEMA, "gates": {"whole_lane_a": subset(json!({A: {"cases": "1"}})), "whole_lane_b": subset(json!({C: {"cases": 0, "sha256": ""}})), "payload_partial": subset(json!({P: {"cases": 0, "sha256": ""}})), "payload_once": subset(json!({O: {"cases": 0, "sha256": ""}}))}}),
        tampered,
        overlapping,
        missing_gate,
        old_gate,
    ] {
        let coverage = whole(&run(&cases, &cases, &[(A, "ok"), (B, "ok")], OK), &bad);
        assert_eq!(reason(&coverage), "FAULT_MATRIX_PLAN_INVALID", "{bad}");
    }
}

/// #160 E11a review 11 (§21.3 addendum): each gate is judged on its own
/// subset; a test or a combination of another gate in its run fails it,
/// and an unknown gate covers nothing.
#[test]
fn each_gate_covers_its_own_subset_only() {
    let cases = ["Case { a }"];
    // The payload gate's own run is covered.
    let payload_run = format!(
        "{}{}test {P} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 600 filtered out; finished in 1.00s\n",
        line("planned", P, "Case { payload: true }"),
        line("executed", P, "Case { payload: true }")
    );
    let payload = cover(payload_run.as_bytes(), &plan(&cases), "payload_partial");
    assert_eq!(payload["acceptance_eligible"], true, "{payload}");
    // The same run judged as the whole-lane gate: not its tests.
    let wrong = whole(payload_run.as_bytes(), &plan(&cases));
    assert_eq!(reason(&wrong), "FAULT_MATRIX_TEST_SET_MISMATCH", "{wrong}");
    assert_eq!(wrong["other_gate_tests"][0], P, "{wrong}");
    // A whole-lane test mixed into the payload gate's run.
    let mixed = format!(
        "{}{}test {P} ... ok\ntest {A} ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 600 filtered out; finished in 1.00s\n",
        line("planned", P, "Case { payload: true }"),
        line("executed", P, "Case { payload: true }")
    );
    let mixed = cover(mixed.as_bytes(), &plan(&cases), "payload_partial");
    assert_eq!(reason(&mixed), "FAULT_MATRIX_TEST_SET_MISMATCH", "{mixed}");
    assert_eq!(mixed["other_gate_tests"][0], A, "{mixed}");
    // The gate of the same kind from the other base.
    let once = cover(payload_run.as_bytes(), &plan(&cases), "payload_once");
    assert_eq!(reason(&once), "FAULT_MATRIX_TEST_SET_MISMATCH", "{once}");
    let unknown = cover(payload_run.as_bytes(), &plan(&cases), "other");
    assert_eq!(reason(&unknown), "FAULT_MATRIX_PLAN_INVALID");
}

/// What libtest runs of `test` for an exact command: its name contains the
/// filter (after `--lib`) and none of the `--skip` values.
fn selects(command: &str, test: &str) -> bool {
    let mut words = command.split_whitespace();
    let filter = words
        .by_ref()
        .skip_while(|word| *word != "--lib")
        .nth(1)
        .unwrap();
    let skips: Vec<&str> = command
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|pair| pair[0] == "--skip")
        .map(|pair| pair[1])
        .collect();
    test.contains(filter) && !skips.iter().any(|skip| test.contains(skip))
}

/// §23.4a, §24.8: four exact commands, one per gate, each test of the matrix
/// run by exactly one of them (by module, never by a partial name match;
/// a test outside the four modules by none); each deadline within the
/// runner's clamp.
#[test]
fn the_four_gates_split_the_matrix_by_module() {
    let names: Vec<_> = FAULT_MATRIX_GATES.iter().map(|gate| gate.name).collect();
    assert_eq!(
        names,
        [
            "whole_lane_a",
            "whole_lane_b",
            "payload_partial",
            "payload_once"
        ]
    );
    let commands: Vec<_> = FAULT_MATRIX_GATES.iter().map(|gate| gate.command).collect();
    assert_eq!(
        commands,
        [
            WHOLE_A_COMMAND,
            WHOLE_B_COMMAND,
            PARTIAL_COMMAND,
            ONCE_COMMAND
        ]
    );
    let tests = [
        (A, Some(WHOLE_A_COMMAND)),
        (B, Some(WHOLE_A_COMMAND)),
        (C, Some(WHOLE_B_COMMAND)),
        (P, Some(PARTIAL_COMMAND)),
        (O, Some(ONCE_COMMAND)),
        // Names that begin like a module of a gate belong to none.
        (
            "runner::canonical_verify::lane_sweep::tests::fault::whole::ab::x",
            None,
        ),
        (
            "runner::canonical_verify::lane_sweep::tests::fault::payload::once_like::x",
            None,
        ),
        (
            "runner::canonical_verify::lane_sweep::tests::fault::every_point_settles",
            None,
        ),
    ];
    for (test, owner) in tests {
        for command in commands.iter().copied() {
            assert_eq!(
                selects(command, test),
                Some(command) == owner,
                "{test} {command}"
            );
        }
    }
    for gate in FAULT_MATRIX_GATES {
        assert_eq!(fault_matrix_gate(gate.command), Some(gate));
    }
    assert_eq!(
        fault_matrix_gate("cargo test --package kagiroi_task_runtime --lib --tests"),
        None
    );
}

/// A run whose tests all passed (exit 0) but whose combinations did not cover
/// the plan is neither a pass nor an ordinary failure a collected run walks
/// past: the run stops at it (#239 a, #248).
#[test]
fn a_coverage_shortfall_stops_the_collected_run_as_a_failure() {
    use crate::gate_plan::{
        GateContinuation, GateExecutionFacts, GateExecutionPolicy, HOST_TEST_GATE_SCHEMA,
        RunBudget, ValidatedChildVerdict, decide_after_gate,
    };
    let verdict = json!({
        "acceptance_eligible": false,
        "blocking_reason": "CHILD_TYPED_ARTIFACT_BLOCKED",
        "child_evidence_verdict": {"blocking_reason": "FAULT_MATRIX_PLAN_MISMATCH"},
    });
    let facts = GateExecutionFacts {
        command: WHOLE_A_COMMAND,
        completion_contract: "typed_artifact",
        expected_artifact_schema: Some(HOST_TEST_GATE_SCHEMA),
        isolated: false,
        source_generation_kept: true,
        isolated_tree_kept: true,
        process_executed: true,
        process_code: Some(0),
        launch_failed: false,
        deadline_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        output_limit_exceeded: false,
        child_outcome: None,
    };
    let budget = RunBudget {
        total_ms: 10_000_000,
        elapsed_ms: 0,
    };
    assert_eq!(
        decide_after_gate(
            GateExecutionPolicy::CollectIndependentFailures,
            &facts,
            &ValidatedChildVerdict::from_value(&verdict).unwrap(),
            budget,
        ),
        GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE")
    );
}

/// §28.3 (P2): what a run of the gate's test binary looks like with
/// `RUST_TEST_THREADS=1`: libtest writes `test <name> ... ` and runs the test
/// before it ends the line, so whatever the test writes to the same stream
/// lands on that line.
fn single_thread_run(cases: &[&str]) -> (String, String) {
    let mut stdout = String::from("\nrunning 2 tests\n");
    let mut stderr = String::new();
    stdout.push_str(&format!("test {A} ... "));
    for case in cases {
        stderr.push_str(&line("planned", A, case));
    }
    for case in cases {
        stderr.push_str(&line("executed", A, case));
        stderr.push_str(&fired(A, case, 0));
    }
    stdout.push_str("ok\n");
    stdout.push_str(&format!("test {B} ... ok\n"));
    stdout.push_str(&format!("\ntest result: {OK} finished in 1.00s\n"));
    (stdout, stderr)
}

#[test]
fn a_single_threaded_run_is_covered() {
    let cases = ["Case { a }", "Case { b }"];
    let (stdout, stderr) = single_thread_run(&cases);
    let coverage = fault_matrix_coverage_value(
        stdout.as_bytes(),
        stderr.as_bytes(),
        &plan(&cases),
        "whole_lane_a",
    );
    assert_eq!(coverage["acceptance_eligible"], true, "{coverage}");
    assert_eq!(coverage["cases_executed"], 2, "{coverage}");
    // Missing, duplicated and other gates' combinations are refused as
    // before.
    let missing = single_thread_run(&cases[..1]).1;
    let missing = fault_matrix_coverage_value(
        stdout.as_bytes(),
        missing.as_bytes(),
        &plan(&cases),
        "whole_lane_a",
    );
    assert_eq!(reason(&missing), "FAULT_MATRIX_PLAN_MISMATCH", "{missing}");
    let doubled = format!("{stderr}{}", line("executed", A, "Case { a }"));
    let doubled = fault_matrix_coverage_value(
        stdout.as_bytes(),
        doubled.as_bytes(),
        &plan(&cases),
        "whole_lane_a",
    );
    assert_eq!(reason(&doubled), "FAULT_MATRIX_CASE_DUPLICATE", "{doubled}");
    let foreign = format!("{stderr}{}", line("planned", P, "Case { payload: true }"));
    let foreign = fault_matrix_coverage_value(
        stdout.as_bytes(),
        foreign.as_bytes(),
        &plan(&cases),
        "whole_lane_a",
    );
    assert_eq!(
        reason(&foreign),
        "FAULT_MATRIX_CASE_SET_MISMATCH",
        "{foreign}"
    );
    // As the test binary wrote it before §28.3: the combinations' lines on
    // libtest's stream, inside a result line. Refused whole.
    let glued = stdout.replacen(
        &format!("test {A} ... "),
        &format!("test {A} ... {stderr}"),
        1,
    );
    let glued = fault_matrix_coverage_value(glued.as_bytes(), b"", &plan(&cases), "whole_lane_a");
    assert_eq!(
        reason(&glued),
        "FAULT_MATRIX_CASE_LINE_ON_STDOUT",
        "{glued}"
    );
}

/// §28.2: the verdict counts the repeats of persisting faults that no later
/// pass reached, from the combinations' firing records; a malformed record
/// is refused.
#[test]
fn unreached_repeats_are_counted_from_the_firing_records() {
    let cases = ["Case { a }", "Case { b }"];
    let (stdout, _) = single_thread_run(&cases);
    let mut lines = String::new();
    for case in cases {
        lines.push_str(&line("planned", A, case));
    }
    for case in cases {
        lines.push_str(&line("executed", A, case));
    }
    let records = format!(
        "{lines}{}{}",
        fired(A, "Case { a }", 2),
        fired(A, "Case { b }", 0)
    );
    let judge = |cases_stream: &str, plan: &Value| {
        fault_matrix_coverage_value(
            stdout.as_bytes(),
            cases_stream.as_bytes(),
            plan,
            "whole_lane_a",
        )
    };
    // §29.1: the plan pins the repeats; the same are covered.
    let mut pinned = plan(&cases);
    pinned["gates"]["whole_lane_a"]["repeats_unreached"] = json!({
        "sha256": fault_repeats_digest([(A, "Case { a }", 2)]), "total": 2});
    let coverage = judge(&records, &pinned);
    assert_eq!(coverage["acceptance_eligible"], true, "{coverage}");
    assert_eq!(coverage["fired_records"], 2, "{coverage}");
    assert_eq!(coverage["fired_by_test"][A], 2, "{coverage}");
    assert_eq!(coverage["repeats_unreached_cases"], 1, "{coverage}");
    assert_eq!(coverage["repeats_unreached_total"], 2, "{coverage}");
    // Repeats the plan does not pin (here none pinned), or other ones.
    let changed = judge(&records, &plan(&cases));
    assert_eq!(
        reason(&changed),
        "FAULT_MATRIX_REPEATS_UNREACHED_CHANGED",
        "{changed}"
    );
    let moved = format!(
        "{lines}{}{}",
        fired(A, "Case { a }", 0),
        fired(A, "Case { b }", 2)
    );
    let moved = judge(&moved, &pinned);
    assert_eq!(
        reason(&moved),
        "FAULT_MATRIX_REPEATS_UNREACHED_CHANGED",
        "{moved}"
    );
    // A plan without the pin is invalid.
    let mut unpinned = plan(&cases);
    unpinned["gates"]["whole_lane_b"]
        .as_object_mut()
        .unwrap()
        .remove("repeats_unreached");
    assert_eq!(
        reason(&judge(&records, &unpinned)),
        "FAULT_MATRIX_PLAN_INVALID"
    );
    // A malformed record.
    let bad = format!("{lines}{FAULT_FIRED_LINE}\t{A}\tCase {{ a }}\tnot json\n");
    assert_eq!(
        reason(&judge(&bad, &pinned)),
        "FAULT_MATRIX_FIRED_LINE_INVALID"
    );
}

/// §29.2: the firing records are bound to the gate's executed combinations:
/// one each, none of another gate or of a combination not executed, none on
/// libtest's stdout.
#[test]
fn firing_records_are_bound_to_the_executed_combinations() {
    let cases = ["Case { a }", "Case { b }"];
    let (stdout, stderr) = single_thread_run(&cases);
    let judge = |stdout: &str, stream: &str| {
        fault_matrix_coverage_value(
            stdout.as_bytes(),
            stream.as_bytes(),
            &plan(&cases),
            "whole_lane_a",
        )
    };
    assert_eq!(judge(&stdout, &stderr)["acceptance_eligible"], true);
    let without_b = stderr.replace(&fired(A, "Case { b }", 0), "");
    assert_eq!(
        reason(&judge(&stdout, &without_b)),
        "FAULT_MATRIX_FIRED_CASE_MISMATCH"
    );
    let twice = format!("{stderr}{}", fired(A, "Case { a }", 0));
    assert_eq!(
        reason(&judge(&stdout, &twice)),
        "FAULT_MATRIX_FIRED_CASE_MISMATCH"
    );
    let other_gate = format!("{stderr}{}", fired(P, "Case { payload: true }", 0));
    assert_eq!(
        reason(&judge(&stdout, &other_gate)),
        "FAULT_MATRIX_FIRED_CASE_MISMATCH"
    );
    let not_executed = format!("{stderr}{}", fired(A, "Case { c }", 0));
    assert_eq!(
        reason(&judge(&stdout, &not_executed)),
        "FAULT_MATRIX_FIRED_CASE_MISMATCH"
    );
    let on_stdout = format!("{}{stdout}", fired(A, "Case { a }", 0));
    assert_eq!(
        reason(&judge(&on_stdout, &stderr)),
        "FAULT_MATRIX_CASE_LINE_ON_STDOUT"
    );
}

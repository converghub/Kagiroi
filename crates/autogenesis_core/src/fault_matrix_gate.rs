//! The Task runtime's fault-injection matrix as a gate of its own (#160 E11a
//! review 9, DESIGN.md §20).
//!
//! The matrix runs its combinations only under the `fault-matrix` feature of
//! `kagiroi_task_runtime`, so the Task gate (`--lib --tests`) never runs
//! them; this gate runs exactly them. Passing tests are not enough: every
//! combination the plan pins must have been planned and executed, down to
//! its case identity, and every test of the plan must have passed (none
//! ignored, filtered or missing). The plan
//! (`crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json`) pins, per
//! test, how many combinations it plans and the digest of their identities.
//! Everything here is pure: the gate runner passes the child's stdout (libtest's
//! results), its stderr (the combinations' lines, §28.3) and the plan
//! document in.

use serde_json::{Value, json};

/// One of the matrix's dedicated gates (#160 E11a review 11, §21.3; review
/// 13, §23.4a; review 14, §24.8): the whole-lane kind's combinations in two
/// halves, and the payload kind's from each of its
/// two bases, each run by its own exact command. The four run disjoint sets
/// of tests (each filters to its own module: `fault::whole::a::`,
/// `fault::whole::b::`, `fault::payload::partial::`,
/// `fault::payload::once::`) and together every test of the matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultMatrixGate {
    /// The gate's subset in the plan.
    pub name: &'static str,
    pub command: &'static str,
    /// Its estimate (see `estimated_ms_for_command`).
    pub estimated_ms: u64,
}
/// The whole-lane kind's first half (§24.8): the second fault, the fault
/// records, a lane gone, the real helper, the release tool, the chain.
///
/// The four gates' estimates are what each took, one after the other, on a
/// 16-core host at load average 48-54 (2026-12-24): 58, 88, 36 and 19 s for
/// 110, 265, 292 and 252 combinations. The deadline is over four times that.
pub const FAULT_MATRIX_WHOLE_LANE_A_GATE: FaultMatrixGate = FaultMatrixGate {
    name: "whole_lane_a",
    command: "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::a::",
    estimated_ms: 60_000,
};
/// The second half: each point crashed, each stage stopped every way, the
/// orphans, the releases.
pub const FAULT_MATRIX_WHOLE_LANE_B_GATE: FaultMatrixGate = FaultMatrixGate {
    name: "whole_lane_b",
    command: "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::whole::b::",
    estimated_ms: 90_000,
};
/// The payload kind's gate from the base whose first apply removes the
/// payload part way (§22, §23.4a).
pub const FAULT_MATRIX_PAYLOAD_PARTIAL_GATE: FaultMatrixGate = FaultMatrixGate {
    name: "payload_partial",
    command: "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::partial::",
    estimated_ms: 40_000,
};
/// The payload kind's gate from the base whose first apply removes the
/// payload whole (§23.4, §23.4a).
pub const FAULT_MATRIX_PAYLOAD_ONCE_GATE: FaultMatrixGate = FaultMatrixGate {
    name: "payload_once",
    command: "cargo test --package kagiroi_task_runtime --features fault-matrix --lib runner::canonical_verify::lane_sweep::tests::fault::payload::once::",
    estimated_ms: 25_000,
};
pub const FAULT_MATRIX_GATES: [FaultMatrixGate; 4] = [
    FAULT_MATRIX_WHOLE_LANE_A_GATE,
    FAULT_MATRIX_WHOLE_LANE_B_GATE,
    FAULT_MATRIX_PAYLOAD_PARTIAL_GATE,
    FAULT_MATRIX_PAYLOAD_ONCE_GATE,
];
/// The development sample reuses three of the matrix's tests and their pinned cases.
pub const DEVELOPMENT_SAMPLE: FaultMatrixGate = FaultMatrixGate {
    name: "development_orphan_recovery",
    command: "cargo test --package kagiroi_task_runtime --features fault-matrix --lib orphaned_by_a_killed_runtime_and_supervisor_settles",
    estimated_ms: 6_000,
};
const SAMPLE_TESTS: [&str; 3] = [
    "runner::canonical_verify::lane_sweep::tests::fault::whole::b::a_child_orphaned_by_a_killed_runtime_and_supervisor_settles",
    "runner::canonical_verify::lane_sweep::tests::fault::payload::partial::a_payload_child_orphaned_by_a_killed_runtime_and_supervisor_settles",
    "runner::canonical_verify::lane_sweep::tests::fault::payload::once::a_payload_child_orphaned_by_a_killed_runtime_and_supervisor_settles",
];
/// The dedicated gate an exact command is, if any.
pub fn fault_matrix_gate(command: &str) -> Option<FaultMatrixGate> {
    if command == DEVELOPMENT_SAMPLE.command {
        return Some(DEVELOPMENT_SAMPLE);
    }
    FAULT_MATRIX_GATES
        .iter()
        .copied()
        .find(|gate| gate.command == command)
}
/// The plan the gates' runs are compared with, from the repository root.
pub const FAULT_MATRIX_PLAN_PATH: &str =
    "crates/kagiroi_task_runtime/src/lane_sweep_fault_plan.json";
pub const FAULT_MATRIX_PLAN_SCHEMA: &str = "kagiroi.task_runtime.fault_matrix_plan.v2";
pub const FAULT_MATRIX_COVERAGE_SCHEMA: &str = "kagiroi.autogenesis.fault_matrix_coverage.v1";
/// The first field of a combination's line (`KAGIROI_FAULT_CASE_V1`, a tab,
/// `planned` or `executed`, a tab, the test, a tab, the case identity). The
/// test binary writes these lines to its standard error, never to libtest's
/// standard output (#160 E11a §28.3): with `RUST_TEST_THREADS=1` libtest
/// leaves a result line open while the test runs, and a line written to
/// the same stream would land inside it.
pub const FAULT_CASE_LINE: &str = "KAGIROI_FAULT_CASE_V1";
/// The record of what a combination fired, on the same stream
/// (`KAGIROI_FAULT_FIRED_V1`, a tab, the test, a tab, the case identity, a
/// tab, a JSON object with `fired` and `repeats_unreached`; #160 E11a
/// §28.2). Each executed combination has exactly one, of its gate (§29.2);
/// the repeats of persisting faults no later pass reached are compared with
/// the plan (§29.1).
pub const FAULT_FIRED_LINE: &str = "KAGIROI_FAULT_FIRED_V1";

/// The digest a plan pins for a gate's repeats no later pass reached
/// (#160 E11a §29.1): SHA-256 of one line per combination that left any
/// (`<test>\t<case>\t<repeats>`), sorted, each followed by a newline.
pub fn fault_repeats_digest<'a>(
    repeats: impl IntoIterator<Item = (&'a str, &'a str, u64)>,
) -> String {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<String> = repeats
        .into_iter()
        .filter(|(_, _, left)| *left > 0)
        .map(|(test, case, left)| format!("{test}\t{case}\t{left}\n"))
        .collect();
    lines.sort_unstable();
    let mut hasher = Sha256::new();
    for line in lines {
        hasher.update(line.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// The digest of a gate's subset of the plan: SHA-256 of one line per test
/// (`<test>\t<cases>\t<sha256>`), sorted.
pub fn fault_gate_digest(tests: &serde_json::Map<String, Value>) -> String {
    use sha2::{Digest, Sha256};
    let mut lines: Vec<String> = tests
        .iter()
        .map(|(test, entry)| format!("{test}\t{}\t{}\n", entry["cases"], entry["sha256"]))
        .collect();
    lines.sort_unstable();
    let mut hasher = Sha256::new();
    for line in lines {
        hasher.update(line.as_bytes());
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// The digest a plan pins for a test's combinations: SHA-256 of their
/// identities, sorted, each followed by a newline.
pub fn fault_case_set_digest<'a>(cases: impl IntoIterator<Item = &'a str>) -> String {
    use sha2::{Digest, Sha256};
    let mut cases: Vec<&str> = cases.into_iter().collect();
    cases.sort_unstable();
    let mut hasher = Sha256::new();
    for case in cases {
        hasher.update(case.as_bytes());
        hasher.update(b"\n");
    }
    format!("sha256:{:x}", hasher.finalize())
}

/// At most this many names are listed in a report field.
const LISTED: usize = 32;

fn listed<'a>(names: impl IntoIterator<Item = &'a String>) -> Value {
    json!(names.into_iter().take(LISTED).collect::<Vec<_>>())
}

/// A libtest summary line: `test result: <ok|FAILED>. P passed; F failed;
/// I ignored; M measured; X filtered out; finished in …`.
fn libtest_summary(line: &str) -> Option<(u64, u64, u64)> {
    let rest = line.strip_prefix("test result: ")?;
    let (_, counts) = rest.split_once(". ")?;
    let mut passed = None;
    let mut failed = None;
    let mut ignored = None;
    for part in counts.split(';') {
        let mut words = part.split_whitespace();
        let (Some(count), Some(label)) = (words.next(), words.next()) else {
            continue;
        };
        let Ok(count) = count.parse::<u64>() else {
            continue;
        };
        match label {
            "passed" => passed = Some(count),
            "failed" => failed = Some(count),
            "ignored" => ignored = Some(count),
            _ => {}
        }
    }
    Some((passed?, failed?, ignored?))
}

/// What the gate's run covered of the plan. `acceptance_eligible` only when
/// every test the plan names passed (and no other ran), none was ignored or
/// failed, and each test's planned and executed combinations are the same
/// set, without duplicates, of the size and digest the plan pins. `stdout`
/// is libtest's output; `cases`, the stream the combinations' lines were
/// written to (the child's stderr). A combination's line on `stdout` is
/// refused (`FAULT_MATRIX_CASE_LINE_ON_STDOUT`).
pub fn fault_matrix_coverage_value(stdout: &[u8], cases: &[u8], plan: &Value, gate: &str) -> Value {
    use std::collections::{BTreeMap, BTreeSet};
    let blocked = |reason: &str, detail: Value| {
        let mut value = json!({
            "schema": FAULT_MATRIX_COVERAGE_SCHEMA,
            "acceptance_eligible": false,
            "blocking_reason": reason,
        });
        if let (Some(value), Some(detail)) = (value.as_object_mut(), detail.as_object()) {
            value.extend(detail.clone());
        }
        value
    };
    // The plan: one subset per gate, each test in exactly one, each subset
    // with its digest; this gate's tests with their combinations' count
    // and digest.
    let mut pinned = BTreeMap::<String, (u64, String)>::new();
    let mut owners = BTreeMap::<String, String>::new();
    let gates = (plan.get("schema").and_then(Value::as_str) == Some(FAULT_MATRIX_PLAN_SCHEMA))
        .then(|| plan.get("gates").and_then(Value::as_object))
        .flatten()
        .filter(|gates| {
            gates.len() == FAULT_MATRIX_GATES.len()
                && FAULT_MATRIX_GATES
                    .iter()
                    .all(|known| gates.contains_key(known.name))
                && (gates.contains_key(gate) || gate == DEVELOPMENT_SAMPLE.name)
        });
    let Some(gates) = gates else {
        return blocked("FAULT_MATRIX_PLAN_INVALID", json!({"gate": gate}));
    };
    // §29.1: each gate pins the repeats no later pass reached.
    let mut pinned_repeats = None;
    for (name, subset) in gates {
        let repeats = subset.get("repeats_unreached");
        let (Some(repeats_digest), Some(repeats_total)) = (
            repeats
                .and_then(|r| r.get("sha256"))
                .and_then(Value::as_str),
            repeats.and_then(|r| r.get("total")).and_then(Value::as_u64),
        ) else {
            return blocked(
                "FAULT_MATRIX_PLAN_INVALID",
                json!({"gate": name, "repeats_unreached": "missing"}),
            );
        };
        if name == gate {
            pinned_repeats = Some((repeats_digest.to_string(), repeats_total));
        }
        let Some(tests) = subset
            .get("tests")
            .and_then(Value::as_object)
            .filter(|tests| !tests.is_empty())
        else {
            return blocked("FAULT_MATRIX_PLAN_INVALID", json!({"gate": name}));
        };
        if subset.get("sha256").and_then(Value::as_str) != Some(fault_gate_digest(tests).as_str()) {
            return blocked(
                "FAULT_MATRIX_PLAN_INVALID",
                json!({"gate": name, "digest": "mismatch"}),
            );
        }
        for (test, entry) in tests {
            let (Some(cases), Some(digest)) = (
                entry.get("cases").and_then(Value::as_u64),
                entry.get("sha256").and_then(Value::as_str),
            ) else {
                return blocked("FAULT_MATRIX_PLAN_INVALID", json!({"test": test}));
            };
            if owners.insert(test.clone(), name.clone()).is_some() {
                // The gates' sets are disjoint (§21.3 addendum).
                return blocked(
                    "FAULT_MATRIX_PLAN_INVALID",
                    json!({"test": test, "overlap": true}),
                );
            }
            if name == gate
                || (gate == DEVELOPMENT_SAMPLE.name && SAMPLE_TESTS.contains(&test.as_str()))
            {
                pinned.insert(test.clone(), (cases, digest.to_string()));
            }
        }
    }
    if gate == DEVELOPMENT_SAMPLE.name {
        if pinned.len() != SAMPLE_TESTS.len() || pinned.values().any(|(cases, _)| *cases == 0) {
            return blocked("FAULT_MATRIX_PLAN_INVALID", json!({"gate":gate}));
        }
        // These one-shot orphan cases have no persisting fault to repeat.
        pinned_repeats = Some((fault_repeats_digest(std::iter::empty()), 0));
    }
    // The run: libtest's results and summary, and the combinations' lines
    // from their own stream.
    let text = String::from_utf8_lossy(stdout);
    if text.contains(FAULT_CASE_LINE) || text.contains(FAULT_FIRED_LINE) {
        return blocked("FAULT_MATRIX_CASE_LINE_ON_STDOUT", json!({}));
    }
    let case_text = String::from_utf8_lossy(cases);
    let mut passed = BTreeSet::<String>::new();
    let mut not_passed = BTreeMap::<String, String>::new();
    let mut summary = None;
    let mut planned = BTreeMap::<String, Vec<String>>::new();
    let mut executed = BTreeMap::<String, Vec<String>>::new();
    // §29.2: each firing record, by its test and combination: how many
    // faults it fired and the repeats it left.
    let mut fired = BTreeMap::<(String, String), Vec<(u64, u64)>>::new();
    for line in case_text.lines() {
        if let Some(rest) = line
            .strip_prefix(FAULT_FIRED_LINE)
            .and_then(|r| r.strip_prefix('\t'))
        {
            let mut fields = rest.splitn(3, '\t');
            let (Some(test), Some(case), Some(record)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return blocked("FAULT_MATRIX_FIRED_LINE_INVALID", json!({"line": line}));
            };
            let record = serde_json::from_str::<Value>(record).ok();
            let (Some(count), Some(repeats)) = (
                record
                    .as_ref()
                    .and_then(|record| record.get("fired"))
                    .and_then(Value::as_array)
                    .map(|fired| fired.len() as u64),
                record
                    .as_ref()
                    .and_then(|record| record.get("repeats_unreached"))
                    .and_then(Value::as_u64),
            ) else {
                return blocked("FAULT_MATRIX_FIRED_LINE_INVALID", json!({"line": line}));
            };
            fired
                .entry((test.to_string(), case.to_string()))
                .or_default()
                .push((count, repeats));
            continue;
        }
        if let Some(rest) = line
            .strip_prefix(FAULT_CASE_LINE)
            .and_then(|r| r.strip_prefix('\t'))
        {
            let mut fields = rest.splitn(3, '\t');
            let (Some(event), Some(test), Some(case)) =
                (fields.next(), fields.next(), fields.next())
            else {
                return blocked("FAULT_MATRIX_CASE_LINE_INVALID", json!({"line": line}));
            };
            let target = match event {
                "planned" => &mut planned,
                "executed" => &mut executed,
                _ => return blocked("FAULT_MATRIX_CASE_LINE_INVALID", json!({"line": line})),
            };
            target
                .entry(test.to_string())
                .or_default()
                .push(case.to_string());
        }
    }
    for line in text.lines() {
        if let Some(counts) = libtest_summary(line) {
            summary = Some(counts);
        } else if let Some(rest) = line.strip_prefix("test ") {
            if let Some(name) = rest.strip_suffix(" ... ok") {
                passed.insert(name.to_string());
            } else if let Some((name, result)) = rest.rsplit_once(" ... ") {
                not_passed.insert(name.to_string(), result.to_string());
            }
        }
    }
    let Some((summary_passed, summary_failed, summary_ignored)) = summary else {
        return blocked("FAULT_MATRIX_SUMMARY_MISSING", json!({}));
    };
    if !not_passed.is_empty() || summary_failed != 0 || summary_ignored != 0 {
        return blocked(
            "FAULT_MATRIX_TEST_NOT_PASSED",
            json!({"not_passed": not_passed.iter().take(LISTED).collect::<BTreeMap<_, _>>(),
                "failed": summary_failed, "ignored": summary_ignored}),
        );
    }
    let expected: BTreeSet<String> = pinned.keys().cloned().collect();
    let missing_tests: Vec<&String> = expected.difference(&passed).collect();
    let unexpected_tests: Vec<&String> = passed.difference(&expected).collect();
    if !missing_tests.is_empty()
        || !unexpected_tests.is_empty()
        || summary_passed != expected.len() as u64
    {
        let other_gate: Vec<&String> = unexpected_tests
            .iter()
            .copied()
            .filter(|test| owners.contains_key(*test))
            .collect();
        return blocked(
            "FAULT_MATRIX_TEST_SET_MISMATCH",
            json!({"missing_tests": listed(missing_tests), "unexpected_tests": listed(unexpected_tests),
                "other_gate_tests": listed(other_gate), "gate": gate,
                "tests_planned": expected.len(), "tests_passed": summary_passed}),
        );
    }
    // Combinations, test by test.
    let tests: BTreeSet<&String> = planned.keys().chain(executed.keys()).collect();
    let unknown: Vec<&String> = tests
        .iter()
        .copied()
        .filter(|t| !pinned.contains_key(*t))
        .collect();
    let mut missing_cases = serde_json::Map::new();
    let mut unexpected_cases = serde_json::Map::new();
    let mut duplicates = serde_json::Map::new();
    for test in &tests {
        let empty = Vec::new();
        let plan_list = planned.get(*test).unwrap_or(&empty);
        let run_list = executed.get(*test).unwrap_or(&empty);
        let plan_set: BTreeSet<&String> = plan_list.iter().collect();
        let run_set: BTreeSet<&String> = run_list.iter().collect();
        if plan_set.len() != plan_list.len() || run_set.len() != run_list.len() {
            duplicates.insert(
                (*test).clone(),
                json!(plan_list.len() - plan_set.len() + run_list.len() - run_set.len()),
            );
        }
        let missing: Vec<&String> = plan_set.difference(&run_set).copied().collect();
        let extra: Vec<&String> = run_set.difference(&plan_set).copied().collect();
        if !missing.is_empty() {
            missing_cases.insert((*test).clone(), listed(missing));
        }
        if !extra.is_empty() {
            unexpected_cases.insert((*test).clone(), listed(extra));
        }
    }
    if !duplicates.is_empty() {
        return blocked(
            "FAULT_MATRIX_CASE_DUPLICATE",
            json!({"duplicates": duplicates}),
        );
    }
    if !unknown.is_empty() || !missing_cases.is_empty() || !unexpected_cases.is_empty() {
        return blocked(
            "FAULT_MATRIX_CASE_SET_MISMATCH",
            json!({"unknown_tests": listed(unknown), "missing_cases": missing_cases,
                "unexpected_cases": unexpected_cases}),
        );
    }
    // What was planned is what the plan pins.
    let mut plan_mismatch = serde_json::Map::new();
    let mut cases_executed = 0u64;
    for (test, (cases, digest)) in &pinned {
        let list = planned.get(test).map(Vec::as_slice).unwrap_or(&[]);
        let observed = fault_case_set_digest(list.iter().map(String::as_str));
        cases_executed += list.len() as u64;
        if list.len() as u64 != *cases || observed != *digest {
            plan_mismatch.insert(
                test.clone(),
                json!({"planned_cases": cases, "planned_sha256": digest,
                    "observed_cases": list.len(), "observed_sha256": observed}),
            );
        }
    }
    if !plan_mismatch.is_empty() {
        return blocked(
            "FAULT_MATRIX_PLAN_MISMATCH",
            json!({"plan_mismatch": plan_mismatch}),
        );
    }
    // §29.2: one firing record per executed combination of this gate, and
    // none of another.
    let executed_pairs: BTreeSet<(String, String)> = executed
        .iter()
        .flat_map(|(test, cases)| cases.iter().map(move |case| (test.clone(), case.clone())))
        .collect();
    let foreign: Vec<String> = fired
        .keys()
        .filter(|pair| !executed_pairs.contains(*pair))
        .map(|(test, case)| format!("{test}\t{case}"))
        .collect();
    let unrecorded: Vec<String> = executed_pairs
        .iter()
        .filter(|pair| !fired.contains_key(*pair))
        .map(|(test, case)| format!("{test}\t{case}"))
        .collect();
    let repeated: Vec<String> = fired
        .iter()
        .filter(|(_, records)| records.len() != 1)
        .map(|((test, case), _)| format!("{test}\t{case}"))
        .collect();
    if !foreign.is_empty() || !unrecorded.is_empty() || !repeated.is_empty() {
        return blocked(
            "FAULT_MATRIX_FIRED_CASE_MISMATCH",
            json!({"foreign": listed(&foreign), "unrecorded": listed(&unrecorded),
                "duplicated": listed(&repeated)}),
        );
    }
    let mut fired_by_test = serde_json::Map::new();
    for ((test, _), records) in &fired {
        let entry = fired_by_test.entry(test.clone()).or_insert(json!(0));
        *entry = json!(entry.as_u64().unwrap_or(0) + records[0].0);
    }
    // §29.1: the repeats no later pass reached are those the plan pins.
    let repeats_digest = fault_repeats_digest(
        fired
            .iter()
            .map(|((test, case), records)| (test.as_str(), case.as_str(), records[0].1)),
    );
    let repeats_total: u64 = fired.values().map(|records| records[0].1).sum();
    let repeats_cases = fired.values().filter(|records| records[0].1 > 0).count();
    let Some((pinned_digest, pinned_total)) = pinned_repeats else {
        return blocked("FAULT_MATRIX_PLAN_INVALID", json!({"gate": gate}));
    };
    if repeats_digest != pinned_digest || repeats_total != pinned_total {
        return blocked(
            "FAULT_MATRIX_REPEATS_UNREACHED_CHANGED",
            json!({"planned_sha256": pinned_digest, "planned_total": pinned_total,
                "observed_sha256": repeats_digest, "observed_total": repeats_total,
                "observed_cases": repeats_cases}),
        );
    }
    json!({
        "schema": FAULT_MATRIX_COVERAGE_SCHEMA,
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
        "gate": gate,
        "tests_planned": expected.len(),
        "tests_passed": summary_passed,
        "cases_planned": pinned.values().map(|(cases, _)| cases).sum::<u64>(),
        "cases_executed": cases_executed,
        "fired_records": fired.len(),
        "fired_by_test": fired_by_test,
        "repeats_unreached_cases": repeats_cases,
        "repeats_unreached_total": repeats_total,
        "repeats_unreached_sha256": repeats_digest,
    })
}

#[cfg(test)]
#[path = "fault_matrix_gate_tests.rs"]
mod tests;

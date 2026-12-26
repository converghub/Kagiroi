//! Bounded parsing of Rust libtest output for host-test gate receipts (Issue #195 D1).
//!
//! Moved without behaviour change from `xtask/src/cmd/autogenesis/gate_plan.rs`.
//! The parser reads captured stdout bytes and returns a typed summary value; the
//! gate runner that captures the bytes stays in the xtask controller.

use crate::gate_plan::path_str;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const HOST_TEST_FAILURE_INDEX_SCHEMA: &str = "rust-libtest-failure-index-v1";
const MAX_HOST_TEST_FAILURE_RECORDS: usize = 32;
const MAX_HOST_TEST_NAME_BYTES: usize = 512;
const MAX_HOST_TEST_PANIC_CLASSIFIER_BYTES: usize = 4 * 1024;

fn libtest_count_after_label(segment: &str, label: &str) -> Option<u64> {
    let mut parts = segment.trim().split_whitespace();
    let count = parts.next()?.parse::<u64>().ok()?;
    (parts.next() == Some(label)).then_some(count)
}

struct LibtestPanicObservation {
    panic_site: Option<Value>,
    panic_message_digest: Sha256,
    panic_classifier_input: String,
    panic_message_observed_bytes: u64,
    pending_empty_lines: u64,
    message_started: bool,
}

impl Default for LibtestPanicObservation {
    fn default() -> Self {
        Self {
            panic_site: None,
            panic_message_digest: Sha256::new(),
            panic_classifier_input: String::new(),
            panic_message_observed_bytes: 0,
            pending_empty_lines: 0,
            message_started: false,
        }
    }
}

impl LibtestPanicObservation {
    fn append_hashed_text(&mut self, text: &str) {
        self.panic_message_digest.update(text.as_bytes());
        self.panic_message_observed_bytes = self
            .panic_message_observed_bytes
            .saturating_add(text.len() as u64);
        for character in text.chars() {
            if self
                .panic_classifier_input
                .len()
                .saturating_add(character.len_utf8())
                > MAX_HOST_TEST_PANIC_CLASSIFIER_BYTES
            {
                break;
            }
            self.panic_classifier_input.push(character);
        }
    }

    fn append_hashed_newlines(&mut self, mut count: u64) {
        const NEWLINE_BLOCK: &str = "\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n\n";
        while count >= NEWLINE_BLOCK.len() as u64 {
            self.append_hashed_text(NEWLINE_BLOCK);
            count -= NEWLINE_BLOCK.len() as u64;
        }
        if count != 0 {
            self.append_hashed_text(&NEWLINE_BLOCK[..count as usize]);
        }
    }

    fn observe_message_line(&mut self, line: &str) {
        let line = line.trim();
        if line.is_empty() {
            if self.message_started {
                self.pending_empty_lines = self.pending_empty_lines.saturating_add(1);
            }
            return;
        }
        if self.message_started {
            self.append_hashed_newlines(self.pending_empty_lines.saturating_add(1));
        }
        self.append_hashed_text(line);
        self.pending_empty_lines = 0;
        self.message_started = true;
    }

    fn panic_message_digest(self) -> (String, String, u64, bool, Option<Value>) {
        let classifier_truncated =
            self.panic_message_observed_bytes > self.panic_classifier_input.len() as u64;
        (
            format!("sha256:{:x}", self.panic_message_digest.finalize()),
            self.panic_classifier_input,
            self.panic_message_observed_bytes,
            classifier_truncated,
            self.panic_site,
        )
    }
}

fn sanitize_libtest_name(raw: &str) -> Option<String> {
    let mut sanitized = String::new();
    let mut previous_was_replacement = false;
    for character in raw.trim().chars() {
        let accepted =
            character.is_ascii_alphanumeric() || matches!(character, '_' | ':' | '-' | '.');
        let output = if accepted { character } else { '_' };
        if output == '_' && previous_was_replacement {
            continue;
        }
        if sanitized.len().saturating_add(output.len_utf8()) > MAX_HOST_TEST_NAME_BYTES {
            break;
        }
        sanitized.push(output);
        previous_was_replacement = !accepted;
    }
    (!sanitized.is_empty()).then_some(sanitized)
}

fn repo_relative_panic_path(raw: &str) -> Option<String> {
    let path = Path::new(raw.trim());
    if path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, std::path::Component::Normal(_)))
    {
        return None;
    }
    let normalized = path_str(path);
    if normalized.is_empty()
        || normalized.len() > MAX_HOST_TEST_NAME_BYTES
        || normalized.chars().any(char::is_control)
    {
        return None;
    }
    Some(normalized)
}

fn libtest_panic_line(line: &str) -> Option<(Option<Value>, Option<String>)> {
    let panic = line.split_once(" panicked at ")?.1.trim();
    let panic = panic.strip_suffix(':').unwrap_or(panic);
    let (path_and_message, column) = panic.rsplit_once(':')?;
    let (path_and_message, line_number) = path_and_message.rsplit_once(':')?;
    let column = column.parse::<u64>().ok()?;
    let line_number = line_number.parse::<u64>().ok()?;
    let (path, inline_message) = match path_and_message.rsplit_once(", ") {
        Some((message, path)) if message.starts_with('\'') || message.starts_with('"') => (
            path,
            Some(
                message
                    .trim_matches(|character| matches!(character, '\'' | '"'))
                    .to_string(),
            ),
        ),
        _ => (path_and_message, None),
    };
    let panic_site = repo_relative_panic_path(path).map(|path| {
        json!({
            "path": path,
            "line": line_number,
            "column": column,
        })
    });
    Some((panic_site, inline_message))
}

fn libtest_panic_kind(message: &str) -> &'static str {
    if message.contains("assertion ") || message.contains("assertion failed") {
        "assertion_failure"
    } else if message.contains("called `Result::unwrap()")
        || message.contains("called `Option::unwrap()")
    {
        "unwrap_failure"
    } else if message.contains("index out of bounds") || message.contains("range end index") {
        "bounds_failure"
    } else if message.trim().is_empty() {
        "unknown"
    } else {
        "panic"
    }
}

fn libtest_failure_index_value(text: &str, failed: u64) -> Value {
    let mut failed_names = BTreeSet::new();
    let mut observed_name_count = 0usize;
    for line in text.lines().map(str::trim) {
        let Some(raw_name) = line
            .strip_prefix("test ")
            .and_then(|line| line.strip_suffix(" ... FAILED"))
        else {
            continue;
        };
        if let Some(name) = sanitize_libtest_name(raw_name) {
            observed_name_count = observed_name_count.saturating_add(1);
            failed_names.insert(name);
            if failed_names.len() > MAX_HOST_TEST_FAILURE_RECORDS {
                failed_names.pop_last();
            }
        }
    }

    let mut panic_observations = BTreeMap::<String, LibtestPanicObservation>::new();
    let mut current_failure = None::<String>;
    let mut panic_started = false;
    for line in text.lines().map(str::trim) {
        if let Some(raw_name) = line
            .strip_prefix("---- ")
            .and_then(|line| line.strip_suffix(" stdout ----"))
        {
            current_failure =
                sanitize_libtest_name(raw_name).filter(|name| failed_names.contains(name));
            panic_started = false;
            continue;
        }
        if line == "failures:" {
            current_failure = None;
            panic_started = false;
            continue;
        }
        let Some(name) = current_failure.as_ref() else {
            continue;
        };
        let observation = panic_observations.entry(name.clone()).or_default();
        if let Some((panic_site, inline_message)) = libtest_panic_line(line) {
            observation.panic_site = panic_site;
            if let Some(message) = inline_message {
                observation.observe_message_line(&message);
            }
            panic_started = true;
        } else if panic_started && !line.starts_with("note: run with `RUST_BACKTRACE=") {
            observation.observe_message_line(line);
        }
    }

    let truncated = observed_name_count > MAX_HOST_TEST_FAILURE_RECORDS;
    let records = failed_names
        .into_iter()
        .map(|test_name| {
            let observation = panic_observations.remove(&test_name).unwrap_or_default();
            let (
                panic_message_digest,
                panic_classifier_input,
                panic_message_observed_bytes,
                panic_classifier_truncated,
                panic_site,
            ) = observation.panic_message_digest();
            json!({
                "test_name": test_name,
                "panic_kind": libtest_panic_kind(&panic_classifier_input),
                "panic_site": panic_site,
                "panic_message_digest": panic_message_digest,
                "panic_message_observed_bytes": panic_message_observed_bytes,
                "panic_classifier_input_limit_bytes": MAX_HOST_TEST_PANIC_CLASSIFIER_BYTES,
                "panic_classifier_truncated": panic_classifier_truncated,
            })
        })
        .collect::<Vec<_>>();
    let names_complete = !truncated && observed_name_count as u64 == failed;
    json!({
        "schema": HOST_TEST_FAILURE_INDEX_SCHEMA,
        "observed_failed_count": failed,
        "observed_failed_test_name_count": observed_name_count,
        "recorded_count": records.len(),
        "max_records": MAX_HOST_TEST_FAILURE_RECORDS,
        "truncated": truncated,
        "completeness_scope": "failed_test_identity",
        "complete": names_complete,
        "records": records,
    })
}

pub fn libtest_report_value(stdout: &[u8], expected_min_tests: u64) -> Value {
    let text = String::from_utf8_lossy(stdout);
    let mut running_line_count = 0u64;
    let mut summary_line_count = 0u64;
    let mut discovered_test_count = 0u64;
    let mut passed = 0u64;
    let mut failed = 0u64;
    let mut ignored = 0u64;
    let mut measured = 0u64;
    let mut filtered_out = 0u64;
    let mut summary_statuses_ok = true;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("running ") {
            if let Some(count) = rest
                .split_whitespace()
                .next()
                .and_then(|raw| raw.parse().ok())
            {
                running_line_count = running_line_count.saturating_add(1);
                discovered_test_count = discovered_test_count.saturating_add(count);
            }
            continue;
        }
        let Some(summary) = line.strip_prefix("test result: ") else {
            continue;
        };
        summary_line_count = summary_line_count.saturating_add(1);
        let (status, counts) = summary.split_once('.').unwrap_or((summary, ""));
        summary_statuses_ok &= status.trim() == "ok";
        for segment in counts.split(';') {
            if let Some(count) = libtest_count_after_label(segment, "passed") {
                passed = passed.saturating_add(count);
            } else if let Some(count) = libtest_count_after_label(segment, "failed") {
                failed = failed.saturating_add(count);
            } else if let Some(count) = libtest_count_after_label(segment, "ignored") {
                ignored = ignored.saturating_add(count);
            } else if let Some(count) = libtest_count_after_label(segment, "measured") {
                measured = measured.saturating_add(count);
            } else if segment.trim().ends_with("filtered out") {
                filtered_out = filtered_out.saturating_add(
                    segment
                        .split_whitespace()
                        .next()
                        .and_then(|raw| raw.parse::<u64>().ok())
                        .unwrap_or(0),
                );
            }
        }
    }
    let executed_test_count = passed.saturating_add(failed);
    let parse_complete = running_line_count > 0
        && summary_line_count == running_line_count
        && discovered_test_count
            == executed_test_count
                .saturating_add(ignored)
                .saturating_add(measured);
    let accepted = parse_complete
        && summary_statuses_ok
        && failed == 0
        && discovered_test_count >= expected_min_tests
        && executed_test_count >= expected_min_tests;
    let failure_index = libtest_failure_index_value(&text, failed);
    json!({
        "format": "rust-libtest-summary-v1",
        "running_line_count": running_line_count,
        "summary_line_count": summary_line_count,
        "discovered_test_count": discovered_test_count,
        "executed_test_count": executed_test_count,
        "expected_min_tests": expected_min_tests,
        "passed": passed,
        "failed": failed,
        "ignored": ignored,
        "measured": measured,
        "filtered_out": filtered_out,
        "summary_statuses_ok": summary_statuses_ok,
        "parse_complete": parse_complete,
        "failure_index": failure_index,
        "acceptance_eligible": accepted,
        "blocking_reason": if !parse_complete {
            "TEST_EXECUTION_SUMMARY_INCOMPLETE"
        } else if discovered_test_count < expected_min_tests {
            "TEST_SELECTION_EMPTY"
        } else if executed_test_count < expected_min_tests {
            "TEST_EXECUTION_COUNT_INVALID"
        } else if failed != 0 || !summary_statuses_ok {
            "TEST_EXECUTION_FAILED"
        } else {
            "not_applicable"
        },
    })
}

pub const HOST_TEST_NAMES_SCHEMA: &str = "kagiroi.autogenesis.host_test_names.v1";
/// Upper bounds of the test-name record: entries, bytes per name, and the
/// sum of name bytes. Beyond them the record is marked truncated; counting
/// continues so the totals still cover every observed line.
pub const MAX_TEST_NAME_RECORDS: usize = 20_000;
pub const MAX_TEST_NAME_RECORD_BYTES: usize = 512;
pub const MAX_TEST_NAME_TOTAL_BYTES: usize = 4 << 20;

/// One test name as printed, bounded: control characters become `?` and a
/// name longer than the bound is cut at a character boundary.
fn bounded_test_name(raw: &str) -> (String, bool) {
    let mut name = String::new();
    let mut truncated = false;
    for character in raw.chars() {
        let character = if character.is_control() {
            '?'
        } else {
            character
        };
        if name.len() + character.len_utf8() > MAX_TEST_NAME_RECORD_BYTES {
            truncated = true;
            break;
        }
        name.push(character);
    }
    (name, truncated)
}

/// The tests one cargo test gate ran and their outcomes, read line by line
/// from the gate's own child stdout (libtest's human `test <name> ... <outcome>`
/// lines; one section per `running N tests` line, i.e. per test binary).
/// This is a supplementary record of which tests ran. It is never a verdict:
/// the gate is still judged by its exit status and `libtest_report_value`,
/// and lines it cannot parse are only counted.
pub fn libtest_test_names_value(stdout: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stdout);
    let mut sections: Vec<Value> = Vec::new();
    let mut records = Vec::new();
    let (mut ok, mut failed, mut ignored, mut other) = (0u64, 0u64, 0u64, 0u64);
    let mut observed = 0u64;
    let mut unparsed_test_lines = 0u64;
    let mut name_bytes = 0usize;
    let mut truncated = false;
    let mut names_cut = 0u64;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("running ") {
            let mut words = rest.split_whitespace();
            if let (Some(count), Some("test" | "tests")) = (
                words.next().and_then(|raw| raw.parse::<u64>().ok()),
                words.next(),
            ) {
                sections.push(json!({
                    "index": sections.len(),
                    "declared_test_count": count,
                    "observed_test_line_count": 0,
                }));
            }
            continue;
        }
        let Some(rest) = line.strip_prefix("test ") else {
            continue;
        };
        if rest.starts_with("result: ") {
            continue;
        }
        let Some((raw_name, raw_outcome)) = rest.rsplit_once(" ... ") else {
            unparsed_test_lines += 1;
            continue;
        };
        let outcome_word = raw_outcome
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_end_matches(',');
        let outcome = match outcome_word {
            "ok" => {
                ok += 1;
                "ok"
            }
            "FAILED" => {
                failed += 1;
                "FAILED"
            }
            "ignored" => {
                ignored += 1;
                "ignored"
            }
            _ => {
                other += 1;
                "other"
            }
        };
        observed += 1;
        let section = sections.len().checked_sub(1);
        if let Some(index) = section
            && let Some(count) = sections[index]
                .get("observed_test_line_count")
                .and_then(Value::as_u64)
        {
            sections[index]["observed_test_line_count"] = json!(count + 1);
        }
        let (name, cut) = bounded_test_name(raw_name.trim());
        if cut {
            names_cut += 1;
        }
        if records.len() >= MAX_TEST_NAME_RECORDS
            || name_bytes + name.len() > MAX_TEST_NAME_TOTAL_BYTES
        {
            truncated = true;
            continue;
        }
        name_bytes += name.len();
        records.push(json!({"name": name, "outcome": outcome, "section": section}));
    }
    let sections_complete = !sections.is_empty()
        && sections.iter().all(|section| {
            section.get("declared_test_count") == section.get("observed_test_line_count")
        });
    json!({
        "schema": HOST_TEST_NAMES_SCHEMA,
        "format": "rust-libtest-human-test-lines-v1",
        "source": "gate_child_stdout_line_parse",
        "sections": sections,
        "records": records,
        "totals": {
            "observed": observed,
            "recorded": records.len(),
            "ok": ok,
            "failed": failed,
            "ignored": ignored,
            "other": other,
        },
        "unparsed_test_line_count": unparsed_test_lines,
        "names_cut_count": names_cut,
        "truncated": truncated,
        "complete": sections_complete && !truncated && unparsed_test_lines == 0 && names_cut == 0,
        "limits": {
            "max_records": MAX_TEST_NAME_RECORDS,
            "max_name_bytes": MAX_TEST_NAME_RECORD_BYTES,
            "max_total_name_bytes": MAX_TEST_NAME_TOTAL_BYTES,
        },
        "verdict_authority": false,
        "acceptance_eligible": false,
        "release_proof": false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_test_report_rejects_zero_tests_and_accepts_executed_tests() {
        let zero = libtest_report_value(
                b"running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 99 filtered out; finished in 0.00s\n",
                1,
            );
        assert_eq!(zero["parse_complete"], true);
        assert_eq!(zero["discovered_test_count"], 0);
        assert_eq!(zero["acceptance_eligible"], false);
        assert_eq!(zero["blocking_reason"], "TEST_SELECTION_EMPTY");

        let executed = libtest_report_value(
                b"running 2 tests\ntest one ... ok\ntest two ... ok\n\ntest result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 97 filtered out; finished in 0.01s\n",
                1,
            );
        assert_eq!(executed["parse_complete"], true);
        assert_eq!(executed["discovered_test_count"], 2);
        assert_eq!(executed["executed_test_count"], 2);
        assert_eq!(executed["acceptance_eligible"], true);
        assert_eq!(executed["blocking_reason"], "not_applicable");

        let missing_summary = libtest_report_value(b"running 1 test\ntest one ... ok\n", 1);
        assert_eq!(missing_summary["parse_complete"], false);
        assert_eq!(missing_summary["acceptance_eligible"], false);
        assert_eq!(
            missing_summary["blocking_reason"],
            "TEST_EXECUTION_SUMMARY_INCOMPLETE"
        );
    }

    #[test]
    fn host_test_report_records_bounded_failure_identity_without_raw_panic_text() {
        let output = b"running 2 tests\n\
    test cmd::alpha::asserts ... FAILED\n\
    test cmd::beta secret::unwraps ... FAILED\n\n\
    failures:\n\n\
    ---- cmd::alpha::asserts stdout ----\n\
    thread 'cmd::alpha::asserts' panicked at xtask/src/cmd/autogenesis/gate_plan.rs:123:45:\n\
    assertion `left == right` failed: secret-panic-alpha\n\n\
    ---- cmd::beta secret::unwraps stdout ----\n\
    thread 'cmd::beta secret::unwraps' panicked at /tmp/outside-workspace.rs:7:9:\n\
    called `Result::unwrap()` on an `Err` value: secret-panic-beta\n\n\
    failures:\n\
        cmd::alpha::asserts\n\
        cmd::beta secret::unwraps\n\n\
    test result: FAILED. 0 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        let report = libtest_report_value(output, 1);
        let index = &report["failure_index"];
        assert_eq!(report["blocking_reason"], "TEST_EXECUTION_FAILED");
        assert_eq!(index["schema"], HOST_TEST_FAILURE_INDEX_SCHEMA);
        assert_eq!(index["observed_failed_count"], 2);
        assert_eq!(index["recorded_count"], 2);
        assert_eq!(index["truncated"], false);
        assert_eq!(index["completeness_scope"], "failed_test_identity");
        assert_eq!(index["complete"], true);
        assert_eq!(index["records"][0]["test_name"], "cmd::alpha::asserts");
        assert_eq!(index["records"][0]["panic_kind"], "assertion_failure");
        assert_eq!(
            index["records"][0]["panic_site"]["path"],
            "xtask/src/cmd/autogenesis/gate_plan.rs"
        );
        assert_eq!(index["records"][0]["panic_site"]["line"], 123);
        assert_eq!(index["records"][0]["panic_site"]["column"], 45);
        assert_eq!(
            index["records"][1]["test_name"],
            "cmd::beta_secret::unwraps"
        );
        assert_eq!(index["records"][1]["panic_kind"], "unwrap_failure");
        assert_eq!(index["records"][1]["panic_site"], Value::Null);
        for record in index["records"].as_array().expect("failure records") {
            let digest = record["panic_message_digest"]
                .as_str()
                .expect("panic message digest");
            assert_eq!(digest.len(), 71);
            assert!(digest.starts_with("sha256:"));
            assert!(digest[7..].bytes().all(|byte| byte.is_ascii_hexdigit()));
        }
        let persisted = serde_json::to_string(&report).expect("serialize failure report");
        assert!(!persisted.contains("secret-panic-alpha"));
        assert!(!persisted.contains("secret-panic-beta"));
        assert!(!persisted.contains("outside-workspace.rs"));
    }

    #[test]
    fn test_names_record_every_outcome_per_binary_section() {
        let output = b"\nrunning 3 tests\n\
test cmd::alpha::passes ... ok\n\
test cmd::beta::fails ... FAILED\n\
test cmd::gamma::skipped ... ignored, needs a host\n\
\nfailures:\n\n---- cmd::beta::fails stdout ----\nthread panicked\n\n\
test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\
\nrunning 1 test\n\
test src/lib.rs - doc (line 3) ... ok\n\
\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n";
        let names = libtest_test_names_value(output);
        assert_eq!(names["schema"], HOST_TEST_NAMES_SCHEMA);
        assert_eq!(names["totals"]["observed"], 4);
        assert_eq!(names["totals"]["ok"], 2);
        assert_eq!(names["totals"]["failed"], 1);
        assert_eq!(names["totals"]["ignored"], 1);
        assert_eq!(
            names["records"][0],
            json!({"name": "cmd::alpha::passes", "outcome": "ok", "section": 0})
        );
        assert_eq!(names["records"][1]["outcome"], "FAILED");
        assert_eq!(names["records"][2]["outcome"], "ignored");
        assert_eq!(
            names["records"][3],
            json!({"name": "src/lib.rs - doc (line 3)", "outcome": "ok", "section": 1})
        );
        assert_eq!(names["sections"][0]["declared_test_count"], 3);
        assert_eq!(names["sections"][1]["observed_test_line_count"], 1);
        assert_eq!(names["complete"], true);
        assert_eq!(names["verdict_authority"], false);
        // The verdict of the same bytes is still the summary judge's.
        assert_eq!(
            libtest_report_value(output, 1)["acceptance_eligible"],
            false
        );
    }
}

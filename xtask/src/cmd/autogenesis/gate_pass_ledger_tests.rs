//! Same-lane gate pass reuse (#239): the ledger's record / check / restore
//! as the canonical gate loop drives it (`try_reuse` before a gate starts,
//! `after_execution` after it ran), with launches counted.
use super::*;
use autogenesis_core::gate_plan::gate_id_for_command;

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn context(generation: char) -> ReuseContext {
    ReuseContext {
        source_generation: digest(generation),
        semantic_env_digest: digest('b'),
        toolchain_identity_digest: digest('c'),
        workspace_root: "/lanes/one".into(),
        execution_policy: "collect_independent_failures".into(),
        host_inputs: std::collections::BTreeMap::from([(
            autogenesis_core::gate_pass_reuse::TASK_RUNTIME_HOST_INPUTS.to_string(),
            digest('7'),
        )]),
    }
}

/// A planned gate as the plan report writes it, with its typed artifact
/// (if any) under `root`.
fn planned_gate(root: &Path, command: &str, executor_kind: &str, completion: &str) -> Value {
    let id = gate_id_for_command(command);
    let argv: Vec<&str> = if executor_kind == "cargo" {
        command.split_whitespace().collect()
    } else {
        vec!["host-gate", "x"]
    };
    let (expected_artifact, schema) = if completion != "typed_artifact" {
        (Value::Null, Value::Null)
    } else if executor_kind == "cargo" {
        (
            json!({"path": path_str(&root.join(format!("host-tests/{id}.json"))),
                   "schema": HOST_TEST_GATE_SCHEMA, "verdict_pointer": "/evidence_verdict"}),
            json!(HOST_TEST_GATE_SCHEMA),
        )
    } else {
        (
            json!({"path": path_str(&root.join(format!("host-gates/{id}.json"))),
                   "schema": "kagiroi.autogenesis.host_gate.v1", "verdict_pointer": "/evidence_verdict"}),
            json!("kagiroi.autogenesis.host_gate.v1"),
        )
    };
    json!({
        "gate_id": id,
        "command": command,
        "completion_contract": completion,
        "expected_artifact": expected_artifact,
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
        "failure_bucket": "host_tests",
        "impacted_semantic_feedback_eligible": true,
        "estimated_ms": 120_000,
        "invalidated": true,
        "execution_contract": {
            "gate_id": id, "semantic_version": 1, "executor_kind": executor_kind,
            "input_contract": "runtime_inputs_unclosed.v1", "result_reuse_eligible": false,
            "execution_class": "authority-free-local-diagnostic", "completion_contract": completion,
            "artifact_schema": schema, "scope": "development_verification",
            "lane": "local_interactive", "strictness": "non_strict", "obligation_argv": argv,
        },
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Outcome {
    Pass,
    Fail,
    Timeout,
    /// The process dies after the gate started: no receipt, no
    /// `after_execution`, no summary.
    Interrupted,
}

const LIBTEST_PASS: &[u8] = b"\nrunning 2 tests\ntest a::one ... ok\ntest a::two ... ignored\n\ntest result: ok. 1 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
const LIBTEST_FAIL: &[u8] = b"\nrunning 1 tests\ntest a::one ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";

/// What the gate loop does for one executed gate: write the typed artifact
/// and the receipt, then build the measurement.
fn launch(
    gate: &Value,
    generation: &str,
    execution_dir: &Path,
    outcome: Outcome,
) -> (Value, PathBuf) {
    let gate_id = gate["gate_id"].as_str().unwrap();
    let command = gate["command"].as_str().unwrap();
    let run_id = format!("gate-plan-execution-{gate_id}-1-{}", now_ms());
    let nonce = format!("sha256:{}", sha256_text(&run_id));
    let success = outcome == Outcome::Pass;
    let deadline_exceeded = outcome == Outcome::Timeout;
    let stdout = if success { LIBTEST_PASS } else { LIBTEST_FAIL };
    if let Some(path) = gate
        .pointer("/expected_artifact/path")
        .and_then(Value::as_str)
        && is_cargo_test_command(command)
    {
        write_host_test_gate_artifact(
            Path::new(path),
            gate_id,
            command,
            gate.get("covered_tests"),
            &run_id,
            &nonce,
            generation,
            true,
            success,
            Some(if success { 0 } else { 101 }),
            deadline_exceeded,
            true,
            false,
            true,
            stdout,
            b"",
        )
        .unwrap();
        write_host_test_names_record(Path::new(path), gate_id, &run_id, generation, stdout);
    }
    let verdict = child_execution_verdict_value(ChildExecutionInput {
        gate,
        plan_input_digest: &digest('d'),
        producer_run_id: &run_id,
        execution_nonce: &nonce,
        preexisting_artifact_digest: None,
        expected_source_generation: generation,
        observed_source_generation: generation,
        process_executed: true,
        process_success: success,
        process_code: Some(if success { 0 } else { 101 }),
        deadline_exceeded,
        output_limit_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        stdout,
        stderr: b"",
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    let receipt_path = execution_dir.join(format!("{gate_id}.json"));
    write_json(&receipt_path, &verdict).unwrap();
    let accepted = verdict["acceptance_eligible"] == true;
    let measurement = json!({
        "gate_id": gate_id, "command": command,
        "failure_bucket": gate["failure_bucket"],
        "impacted_semantic_feedback_eligible": true,
        "elapsed_ms": 90_000, "deadline_ms": 510_000,
        "deadline_exceeded": deadline_exceeded, "timeout_cleanup_complete": true,
        "process_group_survived_leader_exit": false, "process_group_quiescent": true,
        "status_success": accepted, "process_executed": true,
        "process_status_success": success, "status_code": if success { 0 } else { 101 },
        "execution_receipt": file_digest_evidence(&receipt_path),
        "release_proof": false, "acceptance_eligible": accepted,
        "blocking_reason": verdict["blocking_reason"], "child_outcome": null,
    });
    (measurement, receipt_path)
}

#[test]
fn a_passing_package_with_an_ignored_selection_cannot_publish_a_pass() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    fs::create_dir(root.join("host-tests")).unwrap();
    let command = "cargo test --package autogenesis_core";
    let mut gate = planned_gate(root, command, "cargo", "typed_artifact");
    // LIBTEST_PASS runs one and ignores two.
    gate["covered_tests"] = json!([format!("{command} two")]);
    let (result, _) = launch(&gate, &digest('a'), root, Outcome::Pass);
    assert_eq!(result["process_status_success"], true);
    assert_eq!(result["acceptance_eligible"], false);
    let path = Path::new(gate["expected_artifact"]["path"].as_str().unwrap());
    let artifact = read_json(path).unwrap();
    assert_eq!(
        artifact["blocking_reason"],
        "COVERED_TEST_SELECTION_MISSING"
    );
    assert_eq!(artifact["covered_tests"], gate["covered_tests"]);
}

struct Cycle {
    measurements: Vec<Value>,
    /// The gate ids started, in order.
    launched: Vec<String>,
    launches: usize,
    summary: Value,
    /// The gate plan stopped before starting a gate (the loop's `?`).
    error: Option<String>,
}

/// One canonical cycle over `gates`, in the gate loop's order of calls.
fn run_cycle(
    root: &Path,
    ledger_root: &Path,
    mode: GateReuseMode,
    context: std::result::Result<ReuseContext, String>,
    gates: &[Value],
    outcome: impl Fn(&Value) -> Outcome,
) -> Cycle {
    let generation = context
        .as_ref()
        .map(|c| c.source_generation.clone())
        .unwrap_or_else(|_| digest('a'));
    let ledger = PassLedger::with_context(
        ledger_root.to_path_buf(),
        mode,
        &format!("development-cycle-{}", now_ms()),
        context,
        json!({}),
        json!({}),
    );
    run_cycle_on(ledger, root, &generation, gates, outcome)
}

/// The gate loop over a ledger the caller opened (so it can change the
/// inputs between the open and the lookups).
fn run_cycle_on(
    mut ledger: PassLedger,
    root: &Path,
    generation: &str,
    gates: &[Value],
    outcome: impl Fn(&Value) -> Outcome,
) -> Cycle {
    let cycle_dir = root.join(format!("cycle-{}", now_ms()));
    let execution_dir = cycle_dir.join("gate-executions");
    fs::create_dir_all(&execution_dir).unwrap();
    let mut measurements = Vec::new();
    let mut launched = Vec::new();
    for gate in gates {
        match ledger.try_reuse(
            gate,
            510_000,
            &execution_dir,
            host_monotonic_ms(),
            Instant::now(),
        ) {
            Ok(Some(measurement)) => {
                measurements.push(measurement);
                continue;
            }
            Ok(None) => {}
            Err(error) => {
                return Cycle {
                    measurements,
                    launches: launched.len(),
                    launched,
                    summary: Value::Null,
                    error: Some(format!("{error:#}")),
                };
            }
        }
        launched.push(gate["gate_id"].as_str().unwrap().to_string());
        let outcome = outcome(gate);
        if outcome == Outcome::Interrupted {
            // The process died while the gate ran: nothing after this point.
            return Cycle {
                measurements,
                launches: launched.len(),
                launched,
                summary: Value::Null,
                error: None,
            };
        }
        let (mut measurement, receipt_path) = launch(gate, generation, &execution_dir, outcome);
        ledger.after_execution(gate, &mut measurement, &receipt_path, 90_000);
        measurements.push(measurement);
    }
    let summary = ledger.write_summary(&cycle_dir, &measurements).unwrap();
    Cycle {
        measurements,
        launches: launched.len(),
        launched,
        summary,
        error: None,
    }
}

fn fixture() -> (tempfile::TempDir, PathBuf, Vec<Value>) {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("gate-plan");
    let gates = vec![
        // The audited gate (on the allowlist) and a gate that is not.
        planned_gate(
            &root,
            "cargo test --package kagiroi_task_runtime --lib --tests",
            "cargo",
            "typed_artifact",
        ),
        planned_gate(&root, "cargo check --workspace", "cargo", "process_exit"),
    ];
    (directory, root, gates)
}

/// Exercise the real scheduler across one ledger hit and one fresh launch.
#[test]
fn the_schedule_records_a_reused_gate_before_a_failed_fresh_gate() {
    struct OneFreshGate<'a> {
        id: &'a str,
        calls: usize,
        finishes: usize,
    }
    impl GateExecutor for OneFreshGate<'_> {
        fn execute(&mut self, dispatch: &GateDispatch<'_>, _: &GateLaunch) -> GateExecutionResult {
            assert_eq!(dispatch.planned.gate_id, self.id);
            self.calls += 1;
            GateExecutionResult::Ran {
                output: Err(anyhow::anyhow!("scripted fresh launch error")),
                isolated_tree_kept: true,
            }
        }

        fn finish(&mut self) -> Option<Value> {
            self.finishes += 1;
            None
        }
    }

    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let first = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates[..1],
        |_| Outcome::Pass,
    );
    assert_eq!(first.launches, 1);
    let mut ledger = PassLedger::with_context(
        ledger_root,
        GateReuseMode::Enabled,
        "mixed-schedule",
        Ok(context('a')),
        json!({}),
        json!({}),
    );
    let execution_dir = root.join("mixed/gate-executions");
    fs::create_dir_all(&execution_dir).unwrap();
    let mut executor = OneFreshGate {
        id: gates[1]["gate_id"].as_str().unwrap(),
        calls: 0,
        finishes: 0,
    };
    let plan = json!({"gates": gates, "plan_input_digest": digest('d')});
    let summary = run_gate_schedule_and_finish(
        &plan,
        &execution_dir,
        &digest('a'),
        None,
        GateExecutionPolicy::CollectIndependentFailures,
        &mut executor,
        Some(&mut ledger),
    )
    .unwrap();
    assert_eq!((executor.calls, executor.finishes), (1, 1));
    assert!(summary.not_run.is_empty());
    assert_eq!(summary.measurements.len(), 2);
    let reused = &summary.measurements[0];
    assert_eq!(reused["gate_id"], gates[0]["gate_id"]);
    assert_eq!(reused["gate_pass_reuse"]["disposition"], "reused");
    assert_eq!(reused["process_executed"], false);
    let fresh = &summary.measurements[1];
    assert_eq!(fresh["gate_id"], gates[1]["gate_id"]);
    assert_eq!(fresh["gate_pass_reuse"]["disposition"], "executed");
    assert_eq!(fresh["acceptance_eligible"], false);
}

#[test]
fn the_same_tree_and_gate_is_not_launched_twice() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let first = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(first.launches, 2);
    assert!(
        first
            .measurements
            .iter()
            .all(|m| m["gate_pass_reuse"]["disposition"] == "executed")
    );
    assert_eq!(
        first.measurements[0]["gate_pass_reuse"]["reuse_miss_reason"],
        "GATE_REUSE_NO_RECORD"
    );
    let second = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    // Only the not-audited gate runs again.
    assert_eq!(second.launches, 1, "{:#}", second.summary);
    let reused = &second.measurements[0];
    let record = &reused["gate_pass_reuse"];
    assert_eq!(record["disposition"], "reused");
    assert_eq!(record["original_elapsed_ms"], 90_000);
    assert_eq!(reused["process_executed"], false);
    assert_eq!(reused["impacted_semantic_feedback_eligible"], false);
    assert_eq!(record["planned_impacted_semantic_feedback_eligible"], true);
    assert_eq!(record["promotes_acceptance"], false);
    // The receipt is the original run's, byte for byte, under its own name:
    // it names the original producer run, never a run of this cycle.
    assert_eq!(reused["acceptance_eligible"], true);
    assert_eq!(reused["execution_receipt_origin"], "original_run_receipt");
    assert_eq!(record["receipt_origin"], "original_run_of_original_cycle");
    let restored = PathBuf::from(reused["execution_receipt"]["path"].as_str().unwrap());
    assert!(
        restored
            .to_string_lossy()
            .ends_with(".original-receipt.json")
    );
    assert!(
        !restored
            .with_file_name(format!("{}.json", reused["gate_id"].as_str().unwrap()))
            .exists()
    );
    let original_receipt = read_json(Path::new(
        first.measurements[0]["execution_receipt"]["path"]
            .as_str()
            .unwrap(),
    ))
    .unwrap();
    assert_eq!(
        record["original_producer_run_id"],
        original_receipt["producer_run_id"]
    );
    assert_eq!(read_json(&restored).unwrap(), original_receipt);
    assert_eq!(
        reused["execution_receipt"]["digest"],
        first.measurements[0]["execution_receipt"]["digest"]
    );
    assert_eq!(
        reused["execution_receipt"]["digest"],
        record["original_receipt_digest"]
    );
    let not_audited = &second.measurements[1]["gate_pass_reuse"];
    assert_eq!(not_audited["disposition"], "executed");
    assert_eq!(
        not_audited["reuse_exclusion"],
        "GATE_REUSE_EXCLUDED_NOT_AUDITED"
    );
    // The typed artifact is restored at its expected path.
    let typed = gates[0]["expected_artifact"]["path"].as_str().unwrap();
    assert!(Path::new(typed).is_file());
    assert_eq!(second.summary["reused_count"], 1);
    assert_eq!(second.summary["executed_count"], 1);
    assert!(second.summary["saved_gate_ms"].as_u64().unwrap() > 80_000);
    // The verdict of the whole set is the same as when every gate ran.
    let verdict =
        |cycle: &Cycle| gate_execution_completion_verdict(2, &cycle.measurements, false, true);
    assert_eq!(verdict(&first), (true, "not_applicable"));
    assert_eq!(verdict(&second), verdict(&first));
    let plan = json!({"gates": gates});
    let timing = |cycle: &Cycle| {
        gate_timing_report_value_with_policy(
            &plan,
            cycle.measurements.clone(),
            true,
            "not_applicable",
            GateExecutionPolicy::CollectIndependentFailures,
        )
    };
    assert_eq!(
        timing(&second)["acceptance_eligible"],
        timing(&first)["acceptance_eligible"]
    );
    assert_eq!(timing(&second)["role"], timing(&first)["role"]);
}

#[test]
fn a_changed_tree_toolchain_policy_or_lane_runs_the_gate() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let mut variants = vec![context('f')];
    let mut toolchain = context('a');
    toolchain.toolchain_identity_digest = digest('9');
    variants.push(toolchain);
    let mut policy = context('a');
    policy.semantic_env_digest = digest('9');
    variants.push(policy);
    let mut lane = context('a');
    lane.workspace_root = "/lanes/two".into();
    variants.push(lane);
    let mut host = context('a');
    host.host_inputs.insert(
        autogenesis_core::gate_pass_reuse::TASK_RUNTIME_HOST_INPUTS.to_string(),
        digest('8'),
    );
    variants.push(host);
    for variant in variants {
        let cycle = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(variant.clone()),
            &gates,
            |_| Outcome::Pass,
        );
        assert_eq!(cycle.launches, 2, "{variant:?}");
    }
    // Another command (not audited) or class is never the same key.
    let mut other_command = gates[0].clone();
    other_command["command"] = json!("cargo test --package kagiroi_task_runtime --lib");
    other_command["execution_contract"]["obligation_argv"] = json!([
        "cargo",
        "test",
        "--package",
        "kagiroi_task_runtime",
        "--lib"
    ]);
    let cycle = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &[other_command],
        |_| Outcome::Pass,
    );
    assert_eq!(cycle.launches, 1);
    let mut other_class = gates[0].clone();
    other_class["execution_contract"]["execution_class"] = json!("descendant-contained");
    let cycle = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &[other_class],
        |_| Outcome::Pass,
    );
    assert_eq!(cycle.launches, 1);
    // The unchanged original still reuses (only the not-audited gate runs).
    let again = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(again.launches, 1);
    assert_eq!(
        again.measurements[0]["gate_pass_reuse"]["disposition"],
        "reused"
    );
    // Host inputs that cannot be observed: the gate runs, and since its key
    // is unknown, every entry of the same command is revoked first.
    let mut unobserved = context('a');
    unobserved.host_inputs.clear();
    let cycle = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(unobserved),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(cycle.launches, 2);
    assert_eq!(
        cycle.measurements[0]["gate_pass_reuse"]["prior_pass_revocation"]["scope"],
        "gate_command"
    );
    assert!(
        !ledger_root
            .join("entries")
            .read_dir()
            .unwrap()
            .any(|_| true)
    );
}

#[test]
fn failures_and_timeouts_are_not_recorded_and_run_again() {
    for outcome in [Outcome::Fail, Outcome::Timeout] {
        let (directory, root, gates) = fixture();
        let ledger_root = directory.path().join("ledger");
        let first = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            &gates,
            |_| outcome,
        );
        assert!(
            first
                .measurements
                .iter()
                .all(|m| m["acceptance_eligible"] == false)
        );
        let second = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            &gates,
            |_| Outcome::Pass,
        );
        assert_eq!(second.launches, 2);
        // Only the second cycle's pass of the audited gate is recorded.
        assert_eq!(
            fs::read_dir(ledger_root.join("entries")).unwrap().count(),
            1
        );
    }
}

#[test]
fn a_missing_or_altered_record_runs_the_gate_and_never_passes_it() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let blobs: Vec<PathBuf> = fs::read_dir(ledger_root.join("blobs"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    // Alter every stored evidence file: the digests no longer match.
    for blob in &blobs {
        let mut bytes = fs::read(blob).unwrap();
        bytes.extend_from_slice(b"\n");
        fs::write(blob, bytes).unwrap();
    }
    let tampered = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Fail,
    );
    assert_eq!(tampered.launches, 2);
    // The gates ran (and failed here): nothing turned into a pass.
    assert!(
        tampered
            .measurements
            .iter()
            .all(|m| m["acceptance_eligible"] == false)
    );
    assert!(
        tampered.measurements[0]["gate_pass_reuse"]["reuse_miss_reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("DIGEST_MISMATCH")),
        "{:#}",
        tampered.summary
    );
    // Fresh passes record again; removing the stored receipt is a miss.
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    fs::remove_dir_all(ledger_root.join("blobs")).unwrap();
    let missing = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(missing.launches, 2);
    assert_eq!(
        missing.measurements[0]["gate_pass_reuse"]["reuse_miss_reason"],
        "GATE_REUSE_RECEIPT_MISSING"
    );
    // An entry rewritten for another key is refused.
    for entry in fs::read_dir(ledger_root.join("entries")).unwrap() {
        let path = entry.unwrap().path();
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        value["key"]["source_generation"] = json!(digest('f'));
        fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
    }
    let rewritten = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(rewritten.launches, 2);
}

#[test]
fn excluded_gates_always_run_and_are_not_recorded() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().join("gate-plan");
    let ledger_root = directory.path().join("ledger");
    let boundary = planned_gate(
        &root,
        "cargo run --package xtask -- autogenesis host-gate --gate-id boundary-policy --artifact-dir out/reactor/development-cycle-v1/gate-plan/host-gates",
        "verified_xtask_worker",
        "typed_artifact",
    );
    for _ in 0..2 {
        let cycle = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            std::slice::from_ref(&boundary),
            |_| Outcome::Pass,
        );
        assert_eq!(cycle.launches, 1);
        let record = &cycle.measurements[0]["gate_pass_reuse"];
        assert_eq!(record["reuse_exclusion"], "GATE_REUSE_EXCLUDED_NOT_AUDITED");
        assert_eq!(
            record["known_external_input"],
            "GATE_REUSE_EXCLUDED_EXTERNAL_CAPTURE_INPUT"
        );
    }
    assert!(!ledger_root.join("entries").exists());
}

#[test]
fn no_gate_reuse_runs_every_gate() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let rerun = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::DisabledByArgument,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(rerun.launches, 2);
    assert_eq!(rerun.summary["mode"], "disabled_by_argument");
    assert_eq!(
        rerun.measurements[0]["gate_pass_reuse"]["reuse_miss_reason"],
        "GATE_REUSE_DISABLED_BY_ARGUMENT"
    );
    // Without an observable context (no broker semantic environment, no
    // toolchain) nothing is reused or recorded.
    let unbound = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Err("GATE_REUSE_SEMANTIC_ENV_UNBOUND".into()),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(unbound.launches, 2);
    assert_eq!(unbound.summary["context_available"], false);
}

fn audited_id(gates: &[Value]) -> String {
    gates[0]["gate_id"].as_str().unwrap().to_string()
}

fn revoked_files(ledger_root: &Path) -> Vec<PathBuf> {
    fs::read_dir(ledger_root.join("revoked"))
        .map(|entries| entries.map(|e| e.unwrap().path()).collect())
        .unwrap_or_default()
}

/// A pass (cycle A) -> the same key re-run with
/// `--no-gate-reuse` fails or times out (cycle B) -> a normal cycle (C) must
/// start the gate again, never reuse A's pass.
#[test]
fn a_failed_or_timed_out_rerun_revokes_the_old_pass() {
    for outcome in [Outcome::Fail, Outcome::Timeout] {
        let (directory, root, gates) = fixture();
        let ledger_root = directory.path().join("ledger");
        let audited = audited_id(&gates);
        let a = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            &gates,
            |_| Outcome::Pass,
        );
        let a_receipt = a.measurements[0]["execution_receipt"]["digest"].clone();
        let b = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::DisabledByArgument,
            Ok(context('a')),
            &gates,
            |_| outcome,
        );
        assert_eq!(b.launched, vec![audited.clone(), audited_id(&gates[1..])]);
        let c = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            &gates,
            |_| Outcome::Pass,
        );
        assert!(c.launched.contains(&audited), "{:#}", c.summary);
        assert_eq!(c.launches, 2);
        assert_eq!(
            c.measurements[0]["gate_pass_reuse"]["reuse_miss_reason"],
            "GATE_REUSE_NO_RECORD"
        );
        // B revoked exactly A's key before its run started.
        let revocation = &b.measurements[0]["gate_pass_reuse"]["prior_pass_revocation"];
        assert_eq!(revocation["scope"], "key");
        assert_eq!(revocation["revoked"].as_array().unwrap().len(), 1);
        // A's record is kept under revoked/ for diagnosis, with its blobs.
        let revoked = revoked_files(&ledger_root);
        assert_eq!(revoked.len(), 1);
        let kept: Value = serde_json::from_slice(&fs::read(&revoked[0]).unwrap()).unwrap();
        let a_digest = kept["original"]["receipt"]["digest"].as_str().unwrap();
        assert_eq!(json!(a_digest), a_receipt);
        assert!(
            ledger_root
                .join("blobs")
                .join(format!("{}.json", a_digest.trim_start_matches("sha256:")))
                .is_file()
        );
        // C's complete pass is the only one reused afterwards.
        let d = run_cycle(
            &root,
            &ledger_root,
            GateReuseMode::Enabled,
            Ok(context('a')),
            &gates,
            |_| Outcome::Pass,
        );
        assert_eq!(d.launches, 1);
        assert_eq!(
            d.measurements[0]["gate_pass_reuse"]["original_receipt_digest"],
            c.measurements[0]["execution_receipt"]["digest"]
        );
    }
}

/// The process dies after the re-run started (revoked, no new pass): the
/// next normal cycle starts the gate.
#[test]
fn an_interrupted_rerun_does_not_bring_the_old_pass_back() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let audited = audited_id(&gates);
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let b = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::DisabledByArgument,
        Ok(context('a')),
        &gates,
        |_| Outcome::Interrupted,
    );
    assert_eq!(b.launched, vec![audited.clone()]);
    let c = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(c.launched.contains(&audited));
    assert_eq!(c.launches, 2);
    assert_eq!(revoked_files(&ledger_root).len(), 1);
}

/// Every other path that re-runs the same key after a miss follows the same
/// rule: a record that does not check out (here an altered blob, put back
/// afterwards) and an unobservable context.
#[test]
fn every_miss_path_revokes_before_the_rerun() {
    // Lookup miss on a record that does not check out.
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let audited = audited_id(&gates);
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let blobs: Vec<(PathBuf, Vec<u8>)> = fs::read_dir(ledger_root.join("blobs"))
        .unwrap()
        .map(|e| {
            let path = e.unwrap().path();
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    for (path, bytes) in &blobs {
        let mut altered = bytes.clone();
        altered.extend_from_slice(b"\n");
        fs::write(path, altered).unwrap();
    }
    let b = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Fail,
    );
    assert!(b.launched.contains(&audited));
    for (path, bytes) in &blobs {
        fs::write(path, bytes).unwrap();
    }
    let c = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(c.launched.contains(&audited), "{:#}", c.summary);

    // An unobservable context: the key is unknown, so every entry of the
    // gate's command is revoked before it runs.
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let b = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Err("GATE_REUSE_SEMANTIC_ENV_UNBOUND".into()),
        &gates,
        |_| Outcome::Timeout,
    );
    assert!(b.launched.contains(&audited));
    let c = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(c.launched.contains(&audited));
    assert_eq!(
        b.measurements[0]["gate_pass_reuse"]["prior_pass_revocation"]["scope"],
        "gate_command"
    );
}

/// A revocation that cannot be written stops the plan before the gate
/// starts. The old entry stays, but no run contradicting it took place, so
/// a later normal cycle may still reuse it.
#[test]
fn a_failed_revocation_does_not_start_the_gate() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    // `revoked` cannot be created: a regular file is in its place.
    fs::write(ledger_root.join("revoked"), b"").unwrap();
    let b = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::DisabledByArgument,
        Ok(context('a')),
        &gates,
        |_| Outcome::Fail,
    );
    assert_eq!(b.launches, 0);
    assert!(
        b.error
            .as_deref()
            .is_some_and(|error| error.contains("GATE_REUSE_REVOCATION_FAILED")),
        "{:?}",
        b.error
    );
    assert_eq!(
        fs::read_dir(ledger_root.join("entries")).unwrap().count(),
        1
    );
    fs::remove_file(ledger_root.join("revoked")).unwrap();
    let c = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(c.launches, 1);
    assert_eq!(
        c.measurements[0]["gate_pass_reuse"]["disposition"],
        "reused"
    );
}

#[test]
fn cargo_test_gates_keep_a_test_name_record_beside_the_artifact() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let artifact = PathBuf::from(gates[0]["expected_artifact"]["path"].as_str().unwrap());
    let names = read_json(&test_names_path(&artifact).unwrap()).unwrap();
    assert_eq!(
        names["schema"],
        autogenesis_core::libtest::HOST_TEST_NAMES_SCHEMA
    );
    assert_eq!(names["gate_id"], gates[0]["gate_id"]);
    assert_eq!(
        names["records"][0],
        json!({"name": "a::one", "outcome": "ok", "section": 0})
    );
    assert_eq!(names["records"][1]["outcome"], "ignored");
    assert_eq!(names["verdict_authority"], false);
    // A reused gate restores the original record with its artifact.
    fs::remove_file(test_names_path(&artifact).unwrap()).unwrap();
    let second = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert_eq!(second.launches, 1);
    assert!(test_names_path(&artifact).unwrap().is_file());
}

/// A toolchain-like tree in a temporary directory: a HOME with a stable
/// toolchain and a Rustup proxy, two Python frameworks laid out as the CLT
/// and Xcode ones, and a node with its library. Nothing on the host changes.
struct HostTree {
    _directory: tempfile::TempDir,
    home: PathBuf,
    stable_cargo: PathBuf,
    pythons: Vec<PathBuf>,
    python_executables: Vec<PathBuf>,
    nodes: Vec<PathBuf>,
    libraries: Vec<PathBuf>,
    uid: u32,
}

fn host_tree() -> HostTree {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let home = root.join("home");
    let toolchain = home.join(".rustup/toolchains/stable-aarch64-apple-darwin");
    fs::create_dir_all(toolchain.join("bin")).unwrap();
    fs::set_permissions(&toolchain, fs::Permissions::from_mode(0o755)).unwrap();
    for (tool, content) in [("cargo", "cargo 1"), ("rustc", "rustc 1")] {
        let path = toolchain.join("bin").join(tool);
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::create_dir_all(home.join(".cargo/bin")).unwrap();
    fs::write(home.join(".cargo/bin/rustup"), "rustup").unwrap();
    symlink("rustup", home.join(".cargo/bin/cargo")).unwrap();
    let mut pythons = Vec::new();
    let mut python_executables = Vec::new();
    for name in ["clt", "xcode"] {
        let framework = root
            .join(name)
            .join("Library/Frameworks/Python3.framework/Versions/3.9");
        fs::create_dir_all(framework.join("bin")).unwrap();
        fs::create_dir_all(framework.join("Resources/Python.app/Contents/MacOS")).unwrap();
        fs::write(framework.join("bin/python3"), format!("{name} launcher")).unwrap();
        let executable = framework.join("Resources/Python.app/Contents/MacOS/Python");
        fs::write(&executable, format!("{name} python")).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(framework.join("Python"), format!("{name} library")).unwrap();
        fs::create_dir_all(root.join(name).join("usr/bin")).unwrap();
        let program = root.join(name).join("usr/bin/python3");
        symlink(
            "../../Library/Frameworks/Python3.framework/Versions/3.9/bin/python3",
            &program,
        )
        .unwrap();
        pythons.push(program);
        python_executables.push(executable);
    }
    fs::create_dir_all(root.join("node/lib")).unwrap();
    fs::write(root.join("node/node"), "node 22").unwrap();
    fs::write(root.join("node/lib/libnode.dylib"), "libnode 22").unwrap();
    let uid = fs::metadata(&toolchain).unwrap().uid();
    HostTree {
        stable_cargo: toolchain.join("bin/cargo"),
        home,
        pythons,
        python_executables,
        nodes: vec![root.join("node/missing-pinned"), root.join("node/node")],
        libraries: vec![root.join("node/lib/libnode.dylib")],
        uid,
        _directory: directory,
    }
}

impl HostTree {
    /// The observer under this tree's roots; the tree's owner stands in for
    /// root as the OS owner of the Python executables.
    fn observe(&self) -> std::result::Result<Value, String> {
        host_inputs::observe_host_files(
            &self.home,
            self.uid,
            &self.pythons,
            self.uid,
            &self.nodes,
            &self.libraries,
        )
    }
}

/// The reuse key of the audited gate when the host input set observed as
/// `observation` (None: not observable).
fn key_with_host_inputs(
    gate: &Value,
    observation: Option<&Value>,
) -> std::result::Result<String, &'static str> {
    let mut context = context('a');
    context.host_inputs.clear();
    if let Some(observation) = observation {
        context.host_inputs.insert(
            autogenesis_core::gate_pass_reuse::TASK_RUNTIME_HOST_INPUTS.to_string(),
            sha256_json(observation),
        );
    }
    autogenesis_core::gate_pass_reuse::reuse_key(gate, &context, 510_000)
        .map(|key| autogenesis_core::gate_pass_reuse::key_digest(&key))
}

/// The observer itself (not a fixture digest) sees a
/// missing stable Cargo, a changed execute bit and a change of the Python
/// that is actually selected, so the key changes; an inspection it cannot
/// make leaves the set unobserved and nothing is reusable.
#[test]
fn the_host_input_observer_follows_the_tools_the_tests_use() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_directory, _root, gates) = fixture();
    let tree = host_tree();
    let base = tree.observe().unwrap();
    assert_eq!(tree.observe().unwrap(), base, "observation is stable");
    let base_key = key_with_host_inputs(&gates[0], Some(&base)).unwrap();
    let stable = &base["rust"]["toolchains"]["stable-aarch64-apple-darwin"];
    assert_eq!(stable["accepted"], true, "{stable:#}");
    assert_eq!(stable["cargo"]["mode"], "700");
    assert_eq!(
        base["python_interpreters"]["selected"],
        json!(path_str(&tree.pythons[0]))
    );
    assert_eq!(
        base["node"]["selected"]["path"],
        json!(path_str(&tree.nodes[1]))
    );
    assert_eq!(base["rust"]["cargo_proxy"]["entry"]["kind"], "symlink");
    let changed = |label: &str| {
        let observed = tree.observe().unwrap();
        let key = key_with_host_inputs(&gates[0], Some(&observed)).unwrap();
        assert_ne!(key, base_key, "{label}");
        observed
    };

    // (a) The stable toolchain's Cargo is missing.
    let away = tree.stable_cargo.with_file_name("cargo.away");
    fs::rename(&tree.stable_cargo, &away).unwrap();
    let observed = changed("stable cargo missing");
    let stable = &observed["rust"]["toolchains"]["stable-aarch64-apple-darwin"];
    assert_eq!(stable["cargo"]["state"], "absent");
    assert_eq!(stable["accepted"], false);
    fs::rename(&away, &tree.stable_cargo).unwrap();
    assert_eq!(tree.observe().unwrap(), base);

    // (b) The owner execute bit of the stable Cargo is cleared.
    fs::set_permissions(&tree.stable_cargo, fs::Permissions::from_mode(0o600)).unwrap();
    let observed = changed("stable cargo not executable");
    assert_eq!(
        observed["rust"]["toolchains"]["stable-aarch64-apple-darwin"]["accepted"],
        false
    );
    fs::set_permissions(&tree.stable_cargo, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(tree.observe().unwrap(), base);
    // Its content changes (same name, size and mode).
    fs::write(&tree.stable_cargo, "cargo 2").unwrap();
    changed("stable cargo content");
    fs::write(&tree.stable_cargo, "cargo 1").unwrap();
    assert_eq!(tree.observe().unwrap(), base);

    // (c) The Python actually selected changes: the CLT executable becomes
    // group-writable, which the runtime refuses, so the Xcode one is chosen.
    fs::set_permissions(
        &tree.python_executables[0],
        fs::Permissions::from_mode(0o775),
    )
    .unwrap();
    let observed = changed("python selection");
    assert_eq!(
        observed["python_interpreters"]["selected"],
        json!(path_str(&tree.pythons[1]))
    );
    fs::set_permissions(
        &tree.python_executables[0],
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    assert_eq!(tree.observe().unwrap(), base);
    // The selected interpreter's executable is replaced in place.
    fs::write(&tree.python_executables[0], "clt python 2").unwrap();
    let observed = changed("python content");
    assert_eq!(
        observed["python_interpreters"]["selected"],
        json!(path_str(&tree.pythons[0]))
    );
    fs::write(&tree.python_executables[0], "clt python").unwrap();
    // The CLT launcher is removed: the Xcode one is selected.
    fs::remove_file(&tree.pythons[0]).unwrap();
    let observed = changed("python launcher missing");
    assert_eq!(
        observed["python_interpreters"]["selected"],
        json!(path_str(&tree.pythons[1]))
    );

    // The node the sidecar test picks changes when the pinned one appears.
    let before = tree.observe().unwrap();
    fs::write(&tree.nodes[0], "pinned node").unwrap();
    let observed = tree.observe().unwrap();
    assert_ne!(observed, before);
    assert_eq!(
        observed["node"]["selected"]["path"],
        json!(path_str(&tree.nodes[0]))
    );

    // An inspection that fails (an unreadable toolchain directory) is not an
    // observation: the set is unobserved and the key cannot be formed.
    let toolchains = tree.home.join(".rustup/toolchains");
    fs::set_permissions(&toolchains, fs::Permissions::from_mode(0o000)).unwrap();
    let unobservable = tree.observe();
    fs::set_permissions(&toolchains, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(unobservable.is_err(), "{unobservable:?}");
    assert_eq!(
        key_with_host_inputs(&gates[0], None),
        Err("GATE_REUSE_HOST_INPUTS_UNOBSERVED")
    );
}

/// Since #258 a task_runtime test runs a bare `git`: the observer resolves
/// it on PATH as `execvp` does, so a git placed earlier on PATH (or one that
/// loses its execute bit) changes the observation and the key.
#[test]
fn the_host_input_observer_follows_the_git_on_path() {
    use std::os::unix::fs::PermissionsExt as _;
    let (_directory, _root, gates) = fixture();
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let (first, second) = (root.join("first"), root.join("second"));
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&second).unwrap();
    let git = second.join("git");
    fs::write(&git, "git 2").unwrap();
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).unwrap();
    let path_env = std::env::join_paths([&first, &second]).unwrap();
    let observe = || host_inputs::observe_path_tools(Some(path_env.as_os_str())).unwrap();
    let base = observe();
    assert_eq!(base["git"]["path"], json!(path_str(&git)));
    let base_key = key_with_host_inputs(&gates[0], Some(&base)).unwrap();
    // A git earlier on PATH is the one a bare `git` starts.
    let earlier = first.join("git");
    fs::write(&earlier, "git 3").unwrap();
    fs::set_permissions(&earlier, fs::Permissions::from_mode(0o755)).unwrap();
    let observed = observe();
    assert_eq!(observed["git"]["path"], json!(path_str(&earlier)));
    assert_ne!(
        key_with_host_inputs(&gates[0], Some(&observed)).unwrap(),
        base_key
    );
    // An earlier git this process may not execute (no
    // execute bit; or 0610, owned by this account, executable only by the
    // group) is where exec and an "any execute bit" rule part ways: not
    // reusable, whatever the later git is.
    for mode in [0o644, 0o610] {
        fs::set_permissions(&earlier, fs::Permissions::from_mode(mode)).unwrap();
        let refused = host_inputs::observe_path_tools(Some(path_env.as_os_str()));
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("GATE_REUSE_PATH_CANDIDATE_NOT_EXECUTABLE")),
            "mode {mode:o}: {refused:?}"
        );
    }
    // A directory, a dangling link and a relative or empty PATH entry are
    // not resolved either.
    fs::remove_file(&earlier).unwrap();
    fs::create_dir_all(&earlier).unwrap();
    assert!(host_inputs::observe_path_tools(Some(path_env.as_os_str())).is_err());
    fs::remove_dir(&earlier).unwrap();
    std::os::unix::fs::symlink(root.join("missing-git"), &earlier).unwrap();
    assert!(host_inputs::observe_path_tools(Some(path_env.as_os_str())).is_err());
    fs::remove_file(&earlier).unwrap();
    assert_eq!(observe(), base);
    for bad in [
        std::ffi::OsString::from(format!("relative:{}", second.display())),
        std::ffi::OsString::from(format!(":{}", second.display())),
    ] {
        assert!(
            host_inputs::observe_path_tools(Some(&bad)).is_err(),
            "{bad:?}"
        );
    }
    assert!(host_inputs::observe_path_tools(None).is_err(), "PATH unset");
    // The chosen git changing changes the key.
    fs::write(&git, "git 4").unwrap();
    assert_ne!(
        key_with_host_inputs(&gates[0], Some(&observe())).unwrap(),
        base_key
    );
    // No git on PATH at all is an observation too.
    fs::remove_file(&git).unwrap();
    let none = observe();
    assert_eq!(none["git"], "none");
    assert_ne!(
        key_with_host_inputs(&gates[0], Some(&none)).unwrap(),
        base_key
    );
}

/// The rename of a revocation succeeded but its directory
/// sync did not (`entries/` mode 0300: rename works, the read-only open for
/// `fsync` fails). The next cycles must not start the gate while the sync
/// still cannot complete, although the entry is already invisible; once the
/// directories can be synced again, the gate runs and the old pass does not
/// come back.
#[test]
fn a_revocation_whose_sync_failed_blocks_the_next_cycles_until_it_syncs() {
    use std::os::unix::fs::PermissionsExt as _;
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let audited = audited_id(&gates);
    run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    let entries = ledger_root.join("entries");
    fs::set_permissions(&entries, fs::Permissions::from_mode(0o300)).unwrap();
    let b = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::DisabledByArgument,
        Ok(context('a')),
        &gates,
        |_| Outcome::Fail,
    );
    let c = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Fail,
    );
    fs::set_permissions(&entries, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(b.launches, 0, "{:?}", b.error);
    // The entry was renamed by B: C sees no entry, yet must not start.
    assert_eq!(c.launches, 0, "known key, entry already absent");
    assert!(
        c.error
            .as_deref()
            .is_some_and(|error| error.contains("GATE_REUSE_REVOCATION_FAILED")),
        "{:?}",
        c.error
    );
    let d = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Ok(context('a')),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(d.launched.contains(&audited), "{:#}", d.summary);
}

/// An observer whose host input digest the test changes while a cycle runs:
/// each call returns the current value of `state` (`None`: cannot observe)
/// and counts itself.
fn changing_observer(
    state: std::rc::Rc<std::cell::RefCell<Vec<Option<char>>>>,
) -> Box<dyn FnMut() -> std::result::Result<GateInputs, String>> {
    Box::new(move || {
        let mut queue = state.borrow_mut();
        // The front value is used; more than one entry advances per call.
        let current = if queue.len() > 1 {
            queue.remove(0)
        } else {
            queue[0]
        };
        let c = current.ok_or("observation failed")?;
        Ok(GateInputs {
            toolchain_identity_digest: digest('c'),
            host_inputs: std::collections::BTreeMap::from([(
                autogenesis_core::gate_pass_reuse::TASK_RUNTIME_HOST_INPUTS.to_string(),
                digest(c),
            )]),
            observation: json!({"host": c.to_string()}),
        })
    })
}

#[test]
fn an_unobserved_host_input_reports_the_lookup_reason_for_its_own_gate() {
    let (dir, root, gates) = fixture();
    let inputs = GateInputs {
        toolchain_identity_digest: digest('c'),
        host_inputs: BTreeMap::new(),
        observation: json!({"host_inputs": {
            (contract::TASK_RUNTIME_HOST_INPUTS): {"error": "GATE_REUSE_ENV_NOT_ALLOWED: BASE\nsecond line"},
            "another_set": {"error": "not the selected input set"}
        }}),
    };
    let ledger = PassLedger::with_observer(
        dir.path().join("ledger"),
        GateReuseMode::Enabled,
        "development-cycle-input-detail",
        Ok(context('a')),
        Box::new(move || Ok(inputs.clone())),
        json!({}),
    );
    let result = run_cycle_on(ledger, &root, &digest('a'), &gates, |_| Outcome::Pass);
    assert_eq!(result.launches, 2);
    let reason = &result.measurements[0]["gate_pass_reuse"];
    assert_eq!(
        reason["reuse_miss_reason"],
        "GATE_REUSE_HOST_INPUTS_UNOBSERVED"
    );
    assert_eq!(
        reason["reuse_miss_detail"],
        "GATE_REUSE_ENV_NOT_ALLOWED: BASE"
    );
    assert!(result.measurements[1]["gate_pass_reuse"]["reuse_miss_detail"].is_null());
}

fn observed_ledger(
    ledger_root: &Path,
    mode: GateReuseMode,
    state: &std::rc::Rc<std::cell::RefCell<Vec<Option<char>>>>,
) -> PassLedger {
    let mut base = context('a');
    base.toolchain_identity_digest = String::new();
    base.host_inputs.clear();
    PassLedger::with_observer(
        ledger_root.to_path_buf(),
        mode,
        &format!("development-cycle-{}", now_ms()),
        Ok(base),
        changing_observer(state.clone()),
        json!({}),
    )
}

/// The inputs are observed just before the lookup, not
/// when the ledger opens. A change after the open (while earlier gates ran)
/// is seen, so the old pass is not used.
#[test]
fn inputs_that_change_after_the_open_are_seen_at_the_lookup() {
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    let audited = audited_id(&gates);
    let state = std::rc::Rc::new(std::cell::RefCell::new(vec![Some('7')]));
    let first = run_cycle_on(
        observed_ledger(&ledger_root, GateReuseMode::Enabled, &state),
        &root,
        &digest('a'),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(first.launched.contains(&audited));
    // Same inputs: reused (the record holds).
    let same = run_cycle_on(
        observed_ledger(&ledger_root, GateReuseMode::Enabled, &state),
        &root,
        &digest('a'),
        &gates,
        |_| Outcome::Pass,
    );
    assert!(!same.launched.contains(&audited), "{:#}", same.summary);
    // Opened with '7', changed to '8' before the lookup.
    let ledger = observed_ledger(&ledger_root, GateReuseMode::Enabled, &state);
    *state.borrow_mut() = vec![Some('8')];
    let changed = run_cycle_on(ledger, &root, &digest('a'), &gates, |_| Outcome::Pass);
    assert!(changed.launched.contains(&audited), "{:#}", changed.summary);
    let observations = changed_summary_observations(&changed);
    assert!(
        observations
            .iter()
            .any(|o| o["point"] == "before_lookup" && o["observation"]["host"] == "8"),
        "{observations:#?}"
    );
}

fn changed_summary_observations(cycle: &Cycle) -> Vec<Value> {
    let path = cycle.summary["summary_artifact"]["path"].as_str().unwrap();
    read_json(Path::new(path)).unwrap()["observations"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// A fresh pass is recorded only if the inputs observed
/// again before the record equal those observed before the lookup. A change
/// during the run, or an observation that fails afterwards, records nothing.
#[test]
fn a_pass_whose_inputs_changed_during_the_run_is_not_recorded() {
    for (after, reason) in [
        (Some('8'), "GATE_REUSE_INPUTS_CHANGED_DURING_RUN"),
        (None, "GATE_REUSE_INPUTS_UNOBSERVED_AFTER_RUN"),
    ] {
        let (directory, root, gates) = fixture();
        let ledger_root = directory.path().join("ledger");
        let audited = audited_id(&gates);
        // Before the lookup '7', before the record `after`.
        let state = std::rc::Rc::new(std::cell::RefCell::new(vec![Some('7'), after]));
        let cycle = run_cycle_on(
            observed_ledger(&ledger_root, GateReuseMode::Enabled, &state),
            &root,
            &digest('a'),
            &gates,
            |_| Outcome::Pass,
        );
        assert!(cycle.launched.contains(&audited));
        let path = cycle.summary["summary_artifact"]["path"].as_str().unwrap();
        let summary = read_json(Path::new(path)).unwrap();
        let note = summary["gates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["gate_id"] == json!(audited))
            .cloned()
            .unwrap();
        assert_eq!(note["recorded"], false, "{note:#}");
        assert_eq!(note["record_reason"], reason);
        assert!(
            fs::read_dir(ledger_root.join("entries"))
                .map(|entries| entries.count() == 0)
                .unwrap_or(true)
        );
        // The next cycle with the original inputs runs the gate again.
        *state.borrow_mut() = vec![Some('7')];
        let next = run_cycle_on(
            observed_ledger(&ledger_root, GateReuseMode::Enabled, &state),
            &root,
            &digest('a'),
            &gates,
            |_| Outcome::Pass,
        );
        assert!(next.launched.contains(&audited), "{reason}");
    }
}

/// The gate child's environment is reusable
/// only as a closed known set. Every compiler, flags, SDK, developer
/// directory, linker or library-path variable is refused by name whatever
/// its value (the `--sysroot` of `RUSTFLAGS` included), and so is any name
/// the table does not know; a keyed value changes the observation.
#[test]
fn the_gate_environment_is_an_allowlist() {
    use std::ffi::OsString;
    let env = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (OsString::from(k), OsString::from(v)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let base = env(&[
        ("PATH", "/usr/bin"),
        ("HOME", "/Users/a"),
        ("CARGO_INCREMENTAL", "0"),
        ("KAGIROI_EVIDENCE_NONCE", "sha256:x"),
        ("CLAUDE_CODE_SESSION_ID", "s"),
    ]);
    let observed = host_inputs::gate_env_observation(&base).unwrap();
    assert_eq!(observed["HOME"], "/Users/a");
    assert!(
        observed.get("KAGIROI_EVIDENCE_NONCE").is_none(),
        "harmless names are left out"
    );
    let mut keyed = base.clone();
    keyed.insert(OsString::from("HOME"), OsString::from("/Users/b"));
    assert_ne!(host_inputs::gate_env_observation(&keyed).unwrap(), observed);
    let mut harmless = base.clone();
    harmless.insert(
        OsString::from("KAGIROI_EVIDENCE_NONCE"),
        OsString::from("sha256:y"),
    );
    assert_eq!(
        host_inputs::gate_env_observation(&harmless).unwrap(),
        observed
    );
    for (key, value) in [
        ("RUSTFLAGS", "--sysroot=/absolute/external/sysroot"),
        ("RUSTFLAGS", ""),
        ("CARGO_ENCODED_RUSTFLAGS", "-C\u{1f}linker=/tmp/l"),
        ("CARGO_BUILD_RUSTFLAGS", "-C linker=/tmp/l"),
        (
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS",
            "-C linker=/tmp/l",
        ),
        ("RUSTDOCFLAGS", "-C linker=/tmp/l"),
        ("SDKROOT", "/absolute/external/Alternate.sdk"),
        (
            "DEVELOPER_DIR",
            "/Applications/Other-Xcode.app/Contents/Developer",
        ),
        ("MACOSX_DEPLOYMENT_TARGET", "11.0"),
        ("CC", "/tmp/cc"),
        ("CFLAGS", "-isysroot /tmp"),
        ("C_INCLUDE_PATH", "/tmp/include"),
        ("DYLD_LIBRARY_PATH", "/tmp/lib"),
        ("LD_LIBRARY_PATH", "/tmp/lib"),
        ("PKG_CONFIG_PATH", "/tmp"),
        ("RUSTC", "/tmp/a/rustc"),
        ("RUSTC_WRAPPER", "sccache"),
        ("CARGO_BUILD_RUSTC", "/tmp/a/rustc"),
        ("CARGO_BUILD_TARGET", "x86_64-apple-darwin"),
        ("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", "/tmp/l"),
        ("CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER", "/tmp/r"),
        ("RUSTUP_TOOLCHAIN", "stable"),
        // Not a known name at all: the table is an allowlist.
        ("KAGIROI_GATE_REUSE_UNKNOWN_TEST_VARIABLE", "1"),
    ] {
        let mut with = base.clone();
        with.insert(OsString::from(key), OsString::from(value));
        let refused = host_inputs::gate_env_observation(&with);
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("GATE_REUSE_ENV_NOT_ALLOWED") && e.contains(key)),
            "{key}={value}: {refused:?}"
        );
    }
}

/// Every Cargo configuration file Cargo reads is
/// parsed and only the keys of the table are allowed. This checkout's own
/// `.cargo/config.toml` is allowed; flags that pick a sysroot or linker
/// (`build.rustflags`, `target.<host>.rustflags`, `target.<cfg>.rustflags`),
/// compiler and target keys, `[env]`, `include`, an unknown key and an
/// unparsable file are refused. Allowed content changes the observation.
#[test]
fn cargo_configuration_is_an_allowlist() {
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let cargo_home = root.join("home/.cargo");
    let checkout = root.join("lanes/checkout");
    fs::create_dir_all(&cargo_home).unwrap();
    fs::create_dir_all(checkout.join(".cargo")).unwrap();
    // This checkout's own config, byte for byte.
    let repo_config = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../.cargo/config.toml"
    ))
    .unwrap();
    fs::write(checkout.join(".cargo/config.toml"), &repo_config).unwrap();
    let observe = || host_inputs::observe_cargo_config(&cargo_home, &checkout);
    let base = observe().unwrap();
    assert_eq!(observe().unwrap(), base);
    fs::write(
        checkout.join(".cargo/config.toml"),
        repo_config.replace("xtask --", "xtask -- -q"),
    )
    .unwrap();
    assert_ne!(observe().unwrap(), base, "allowed content is bound");
    fs::write(checkout.join(".cargo/config.toml"), &repo_config).unwrap();
    fs::create_dir_all(root.join("lanes/.cargo")).unwrap();
    fs::write(
        root.join("lanes/.cargo/config"),
        "[alias]\nb2 = \"build\"\n",
    )
    .unwrap();
    assert_ne!(
        observe().unwrap(),
        base,
        "an allowed ancestor config is bound"
    );
    fs::remove_file(root.join("lanes/.cargo/config")).unwrap();
    assert_eq!(observe().unwrap(), base);
    for (place, text) in [
        (
            cargo_home.join("config.toml"),
            "[build]\nrustflags = [\"-C\", \"linker=/tmp/l\"]\n",
        ),
        (
            cargo_home.join("config.toml"),
            "[build]\nrustflags = [\"--sysroot=/tmp/s\"]\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[target.aarch64-apple-darwin]\nrustflags = [\"-C\", \"linker=/tmp/l\"]\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[target.'cfg(target_os = \"macos\")']\nrustflags = [\"-C\", \"linker=/tmp/l\"]\n",
        ),
        (
            cargo_home.join("config"),
            "[build]\nrustc = \"/tmp/rustc\"\n",
        ),
        (
            cargo_home.join("config"),
            "[build]\nrustc-wrapper = \"sccache\"\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[build]\ntarget = \"x86_64-apple-darwin\"\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[env]\nSDKROOT = \"/tmp/sdk\"\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "include = \"other.toml\"\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[profile.test]\nopt-level = 3\n",
        ),
        (
            root.join("lanes/.cargo/config.toml"),
            "[target.x86_64-unknown-none]\nlinker = \"/tmp/l\"\n",
        ),
        // Unknown to the table, harmless as it may look: refused.
        (root.join("lanes/.cargo/config.toml"), "[net]\nretry = 3\n"),
        (root.join("lanes/.cargo/config.toml"), "[build\n"),
    ] {
        fs::write(&place, text).unwrap();
        let refused = observe();
        fs::remove_file(&place).unwrap();
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("GATE_REUSE_CARGO_CONFIG_NOT_ALLOWED")),
            "{text}: {refused:?}"
        );
    }
    assert_eq!(observe().unwrap(), base);
}

/// The SDK, developer directory and linker toolchain the
/// gate resolves from its environment must be the ones whose libraries are
/// listed; a different SDK (an `SDKROOT` override would give one) is not
/// reusable even when everything else is equal.
#[test]
fn the_gate_sdk_and_toolchain_must_be_the_listed_ones() {
    let gate = json!({
        "apple_developer_dir": "/Applications/Xcode.app/Contents/Developer",
        "apple_sdk": {"canonical_path": "/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX27.2.sdk"},
        "linker": {"resolved_path": "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/clang"},
    });
    let apple = json!({
        "developer_dir": {"path": "/Applications/Xcode.app/Contents/Developer"},
        "sdk_listing": {"root": "/Applications/Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX27.2.sdk"},
        "linker": {"path": "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/clang"},
    });
    host_inputs::check_toolchain_paths(&gate, &apple).unwrap();
    for (pointer, value) in [
        (
            "/apple_sdk/canonical_path",
            "/absolute/external/Alternate.sdk",
        ),
        (
            "/apple_developer_dir",
            "/Applications/Other-Xcode.app/Contents/Developer",
        ),
        ("/linker/resolved_path", "/opt/other/bin/clang"),
    ] {
        let mut other = gate.clone();
        *other.pointer_mut(pointer).unwrap() = json!(value);
        assert!(
            host_inputs::check_toolchain_paths(&other, &apple)
                .is_err_and(|e| e.contains("GATE_REUSE_TOOLCHAIN_PATHS_DIFFER")),
            "{pointer}"
        );
    }
    let mut missing = gate.clone();
    missing["apple_sdk"] = json!({});
    assert!(host_inputs::check_toolchain_paths(&missing, &apple).is_err());
}

/// The libraries the gate compiles with are observed. A
/// sysroot (the stable one the tests compile fixtures with) is bound by the
/// prebuilt contract's rule, by content: a missing or changed `libstd` rlib
/// changes the digest, and a sysroot without its library directory cannot be
/// observed (no reuse).
#[test]
fn a_changed_or_missing_sysroot_library_changes_the_observation() {
    let directory = tempfile::tempdir().unwrap();
    let sysroot = fs::canonicalize(directory.path())
        .unwrap()
        .join("toolchain");
    let host_lib = sysroot.join("lib/rustlib/aarch64-apple-darwin/lib");
    fs::create_dir_all(&host_lib).unwrap();
    fs::write(sysroot.join("lib/librustc_driver-1.dylib"), "driver").unwrap();
    let std = host_lib.join("libstd-1.rlib");
    fs::write(&std, "std 1").unwrap();
    fs::write(host_lib.join("libcore-1.rlib"), "core 1").unwrap();
    let digest = || {
        kagiroi_broker::prebuilt::inputs::sysroot_digest(&sysroot, "aarch64-apple-darwin").unwrap()
    };
    let base = digest();
    assert_eq!(base.1, 3);
    fs::write(&std, "std 2").unwrap();
    assert_ne!(digest(), base, "changed content, same size");
    fs::write(&std, "std 1").unwrap();
    assert_eq!(digest(), base);
    fs::remove_file(&std).unwrap();
    assert_ne!(digest(), base, "missing rlib");
    fs::write(&std, "std 1").unwrap();
    fs::remove_dir_all(&host_lib).unwrap();
    assert!(
        kagiroi_broker::prebuilt::inputs::sysroot_digest(&sysroot, "aarch64-apple-darwin").is_err()
    );
}

/// The SDK and the Xcode toolchain libraries are bound
/// by a listing of every entry's kind, owner, mode and metadata identity.
/// A file added, removed, rewritten or re-permissioned changes the digest;
/// an unreadable directory cannot be observed.
#[test]
fn the_sdk_listing_follows_added_removed_and_rewritten_files() {
    use std::os::unix::fs::PermissionsExt as _;
    let directory = tempfile::tempdir().unwrap();
    let sdk = fs::canonicalize(directory.path())
        .unwrap()
        .join("MacOSX.sdk");
    fs::create_dir_all(sdk.join("usr/lib")).unwrap();
    fs::create_dir_all(sdk.join("usr/include")).unwrap();
    let tbd = sdk.join("usr/lib/libSystem.tbd");
    fs::write(&tbd, "system 1").unwrap();
    fs::write(sdk.join("usr/include/stdio.h"), "int printf();").unwrap();
    std::os::unix::fs::symlink("libSystem.tbd", sdk.join("usr/lib/libc.tbd")).unwrap();
    let listing =
        || host_inputs::listing_digest(&sdk, host_inputs::ListingLinks::WithinRoot).unwrap();
    let base = listing();
    assert_eq!(base["entries"], 6);
    assert_eq!(listing(), base);
    crate::util::test_files::next_file_time();
    fs::write(&tbd, "system 2").unwrap();
    let rewritten = listing();
    assert_ne!(rewritten, base, "rewritten");
    fs::remove_file(&tbd).unwrap();
    assert_ne!(listing(), rewritten, "removed");
    fs::write(sdk.join("usr/lib/libextra.tbd"), "x").unwrap();
    let added = listing();
    crate::util::test_files::next_file_time();
    fs::set_permissions(
        sdk.join("usr/lib/libextra.tbd"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert_ne!(listing(), added, "re-permissioned");
    fs::set_permissions(sdk.join("usr/include"), fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = host_inputs::listing_digest(&sdk, host_inputs::ListingLinks::WithinRoot);
    fs::set_permissions(sdk.join("usr/include"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(unreadable.is_err(), "{unreadable:?}");
}

/// Files the ledger and the observer read are checked on the opened
/// descriptor: a symbolic link is not followed, a FIFO is refused without
/// waiting for a writer, and the read stops past the bound.
#[test]
fn bounded_reads_refuse_links_fifos_and_oversized_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let file = root.join("entry.json");
    fs::write(&file, b"{}").unwrap();
    assert_eq!(read_regular_at_most(&file, 2).unwrap(), b"{}");
    assert!(read_regular_at_most(&file, 1).is_err(), "over the bound");
    let link = root.join("link.json");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    assert!(
        read_regular_at_most(&link, 1024).is_err(),
        "symlink followed"
    );
    let fifo = root.join("fifo.json");
    let status = std::process::Command::new("/usr/bin/mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(status.success());
    let started = Instant::now();
    assert!(read_regular_at_most(&fifo, 1024).is_err(), "fifo read");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "waited on a FIFO"
    );
}

/// The unknown-key side on its own: with no observable
/// context the gate's entries are scanned (none here) and the barrier still
/// runs; an unsyncable `revoked/` stops the gate.
#[test]
fn an_unsyncable_ledger_directory_stops_an_unknown_key_with_no_candidate() {
    use std::os::unix::fs::PermissionsExt as _;
    let (directory, root, gates) = fixture();
    let ledger_root = directory.path().join("ledger");
    fs::create_dir_all(ledger_root.join("entries")).unwrap();
    let revoked = ledger_root.join("revoked");
    fs::create_dir_all(&revoked).unwrap();
    fs::set_permissions(&revoked, fs::Permissions::from_mode(0o300)).unwrap();
    let unknown = run_cycle(
        &root,
        &ledger_root,
        GateReuseMode::Enabled,
        Err("GATE_REUSE_SEMANTIC_ENV_UNBOUND".into()),
        &gates,
        |_| Outcome::Pass,
    );
    fs::set_permissions(&revoked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(unknown.launches, 0, "key unknown, no candidate");
    assert!(
        unknown
            .error
            .as_deref()
            .is_some_and(|error| error.contains("GATE_REUSE_REVOCATION_FAILED")),
        "{:?}",
        unknown.error
    );
}

/// The barrier opens each ledger directory with
/// `O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK`. A FIFO with no writer, a regular
/// file or a symbolic link where `revoked/` should be is refused within the
/// bound (no wait), with the gate not started, for a known key with no
/// entry and for an unknown key with no candidate.
#[test]
fn a_revoked_fifo_file_or_link_stops_the_gate_without_waiting() {
    for kind in ["fifo", "file", "symlink"] {
        for known_key in [true, false] {
            let (directory, root, gates) = fixture();
            let ledger_root = directory.path().join("ledger");
            fs::create_dir_all(ledger_root.join("entries")).unwrap();
            let revoked = ledger_root.join("revoked");
            match kind {
                "fifo" => assert!(
                    std::process::Command::new("/usr/bin/mkfifo")
                        .arg(&revoked)
                        .status()
                        .unwrap()
                        .success()
                ),
                "file" => fs::write(&revoked, b"").unwrap(),
                _ => {
                    let elsewhere = directory.path().join("elsewhere");
                    fs::create_dir_all(&elsewhere).unwrap();
                    std::os::unix::fs::symlink(&elsewhere, &revoked).unwrap();
                }
            }
            let context = if known_key {
                Ok(context('a'))
            } else {
                Err("GATE_REUSE_SEMANTIC_ENV_UNBOUND".to_string())
            };
            let (sender, receiver) = std::sync::mpsc::channel();
            let (thread_root, thread_ledger) = (root.clone(), ledger_root.clone());
            std::thread::spawn(move || {
                let cycle = run_cycle(
                    &thread_root,
                    &thread_ledger,
                    GateReuseMode::Enabled,
                    context,
                    &gates,
                    |_| Outcome::Pass,
                );
                let _ = sender.send((cycle.launches, cycle.error));
            });
            let (launches, error) = receiver
                .recv_timeout(Duration::from_secs(20))
                .unwrap_or_else(|_| panic!("{kind} known_key={known_key}: the barrier waited"));
            assert_eq!(launches, 0, "{kind} known_key={known_key}");
            assert!(
                error
                    .as_deref()
                    .is_some_and(|error| error.contains("GATE_REUSE_REVOCATION_FAILED")),
                "{kind} known_key={known_key}: {error:?}"
            );
            if kind != "fifo" {
                drop(directory);
            } else {
                // Leave the FIFO's directory to the OS cleanup if a reader is
                // still blocked on it (only possible before the fix).
                std::mem::forget(directory);
            }
        }
    }
}

/// The directory helper itself: a FIFO is refused without waiting, a
/// symbolic link to a directory and a regular file are refused, a missing
/// path is "absent" and a real directory is listed in full from its
/// descriptor.
#[test]
fn ledger_directories_are_opened_without_following_or_waiting() {
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let real = root.join("real");
    fs::create_dir_all(&real).unwrap();
    for name in ["b", "a", "c"] {
        fs::write(real.join(name), name).unwrap();
    }
    let dir = open_directory(&real).unwrap().unwrap();
    let mut names = directory_names(&dir, &real, 16).unwrap();
    names.sort();
    assert_eq!(names, ["a", "b", "c"]);
    assert!(directory_names(&dir, &real, 2).is_err(), "over the bound");
    assert!(open_directory(&root.join("missing")).unwrap().is_none());
    let link = root.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(open_directory(&link).is_err());
    assert!(open_directory(&real.join("a")).is_err());
    let fifo = root.join("fifo");
    assert!(
        std::process::Command::new("/usr/bin/mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success()
    );
    let started = Instant::now();
    assert!(open_directory(&fifo).is_err());
    assert!(started.elapsed() < Duration::from_secs(5));
}

/// A listing records a link's text, not its target,
/// so a link in a search path (LIBRARY_PATH, CPATH) would leave the target
/// unobserved (clang passes LIBRARY_PATH to the linker as -L). Any link
/// there is refused at the observation, before anything links: here an
/// outward link to a `libSystem.tbd`, unchanged while only its target
/// changes, is refused both times; a link as the directory itself, a
/// relative entry are refused; an absent directory and a plain one are
/// observed.
#[test]
fn search_path_links_are_refused_at_the_observation() {
    use std::ffi::OsString;
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let outside = root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("libSystem.tbd"), "system 1").unwrap();
    let lib = root.join("lib");
    fs::create_dir_all(&lib).unwrap();
    fs::write(lib.join("libfoo.a"), "foo").unwrap();
    let env = |name: &str, value: &Path| {
        std::collections::BTreeMap::from([(OsString::from(name), OsString::from(value))])
    };
    let plain = host_inputs::observe_c_search_paths(&env("LIBRARY_PATH", &lib)).unwrap();
    fs::write(lib.join("libbar.a"), "bar").unwrap();
    assert_ne!(
        host_inputs::observe_c_search_paths(&env("LIBRARY_PATH", &lib)).unwrap(),
        plain,
        "a plain directory is listed"
    );
    std::os::unix::fs::symlink(outside.join("libSystem.tbd"), lib.join("libSystem.tbd")).unwrap();
    for target in ["system 1", "system 2"] {
        fs::write(outside.join("libSystem.tbd"), target).unwrap();
        let refused = host_inputs::observe_c_search_paths(&env("LIBRARY_PATH", &lib));
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("GATE_REUSE_SEARCH_PATH_LINK")),
            "{target}: {refused:?}"
        );
    }
    let linked_dir = root.join("linked-lib");
    std::os::unix::fs::symlink(&outside, &linked_dir).unwrap();
    assert!(host_inputs::observe_c_search_paths(&env("CPATH", &linked_dir)).is_err());
    assert!(host_inputs::observe_c_search_paths(&env("CPATH", Path::new("relative"))).is_err());
    let absent = host_inputs::observe_c_search_paths(&env("CPATH", &root.join("absent"))).unwrap();
    assert_eq!(absent["CPATH"][0]["state"], "absent");
}

/// In a bundle listing (the SDK, the Xcode toolchain
/// libraries) a link whose target stays inside the root is listed (its
/// target is listed too); one that leaves the root, relative or absolute,
/// is refused.
#[test]
fn bundle_links_must_stay_inside_the_root() {
    let directory = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(directory.path()).unwrap();
    let sdk = base.join("MacOSX.sdk");
    fs::create_dir_all(sdk.join("usr/lib")).unwrap();
    fs::write(sdk.join("usr/lib/libSystem.tbd"), "system").unwrap();
    fs::create_dir_all(base.join("outside")).unwrap();
    fs::write(base.join("outside/libx.tbd"), "x").unwrap();
    std::os::unix::fs::symlink("libSystem.tbd", sdk.join("usr/lib/libc.tbd")).unwrap();
    std::os::unix::fs::symlink(
        sdk.join("usr/lib/libSystem.tbd"),
        sdk.join("usr/lib/libabs.tbd"),
    )
    .unwrap();
    host_inputs::listing_digest(&sdk, host_inputs::ListingLinks::WithinRoot).unwrap();
    assert!(
        host_inputs::listing_digest(&sdk, host_inputs::ListingLinks::Refuse).is_err(),
        "a search path takes no link at all"
    );
    for (name, text) in [
        ("rel.tbd", PathBuf::from("../../../outside/libx.tbd")),
        ("abs.tbd", base.join("outside/libx.tbd")),
    ] {
        let link = sdk.join("usr/lib").join(name);
        std::os::unix::fs::symlink(&text, &link).unwrap();
        let refused = host_inputs::listing_digest(&sdk, host_inputs::ListingLinks::WithinRoot);
        fs::remove_file(&link).unwrap();
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.contains("GATE_REUSE_LINK_LEAVES_ROOT")),
            "{name}: {refused:?}"
        );
    }
}

/// DYLD_FALLBACK_LIBRARY_PATH entries must be places
/// the observation covers (this checkout, the observed sysroot, `/usr/lib`)
/// or absent; another present directory, a relative entry or one that
/// leaves the checkout through `..` is not reusable.
#[test]
fn dyld_fallback_entries_must_be_observed_places() {
    let directory = tempfile::tempdir().unwrap();
    let base = fs::canonicalize(directory.path()).unwrap();
    let checkout = base.join("checkout");
    let sysroot = base.join("toolchain");
    let other = base.join("other");
    for dir in [&checkout, &sysroot, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    let value = |entries: &[PathBuf]| std::env::join_paths(entries).unwrap();
    let ok = value(&[
        checkout.join("out/cargo/debug/deps"),
        sysroot.join("lib"),
        PathBuf::from("/usr/lib"),
        base.join("absent/lib"),
    ]);
    host_inputs::check_dyld_fallback(Some(&ok), &checkout, &sysroot).unwrap();
    for bad in [
        value(&[other.clone()]),
        value(&[checkout.join("../other")]),
        std::ffi::OsString::from("relative/lib"),
    ] {
        assert!(
            host_inputs::check_dyld_fallback(Some(&bad), &checkout, &sysroot).is_err(),
            "{bad:?}"
        );
    }
}

/// Cargo runs
/// `cargo` and `rustc` from PATH; each must be the account Rustup proxy the
/// broker pins. A `rustc` earlier on PATH is not reusable.
#[test]
fn cargo_and_rustc_on_path_must_be_the_rustup_proxies() {
    use std::os::unix::fs::PermissionsExt as _;
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let home = root.join("home");
    let proxies = home.join(".cargo/bin");
    let other = root.join("other/bin");
    fs::create_dir_all(&proxies).unwrap();
    fs::create_dir_all(&other).unwrap();
    for name in ["cargo", "rustc"] {
        fs::write(proxies.join(name), name).unwrap();
        fs::set_permissions(proxies.join(name), fs::Permissions::from_mode(0o755)).unwrap();
    }
    let path = std::env::join_paths([&other, &proxies]).unwrap();
    host_inputs::check_proxy_on_path("rustc", Some(&path), &home).unwrap();
    host_inputs::check_proxy_on_path("cargo", Some(&path), &home).unwrap();
    fs::write(other.join("rustc"), "another rustc").unwrap();
    fs::set_permissions(other.join("rustc"), fs::Permissions::from_mode(0o755)).unwrap();
    let refused = host_inputs::check_proxy_on_path("rustc", Some(&path), &home);
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("GATE_REUSE_PROXY_PATH_DIFFERS")),
        "{refused:?}"
    );
}

/// The PATH the tests inherit: the Rustup proxy inserts
/// `<cargo home>/bin` in front of its child's PATH unless the entry is
/// already there. A git in that directory would then be the one a bare `git`
/// starts while the observer, on the PATH without it, resolved another. So
/// the entry must already be on the observed PATH, byte for byte.
#[test]
fn the_rustup_proxy_must_not_change_the_observed_path() {
    use std::os::unix::fs::PermissionsExt as _;
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let cargo_home = root.join("home/.cargo");
    let proxies = cargo_home.join("bin");
    let system = root.join("usr/bin");
    fs::create_dir_all(&proxies).unwrap();
    fs::create_dir_all(&system).unwrap();
    for (dir, body) in [(&system, "system git"), (&proxies, "proxy-dir git")] {
        fs::write(dir.join("git"), body).unwrap();
        fs::set_permissions(dir.join("git"), fs::Permissions::from_mode(0o755)).unwrap();
    }
    // Without the entry the proxy would put the proxy-dir git first, while
    // the observer resolves the system one.
    let without = std::env::join_paths([&system]).unwrap();
    assert_eq!(
        host_inputs::path_program("git", Some(&without)).unwrap(),
        Some(system.join("git"))
    );
    let refused = host_inputs::check_rustup_path_unchanged(Some(&without), &cargo_home);
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("GATE_REUSE_PATH_CHANGED_BY_RUSTUP")),
        "{refused:?}"
    );
    // A spelling that only a looser comparison would match is refused too.
    let spelled = std::ffi::OsString::from(format!("{}:{}/", system.display(), proxies.display()));
    assert!(host_inputs::check_rustup_path_unchanged(Some(&spelled), &cargo_home).is_err());
    assert!(host_inputs::check_rustup_path_unchanged(None, &cargo_home).is_err());
    // With the entry on PATH (anywhere) the proxy passes PATH unchanged: the
    // observed resolution is the executed one.
    for path in [
        std::env::join_paths([&system, &proxies]).unwrap(),
        std::env::join_paths([&proxies, &system]).unwrap(),
    ] {
        host_inputs::check_rustup_path_unchanged(Some(&path), &cargo_home).unwrap();
    }
}

/// The node the sidecar test runs loads more than the
/// pinned libnode. `otool -L` and `otool -l` lines are read; sealed system
/// libraries are left to the macOS build; absolute, `@loader_path`,
/// `@executable_path` and `@rpath` names resolve as dyld resolves them, the
/// last only when exactly one candidate exists; anything else is refused.
#[test]
fn node_library_names_are_resolved_or_refused() {
    let output = "/x/bin/node:\n\t@rpath/libnode.127.dylib (compatibility version 0.0.0, current version 0.0.0)\n\t/usr/lib/libz.1.dylib (compatibility version 1.0.0)\n\t/opt/homebrew/opt/libuv/lib/libuv.1.dylib (compatibility version 2.0.0)\n\t/System/Library/Frameworks/Security.framework/Versions/A/Security (compatibility version 1.0.0)\n";
    let names = host_inputs::otool_dependencies(output);
    assert_eq!(names.len(), 4);
    let load_commands = "Load command 12\n          cmd LC_RPATH\n      cmdsize 32\n         path @loader_path/../lib (offset 12)\nLoad command 13\n          cmd LC_LOAD_DYLIB\n";
    assert_eq!(
        host_inputs::otool_rpaths(load_commands),
        ["@loader_path/../lib"]
    );
    let directory = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(directory.path()).unwrap();
    let (bin, lib, other) = (root.join("bin"), root.join("lib"), root.join("other"));
    for dir in [&bin, &lib, &other] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::write(lib.join("libnode.127.dylib"), "node").unwrap();
    let rpath = host_inputs::expand_rpath("@loader_path/../lib", &bin, &bin).unwrap();
    assert_eq!(rpath, lib);
    let classify =
        |name: &str, rpaths: &[PathBuf]| host_inputs::classify_dylib(name, &bin, &bin, rpaths);
    assert_eq!(classify(&names[1], &[]).unwrap(), None);
    assert_eq!(classify(&names[3], &[]).unwrap(), None);
    assert_eq!(
        classify(&names[2], &[]).unwrap(),
        Some(PathBuf::from("/opt/homebrew/opt/libuv/lib/libuv.1.dylib"))
    );
    assert_eq!(
        classify(&names[0], &[rpath.clone()]).unwrap(),
        Some(lib.join("libnode.127.dylib"))
    );
    assert_eq!(
        classify("@loader_path/../lib/libnode.127.dylib", &[]).unwrap(),
        Some(lib.join("libnode.127.dylib"))
    );
    // No candidate, two distinct candidates and unknown forms are refused.
    assert!(classify(&names[0], &[]).is_err_and(|e| e.contains("GATE_REUSE_DYLIB_UNRESOLVED")));
    fs::write(other.join("libnode.127.dylib"), "another node").unwrap();
    assert!(
        classify(&names[0], &[rpath.clone(), other.clone()])
            .is_err_and(|e| e.contains("GATE_REUSE_DYLIB_AMBIGUOUS"))
    );
    for name in ["@loader_rel/x.dylib", "relative.dylib"] {
        assert!(
            classify(name, &[rpath.clone()])
                .is_err_and(|e| e.contains("GATE_REUSE_DYLIB_UNRESOLVED")),
            "{name}"
        );
    }
    assert!(host_inputs::expand_rpath("relative/lib", &bin, &bin).is_err());
}

use super::*;
use crate::gate_plan::{
    ChildArtifactObservation, ChildExecutionInput, child_execution_verdict_value,
    gate_id_for_command,
};

fn digest(c: char) -> String {
    format!("sha256:{}", c.to_string().repeat(64))
}

fn context() -> ReuseContext {
    ReuseContext {
        source_generation: digest('a'),
        semantic_env_digest: digest('b'),
        toolchain_identity_digest: digest('c'),
        workspace_root: "/lanes/one".into(),
        execution_policy: "collect_independent_failures".into(),
        host_inputs: BTreeMap::from([(TASK_RUNTIME_HOST_INPUTS.to_string(), digest('7'))]),
    }
}

const RUNTIME: &str = "cargo test --package kagiroi_task_runtime --lib --tests";

fn runtime_gate() -> Value {
    gate(RUNTIME, "cargo", "typed_artifact")
}

/// The key shape for a process-exit gate, to exercise the record checks of
/// that completion contract (no such gate is on the allowlist today).
fn exit_key(context: &ReuseContext) -> Value {
    let gate = check_gate();
    json!({
        "schema": KEY_SCHEMA, "source_generation": context.source_generation,
        "gate_id": gate["gate_id"], "command": gate["command"],
        "completion_contract": "process_exit", "expected_artifact": null,
        "execution_contract": gate["execution_contract"],
        "candidate_execution": HOST_NATIVE_EXECUTION, "execution_class": EXECUTION_CLASS,
        "toolchain_identity_digest": context.toolchain_identity_digest,
        "semantic_env_digest": context.semantic_env_digest,
        "policy": {"deadline_ms": 600_000, "execution_policy": context.execution_policy},
        "workspace_root": context.workspace_root,
    })
}

/// A planned gate as the plan report writes it (the fields reuse reads).
fn gate(command: &str, executor_kind: &str, completion: &str) -> Value {
    let id = gate_id_for_command(command);
    let argv: Vec<&str> = if executor_kind == "cargo" {
        command.split_whitespace().collect()
    } else {
        vec!["host-gate", "x"]
    };
    let expected_artifact = if completion == "typed_artifact" {
        json!({"path": format!("out/reactor/development-cycle-v1/gate-plan/host-tests/{id}.json"),
               "schema": "kagiroi.autogenesis.host_test_gate.v1", "verdict_pointer": "/evidence_verdict"})
    } else {
        Value::Null
    };
    json!({
        "gate_id": id,
        "command": command,
        "completion_contract": completion,
        "expected_artifact": expected_artifact,
        "impacted_semantic_feedback_eligible": true,
        "execution_contract": {
            "gate_id": id, "semantic_version": 1, "executor_kind": executor_kind,
            "input_contract": "runtime_inputs_unclosed.v1", "result_reuse_eligible": false,
            "execution_class": EXECUTION_CLASS, "completion_contract": completion,
            "artifact_schema": null, "scope": "development_verification",
            "lane": "local_interactive", "strictness": "non_strict", "obligation_argv": argv,
        },
    })
}

fn host_gate(id: &str, executor_kind: &str) -> Value {
    gate(
        &format!(
            "cargo run --package xtask -- autogenesis host-gate --gate-id {id} --artifact-dir out/reactor/development-cycle-v1/gate-plan/host-gates"
        ),
        executor_kind,
        "typed_artifact",
    )
}

fn check_gate() -> Value {
    gate("cargo check --workspace", "cargo", "process_exit")
}

/// A real `ChildExecutionVerdictV1` for a process-exit gate.
fn receipt(gate: &Value, generation: &str, success: bool, deadline_exceeded: bool) -> Value {
    observed_receipt(
        gate,
        generation,
        success,
        deadline_exceeded,
        ChildArtifactObservation::Missing,
    )
}

fn observed_receipt(
    gate: &Value,
    generation: &str,
    success: bool,
    deadline_exceeded: bool,
    artifact: ChildArtifactObservation,
) -> Value {
    child_execution_verdict_value(
        ChildExecutionInput {
            gate,
            plan_input_digest: &digest('d'),
            producer_run_id: "gate-plan-execution-cargo-check-1-2",
            execution_nonce: &digest('e'),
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
            stdout: b"",
            stderr: b"",
            launch_error: None,
            candidate_execution: None,
            isolated_tree_kept: true,
        },
        |_| artifact,
    )
}

fn measurement(pass: bool) -> Value {
    json!({
        "acceptance_eligible": pass, "status_success": pass, "process_executed": true,
        "process_status_success": pass, "status_code": if pass { 0 } else { 101 },
        "deadline_exceeded": false, "timeout_cleanup_complete": true,
        "process_group_survived_leader_exit": false, "process_group_quiescent": true,
        "child_outcome": null,
    })
}

fn entry_for(key: &Value, receipt_bytes: &[u8], recorded_at: u64) -> Value {
    ledger_entry_value(
        key,
        "development-cycle-1-abc",
        recorded_at,
        41_000,
        json!({"digest": sha256_bytes(receipt_bytes)}),
        Value::Null,
        Value::Null,
        Value::Null,
        json!({}),
    )
}

#[test]
fn only_audited_gates_are_eligible_and_every_kind_is_classified() {
    assert_eq!(gate_reuse_eligibility(&runtime_gate()), Ok("cargo_test"));
    assert_eq!(AUDITED_REUSE_ALLOWLIST.len(), 1);
    // Kinds that could be keyed are still not reused until audited.
    for gate in [
        gate("cargo test --package xtask", "cargo", "typed_artifact"),
        gate(
            "cargo test --package kagiroi_task_runtime --lib",
            "cargo",
            "typed_artifact",
        ),
        check_gate(),
        gate("cargo fmt --check", "cargo", "process_exit"),
        host_gate("kernel-source-inventory", "controller_host_gate"),
    ] {
        assert_eq!(
            gate_reuse_eligibility(&gate),
            Err("GATE_REUSE_EXCLUDED_NOT_AUDITED"),
            "{gate}"
        );
        assert!(gate_kind_assessment(&gate).is_ok(), "{gate}");
    }
    assert_eq!(gate_kind_assessment(&check_gate()), Ok("cargo_check"));
    for id in REUSABLE_HOST_GATES {
        assert_eq!(
            gate_kind_assessment(&host_gate(id, "controller_host_gate")),
            Ok("host_gate_tree_reader"),
            "{id}"
        );
    }
    // Every other registered host gate keeps its known external input.
    for id in ["doc-index", "doc-lint", "build-orchestration"] {
        let gate = host_gate(id, "controller_host_gate");
        assert_eq!(
            gate_kind_assessment(&gate).err(),
            host_gate_exclusion(id),
            "{id}"
        );
        assert_eq!(
            gate_reuse_eligibility(&gate),
            Err("GATE_REUSE_EXCLUDED_NOT_AUDITED")
        );
    }
    let boundary = host_gate("boundary-policy", "verified_xtask_worker");
    assert!(gate_kind_assessment(&boundary).is_err());
    let mut preflight = gate(
        "cargo run --package xtask -- autogenesis preflight --target out/t.json",
        "verified_xtask_worker",
        "typed_artifact",
    );
    assert_eq!(
        gate_kind_assessment(&preflight),
        Err("GATE_REUSE_EXCLUDED_LIVE_OR_TARGET_STATE")
    );
    preflight["execution_contract"]["executor_kind"] = json!("broker_instruction_query");
    assert_eq!(
        gate_kind_assessment(&preflight),
        Err("GATE_REUSE_EXCLUDED_BROKER_BINARY_STATE")
    );
    // The allowlisted command with another class, another gate's contract
    // or a mismatched argv is not reusable.
    let mut other_class = runtime_gate();
    other_class["execution_contract"]["execution_class"] = json!("descendant-contained");
    assert!(gate_reuse_eligibility(&other_class).is_err());
    let mut other_gate = runtime_gate();
    other_gate["execution_contract"]["gate_id"] = json!("cargo-test-000000000000");
    assert!(gate_reuse_eligibility(&other_gate).is_err());
    let mut other_argv = runtime_gate();
    other_argv["execution_contract"]["obligation_argv"] = json!(["cargo", "test"]);
    assert!(gate_reuse_eligibility(&other_argv).is_err());
}

#[test]
fn key_changes_with_every_bound_input() {
    let base = reuse_key(&runtime_gate(), &context(), 600_000).unwrap();
    assert_eq!(
        base,
        reuse_key(&runtime_gate(), &context(), 600_000).unwrap()
    );
    assert_eq!(base["audited_host_inputs"]["set"], TASK_RUNTIME_HOST_INPUTS);
    assert!(base.get("covered_tests").is_none());
    let mut variants = Vec::new();
    let mut folded = runtime_gate();
    folded["covered_tests"] = json!(["cargo test --package kagiroi_task_runtime canonical::tests"]);
    variants.push(reuse_key(&folded, &context(), 600_000).unwrap());
    let mut tree = context();
    tree.source_generation = digest('f');
    variants.push(reuse_key(&runtime_gate(), &tree, 600_000).unwrap());
    let mut toolchain = context();
    toolchain.toolchain_identity_digest = digest('f');
    variants.push(reuse_key(&runtime_gate(), &toolchain, 600_000).unwrap());
    let mut policy = context();
    policy.semantic_env_digest = digest('f');
    variants.push(reuse_key(&runtime_gate(), &policy, 600_000).unwrap());
    let mut lane = context();
    lane.workspace_root = "/lanes/two".into();
    variants.push(reuse_key(&runtime_gate(), &lane, 600_000).unwrap());
    let mut host = context();
    host.host_inputs
        .insert(TASK_RUNTIME_HOST_INPUTS.to_string(), digest('8'));
    variants.push(reuse_key(&runtime_gate(), &host, 600_000).unwrap());
    variants.push(reuse_key(&runtime_gate(), &context(), 900_000).unwrap());
    for variant in variants {
        assert_ne!(key_digest(&variant), key_digest(&base), "{variant}");
    }
    let mut invalid = context();
    invalid.semantic_env_digest = "unbound".into();
    assert!(reuse_key(&runtime_gate(), &invalid, 600_000).is_err());
    let mut unobserved = context();
    unobserved.host_inputs.clear();
    assert_eq!(
        reuse_key(&runtime_gate(), &unobserved, 600_000),
        Err("GATE_REUSE_HOST_INPUTS_UNOBSERVED")
    );
    assert_eq!(
        reuse_key(&check_gate(), &context(), 600_000),
        Err("GATE_REUSE_EXCLUDED_NOT_AUDITED")
    );
}

#[test]
fn only_a_complete_pass_is_recordable() {
    let gate = check_gate();
    let pass = receipt(&gate, &digest('a'), true, false);
    assert!(recordable_pass(&measurement(true), &pass));
    let failed = receipt(&gate, &digest('a'), false, false);
    assert!(!recordable_pass(&measurement(false), &failed));
    assert!(!recordable_pass(&measurement(true), &failed));
    let timeout = receipt(&gate, &digest('a'), false, true);
    let mut timed_out = measurement(false);
    timed_out["deadline_exceeded"] = json!(true);
    assert!(!recordable_pass(&timed_out, &timeout));
    let mut blocked = pass.clone();
    blocked["blocked"] = json!(true);
    assert!(!recordable_pass(&measurement(true), &blocked));
    let mut not_executed = measurement(true);
    not_executed["process_executed"] = json!(false);
    assert!(!recordable_pass(&not_executed, &pass));
    let mut isolated = measurement(true);
    isolated["child_outcome"] = json!("exited");
    assert!(!recordable_pass(&isolated, &pass));
}

#[test]
fn a_recorded_pass_is_reused_only_when_every_check_holds() {
    let gate = check_gate();
    let key = exit_key(&context());
    let bytes = serde_json::to_vec(&receipt(&gate, &digest('a'), true, false)).unwrap();
    let now = 1_000_000_000u64;
    let entry = entry_for(&key, &bytes, now - 1_000);
    let evidence = StoredEvidence {
        receipt: Some(&bytes),
        typed_artifact: None,
    };
    let checked = check_recorded_pass(&entry, &key, now, &evidence).unwrap();
    assert_eq!(checked.original_cycle_id, "development-cycle-1-abc");
    assert_eq!(checked.original_elapsed_ms, 41_000);
    assert_eq!(checked.receipt_digest, sha256_bytes(&bytes));

    // Missing or altered original receipt.
    assert_eq!(
        check_recorded_pass(
            &entry,
            &key,
            now,
            &StoredEvidence {
                receipt: None,
                typed_artifact: None
            }
        ),
        Err("GATE_REUSE_RECEIPT_MISSING")
    );
    let mut altered = bytes.clone();
    altered.push(b' ');
    assert_eq!(
        check_recorded_pass(
            &entry,
            &key,
            now,
            &StoredEvidence {
                receipt: Some(&altered),
                typed_artifact: None
            }
        ),
        Err("GATE_REUSE_RECEIPT_DIGEST_MISMATCH")
    );
    // A receipt rewritten to look like a pass for the entry's digest is
    // still checked as a receipt (another tree's receipt is refused).
    let other_tree = serde_json::to_vec(&receipt(&gate, &digest('f'), true, false)).unwrap();
    let forged = entry_for(&key, &other_tree, now - 1_000);
    assert_eq!(
        check_recorded_pass(
            &forged,
            &key,
            now,
            &StoredEvidence {
                receipt: Some(&other_tree),
                typed_artifact: None
            }
        ),
        Err("GATE_REUSE_RECEIPT_SOURCE_GENERATION_MISMATCH")
    );
    // A failed receipt is never reused even if an entry names it.
    let failed = serde_json::to_vec(&receipt(&gate, &digest('a'), false, false)).unwrap();
    let failed_entry = entry_for(&key, &failed, now - 1_000);
    assert_eq!(
        check_recorded_pass(
            &failed_entry,
            &key,
            now,
            &StoredEvidence {
                receipt: Some(&failed),
                typed_artifact: None
            }
        ),
        Err("GATE_REUSE_RECEIPT_NOT_PASS")
    );
    // Another key (tree, toolchain, policy, command), expiry, future time and
    // a non-pass entry.
    let mut other_context = context();
    other_context.toolchain_identity_digest = digest('9');
    let other_key = exit_key(&other_context);
    assert_eq!(
        check_recorded_pass(&entry, &other_key, now, &evidence),
        Err("GATE_REUSE_KEY_MISMATCH")
    );
    let old = entry_for(&key, &bytes, now - MAX_ENTRY_AGE_MS - 1);
    assert_eq!(
        check_recorded_pass(&old, &key, now, &evidence),
        Err("GATE_REUSE_ENTRY_EXPIRED")
    );
    let future = entry_for(&key, &bytes, now + 1);
    assert_eq!(
        check_recorded_pass(&future, &key, now, &evidence),
        Err("GATE_REUSE_ENTRY_TIME_INVALID")
    );
    let mut not_pass = entry.clone();
    not_pass["verdict"] = json!("blocked");
    assert_eq!(
        check_recorded_pass(&not_pass, &key, now, &evidence),
        Err("GATE_REUSE_ENTRY_NOT_PASS")
    );
    let mut wrong_schema = entry.clone();
    wrong_schema["schema"] = json!("kagiroi.autogenesis.gate_pass_ledger_entry.v0");
    assert_eq!(
        check_recorded_pass(&wrong_schema, &key, now, &evidence),
        Err("GATE_REUSE_ENTRY_SCHEMA_INVALID")
    );
}

#[test]
fn reused_package_binds_its_covered_tests_to_the_original_artifact() {
    let mut gate = runtime_gate();
    gate["covered_tests"] = json!(["cargo test --package kagiroi_task_runtime --test agent_task"]);
    let key = reuse_key(&gate, &context(), 600_000).unwrap();
    let mut artifact = json!({
        "schema": gate["expected_artifact"]["schema"],
        "run_id": "gate-plan-execution-cargo-test-1-2",
        "acceptance_eligible": true, "covered_tests": gate["covered_tests"],
    });
    artifact["evidence_verdict"] = json!({
        "schema": crate::schema::EVIDENCE_VERDICT_V1_SCHEMA,
        "producer_schema": artifact["schema"], "producer_run_id": artifact["run_id"],
        "execution_nonce": digest('e'), "work_item_id": null,
        "subject_digest": crate::gate_plan::artifact_subject_digest(&artifact),
        "verdict_scope": "development_verification", "evidence_class": "structured_verification",
        "lane": "local_interactive", "strictness": "non_strict", "source_generation": digest('a'),
        "verdict": "pass", "status": "done", "blocked": false, "acceptance_eligible": true,
        "release_proof": false, "role": "structured_verification_receipt",
        "blocking_reason": "not_applicable",
    });
    let bytes = serde_json::to_vec(&artifact).unwrap();
    let child = ChildArtifactObservation::Loaded {
        value: artifact,
        digest: sha256_bytes(&bytes),
    };
    let pass = observed_receipt(&gate, &digest('a'), true, false, child);
    let receipt = serde_json::to_vec(&pass).unwrap();
    let evidence = StoredEvidence {
        receipt: Some(&receipt),
        typed_artifact: Some(&bytes),
    };
    let record = |key: &Value| {
        let mut entry = entry_for(key, &receipt, 1);
        entry["original"]["typed_artifact"] = json!({"digest": sha256_bytes(&bytes)});
        entry
    };
    let entry = record(&key);
    check_recorded_pass(&entry, &key, 2, &evidence).unwrap();

    gate["covered_tests"] = json!(["cargo test --package kagiroi_task_runtime canonical::tests"]);
    let other = reuse_key(&gate, &context(), 600_000).unwrap();
    assert_eq!(
        check_recorded_pass(&entry, &other, 2, &evidence),
        Err("GATE_REUSE_KEY_MISMATCH")
    );
    // A new ledger key alone cannot make an old receipt cover another test.
    assert_eq!(
        check_recorded_pass(&record(&other), &other, 2, &evidence),
        Err("GATE_REUSE_TYPED_ARTIFACT_BINDING_MISMATCH")
    );
}

#[test]
fn typed_artifact_gate_needs_its_original_artifact_bytes() {
    let gate = runtime_gate();
    let key = reuse_key(&gate, &context(), 600_000).unwrap();
    // A typed gate whose receipt carries no typed child is refused before
    // any artifact is read.
    let bytes = serde_json::to_vec(&receipt(&check_gate(), &digest('a'), true, false)).unwrap();
    let entry = entry_for(&key, &bytes, 1);
    assert!(
        check_recorded_pass(
            &entry,
            &key,
            2,
            &StoredEvidence {
                receipt: Some(&bytes),
                typed_artifact: None
            }
        )
        .is_err()
    );
}

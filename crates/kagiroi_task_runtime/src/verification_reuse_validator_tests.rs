//! Synthetic byte-contract negatives; the public adapter additionally requires
//! the real broker history and signed snapshot, never bypassed by this fixture.
use super::*;
use autogenesis_core::gate_plan::{
    ChildArtifactObservation, ChildExecutionInput, child_execution_verdict_value,
};

fn encode(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).unwrap()
}

fn reference() -> OriginalCycleReferenceV1 {
    OriginalCycleReferenceV1 {
        schema: REFERENCE_SCHEMA.into(),
        workspace: "/original".into(),
        terminal_relative_path:
            "out/run/build-broker/owner-artifacts-v2/action/1.nonce/terminal.json".into(),
        terminal_sha256: sha256(b"terminal"),
        manifest_sha256: sha256(b"manifest"),
        cycle_id: "cycle-one".into(),
        source_generation: sha256(b"old-source"),
        candidate_tree: "a".repeat(40),
        object_format: "sha1".into(),
    }
}

fn fixture() -> (Vec<u8>, BTreeMap<String, Vec<u8>>) {
    let original = reference();
    let run = "gate-plan-execution-power-123-456";
    let nonce = sha256(b"nonce");
    let plan_digest = sha256(b"plan-input");
    let stdout = b"running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n".to_vec();
    let mut host = json!({"schema":HOST_TEST_GATE_SCHEMA,"run_id":run,"gate_id":POWER_GATE_ID,
        "command_digest":sha256(POWER_COMMAND.as_bytes()),"source_generation":original.source_generation,
        "process_exit_code":0,"process_exit_success":true,"deadline_exceeded":false,
        "cleanup_complete":true,"process_group_survived_leader_exit":false,"process_group_quiescent":true,
        "stdout_digest":sha256(&stdout),"stderr_digest":sha256(b""),
        "test_report":libtest_report_value(&stdout,1),"release_proof":false,"acceptance_eligible":true,
        "role":"structured_verification_receipt","blocking_reason":"not_applicable",
        "producer_blocking_reason":"not_applicable","test_blocking_reason":"not_applicable"});
    host["evidence_verdict"] = json!({"schema":"kagiroi.autogenesis.evidence_verdict.v1",
        "producer_schema":HOST_TEST_GATE_SCHEMA,"producer_run_id":run,"execution_nonce":nonce,
        "subject_digest":artifact_subject_digest(&host),"work_item_id":null,
        "verdict_scope":"development_verification","evidence_class":"structured_verification",
        "lane":"local_interactive","strictness":"non_strict","source_generation":original.source_generation,
        "verdict":"pass","status":"done","blocked":false,"acceptance_eligible":true,"release_proof":false,
        "role":"structured_verification_receipt","blocking_reason":"not_applicable"});
    let host_bytes = encode(&host);
    let gate = json!({"gate_id":POWER_GATE_ID,"command":POWER_COMMAND,"invalidated":true,
        "completion_contract":"typed_artifact","expected_verdict_scope":"development_verification",
        "expected_evidence_class":"structured_verification","expected_lane":"local_interactive",
        "expected_strictness":"non_strict","expected_artifact":{
            "path":format!("out/cycle/gate-plan/host-tests/{POWER_GATE_ID}.json"),"schema":HOST_TEST_GATE_SCHEMA},
        "execution_contract":{"gate_id":POWER_GATE_ID,"semantic_version":1,"input_contract":POWER_CONTRACT,
            "result_reuse_eligible":true,"executor_kind":"cargo","execution_class":DIAGNOSTIC_CLASS,
            "completion_contract":"typed_artifact","artifact_schema":HOST_TEST_GATE_SCHEMA,
            "scope":"development_verification","lane":"local_interactive","strictness":"non_strict",
            "obligation_argv":POWER_COMMAND.split(' ').collect::<Vec<_>>()}});
    let receipt = child_execution_verdict_value(
        ChildExecutionInput {
            gate: &gate,
            plan_input_digest: &plan_digest,
            producer_run_id: run,
            execution_nonce: &nonce,
            preexisting_artifact_digest: None,
            expected_source_generation: &original.source_generation,
            observed_source_generation: &original.source_generation,
            process_executed: true,
            process_success: true,
            process_code: Some(0),
            deadline_exceeded: false,
            output_limit_exceeded: false,
            cleanup_complete: true,
            process_group_survived_leader_exit: false,
            process_group_quiescent: true,
            stdout: &stdout,
            stderr: b"",
            launch_error: None,
            candidate_execution: Some(ISOLATED_CANDIDATE),
            isolated_tree_kept: true,
        },
        |_| ChildArtifactObservation::Loaded {
            value: host,
            digest: sha256(&host_bytes),
        },
    );
    let receipt_bytes = encode(&receipt);
    let args = crate::isolated::cargo_gate_args(POWER_COMMAND).unwrap();
    let mut argv = vec![
        "/usr/bin/sandbox-exec".to_string(),
        "-f".into(),
        "/original/out/isolated-candidate/123-456/gate-1.sb".into(),
        "/toolchain/bin/cargo".into(),
    ];
    argv.extend(args.clone());
    let supervisor = json!({"schema":"kagiroi.task.supervisor_tree.v1","argv":argv,
        "pid":100,"pgid":100,"child_reaped":true,"outcome":"exited","exit_code":0,"signal":null,
        "acceptance_eligible":false,"release_proof":false,"hard_memory_limit_claim":false,
        "host_descendant_containment_claim":false,"containment":"process_group_plus_sampled_descendants",
        "observation_complete":true,"observation_errors":[],"survivors_after_stop":[],"survivors_after_stop_count":0,
        "unknown_after_stop":[],"unknown_after_stop_count":0,"descendants_observed":0,
        "resident_memory_stop_threshold_bytes":1024,"peak_observed_tree_resident_bytes":0,"sampling_interval_ms":20,
        "stopped_descendants":[],"stopped_descendants_count":0,"descendants_alive_after_exit":[],
        "descendants_alive_after_exit_count":0,"escaped_descendants_killed":0,
        "limits":{"cpu_seconds":1,"fsize_bytes":1024,"core_bytes":0,"nofile":128}});
    let lane = json!({"schema":"kagiroi.isolated_candidate_lane.v1","tree":original.candidate_tree,
        "object_format":"sha1","candidate_execution":ISOLATED_CANDIDATE,
        "execution_domain":crate::isolated::EXECUTION_DOMAIN,"copy_has_git":false,
        "network":"not_used","toolchain":{"path":"/toolchain"},"acceptance_eligible":false,"release_proof":false,
        "runs":[{"run":1,"cargo_args":args,"outcome":"exited","tree_kept":true,"descendants_survived_exit":false,
            "command_receipt":{"argv":argv,"exit_code":0,"outcome":"exited","elapsed_ms":1,
                "child_reaped":true,"child_started":true,"output_bytes_observed":stdout.len(),
                "execution_domain":crate::isolated::EXECUTION_DOMAIN,"acceptance_eligible":false,
                "release_proof":false,"guest_actual":false,"supervisor":supervisor}}]});
    (
        receipt_bytes.clone(),
        BTreeMap::from([
            ("host_test".into(), host_bytes),
            ("stdout".into(), stdout),
            ("stderr".into(), vec![]),
            (
                "original_cycle".into(),
                serde_json::to_vec(&original).unwrap(),
            ),
            (
                "cycle".into(),
                encode(
                    &json!({"cycle_id":original.cycle_id,"source_generation":original.source_generation}),
                ),
            ),
            (
                "plan".into(),
                encode(
                    &json!({"source_generation":original.source_generation,"plan_input_digest":plan_digest,
            "schema":"kagiroi.autogenesis.gate_plan.v1",
            "verification_scope":{"requires_nonempty_execution_set":true,"accepted_noop":false},
            "run_invalidated":{"all_passed":true},"gates":[gate]}),
                ),
            ),
            (
                "timing".into(),
                encode(
                    &json!({"executed":true,"acceptance_eligible":true,"deferred_gate_ids":[],
            "measurements":[{"gate_id":POWER_GATE_ID,"process_executed":true,"process_status_success":true,
                "status_code":0,"child_outcome":"exited","execution_receipt":{"digest":sha256(&receipt_bytes),
                    "path":format!("out/cycle/{}",receipt_file())}}]}),
                ),
            ),
            ("isolated_lane".into(), encode(&lane)),
        ]),
    )
}

fn check(receipt: &[u8], artifacts: &BTreeMap<String, Vec<u8>>) -> ReuseResult<OriginalBindingV1> {
    validate_gate_bytes(
        receipt,
        artifacts,
        &reference(),
        Path::new("/original/out/cycle"),
    )
}

fn mutate(artifacts: &mut BTreeMap<String, Vec<u8>>, role: &str, pointer: &str, value: Value) {
    let mut record = json(&artifacts[role]).unwrap();
    *record.pointer_mut(pointer).unwrap() = value;
    artifacts.insert(role.into(), encode(&record));
}

#[test]
fn original_core_host_libtest_and_supervisor_contracts_agree() {
    let (receipt, artifacts) = fixture();
    let binding = check(&receipt, &artifacts).unwrap();
    assert_eq!(binding.source_generation, reference().source_generation);
    assert_eq!(binding.gate_id, POWER_GATE_ID);
    assert_eq!(binding.execution_class, DIAGNOSTIC_CLASS);
}

#[test]
fn adapter_never_accepts_synthetic_pass_without_actual_broker_history() {
    let (receipt, artifacts) = fixture();
    let validator = StrictOriginalValidator::new(sha256(b"verifier"), reference()).unwrap();
    assert!(validator.validate(&receipt, &artifacts).is_err());
    assert!(validator.capture().is_err());
}

#[test]
fn forged_report_missing_stream_duplicate_json_and_wrong_subject_refuse() {
    let (receipt, artifacts) = fixture();
    for (role, pointer, value) in [
        ("host_test", "/test_report/passed", json!(4)),
        (
            "host_test",
            "/evidence_verdict/subject_digest",
            json!(sha256(b"wrong")),
        ),
        ("plan", "/source_generation", json!(sha256(b"other-source"))),
        (
            "plan",
            "/gates/0/execution_contract/semantic_version",
            json!(2),
        ),
        (
            "plan",
            "/gates/0/execution_contract/execution_class",
            json!("descendant-contained"),
        ),
        (
            "timing",
            "/measurements/0/child_outcome",
            json!("outcome_unknown"),
        ),
        (
            "timing",
            "/measurements/0/execution_receipt/path",
            json!("../other.json"),
        ),
        (
            "isolated_lane",
            "/runs/0/command_receipt/supervisor/observation_complete",
            json!(false),
        ),
    ] {
        let mut changed = artifacts.clone();
        mutate(&mut changed, role, pointer, value);
        assert!(check(&receipt, &changed).is_err(), "{role} {pointer}");
    }
    let mut changed = artifacts.clone();
    changed.remove("stdout");
    assert!(check(&receipt, &changed).is_err());
    let mut changed = artifacts.clone();
    changed.get_mut("stdout").unwrap()[0] ^= 1;
    assert!(check(&receipt, &changed).is_err());
    assert!(json(br#"{"schema":"x","schema":"y"}"#).is_err());
}

#[test]
fn required_gate_missing_duplicate_and_unknown_result_refuse() {
    let (receipt, artifacts) = fixture();
    for kind in ["missing", "duplicate", "unknown"] {
        let mut changed = artifacts.clone();
        let mut timing = json(&changed["timing"]).unwrap();
        match kind {
            "missing" => timing["measurements"] = json!([]),
            "duplicate" => {
                let m = timing["measurements"][0].clone();
                timing["measurements"].as_array_mut().unwrap().push(m);
            }
            _ => timing["measurements"][0]["gate_id"] = json!("unknown-gate"),
        }
        changed.insert("timing".into(), encode(&timing));
        assert_eq!(
            check(&receipt, &changed),
            Err(Refusal::RequiredGateSetMismatch)
        );
    }
}

#[test]
fn locator_escape_and_wrong_candidate_tree_refuse() {
    for path in [
        "/absolute/terminal.json",
        "../terminal.json",
        "out/../terminal.json",
        "",
    ] {
        let mut reference = reference();
        reference.terminal_relative_path = path.into();
        assert!(StrictOriginalValidator::new(sha256(b"verifier"), reference).is_err());
    }
    let (receipt, artifacts) = fixture();
    let mut wrong = reference();
    wrong.candidate_tree = "b".repeat(40);
    assert!(
        validate_gate_bytes(
            &receipt,
            &artifacts,
            &wrong,
            Path::new("/original/out/cycle")
        )
        .is_err()
    );
}

/// #239 P4 (review F4): a lane with a gate target seed opt-in is never
/// reuse evidence, whichever run carries the seed: the seeded run itself,
/// a later run of the same lane (the power gate after a seeded gate shares
/// its target), or a lane whose opt-in decided no seed.
#[test]
fn a_lane_with_a_gate_target_seed_is_never_reuse_evidence() {
    let plain = json!({"runs": [{"run": 1, "cargo_args": ["test"]}]});
    assert!(!lane_seeded(&plain));
    assert!(!lane_seeded(&json!({"runs": []})));
    let seeded_then_power = json!({
        "target_seed": {"enabled": true},
        "runs": [{"run": 1, "target_seed": {"outcome": "placed"}}, {"run": 2}],
    });
    assert!(lane_seeded(&seeded_then_power));
    let run_only =
        json!({"runs": [{"run": 1, "target_seed": {"outcome": "absent:x"}}, {"run": 2}]});
    assert!(lane_seeded(&run_only));
    let decided = json!({"target_seed": {"enabled": false, "outcome": "blocked:seed_lane_unmanaged"},
        "runs": [{"run": 1}]});
    assert!(lane_seeded(&decided));
}

#[test]
fn canonical_plan_uses_field_absence_and_refuses_feedback_or_noop() {
    let (receipt, artifacts) = fixture();
    assert!(
        json(&artifacts["plan"])
            .unwrap()
            .get("feedback_only")
            .is_none()
    );
    assert!(check(&receipt, &artifacts).is_ok());
    for feedback in [json!(true), json!(false), Value::Null] {
        let mut changed = artifacts.clone();
        let mut plan = json(&changed["plan"]).unwrap();
        plan["feedback_only"] = feedback;
        changed.insert("plan".into(), encode(&plan));
        assert!(check(&receipt, &changed).is_err());
    }
    let mut changed = artifacts;
    mutate(
        &mut changed,
        "plan",
        "/verification_scope/accepted_noop",
        json!(true),
    );
    assert!(check(&receipt, &changed).is_err());
}

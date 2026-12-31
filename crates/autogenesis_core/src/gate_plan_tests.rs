//! Pure gate-plan tests moved from `xtask/src/cmd/autogenesis/gate_plan_tests.rs`
//! (Issue #195 D1). Tests that need the gate runner, the plan report assembly,
//! the repository impact manifest or a temporary directory stay in xtask.

use super::*;
use crate::schema::validate_child_execution_verdict_v1;

const TEST_GENERATION: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TEST_PLAN_DIGEST: &str =
    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TEST_EXECUTION_NONCE: &str =
    "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const TEST_PARENT_RUN_ID: &str = "gate-plan-test-execution";

fn args() -> GatePlanInput {
    GatePlanInput {
        artifact_dir: PathBuf::from("out/test/gate-plan"),
        full: false,
    }
}

#[test]
fn shared_sources_select_controller_tests_once() {
    let class = |path: &str, verification: &str| json!({"path":path,"class":"controller","baseline_effect":"controller-cache-invalid","verification":verification});
    let controller =
        |verification: &str| class("tools/kagiroi_dev_controller/src/main.rs", verification);
    for path in [
        "xtask/src/cmd/autogenesis/shared_constants.rs",
        "xtask/src/cmd/autogenesis/target/identity.rs",
    ] {
        let checks = [
            "cargo test --package kagiroi_dev_controller --lib --tests",
            "cargo test --package autogenesis_core gate_",
            "cargo test --package kagiroi_task_runtime canonical::tests",
        ];
        let shared = class(path, "cargo test --package xtask");
        let mixed = vec![shared.clone(), controller(&checks.join("; "))];
        for changes in [vec![shared], mixed] {
            let gates = invalidated_gate_specs(&args(), &json!({"classifications": changes}));
            for check in checks {
                let mut selected = gates.iter().filter(|gate| gate.command == check);
                let gate = selected.next().unwrap_or_else(|| panic!("{path}: {check}"));
                assert!(gate.changed_paths.iter().any(|p| p == path));
                assert!(selected.next().is_none(), "{path}: {check}");
            }
        }
    }
}

/// The process-exit contract never reads a typed artifact.
fn verdict_without_typed_artifact(input: ChildExecutionInput<'_>) -> Value {
    child_execution_verdict_value(input, |_| ChildArtifactObservation::Missing)
}

#[test]
fn only_surviving_boundary_filters_add_the_relocated_source_checks() {
    let filters = |filter: &str| command_gate_obligations(&format!("cargo test -p xtask {filter}"));
    let active = filters("boundary_wiring_development_rejects_missing_call");
    assert_eq!(active.len(), 2);
    assert_eq!(active[1].command, SOURCE_CHECKS_TEST_COMMAND);
    let retired = filters("boundary_wiring_development_accepts_actual_source");
    assert_eq!(retired.len(), 1);
    assert!(retired[0].command.ends_with("accepts_actual_source"));
}

#[test]
fn boundary_wiring_host_gate_receipt_rejects_swaps_and_unverified_receipts() {
    let command = "cargo run --package xtask -- autogenesis host-gate --gate-id boundary-wiring-development --artifact-dir out/test/host-gates --expected-source-generation sha256:test --strict";
    let receipt = json!({
        "gate_id": "boundary-wiring-development",
        "validator": "boundary_policy::check_boundary_wiring_development",
        "validator_executed": true,
        "typed_schema_valid": true,
        "verdict": "pass",
        "blocked": false,
        "role": STRUCTURED_VERIFICATION_RECEIPT_ROLE,
    });
    assert_eq!(
        host_gate_receipt_identity_blocking_reason(&receipt, command, HOST_GATE_SCHEMA),
        None
    );

    let mut swapped = receipt.clone();
    swapped["gate_id"] = json!("boundary-policy");
    swapped["validator"] = json!("boundary_policy::run");
    assert_eq!(
        host_gate_receipt_identity_blocking_reason(&swapped, command, HOST_GATE_SCHEMA),
        Some("CHILD_HOST_GATE_ID_MISMATCH")
    );

    for (field, replacement, expected) in [
        (
            "validator",
            json!("boundary_policy::run"),
            "CHILD_HOST_GATE_VALIDATOR_MISMATCH",
        ),
        (
            "validator_executed",
            json!(false),
            "CHILD_HOST_GATE_VALIDATOR_NOT_EXECUTED",
        ),
        (
            "typed_schema_valid",
            json!(false),
            "CHILD_HOST_GATE_TYPED_SCHEMA_INVALID",
        ),
        (
            "role",
            json!(DIAGNOSTIC_ROLE),
            "CHILD_HOST_GATE_ROLE_MISMATCH",
        ),
    ] {
        let mut invalid = receipt.clone();
        invalid[field] = replacement;
        assert_eq!(
            host_gate_receipt_identity_blocking_reason(&invalid, command, HOST_GATE_SCHEMA),
            Some(expected),
            "field: {field}"
        );
    }
}

#[test]
fn xtask_test_subsumption_grammar_is_exact_and_fail_closed() {
    // Both forms may select a test literally named "xtask". The returned
    // filter must be the original token in the correct argument position.
    for selector in ["--package xtask", "-p xtask", "--package=xtask", "-pxtask"] {
        for filter in ["xtask", "a::b-2", "_"] {
            let command = format!("cargo test {selector} {filter}");
            assert_eq!(simple_default_xtask_test_filter(&command), Some(filter));
            assert!(!is_unfiltered_default_xtask_test(&command));
        }
    }
    for command in [
        "cargo test --package xtask",
        "cargo test -p xtask",
        "cargo test --package=xtask",
        "cargo test -pxtask",
        FULL_XTASK_TEST_COMMAND,
    ] {
        assert!(is_unfiltered_default_xtask_test(command), "full: {command}");
    }
    for command in [
        "cargo test --package xtask -- --ignored",
        "cargo test --package xtask -- --exact",
        "cargo test --package xtask -- --skip slow",
        "cargo test --package xtask -- --test-threads=4",
        "cargo test --package xtask -- --test-threads=1",
        "cargo test --package xtask filter",
        "cargo test --workspace",
        "cargo\ntest --package xtask",
    ] {
        assert!(
            !is_unfiltered_default_xtask_test(command),
            "not full: {command}"
        );
    }
    for command in [
        "cargo test --package xtask autogenesis",
        "cargo test --package xtask cmd::boundary_policy::tests",
        "cargo test -p xtask cmd::run::tests",
        "cargo test --package=xtask gate_plan",
        "cargo test -pxtask boundary_policy",
    ] {
        assert!(
            simple_default_xtask_test_filter(command).is_some(),
            "covered: {command}"
        );
    }
    for command in [
        "cargo test --package xtask",
        "cargo test --package networkos autogenesis",
        "cargo test --workspace autogenesis",
        "cargo test --package xtask --lib autogenesis",
        "cargo test --package xtask --features proof autogenesis",
        "cargo test --package xtask autogenesis -- --exact",
        "cargo test --package xtask autogenesis -- --ignored",
        "cargo test --package xtask autogenesis -- --test-threads=1",
        "cargo test --package xtask 'autogenesis'",
        "cargo test --package xtask autogenesis/fixture",
        "cargo test --package xtask autogenesis;echo",
        "cargo\ntest --package xtask autogenesis",
        "cargo\rtest --package xtask autogenesis",
        "cargo\ttest --package xtask autogenesis",
        "cargo\u{000b}test --package xtask autogenesis",
        "cargo\u{000c}test --package xtask autogenesis",
    ] {
        assert_eq!(
            simple_default_xtask_test_filter(command),
            None,
            "retained: {command}"
        );
    }
}

fn xtask_test_classification(path: &str, verification: &str) -> Value {
    json!({
        "path": path,
        "class": "autogenesis-controller",
        "baseline_effect": "controller-cache-invalid",
        "verification": verification
    })
}

/// Issue #239: a filter whose tests another selected filter runs too (it
/// contains that filter) is merged into it, so each test runs once; nested
/// filters go to the shortest one.
#[test]
fn changed_gate_plan_merges_xtask_filters_nested_in_a_selected_filter() {
    let impact = json!({"classifications": [
        xtask_test_classification(
            "xtask/src/cmd/autogenesis/target/mod.txt",
            "cargo test --package xtask autogenesis",
        ),
        xtask_test_classification(
            "xtask/src/cmd/autogenesis/gate_plan.txt",
            "cargo test --package xtask cmd::autogenesis::gate_plan::tests; cargo test --package xtask cmd::autogenesis::host_gate::tests",
        ),
        xtask_test_classification(
            "xtask/src/cmd/autogenesis/development_cycle_failed_archive.txt",
            "cargo test --package xtask cmd::autogenesis::development_cycle::failed_archive::tests",
        ),
        xtask_test_classification(
            "docs/reference/traceability/autogenesis-impact-manifest.json",
            "cargo test --package xtask impact_manifest; cargo test -p xtask cmd::autogenesis::impact::impact_manifest_tests",
        ),
        xtask_test_classification(
            "xtask/src/cmd/autogenesis/development_cycle.txt",
            "cargo test --package xtask development_cycle",
        ),
        xtask_test_classification(
            "xtask/src/cmd/klog2.txt",
            "cargo test --package xtask cmd::klog2::tests; cargo test --package xtask autogenesis -- --test-threads=1",
        ),
    ]});
    let gates = invalidated_gate_specs(&args(), &impact);
    let commands = gates
        .iter()
        .map(|gate| gate.command.as_str())
        .filter(|command| command.starts_with("cargo test --package xtask"))
        .collect::<BTreeSet<_>>();
    // `development_cycle` and `impact_manifest` only overlap `autogenesis`
    // (neither contains the other); a command with arguments after `--`
    // and a filter none contains are kept.
    assert_eq!(
        commands,
        BTreeSet::from([
            "cargo test --package xtask autogenesis",
            "cargo test --package xtask autogenesis -- --test-threads=1",
            "cargo test --package xtask cmd::klog2::tests",
            "cargo test --package xtask development_cycle",
            "cargo test --package xtask impact_manifest",
        ])
    );
    let cover = gates
        .iter()
        .find(|gate| gate.command == "cargo test --package xtask autogenesis")
        .expect("covering gate");
    assert_eq!(
        cover.changed_paths,
        [
            "docs/reference/traceability/autogenesis-impact-manifest.json",
            "xtask/src/cmd/autogenesis/development_cycle_failed_archive.txt",
            "xtask/src/cmd/autogenesis/gate_plan.txt",
            "xtask/src/cmd/autogenesis/target/mod.txt",
        ]
    );
    for merged in [
        "cargo test --package xtask cmd::autogenesis::gate_plan::tests",
        "cargo test --package xtask cmd::autogenesis::host_gate::tests",
        "cargo test --package xtask cmd::autogenesis::development_cycle::failed_archive::tests",
        "cargo test -p xtask cmd::autogenesis::impact::impact_manifest_tests",
    ] {
        let gate_id = gate_id_for_command(merged);
        let digest = sha256_text(merged);
        assert!(
            cover.invalidation_reasons.iter().any(|reason| {
                reason.contains(&format!("semantically_subsumed_gate={gate_id};"))
                    && reason.contains(&format!("command_digest=sha256:{digest};"))
                    && reason.contains("subsuming_filter=autogenesis;")
                    && reason
                        .contains("coverage=libtest_substring_filter_same_package_default_targets")
            }),
            "{merged}: {:?}",
            cover.invalidation_reasons
        );
    }
    assert!(cover.invalidated);
    let manifest = gates
        .iter()
        .find(|gate| gate.command == "cargo test --package xtask impact_manifest")
        .expect("overlapping gate kept");
    assert_eq!(
        manifest.changed_paths,
        ["docs/reference/traceability/autogenesis-impact-manifest.json"]
    );
    assert!(
        manifest
            .invalidation_reasons
            .iter()
            .all(|reason| !reason.contains("semantically_subsumed_gate="))
    );
}

#[test]
fn empty_or_incomplete_gate_execution_set_is_not_accepted() {
    assert_eq!(
        gate_execution_set_verdict(0, &[], false),
        (false, "NO_INVALIDATED_GATES_SELECTED")
    );
    assert_eq!(
        gate_execution_set_verdict(1, &[], false),
        (false, "INVALIDATED_GATE_EXECUTION_COUNT_MISMATCH")
    );
    assert_eq!(
        gate_execution_set_verdict(1, &[json!({"acceptance_eligible": true})], false),
        (true, "not_applicable")
    );
    assert_eq!(
        gate_execution_set_verdict(1, &[json!({"acceptance_eligible": false})], false),
        (false, "INVALIDATED_GATE_FAILED")
    );
}

#[test]
fn gate_plan_process_exit_contract_is_narrowly_allowlisted() {
    assert!(process_exit_contract_allowed("cargo fmt --all -- --check"));
    assert!(process_exit_contract_allowed(
        "cargo check --workspace --all-targets"
    ));
    assert!(process_exit_contract_allowed(
        "out/broker/bin/kagiroi-broker --check-instructions"
    ));
    assert!(!process_exit_contract_allowed(
        "out/broker/bin/kagiroi-broker --check-instructions --scope forged"
    ));
    assert!(!process_exit_contract_allowed(
        "cargo test --package xtask gate_plan"
    ));
    assert!(is_cargo_test_command(
        "cargo test --package xtask gate_plan"
    ));
    assert!(!process_exit_contract_allowed(
        "cargo run --package xtask -- check doc-lint"
    ));
    assert!(!process_exit_contract_allowed(
        "cargo run --package xtask -- autogenesis preflight"
    ));
    assert!(!process_exit_contract_allowed(
        "cargo test --package xtask; echo forged-pass"
    ));
    assert!(!process_exit_contract_allowed(
        "cargo check $(malicious-command)"
    ));

    let gate = json!({
        "gate_id": "cargo-check",
        "command": "cargo check --package xtask",
        "completion_contract": "process_exit",
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = verdict_without_typed_artifact(ChildExecutionInput {
        gate: &gate,
        plan_input_digest: TEST_PLAN_DIGEST,
        producer_run_id: TEST_PARENT_RUN_ID,
        execution_nonce: TEST_EXECUTION_NONCE,
        preexisting_artifact_digest: None,
        expected_source_generation: TEST_GENERATION,
        observed_source_generation: TEST_GENERATION,
        process_executed: true,
        process_success: true,
        process_code: Some(0),
        deadline_exceeded: false,
        output_limit_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        stdout: b"",
        stderr: b"",
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(verdict["evidence_class"], "process_exit");
    assert_eq!(verdict["acceptance_eligible"], true);
    validate_child_execution_verdict_v1(&verdict).expect("schema-valid process-exit receipt");
}

/// The current impact manifest, as the controller loads it.
fn current_manifest() -> crate::impact_manifest::ImpactManifestLoad {
    let value = serde_json::from_str(include_str!(
        "../../../docs/reference/traceability/autogenesis-impact-manifest.json"
    ))
    .unwrap();
    let manifest = crate::impact_manifest::impact_manifest_from_value(
        Path::new("impact.json"),
        value,
        &|_| true,
    );
    assert!(manifest.acceptance_eligible);
    manifest
}

/// Issue #239: PR #284 added `tests/agent_task_scenario_registry.rs`, a new
/// Cargo test target, and its cycle ran only the task_runtime tests. The
/// path keeps its crate rule's gates and now also selects boundary-policy,
/// in the canonical and full plans alike.
#[test]
fn a_new_test_target_selects_boundary_policy_beside_its_crate_rule() {
    use crate::impact_manifest::manifest_classification_for_path;
    let manifest = current_manifest();
    let path = "crates/kagiroi_task_runtime/tests/agent_task_scenario_registry.rs";
    let classified = manifest_classification_for_path(path, &manifest);
    assert_eq!(classified["manifest_rule_id"], "host-task-runtime");
    let crate_rule_commands: BTreeSet<String> = classified["verification"]
        .as_str()
        .unwrap()
        .split(';')
        .map(|command| command.trim().to_string())
        .collect();
    assert!(
        !crate_rule_commands
            .iter()
            .any(|command| command.contains("boundary-policy")),
        "the crate rule alone never selected boundary-policy"
    );
    for full in [false, true] {
        let args = GatePlanInput {
            artifact_dir: PathBuf::from("out/test/gate-plan"),
            full,
        };
        let gates =
            invalidated_gate_specs(&args, &json!({"classifications": [classified.clone()]}));
        let boundary = gates
            .iter()
            .find(|gate| gate.gate_id == "boundary-policy")
            .unwrap_or_else(|| panic!("full={full}: {gates:?}"));
        assert_eq!(
            boundary.command,
            typed_host_gate_command("boundary-policy", &args)
        );
        assert!(boundary.changed_paths.iter().any(|changed| changed == path));
        assert!(boundary.invalidation_reasons.contains(
            &"changed_path_class=cargo-target-set;baseline_effect=cargo-metadata-target-set-may-change"
                .to_string()
        ));
        assert!(!boundary.impacted_semantic_feedback_eligible);
        let commands: BTreeSet<&str> = gates.iter().map(|gate| gate.command.as_str()).collect();
        for command in &crate_rule_commands {
            assert!(
                commands.contains(command.as_str()),
                "full={full}: {command} lost from {commands:?}"
            );
        }
    }
    // A module of a test target, and a source file of the crate, do not.
    for other in [
        "crates/kagiroi_task_runtime/tests/agent_task_world/mod.rs",
        "crates/kagiroi_task_runtime/src/lane_sweep_tests.rs",
    ] {
        let classified = manifest_classification_for_path(other, &manifest);
        let gates = invalidated_gate_specs(&args(), &json!({"classifications": [classified]}));
        assert!(
            gates.iter().all(|gate| gate.gate_id != "boundary-policy"),
            "{other}: {gates:?}"
        );
    }
}

// Issue #239 a: collecting independent failures in the canonical cycle.

const CARGO_TEST: &str = "cargo test --package improvementd";
const CARGO_CHECK: &str = "cargo check --package improvementd";
const ROOMY: RunBudget = RunBudget {
    total_ms: 600_000,
    elapsed_ms: 10_000,
};

/// A cargo test that exited non-zero on the host, every end observed.
fn host_test_failure() -> GateExecutionFacts<'static> {
    GateExecutionFacts {
        command: CARGO_TEST,
        completion_contract: "typed_artifact",
        expected_artifact_schema: Some(HOST_TEST_GATE_SCHEMA),
        isolated: false,
        source_generation_kept: true,
        isolated_tree_kept: true,
        process_executed: true,
        process_code: Some(101),
        launch_failed: false,
        deadline_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        output_limit_exceeded: false,
        child_outcome: None,
    }
}

fn isolated_test_failure() -> GateExecutionFacts<'static> {
    GateExecutionFacts {
        isolated: true,
        child_outcome: Some("exited"),
        ..host_test_failure()
    }
}

fn verdict(reason: &'static str, nested: Option<&'static str>) -> ValidatedChildVerdict<'static> {
    ValidatedChildVerdict {
        accepted: false,
        blocking_reason: reason,
        evidence_blocking_reason: nested,
    }
}

fn exit_failed_test() -> ValidatedChildVerdict<'static> {
    verdict(
        "CHILD_PROCESS_EXIT_FAILED",
        Some("CHILD_PROCESS_EXIT_FAILED"),
    )
}

fn collect(
    facts: &GateExecutionFacts<'_>,
    verdict: &ValidatedChildVerdict<'_>,
) -> GateContinuation {
    decide_after_gate(
        GateExecutionPolicy::CollectIndependentFailures,
        facts,
        verdict,
        ROOMY,
    )
}

#[test]
fn ordinary_test_and_check_failures_continue_only_in_the_collect_policy() {
    for facts in [host_test_failure(), isolated_test_failure()] {
        assert_eq!(
            collect(&facts, &exit_failed_test()),
            GateContinuation::ContinueAfterFailure
        );
        assert_eq!(
            decide_after_gate(
                GateExecutionPolicy::StopAfterFirstFailure,
                &facts,
                &exit_failed_test(),
                ROOMY
            ),
            GateContinuation::Stop("GATE_STOP_POLICY")
        );
    }
    let check = GateExecutionFacts {
        command: CARGO_CHECK,
        completion_contract: "process_exit",
        expected_artifact_schema: None,
        ..host_test_failure()
    };
    assert_eq!(
        collect(&check, &verdict("CHILD_PROCESS_EXIT_FAILED", None)),
        GateContinuation::ContinueAfterFailure
    );
    let accepted = ValidatedChildVerdict {
        accepted: true,
        blocking_reason: "not_applicable",
        evidence_blocking_reason: None,
    };
    assert_eq!(collect(&check, &accepted), GateContinuation::Passed);
}

#[test]
fn stop_conditions_are_read_from_the_facts_not_from_the_single_reason() {
    let stop = |facts: GateExecutionFacts<'static>, code: &'static str| {
        assert_eq!(
            collect(&facts, &exit_failed_test()),
            GateContinuation::Stop(code),
            "{facts:?}"
        );
    };
    // A supervisor stop surfaces as an exit failure in the outer reason.
    for outcome in [
        "memory_budget_exceeded",
        "memory_observation_failed",
        "output_budget_exceeded",
        "output_read_failed",
        "parent_disconnected",
    ] {
        stop(
            GateExecutionFacts {
                child_outcome: Some(outcome),
                process_code: None,
                ..isolated_test_failure()
            },
            "GATE_STOP_SUPERVISOR_OUTCOME",
        );
    }
    stop(
        GateExecutionFacts {
            child_outcome: Some("cancelled"),
            ..isolated_test_failure()
        },
        "GATE_STOP_CANCELLED",
    );
    stop(
        GateExecutionFacts {
            child_outcome: Some("some_future_outcome"),
            ..isolated_test_failure()
        },
        "GATE_STOP_UNKNOWN_OUTCOME",
    );
    // An isolated child without an outcome is not the host's normal `None`.
    stop(
        GateExecutionFacts {
            child_outcome: None,
            ..isolated_test_failure()
        },
        "GATE_STOP_OBSERVATION_INCONSISTENT",
    );
    stop(
        GateExecutionFacts {
            child_outcome: Some("exited"),
            ..host_test_failure()
        },
        "GATE_STOP_OBSERVATION_INCONSISTENT",
    );
    stop(
        GateExecutionFacts {
            source_generation_kept: false,
            ..host_test_failure()
        },
        "GATE_STOP_SOURCE_CHANGED",
    );
    stop(
        GateExecutionFacts {
            isolated_tree_kept: false,
            ..isolated_test_failure()
        },
        "GATE_STOP_SOURCE_CHANGED",
    );
    for facts in [
        GateExecutionFacts {
            launch_failed: true,
            ..host_test_failure()
        },
        GateExecutionFacts {
            cleanup_complete: false,
            ..host_test_failure()
        },
        GateExecutionFacts {
            process_group_quiescent: false,
            ..host_test_failure()
        },
        GateExecutionFacts {
            process_group_survived_leader_exit: true,
            ..host_test_failure()
        },
    ] {
        stop(facts, "GATE_STOP_TERMINATION_UNCONFIRMED");
    }
    stop(
        GateExecutionFacts {
            output_limit_exceeded: true,
            ..host_test_failure()
        },
        "GATE_STOP_OUTPUT_BUDGET",
    );
    assert_eq!(
        decide_after_gate(
            GateExecutionPolicy::CollectIndependentFailures,
            &host_test_failure(),
            &exit_failed_test(),
            RunBudget {
                total_ms: 10_000,
                elapsed_ms: 10_000
            }
        ),
        GateContinuation::Stop("GATE_STOP_RUN_BUDGET_EXHAUSTED")
    );
}

#[test]
fn collected_verdict_separates_stops_failures_and_unexplained_sets() {
    let required = ["a", "b", "c"];
    // Ordinary failures collected, nothing left unrun.
    assert_eq!(
        collected_gate_result_verdict(
            required,
            &[("a", false), ("b", false), ("c", true)],
            &[],
            false
        ),
        (false, "INVALIDATED_GATE_FAILED")
    );
    // A gate blocked by a failed prerequisite is still a failure, not a stop.
    assert_eq!(
        collected_gate_result_verdict(required, &[("a", false), ("b", true)], &["c"], false),
        (false, "INVALIDATED_GATE_FAILED")
    );
    // A recorded stop that, with the gates not run, explains every requirement.
    assert_eq!(
        collected_gate_result_verdict(required, &[("a", false)], &["b", "c"], true),
        (false, "GATE_EXECUTION_STOPPED")
    );
    // An unexplained missing, a duplicate or an unknown id keeps its reason.
    assert_eq!(
        collected_gate_result_verdict(required, &[("a", false)], &["b"], true),
        (false, "GATE_RESULT_MISSING_ID")
    );
    assert_eq!(
        collected_gate_result_verdict(required, &[("a", false), ("b", true)], &["b", "c"], true),
        (false, "GATE_RESULT_DUPLICATE_ID")
    );
    assert_eq!(
        collected_gate_result_verdict(
            required,
            &[("a", false), ("b", true), ("z", true)],
            &["c"],
            false
        ),
        (false, "GATE_RESULT_UNKNOWN_ID")
    );
    assert_eq!(
        collected_gate_result_verdict(
            required,
            &[("a", true), ("b", true), ("c", true)],
            &[],
            false
        ),
        (true, "not_applicable")
    );
}

#[test]
fn cargo_target_presence_uses_only_an_observed_regular_modification() {
    use crate::impact_manifest::parse_tracked_diff;
    let zeros = "0".repeat(40);
    let mut raw = String::new();
    for (old, new, status, path) in [
        ("100644", "100755", "M", "tools/x/tests/edit.rs"),
        ("100644", "100644", "M", "tools/x/Cargo.toml"),
        ("000000", "100644", "A", "tools/x/tests/added.rs"),
        ("100644", "000000", "D", "tools/x/tests/deleted.rs"),
        ("100644", "120000", "T", "tools/x/tests/replaced.rs"),
        ("120000", "120000", "M", "tools/x/tests/link.rs"),
    ] {
        raw.push_str(&format!(":{old} {new} {zeros} {zeros} {status}\0{path}\0"));
    }
    let diff = parse_tracked_diff(raw.as_bytes()).unwrap();
    assert_eq!(diff.paths.len(), 6);
    assert_eq!(
        diff.modified_regular,
        ["tools/x/Cargo.toml", "tools/x/tests/edit.rs"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    for path in &diff.paths {
        let obligations = supplemental_for_change(path, diff.modified_regular.contains(path));
        assert_eq!(
            obligations.contains(&CARGO_TARGET_SET_OBLIGATION),
            path != "tools/x/tests/edit.rs"
        );
        assert!(obligations.contains(&CROSS_PACKAGE_INPUT_GUARD_OBLIGATION));
    }
    for path in [
        "kernel/build.rs",
        "Cargo.toml",
        "Cargo.lock",
        "tools/x/Cargo.lock",
    ] {
        assert!(supplemental_for_change(path, true).contains(&CARGO_TARGET_SET_OBLIGATION));
    }
    assert!(parse_tracked_diff(format!("{raw}{raw}").as_bytes()).is_err());
    assert!(parse_tracked_diff(raw.trim_end_matches('\0').as_bytes()).is_err());
    assert!(
        parse_tracked_diff(format!(":100644 100644 {zeros} {zeros} R100\0old\0new\0").as_bytes())
            .is_err()
    );
}

#[test]
fn an_incomplete_modified_inventory_cannot_drop_boundary_policy() {
    let path = "crates/kagiroi_task_runtime/tests/agent_task.rs";
    let selection =
        crate::impact_manifest::manifest_classification_for_path(path, &current_manifest());
    let mut impact = json!({
        "classifications":[selection], "changed_paths":[path],
        "diff_source":{"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
            "stable_source_generation":"g","source_generation_stable":true,
            "tracked_diff":{"source":crate::impact_manifest::TRACKED_DIFF_SOURCE,
                "acceptance_eligible":true,"modified_regular_paths":[path],"path_count":1}}
    });
    let ids = |v: &Value| {
        invalidated_gate_specs(&args(), v)
            .into_iter()
            .map(|gate| gate.gate_id)
            .collect::<BTreeSet<_>>()
    };
    let content = ids(&impact);
    assert!(!content.contains("boundary-policy"));
    assert!(!content.is_empty());
    for edit in [
        json!([path, null]),
        json!([path, path]),
        json!(["different"]),
        Value::Null,
    ] {
        let mut corrupted = impact.clone();
        corrupted["diff_source"]["tracked_diff"]["modified_regular_paths"] = edit;
        let mut expected = content.clone();
        expected.insert("boundary-policy".into());
        assert_eq!(ids(&corrupted), expected);
    }
    impact["diff_source"]["generation_after"] = json!("different");
    assert!(ids(&impact).contains("boundary-policy"));
}

#[test]
fn orchestration_test_edits_run_their_exact_member_and_keep_shared_or_unobserved_inputs_full() {
    use crate::orchestration_suites::{DAWN_CALLBACK, DAWN_SECURITY_KEY, SUITES};
    let manifest = current_manifest();
    let with_kinds = |paths: &[&str], modified: &[&str], added: &[&str], full| {
        let mut options = args();
        options.full = full;
        let rows: Vec<_> = paths
            .iter()
            .map(|p| crate::impact_manifest::manifest_classification_for_path(p, &manifest))
            .collect();
        let impact = json!({
            "classifications": rows, "changed_paths": paths,
            "diff_source":{"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
                "stable_source_generation":"g","source_generation_stable":true,
                "tracked_diff":{"source":crate::impact_manifest::TRACKED_DIFF_SOURCE,
                    "acceptance_eligible":true,"added_regular_paths":added,"modified_regular_paths":modified,"path_count":paths.len()}}
        });
        invalidated_gate_specs(&options, &impact)
    };
    let planned = |paths: &[&str], modified: &[&str], full| with_kinds(paths, modified, &[], full);
    let cases = "scripts/tests/fixtures/runbook_command_governance_cases.json";
    let scanner = planned(&[cases], &[cases], false);
    assert!(
        scanner
            .iter()
            .any(|g| g.gate_id == "test_kagiroi_runbook_command_scan")
    );
    assert!(!scanner.iter().any(|g| g.gate_id == "build-orchestration"));
    let unknown = "scripts/tests/fixtures/runbook_command_governance_other.json";
    assert!(
        planned(&[unknown], &[unknown], false)
            .iter()
            .any(|g| g.gate_id == "build-orchestration")
    );
    for &(script, _) in SUITES {
        let gates = planned(&[script], &[script], false);
        let id = crate::orchestration_suites::id(script).unwrap();
        let gate = gates.iter().find(|g| g.gate_id == id).expect(script);
        assert_eq!(validator_name(id), Some(script));
        assert_eq!(
            gate.expected_artifact_schema.as_deref(),
            Some(HOST_GATE_SCHEMA)
        );
        assert!(crate::gate_executor::contract(gate).is_ok());
        assert!(!gates.iter().any(|g| g.gate_id == "build-orchestration"));
    }
    for (name, expected) in [
        ("check_identity", "kagiroi_check_identity_test"),
        ("kernel_ledger", "test_kagiroi_kernel_ledger"),
        (
            "self_host_codegen_control",
            "test_kagiroi_self_host_codegen",
        ),
        ("fixed_task_storage", "kagiroi_fixed_task_storage_test"),
        ("task_checkpoint", "kagiroi_fixed_task_storage_test"),
        ("task_recovery", "kagiroi_fixed_task_storage_test"),
        ("ime_dictionary", "kagiroi_ime_mozc_test"),
        ("ime_mozc", "kagiroi_ime_mozc_test"),
        ("ime_quality", "kagiroi_ime_mozc_test"),
        ("wine_arm64", "test_kagiroi_wine_arm64"),
        ("workbench", "kagiroi_development_commands_test"),
        ("windows_web_tool", "test_kagiroi_windows_web_tool"),
        ("admission_install", "test_kagiroi_hostslot_adapter"),
    ] {
        let script = format!("scripts/kagiroi_{name}.py");
        let source = script.as_str();
        let gates = planned(&[source], &[source], false);
        assert!(gates.iter().any(|g| g.gate_id == expected), "{source}");
        assert!(!gates.iter().any(|g| g.gate_id == "build-orchestration"));
        for full in [
            planned(&[source], &[], false),
            with_kinds(&[source], &[], &[source], false),
        ] {
            assert!(full.iter().any(|g| g.gate_id == "build-orchestration"));
        }
    }
    let chrome = ["test_kagiroi_windows_guest", "test_kagiroi_windows_chrome"];
    for (source, expected) in [
        (
            "scripts/kagiroi_host_ram_release.py",
            [
                "kagiroi_host_ram_release_test",
                "kagiroi_development_commands_test",
            ],
        ),
        (
            "scripts/kagiroi_debian_browser.py",
            [
                "kagiroi_debian_browser_test",
                "test_kagiroi_distribution_inputs",
            ],
        ),
        ("scripts/kagiroi_windows_guest.py", chrome),
        ("scripts/kagiroi_windows_chrome.py", chrome),
        (
            "scripts/kagiroi_windows_chrome_bench.py",
            [
                "test_kagiroi_windows_chrome_bench",
                "test_kagiroi_windows_chrome",
            ],
        ),
        (
            "tools/kagiroi_resident_client/team.py",
            ["team_test", "guest_team_test"],
        ),
        (
            "tools/kagiroi_resident_client/guest_learning.py",
            ["guest_learning_test", "guest_team_test"],
        ),
        (
            "scripts/kagiroi_assemblium.py",
            ["test_kagiroi_assemblium", "test_kagiroi_update"],
        ),
        (
            "scripts/kagiroi_shelf_trial.py",
            [
                "test_kagiroi_shelf_trial",
                "kagiroi_development_commands_test",
            ],
        ),
        (
            "scripts/kagiroi_update.py",
            ["test_kagiroi_update", "kagiroi_development_commands_test"],
        ),
    ] {
        let gates = planned(&[source], &[source], false);
        for id in expected {
            assert_eq!(gates.iter().filter(|g| g.gate_id == id).count(), 1);
        }
        assert!(!gates.iter().any(|g| g.gate_id == "build-orchestration"));
    }
    for (source, expected) in [
        (
            "tools/external_ai_probe/probe_server.py",
            "probe_server_test",
        ),
        (
            "tools/kagiroi_resident_client/resident_client.py",
            "resident_client_test",
        ),
        (
            "tools/kagiroi_resident_client/guest_team.py",
            "guest_team_test",
        ),
        (
            "tools/kagiroi_resident_client/guest_worker.py",
            "guest_team_test",
        ),
        (
            "tools/kagiroi_resident_client/team_model.py",
            "team_model_test",
        ),
        ("tools/kagiroi_resident_relay/relay_server.py", "relay_test"),
        ("tools/kagiroi_resident_relay/relay_client.py", "relay_test"),
        (
            "scripts/wine/kagiroi-arm64.patch",
            "test_kagiroi_wine_arm64",
        ),
        ("scripts/wine/processprng.c", "test_kagiroi_wine_arm64"),
    ] {
        let gates = planned(&[source], &[source], false);
        assert!(gates.iter().any(|g| g.gate_id == expected), "{source}");
        assert!(!gates.iter().any(|g| g.gate_id == "build-orchestration"));
    }
    let infer: &[&str] = &["lab_infer_test", "lab_pack_test", "guest_lab_test"];
    let checks: &[&str] = &["lab_checks_test", "lab_session_test", "guest_lab_test"];
    let pack: &[&str] = &["lab_pack_test", "guest_lab_test"];
    let session: &[&str] = &["lab_session_test", "guest_lab_test"];
    let codec: &[&str] = &[
        "lab_codec_test",
        "lab_pack_test",
        "lab_session_test",
        "guest_lab_test",
    ];
    for (file, expected) in [
        ("lab_infer.c", infer),
        ("lab_weights.py", infer),
        ("lab_codec.py", codec),
        ("lab_checks.py", checks),
        ("lab_pack.py", pack),
        ("lab_runtime.py", session),
        ("lab_session.py", session),
        ("lab_guest.py", session),
        ("guest_lab.py", session),
        ("lab_example.json", session),
    ] {
        let path = format!("tools/kagiroi_resident_client/{file}");
        let source = path.as_str();
        let gates = planned(&[source], &[source], false);
        let actual: Vec<_> = gates
            .iter()
            .map(|gate| gate.gate_id.as_str())
            .filter(|id| crate::orchestration_suites::script(id).is_some())
            .collect();
        assert_eq!(actual.len(), expected.len(), "{file}");
        for id in expected {
            assert!(actual.contains(id), "{file}: {id}");
        }
        assert!(!gates.iter().any(|g| g.gate_id == "build-orchestration"));
        let added = with_kinds(&[source], &[], &[source], false);
        assert!(added.iter().any(|g| g.gate_id == "build-orchestration"));
    }
    for shared in [
        "apps/abi_resolver/journal.py",
        "apps/abi_resolver/probe.py",
        "apps/abi_resolver/bundle.py",
        "apps/abi_resolver/evolution/image.py",
        "scripts/kagiroi_dawn_record.py",
    ] {
        let paths = [shared, "tools/kagiroi_resident_client/lab_codec.py"];
        let gates = planned(&paths, &paths, false);
        assert!(gates.iter().any(|g| g.gate_id == "build-orchestration"));
    }
    let script_changes = [
        "scripts/kagiroi_dev_cycle.py",
        "scripts/kagiroi_guest_slot.py",
        "scripts/kagiroi_lane_status.py",
        "scripts/kagiroi_dawn_security_key.py",
        DAWN_SECURITY_KEY,
        "scripts/kagiroi_process_identity.py",
        "scripts/tests/kagiroi_process_identity_test.py",
    ];
    let added_commands = &script_changes[..3];
    let ordinary_edits = &script_changes[3..];
    let tracked_additions = with_kinds(&script_changes, ordinary_edits, added_commands, false);
    assert!(
        tracked_additions
            .iter()
            .any(|g| g.gate_id == "kagiroi_development_commands_test")
    );
    assert!(
        !tracked_additions
            .iter()
            .any(|g| g.gate_id == "build-orchestration")
    );
    assert!(
        with_kinds(&[DAWN_SECURITY_KEY], &[], &[DAWN_SECURITY_KEY], false)
            .iter()
            .any(|g| g.gate_id == "build-orchestration")
    );
    let sources = planned(&script_changes, &script_changes, false);
    for id in [
        "kagiroi_development_commands_test",
        "test_kagiroi_dawn_security_key",
        "build-process-custodian-protocol",
    ] {
        assert_eq!(
            sources.iter().filter(|g| g.gate_id == id).count(),
            1,
            "{id}"
        );
    }
    assert!(!sources.iter().any(|g| g.gate_id == "build-orchestration"));
    let mixed = [DAWN_SECURITY_KEY, DAWN_CALLBACK];
    assert_eq!(
        planned(&mixed, &mixed, false)
            .iter()
            .filter(|g| crate::orchestration_suites::script(&g.gate_id).is_some())
            .count(),
        2
    );
    let shared = [DAWN_SECURITY_KEY, "scripts/kagiroi_host_gate_unittest.py"];
    for gates in [
        planned(&mixed, &[DAWN_CALLBACK], false),
        planned(&mixed, &mixed, true),
        planned(&shared, &shared, false),
    ] {
        assert!(gates.iter().any(|g| g.gate_id == "build-orchestration"));
        assert!(
            gates
                .iter()
                .all(|g| crate::orchestration_suites::script(&g.gate_id).is_none())
        );
    }
}

#[test]
fn unchanged_matrix_skips_only_the_manifest_obligation() {
    use crate::fault_matrix_gate::{FAULT_MATRIX_GATES, fault_matrix_gate};
    let manifest = current_manifest();
    let select = |paths: &[&str], digest: Value, full| {
        let mut opt = args();
        opt.full = full;
        let rows: Vec<_> = paths
            .iter()
            .map(|p| crate::impact_manifest::manifest_classification_for_path(p, &manifest))
            .collect();
        let impact = json!({"classifications":rows, "changed_paths":paths, "manifest":manifest.report,
            "diff_source":{"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
                "stable_source_generation":"g","source_generation_stable":true,"tracked_diff":{
                    "source":crate::impact_manifest::TRACKED_DIFF_SOURCE, "path_count":paths.len(),
                    "modified_regular_paths":paths,"acceptance_eligible":true,
                    "unchanged_fault_matrix":{"base_blob":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","manifest_digest":digest}}}});
        invalidated_gate_specs(&opt, &impact)
    };
    let digest = manifest.report["manifest_digest"].clone();
    let path = IMPACT_MANIFEST_PATH;
    let count = |vs: &[GateSpec]| {
        vs.iter()
            .filter(|g| fault_matrix_gate(&g.command).is_some())
            .count()
    };
    let focused = select(&[path], digest.clone(), false);
    assert_eq!(count(&focused), 0);
    assert!(
        focused
            .iter()
            .any(|g| g.command.contains("xtask impact_manifest"))
    );
    for (paths, digest, full) in [
        (vec![path], Value::Null, false),
        (vec![path], digest.clone(), true),
        (
            vec![path, "crates/kagiroi_host_admission/src/lib.rs"],
            digest,
            false,
        ),
    ] {
        assert_eq!(
            count(&select(&paths, digest, full)),
            FAULT_MATRIX_GATES.len()
        );
    }
}

#[test]
fn a_joint_forecast_recomputes_document_policy_instead_of_adding_individual_counts() {
    let manifest = current_manifest();
    let paths = ["docs/goal.md", "libraryOS/displayos/src/browser_words.rs"];
    let rows =
        paths.map(|p| crate::impact_manifest::manifest_classification_for_path(p, &manifest));
    let mixed = forecast_tracked_edits(&rows).unwrap();
    let doc = forecast_tracked_edit(&rows[0]).unwrap();
    assert!(doc.iter().all(|g| g.isolated));
    assert!(mixed.iter().any(|g| !g.isolated));
    assert!(
        doc.iter()
            .all(|old| mixed.iter().all(|new| old.id != new.id))
    );
    let impact = json!({"classifications": rows, "changed_paths": paths,
        "diff_source":{"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
          "stable_source_generation":"g","source_generation_stable":true,
          "tracked_diff":{"source":crate::impact_manifest::TRACKED_DIFF_SOURCE,
              "acceptance_eligible":true,"modified_regular_paths":paths,"added_regular_paths":[],"path_count":2}}});
    let real = invalidated_gate_specs_for_execution(&args(), &impact, true);
    assert_eq!(
        mixed.iter().map(|g| &g.id).collect::<Vec<_>>(),
        real.iter().map(|g| &g.gate_id).collect::<Vec<_>>()
    );
    assert!(forecast_tracked_edits(&[]).is_none());
    assert!(forecast_tracked_edits(&[rows[0].clone(), rows[0].clone()]).is_none());
    assert!(
        forecast_tracked_edits(
            &(0..33)
                .map(|n| json!({"path":n.to_string()}))
                .collect::<Vec<_>>()
        )
        .is_none()
    );
}

#[test]
fn forecast_matches_observed_single_edits_without_affecting_an_unobserved_plan() {
    let manifest = current_manifest();
    for path in [
        "docs/goal.md",
        "scripts/build_compat_rootfs.py",
        "kernel/tests/bell.rs",
        "libraryOS/displayos/src/browser_words.rs",
        "apps/codex_app_server/src/host.rs",
        "crates/kagiroi_task_runtime/tests/agent_task.rs",
    ] {
        let row = crate::impact_manifest::manifest_classification_for_path(path, &manifest);
        let mut impact = json!({"classifications": [row], "changed_paths": [path]});
        let before = invalidated_gate_specs_for_execution(&args(), &impact, true);
        let forecast = forecast_tracked_edit(&row).expect("nonempty forecast");
        if path == "docs/goal.md" {
            assert!(!before.iter().any(|g| g.command == ISOLATED_DOC_GOVERNANCE));
        }
        impact["diff_source"] = json!({"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
          "stable_source_generation":"g","source_generation_stable":true,
          "tracked_diff":{"source":crate::impact_manifest::TRACKED_DIFF_SOURCE,
              "acceptance_eligible":true,"modified_regular_paths":[path],"added_regular_paths":[],"path_count":1}});
        let gates = invalidated_gate_specs_for_execution(&args(), &impact, true);
        let inside = gates
            .iter()
            .filter(|g| crate::gate_executor::seatbelt_cargo_args(&g.command).is_some())
            .count();
        let predicted = forecast.iter().filter(|g| g.isolated).count();
        assert_eq!(
            (predicted, forecast.len() - predicted),
            (inside, gates.len() - inside),
            "{path}"
        );
        for (hint, gate) in forecast.iter().zip(&gates) {
            assert_eq!(hint.id, gate.gate_id, "{path}");
            assert_eq!(
                hint.isolated,
                crate::gate_executor::seatbelt_cargo_args(&gate.command).is_some(),
                "{path}"
            );
        }
    }
    assert_eq!(forecast_tracked_edit(&json!({})), None);
    assert_eq!(
        forecast_tracked_edit(&xtask_test_classification("a.txt", "preflight-only")),
        None
    );
}

#[test]
fn forecast_package_exposes_only_a_bounded_cargo_test_or_check_name() {
    let name = "a-9_".repeat(16);
    for verb in ["test", "check"] {
        let cmd = format!("cargo {verb} --package {name} --lib");
        assert_eq!(forecast_package(&cmd).as_deref(), Some(name.as_str()));
    }
    for command in [
        "cargo run --package xtask",
        "cargo test --package",
        "cargo test --package ",
        "cargo test --package pkg/name",
        "cargo test --package name.other",
        "cargo check --package 名前",
        "cargo check --workspace",
        "cargo test -- --package hidden",
        &format!("cargo test --package {name}X"),
    ] {
        assert_eq!(forecast_package(command), None, "{command}");
    }
}

#[test]
fn document_gate_requires_the_whole_observed_diff_and_isolated_execution() {
    let doc = "docs/plans/external-ai-v5.1-implementation-instructions.md";
    let code = "xtask/src/main.rs";
    let row = crate::impact_manifest::manifest_classification_for_path(doc, &current_manifest());
    let impact = json!({
        "classifications":[row], "changed_paths":[doc],
        "diff_source":{"acceptance_eligible":true,"generation_before":"g","generation_after":"g",
            "stable_source_generation":"g","source_generation_stable":true,
            "tracked_diff":{"source":crate::impact_manifest::TRACKED_DIFF_SOURCE,
                "acceptance_eligible":true,"modified_regular_paths":[doc],"added_regular_paths":[],"path_count":1}}
    });
    let isolated = |value: &Value, enabled| {
        invalidated_gate_specs_for_execution(&args(), value, enabled)
            .into_iter()
            .filter(|gate| gate.command == ISOLATED_DOC_GOVERNANCE)
            .count()
    };
    assert_eq!(isolated(&impact, true), 1);
    assert_eq!(isolated(&impact, false), 0);
    let mut deleted = impact.clone();
    let inventory = &mut deleted["diff_source"]["tracked_diff"];
    inventory["modified_regular_paths"] = json!([]);
    inventory["deleted_regular_paths"] = json!([doc]);
    assert_eq!(isolated(&deleted, true), 1);
    assert_eq!(isolated(&deleted, false), 0);
    deleted["diff_source"]["tracked_diff"]["added_regular_paths"] = json!([doc]);
    assert_eq!(isolated(&deleted, true), 0);
    let mut mixed = impact.clone();
    mixed["changed_paths"] = json!([doc, code]);
    assert_eq!(isolated(&mixed, true), 0);
    mixed["classifications"].as_array_mut().unwrap().push(
        crate::impact_manifest::manifest_classification_for_path(code, &current_manifest()),
    );
    assert_eq!(isolated(&mixed, true), 0);
    let mut unobserved = impact;
    unobserved["diff_source"]["source_generation_stable"] = json!(false);
    assert_eq!(isolated(&unobserved, true), 0);
}

#[test]
fn after_a_failure_only_confirmed_independent_gates_run() {
    assert_eq!(
        next_gate_after_failure(CARGO_TEST, ROOMY, 60_000),
        NextGate::Run
    );
    assert_eq!(
        next_gate_after_failure("cargo fmt --check", ROOMY, 60_000),
        NextGate::Run
    );
    let host_gate = "cargo run --package xtask -- autogenesis host-gate --gate-id doc-lint";
    assert_eq!(
        next_gate_after_failure(host_gate, ROOMY, 60_000),
        NextGate::Stop("GATE_STOP_INDEPENDENCE_UNCONFIRMED")
    );
    for command in [
        "exit 7",
        "out/broker/bin/kagiroi-broker --check-instructions",
        "cargo test --package a; touch marker",
        "cargo build --package a",
    ] {
        assert_eq!(
            next_gate_after_failure(command, ROOMY, 60_000),
            NextGate::Stop("GATE_STOP_INDEPENDENCE_UNCONFIRMED"),
            "{command}"
        );
    }
    assert_eq!(
        next_gate_after_failure(
            CARGO_TEST,
            RunBudget {
                total_ms: 100_000,
                elapsed_ms: 50_000
            },
            60_000
        ),
        NextGate::Stop("GATE_STOP_RUN_BUDGET_EXHAUSTED")
    );
}

#[test]
fn boundary_binding_artifact_and_nested_reasons_stop() {
    let host = host_test_failure();
    for reason in [
        "PROCESS_EXIT_CONTRACT_NOT_ALLOWLISTED",
        CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON,
        "CHILD_COMPLETION_CONTRACT_INVALID",
        "CHILD_EXECUTION_NONCE_MISMATCH",
        "CHILD_PRODUCER_RUN_ID_MISMATCH",
        "CHILD_HOST_GATE_STATE_MISMATCH",
        "CHILD_EVIDENCE_LANE_MISMATCH",
        "CHILD_EVIDENCE_CLASS_MISMATCH",
        "CHILD_EVIDENCE_ROLE_MISMATCH",
        "CHILD_EVIDENCE_STRICTNESS_MISMATCH",
        "CHILD_EVIDENCE_VERDICT_SCOPE_MISMATCH",
    ] {
        assert_eq!(
            collect(&host, &verdict(reason, None)),
            GateContinuation::Stop("GATE_STOP_EXECUTION_BOUNDARY"),
            "{reason}"
        );
    }
    for reason in [
        "STALE_SOURCE_GENERATION",
        "STALE_CHILD_SOURCE_GENERATION",
        "CHILD_SUBJECT_DIGEST_MISMATCH",
        ISOLATED_CANDIDATE_TREE_CHANGED_REASON,
    ] {
        assert_eq!(
            collect(&host, &verdict(reason, None)),
            GateContinuation::Stop("GATE_STOP_SOURCE_CHANGED"),
            "{reason}"
        );
    }
    // Artifact defects and unknown or helper-derived reasons are not ordinary
    // failures in the first version.
    for reason in [
        "CHILD_TYPED_ARTIFACT_MISSING",
        "CHILD_TYPED_ARTIFACT_MALFORMED",
        "CHILD_TYPED_ARTIFACT_SCHEMA_MISMATCH",
        "CHILD_TYPED_ARTIFACT_NOT_REFRESHED",
        "CHILD_TYPED_ARTIFACT_BLOCKED",
        "CHILD_TYPED_ARTIFACT_EXPECTATION_MISSING",
        "CHILD_EVIDENCE_VERDICT_INVALID",
        "CHILD_HOST_GATE_VALIDATOR_NOT_EXECUTED",
        "CHILD_OUTPUT_LIMIT_EXCEEDED",
        "SOMETHING_NEW",
    ] {
        assert_eq!(
            collect(&host, &verdict(reason, None)),
            GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE"),
            "{reason}"
        );
    }
    // A blocked receipt keeps its inner reason: a boundary or source anomaly
    // inside is not rounded to an ordinary test failure.
    assert_eq!(
        collect(
            &host,
            &verdict(
                "CHILD_TYPED_ARTIFACT_BLOCKED",
                Some("CHILD_EVIDENCE_LANE_MISMATCH")
            )
        ),
        GateContinuation::Stop("GATE_STOP_EXECUTION_BOUNDARY")
    );
    assert_eq!(
        collect(
            &host,
            &verdict("CHILD_PROCESS_EXIT_FAILED", Some("STALE_SOURCE_GENERATION"))
        ),
        GateContinuation::Stop("GATE_STOP_SOURCE_CHANGED")
    );
    // A typed test failure needs its validated inner receipt.
    assert_eq!(
        collect(&host, &verdict("CHILD_PROCESS_EXIT_FAILED", None)),
        GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE")
    );
    assert_eq!(
        collect(
            &host,
            &verdict(
                "CHILD_PROCESS_EXIT_FAILED",
                Some("TEST_EXECUTION_REPORT_INVALID")
            )
        ),
        GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE")
    );
    // A non-cargo or host-gate command is never an ordinary failure.
    assert_eq!(
        collect(
            &GateExecutionFacts {
                command: "out/broker/bin/kagiroi-broker --check-instructions",
                completion_contract: "process_exit",
                expected_artifact_schema: None,
                ..host
            },
            &verdict("CHILD_PROCESS_EXIT_FAILED", None)
        ),
        GateContinuation::Stop("GATE_STOP_NOT_ORDINARY_FAILURE")
    );
    // An accepted verdict with a blocking reason is contradictory.
    assert_eq!(
        collect(
            &host,
            &ValidatedChildVerdict {
                accepted: true,
                blocking_reason: "CHILD_PROCESS_EXIT_FAILED",
                evidence_blocking_reason: None,
            }
        ),
        GateContinuation::Stop("GATE_STOP_OBSERVATION_INCONSISTENT")
    );
}

#[test]
fn cargo_test_filter_rejects_unfiltered_and_harness_only_arguments() {
    assert_eq!(cargo_test_filter("cargo test --package xtask"), None);
    assert_eq!(
        cargo_test_filter("cargo test --package xtask -- --nocapture"),
        None
    );
    assert_eq!(
        cargo_test_filter("cargo test --package xtask --features proof"),
        None
    );
    assert_eq!(
        cargo_test_filter("cargo test --package=xtask cmd::run::tests -- --nocapture"),
        Some("cmd::run::tests")
    );
    assert_eq!(
        cargo_test_filter("cargo test -p xtask autogenesis"),
        Some("autogenesis")
    );
}

#[test]
fn an_isolated_run_leaves_the_tests_that_need_the_machine_by_name() {
    check_isolation_split(
        "libraryOS/displayos/src/browser_words.rs",
        "cargo test --package displayos --tests",
    );
    check_isolation_split(
        "web/dawn-wasm/tests/full-boot-fixture.py",
        "cargo test --package xtask browser_full_boot",
    );
}

#[test]
fn isolated_xtask_filters_are_not_absorbed_by_the_host_only_full_suite() {
    use crate::gate_executor::seatbelt_cargo_args;
    let manifest = current_manifest();
    let script = "scripts/build_compat_rootfs.py";
    let fixture = "web/dawn-wasm/tests/full-boot-fixture.py";
    let row = |path| crate::impact_manifest::manifest_classification_for_path(path, &manifest);
    let impact = json!({"classifications": [row(script), row(fixture)]});
    let plan = |isolated| {
        invalidated_gate_specs_for_execution(&args(), &impact, isolated)
            .into_iter()
            .map(|gate| (gate.command.clone(), gate))
            .collect::<BTreeMap<_, _>>()
    };
    let native = plan(false);
    let lane = plan(true);
    let filter = "cargo test --package xtask browser_full_boot";
    assert!(!native.contains_key(filter));
    assert_eq!(
        native[FULL_XTASK_TEST_COMMAND].changed_paths,
        [script, fixture]
    );
    assert_eq!(lane[FULL_XTASK_TEST_COMMAND].changed_paths, [script]);
    assert!(lane[FULL_XTASK_TEST_COMMAND].invalidated);
    assert!(seatbelt_cargo_args(FULL_XTASK_TEST_COMMAND).is_none());
    for (suffix, starts) in [
        ("--skip outside_isolation", true),
        ("outside_isolation", false),
    ] {
        let command = format!("{filter} -- {suffix}");
        assert_eq!(lane[&command].changed_paths, [fixture]);
        assert!(lane[&command].invalidated);
        assert_eq!(seatbelt_cargo_args(&command).is_some(), starts);
    }
    assert!(lane.contains_key(FULL_CONTRACT_CHECKS_TEST_COMMAND));
    let forecast = forecast_tracked_edit(&row(script)).unwrap();
    assert!(forecast.contains(&ForecastGate {
        id: gate_id_for_command(FULL_XTASK_TEST_COMMAND),
        isolated: false,
        package: Some("xtask".into()),
    }));
    assert!(forecast.contains(&ForecastGate {
        id: gate_id_for_command(FULL_CONTRACT_CHECKS_TEST_COMMAND),
        isolated: true,
        package: Some("kagiroi_contract_checks".into()),
    }));
}

#[test]
fn a_host_only_xtask_filter_does_not_subsume_an_isolated_subset() {
    let broad = "cargo test --package xtask autogenesis";
    let narrow =
        "cargo test --package xtask cmd::autogenesis::development_cycle::failed_archive::tests";
    let impact = json!({"classifications": [
        xtask_test_classification("first.txt", broad),
        xtask_test_classification("second.txt", narrow),
    ]});
    let commands = |isolated| {
        invalidated_gate_specs_for_execution(&args(), &impact, isolated)
            .into_iter()
            .map(|gate| gate.command)
            .collect::<BTreeSet<_>>()
    };
    let native = commands(false);
    let lane = commands(true);
    assert!(native.contains(broad));
    assert!(!native.contains(narrow));
    assert!(lane.contains(broad));
    assert!(lane.contains(narrow));
}

#[test]
fn isolation_keeps_all_server_targets_and_both_halves_of_the_library() {
    use crate::gate_executor::seatbelt_cargo_args;
    let impact = json!({"classifications": [
        crate::impact_manifest::manifest_classification_for_path(
            "apps/codex_app_server/src/host.rs", &current_manifest())
    ]});
    let commands = |isolated| {
        invalidated_gate_specs_for_execution(&args(), &impact, isolated)
            .into_iter()
            .map(|gate| (gate.command.clone(), gate))
            .collect::<BTreeMap<_, _>>()
    };
    let prefix = "cargo test --package codex_app_server --features host-runtime";
    let http = "--test host_api --test resident_http";
    let whole = format!("{prefix} --lib {http}");
    let native = commands(false);
    let isolated = commands(true);
    assert!(native.contains_key(&whole));
    assert!(!isolated.contains_key(&whole));
    assert_eq!(isolated.len(), native.len() + 2);
    for (command, starts) in [
        (format!("{prefix} --lib -- --skip outside_isolation"), true),
        (format!("{prefix} --lib -- outside_isolation"), false),
        (format!("{prefix} {http}"), false),
    ] {
        assert_eq!(seatbelt_cargo_args(&command).is_some(), starts);
        assert_eq!(
            isolated[&command].changed_paths,
            native[&whole].changed_paths
        );
        assert_eq!(isolated[&command].invalidated, native[&whole].invalidated);
        assert_eq!(isolated[&command].gate_id, gate_id_for_command(&command));
    }
    assert!(seatbelt_cargo_args(&format!("{prefix} {http} --quiet")).is_some());
}

fn check_isolation_split(path: &str, whole: &str) {
    use crate::gate_executor::cargo_gate_args;
    let impact = json!({"classifications": [
        crate::impact_manifest::manifest_classification_for_path(path, &current_manifest())
    ]});
    let commands = |isolated| {
        invalidated_gate_specs_for_execution(&args(), &impact, isolated)
            .into_iter()
            .map(|gate| (gate.command.clone(), gate))
            .collect::<BTreeMap<_, _>>()
    };
    let (host, lane) = (commands(false), commands(true));
    let (others, module) = (
        format!("{whole} -- --skip outside_isolation"),
        format!("{whole} -- outside_isolation"),
    );
    // On the host nothing changes: one gate with all of them.
    assert!(host.contains_key(whole));
    assert!(
        !host
            .keys()
            .any(|command| command.contains("outside_isolation"))
    );
    // In the lane both parts are gates of the plan, and only one can start.
    assert!(!lane.contains_key(whole));
    assert_eq!(lane.len(), host.len() + 1);
    for part in [&others, &module] {
        assert_eq!(lane[part].changed_paths, host[whole].changed_paths);
        assert_eq!(lane[part].invalidated, host[whole].invalidated);
        assert_eq!(lane[part].gate_id, gate_id_for_command(part));
    }
    assert!(cargo_gate_args(&others).is_some());
    assert_eq!(cargo_gate_args(&module), None);
    for command in host.keys().filter(|command| *command != whole) {
        assert!(lane.contains_key(command), "{command}");
    }
}

#[test]
fn only_what_was_left_outside_the_isolation_is_told_apart_from_a_failure() {
    let passed = json!({"acceptance_eligible": true, "process_executed": true, "blocking_reason": "not_applicable"});
    let left = json!({"acceptance_eligible": false, "process_executed": false,
        "blocking_reason": CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON});
    let failed = json!({"acceptance_eligible": false, "process_executed": true,
        "blocking_reason": "CHILD_PROCESS_EXIT_FAILED"});
    let mut started = left.clone();
    started["process_executed"] = json!(true);
    let only = |all: &[&Value]| {
        let all = all.iter().copied().cloned().collect::<Vec<_>>();
        only_gates_left_outside_isolation(&all, |m| m["acceptance_eligible"] == true)
    };
    assert!(only(&[&passed, &left]));
    assert!(only(&[&left, &passed, &left]));
    for other in [
        vec![],
        vec![&passed],
        vec![&left],
        vec![&passed, &left, &failed],
        vec![&passed, &failed],
        vec![&passed, &started],
    ] {
        assert!(!only(&other), "{other:?}");
    }
}

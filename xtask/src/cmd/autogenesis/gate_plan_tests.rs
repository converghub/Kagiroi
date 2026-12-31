use super::*;
use std::collections::BTreeSet;

#[test]
fn split_contract_checks_record_the_manifest_verified_by_the_observer() {
    use autogenesis_core::gate_plan::{
        FULL_CONTRACT_CHECKS_TEST_COMMAND, split_audited_contract_check_targets,
    };

    let impact = json!({"classifications": [{
        "path": "crates/kagiroi_contract_checks/README.md",
        "class": "source",
        "baseline_effect": "impact-review-required",
        "verification": FULL_CONTRACT_CHECKS_TEST_COMMAND
    }]});
    let input = gate_plan_input(&args());
    let full = invalidated_gate_specs(&input, &impact);
    let targets = split_audited_contract_check_targets(full, &input);
    assert_eq!(targets.len(), 2);
    let expected = format!("manifest_sha256={}", target_inventory::MANIFEST_SHA);
    for target in targets {
        let pins: Vec<_> = target
            .invalidation_reasons
            .iter()
            .flat_map(|reason| reason.split(';'))
            .filter(|field| field.starts_with("manifest_sha256="))
            .collect();
        assert_eq!(pins, [expected.as_str()], "{}", target.command);
    }
}

#[test]
fn failed_gate_output_is_bounded_escaped_and_diagnostic_only() {
    let mut stderr = vec![b'x'; FAILED_GATE_OUTPUT_TAIL_BYTES + 11];
    stderr.extend_from_slice(b"\xff\x1b[2J\nerror: missing tool\n");
    let verdict = json!({
        "blocked": true,
        "gate_id": "cargo-check-example",
        "producer_run_id": "run-example",
        "blocking_reason": "CHILD_PROCESS_EXIT_FAILED",
    });
    let mut stdout = b"test module::case ... FAILED\n    app::unrelated_helper\n".to_vec();
    stdout.extend(vec![b'x'; FAILED_GATE_OUTPUT_TAIL_BYTES]);
    let diagnostic = failed_gate_output_diagnostic(&verdict, &stdout, &stderr).unwrap();
    assert_eq!(diagnostic["failed_tests"], json!(["module::case"]));
    assert!(
        !diagnostic["stdout"]["tail"]
            .as_str()
            .unwrap()
            .contains("module::case")
    );
    let diagnostic = failed_gate_output_diagnostic(&verdict, b"", &stderr).unwrap();
    assert_eq!(diagnostic["role"], "diagnostic_fallback");
    assert_eq!(diagnostic["acceptance_eligible"], false);
    assert_eq!(diagnostic["release_proof"], false);
    assert_eq!(diagnostic["producer_run_id"], "run-example");
    assert_eq!(diagnostic["stderr"]["observed_bytes"], stderr.len());
    assert_eq!(
        diagnostic["stderr"]["omitted_prefix_bytes"],
        stderr.len() - FAILED_GATE_OUTPUT_TAIL_BYTES,
    );
    assert!(
        diagnostic["stderr"]["tail"]
            .as_str()
            .unwrap()
            .ends_with("error: missing tool\n")
    );
    let encoded = diagnostic.to_string();
    assert!(!encoded.contains('\x1b'));
    assert!(!encoded.contains('\n'));
    assert_eq!(diagnostic["stdout"]["omitted_prefix_bytes"], 0);
    assert_eq!(diagnostic["stdout"]["tail"], "");
    assert_eq!(verdict["blocked"], true);
}

const TEST_GENERATION: &str =
    "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const TEST_PLAN_DIGEST: &str =
    "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const TEST_EXECUTION_NONCE: &str =
    "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";
const TEST_PARENT_RUN_ID: &str = "gate-plan-test-execution";

#[test]
fn a_supplied_generation_skips_the_nested_probe_and_a_missing_one_recomputes() {
    let calls = std::cell::Cell::new(0_u32);
    let feedback = gate_plan_source_generation_with_probe(Some(TEST_GENERATION), || {
        calls.set(calls.get() + 1);
        Ok("unexpected".to_string())
    })
    .expect("prevalidated feedback generation");
    assert_eq!(feedback, TEST_GENERATION);
    assert_eq!(calls.get(), 0);

    let full = gate_plan_source_generation_with_probe(None, || {
        calls.set(calls.get() + 1);
        Ok(TEST_GENERATION.to_string())
    })
    .expect("full lane probe");
    assert_eq!(full, TEST_GENERATION);
    assert_eq!(calls.get(), 1);
    assert!(
        gate_plan_source_generation_with_probe(Some(""), || {
            panic!("invalid feedback generation must fail before probing")
        })
        .is_err()
    );
}

#[test]
fn development_cycle_gate_plan_rejects_foreign_inventory_before_io() {
    let directory = tempfile::tempdir().expect("tempdir");
    let mut args = args();
    args.artifact_dir = directory.path().join("gate-plan");
    let inventory = ImpactInventory {
        source_generation: TEST_GENERATION.to_string(),
        git: Value::Null,
        changed_paths: Vec::new(),
        diff_source: Value::Null,
    };
    let wrong = "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    assert!(
        run_gate_plan_for_development_cycle(
            &args,
            wrong,
            &inventory,
            "test-cycle",
            GateReuseMode::Enabled,
        )
        .is_err()
    );
    assert!(
        !args.artifact_dir.exists(),
        "a rejected inventory creates no gate-plan artifact"
    );
}

fn args() -> GatePlanArgs {
    GatePlanArgs {
        verification_stage: None,
        base: "HEAD".to_string(),
        target: None,
        full: false,
        artifact_dir: PathBuf::from("out/test/gate-plan"),
        run_invalidated: false,
        strict: false,
        isolated_candidate_execution: None,
    }
}

fn accepted_test_diff_source() -> Value {
    json!({
        "generation_before": "test-source-generation",
        "generation_after": "test-source-generation",
        "stable_source_generation": "test-source-generation",
        "source_generation_stable": true,
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable"
    })
}

#[test]
fn explicit_gate_deadline_override_keeps_existing_bounds() {
    let gate = json!({"estimated_ms": 30_000});
    for (override_seconds, expected_seconds) in [
        (None, 150),
        (Some("1"), 1),
        (Some("3600"), 3600),
        (Some("0"), 150),
        (Some("3601"), 150),
        (Some("invalid"), 150),
        (Some("-1"), 150),
        (Some("18446744073709551616"), 150),
    ] {
        assert_eq!(
            gate_execution_deadline_with_override(&gate, override_seconds),
            Duration::from_secs(expected_seconds),
        );
    }
}

#[test]
fn a_merge_inventory_can_be_previewed_without_executing_it() {
    let mut candidate = args();
    candidate.verification_stage = Some("merge".into());
    candidate.run_invalidated = false;
    assert!(validate_gate_plan_args(&candidate).is_ok());
    candidate.strict = true;
    assert!(validate_gate_plan_args(&candidate).is_err());
    candidate.strict = false;
    candidate.verification_stage = Some("development".into());
    assert!(validate_gate_plan_args(&candidate).is_err());
}

#[test]
fn gate_args_reject_the_retired_artifact_root() {
    let mut canonical_args = args();
    assert!(validate_gate_plan_args(&canonical_args).is_ok());
    canonical_args.artifact_dir = PathBuf::from("out/reactor");
    assert!(validate_gate_plan_args(&canonical_args).is_err());
    canonical_args.artifact_dir = PathBuf::from("out");
    assert!(validate_gate_plan_args(&canonical_args).is_err());
    canonical_args.artifact_dir =
        PathBuf::from("out/reactor/development-feedback-v1/generations/test/gate-plan-feedback-v1");
    assert!(validate_gate_plan_args(&canonical_args).is_err());
    canonical_args.artifact_dir = PathBuf::from(
        "out/reactor/other/../development-feedback-v1/generations/test/gate-plan-feedback-v1",
    );
    assert!(validate_gate_plan_args(&canonical_args).is_err());
}

#[cfg(unix)]
#[test]
fn gate_plan_symlinked_canonical_ancestor_resolves_as_retired_root_parent() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir().expect("tempdir");
    let out = directory.path().join("out");
    let quarantine = out.join("reactor/development-feedback-v1");
    fs::create_dir_all(&quarantine).expect("quarantine");
    let alias = directory.path().join("gate-root-alias");
    symlink(&out, &alias).expect("ancestor alias");
    let resolved_alias = resolve_gate_path_from_existing_ancestor(&alias).expect("resolved alias");
    let resolved_quarantine =
        resolve_gate_path_from_existing_ancestor(&quarantine).expect("resolved quarantine");
    assert!(resolved_quarantine.starts_with(resolved_alias));
}

#[test]
fn gate_plan_maps_docs_paths_to_minimal_docs_gates() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["docs/ops/runbooks/autogenesis-xtask-cli.md".to_string()],
        accepted_test_diff_source(),
    );
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);

    let report = gate_plan_report_value(&args(), &git, &impact, &selection, &invalidation);
    let gate_ids = report["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gate| gate["gate_id"].as_str().unwrap().to_string())
        .collect::<BTreeSet<_>>();

    assert!(!gate_ids.contains("preflight-fast-interactive"));
    assert!(gate_ids.contains("docs-doc-index"));
    assert!(gate_ids.contains("docs-doc-lint"));
    assert!(gate_ids.contains("boundary-policy"));
    assert!(!gate_ids.contains("cargo-test"));
    assert_eq!(
        report["scheduler"]["scheduler_plan"],
        "sequential repo-global singleflight; identical actions join through BuildFlightBrokerV1"
    );
}

#[test]
fn impact_manifest_kernel_abi_gates_cover_production_and_host_tests() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let expected = BTreeSet::from([
        "cargo check --workspace",
        "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target aarch64-unknown-none",
        "cargo check --package kagiroi_kernel --bin kagiroi_kernel --features kernel-build --target x86_64-unknown-none",
        "cargo test --package kagiroi_kernel --lib --tests",
    ]);
    for path in [
        "kernel/src/arch/aarch64/entry.rs",
        "kernel/src/storage/boot_open.rs",
        "kernel/src/storage/boot_view_runtime.rs",
        "kernel/src/compat/linux/public_rootfs.rs", // removal against the former layout
        "kernel/tests/ephemeral_private_file.rs",
        "abi/src/klog2.rs",
        "abi/src/storage/workspace_image.rs",
        "abi/src/linux_workspace.rs",
    ] {
        // Use the tracked manifest and the production planner: a fixture
        // containing the desired commands would hide a stale kernel rule.
        let impact = autogenesis_impact_report_from_paths(
            &git,
            "fixture",
            vec![path.to_string()],
            accepted_test_diff_source(),
        );
        assert_eq!(impact["acceptance_eligible"], true, "{path}");
        let classification = &impact["classifications"][0];
        assert_eq!(classification["requires_live"], true, "{path}");
        assert_eq!(
            classification["baseline_effect"], "boot-and-all-runtime-baselines-invalid",
            "{path}"
        );
        assert_eq!(
            classification["live_evidence_contract"], "kagiroi.autogenesis.dev_loop_closeout.v1",
            "{path}"
        );
        let mut expected = expected.clone();
        if matches!(
            path,
            "abi/src/storage/workspace_image.rs" | "abi/src/linux_workspace.rs"
        ) {
            expected.insert("cargo test --package abi --lib");
        }
        for full in [false, true] {
            let mut gate_args = args();
            gate_args.full = full;
            let gates = invalidated_gate_specs(&gate_plan_input(&gate_args), &impact);
            let commands = gates
                .iter()
                .map(|gate| gate.command.as_str())
                .collect::<BTreeSet<_>>();
            assert!(
                expected.is_subset(&commands),
                "{path} full={full}: {commands:?}"
            );
            if !full {
                let mut expected = expected.clone();
                let feedback = typed_host_gate_command(
                    "kernel-source-inventory",
                    &gate_plan_input(&gate_args),
                );
                if path.starts_with("kernel/src/") {
                    expected.insert(feedback.as_str());
                }
                // 311beca24: a changed product Rust source (not a `/tests/`
                // file) also selects the localized compile-input consumer audit.
                if path.ends_with(".rs") && !path.contains("/tests/") {
                    expected.insert(autogenesis_core::gate_plan::COMPILE_INPUT_AUDIT_COMMAND);
                }
                // #239: `kernel/tests/*.rs` is a Cargo test target of the
                // kernel package, so it also selects boundary-policy.
                let boundary =
                    typed_host_gate_command("boundary-policy", &gate_plan_input(&gate_args));
                if path == "kernel/tests/ephemeral_private_file.rs" {
                    expected.insert(boundary.as_str());
                }
                // #239: every Rust source and Cargo manifest also runs the
                // cross-package input guard.
                if path.ends_with(".rs") || path.ends_with("Cargo.toml") {
                    expected.insert(
                        autogenesis_core::gate_plan::CROSS_PACKAGE_INPUT_GUARD_OBLIGATION
                            .verification,
                    );
                }
                assert_eq!(commands, expected, "{path}");
            }
            for gate in gates
                .iter()
                .filter(|gate| expected.contains(gate.command.as_str()))
            {
                assert!(gate.changed_paths.contains(&path.to_string()), "{path}");
                assert!(!gate.release_required, "{path}");
                if matches!(
                    gate.command.as_str(),
                    "cargo test --package kagiroi_kernel --lib --tests"
                        | "cargo test --package abi --lib"
                ) {
                    assert_eq!(gate.completion_contract, "typed_artifact");
                    assert_eq!(
                        gate.expected_artifact_schema.as_deref(),
                        Some(HOST_TEST_GATE_SCHEMA)
                    );
                }
            }
        }
    }
}

#[test]
fn failed_gate_defers_remaining_requirements_without_accepting_partial_success() {
    let plan = json!({"gates": [
        {"gate_id":"failed", "invalidated":true},
        {"gate_id":"later", "invalidated":true},
    ]});
    let failed = vec![json!({"gate_id":"failed", "acceptance_eligible":false, "elapsed_ms":12})];
    assert_eq!(
        gate_execution_set_verdict(2, &failed, false),
        (false, "INVALIDATED_GATE_FAILED")
    );
    let report = gate_timing_report_value(&plan, failed, true, "INVALIDATED_GATE_FAILED");
    assert_eq!(report["deferred_gate_ids"], json!(["later"]));
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["release_proof"], false);
    let partial_success = vec![json!({"gate_id":"failed", "acceptance_eligible":true})];
    assert_eq!(
        gate_execution_set_verdict(2, &partial_success, false),
        (false, "INVALIDATED_GATE_EXECUTION_COUNT_MISMATCH")
    );
}

#[cfg(unix)]
#[test]
fn isolated_execution_never_runs_a_gate_it_cannot_isolate_on_the_host() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("host-effect");
    let quoted = format!("'{}'", marker.to_string_lossy().replace('\'', "'\\''"));
    let plan = json!({"plan_input_digest": TEST_PLAN_DIGEST, "gates": [
        {"gate_id":"host-shell", "invalidated":true, "command":format!("printf ran > {quoted}"), "completion_contract":"process_exit"},
        {"gate_id":"late", "invalidated":true, "command":"cargo test --package late", "completion_contract":"process_exit"},
    ]});
    let source = workspace_generation().unwrap();
    let measurements = run_invalidated_gate_commands_with_policy(
        &plan,
        root.path(),
        &source,
        Some(CandidateExecution::SeatbeltCargo),
        None,
        GateExecutionPolicy::StopAfterFirstFailure,
        None,
    )
    .unwrap()
    .measurements;
    // Not run, not on the host, and the cycle stops there.
    assert!(!marker.exists());
    assert_eq!(measurements.len(), 1);
    assert_eq!(measurements[0]["process_executed"], false);
    assert_eq!(measurements[0]["acceptance_eligible"], false);
    assert_eq!(
        measurements[0]["blocking_reason"],
        CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
    );
    let verdict: Value = serde_json::from_slice(
        &fs::read(root.path().join("gate-executions/host-shell.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        verdict["candidate_execution"],
        CANDIDATE_EXECUTION_NOT_ISOLATABLE
    );
    validate_child_execution_verdict_v1(&verdict).unwrap();
    assert!(!root.path().join("gate-executions/late.json").exists());
}

#[test]
fn exact_clean_tree_noop_is_accepted_without_weakening_other_empty_sets() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let source_generation = "test-source-generation";
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "HEAD",
        Vec::new(),
        json!({
            "source": "tracked diff plus untracked files",
            "base": "HEAD",
            "base_argument_valid": true,
            "includes_untracked_paths": true,
            "tracked_diff_status_success": true,
            "untracked_files_status_success": true,
            "generation_before": source_generation,
            "generation_after": source_generation,
            "stable_source_generation": source_generation,
            "source_generation_stable": true,
            "tracked_diff": {
                "source": "git diff --name-only -z --no-renames --end-of-options <base> --",
                "status_success": true,
                "status_code": 0,
                "stdout_utf8_valid": true,
                "nul_framing_valid": true,
                "path_count": 0,
                "acceptance_eligible": true,
                "blocking_reason": "not_applicable"
            },
            "untracked_files": {
                "source": "git ls-files --others --exclude-standard -z",
                "status_success": true,
                "status_code": 0,
                "stdout_utf8_valid": true,
                "nul_framing_valid": true,
                "path_count": 0,
                "acceptance_eligible": true,
                "blocking_reason": "not_applicable"
            },
            "changed_path_count": 0,
            "delta_present": false,
            "no_delta_observed": true,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable"
        }),
    );
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);
    let mut noop_args = args();
    noop_args.run_invalidated = true;

    let report = gate_plan_report_value_with_generation(
        &noop_args,
        &git,
        &impact,
        &selection,
        &invalidation,
        source_generation,
    );

    assert!(gate_plan_is_accepted_noop(
        &noop_args,
        &impact,
        &selection,
        &invalidation,
        source_generation
    ));
    assert!(!gate_plan_is_accepted_noop(
        &noop_args,
        &impact,
        &selection,
        &invalidation,
        "recaptured-generation-mismatch"
    ));
    assert_eq!(report["gate_count"], 0);
    assert_eq!(report["verification_scope"]["accepted_noop"], true);
    assert_eq!(report["run_invalidated"]["execution_required"], false);
    assert_eq!(impact["changed_paths"], json!([]));
    assert_eq!(impact["classifications"], json!([]));
    assert_eq!(
        report["run_invalidated"]["completion_status"],
        "not_required"
    );
    assert_eq!(
        report["verification_scope"]["requires_nonempty_execution_set"],
        false
    );
    assert_eq!(
        gate_execution_set_verdict(0, &[], true),
        (true, "not_applicable")
    );
    assert_eq!(
        gate_execution_completion_verdict(0, &[], true, false),
        (false, "SOURCE_GENERATION_CHANGED_BEFORE_NOOP_COMPLETION")
    );
    assert_eq!(report["release_proof"], false);

    let mut changed_impact = impact.clone();
    changed_impact["changed_paths"] = json!(["unmapped/change.rs"]);
    assert!(!gate_plan_is_accepted_noop(
        &noop_args,
        &changed_impact,
        &selection,
        &invalidation,
        source_generation
    ));
    assert_eq!(
        gate_execution_set_verdict(0, &[], false),
        (false, "NO_INVALIDATED_GATES_SELECTED")
    );

    let mut spoofed_impact = impact.clone();
    spoofed_impact["diff_source"]["source"] = json!("spoofed collector");
    assert!(!gate_plan_is_accepted_noop(
        &noop_args,
        &spoofed_impact,
        &selection,
        &invalidation,
        source_generation
    ));

    let mut full_args = noop_args.clone();
    full_args.full = true;
    assert!(!gate_plan_is_accepted_noop(
        &full_args,
        &impact,
        &selection,
        &invalidation,
        source_generation
    ));
}

#[test]
fn gate_plan_marks_service_local_change_for_cycle_level_live_route() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["libraryOS/displayos/src/runtime/mod.rs".to_string()],
        accepted_test_diff_source(),
    );
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);

    let report = gate_plan_report_value(&args(), &git, &impact, &selection, &invalidation);
    let displayos_test_gate = report["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| {
            gate["command"]
                .as_str()
                .is_some_and(|command| command == "cargo test --package xtask displayos")
        })
        .expect("displayos host regression gate");
    assert!(
        displayos_test_gate["gate_id"]
            .as_str()
            .is_some_and(|gate_id| gate_id.starts_with("cargo-test-"))
    );
    let mapping = &report["changed_path_mapping"][0];
    assert_eq!(mapping["requires_live"], true);
    assert_eq!(
        mapping["live_evidence_contract"],
        "kagiroi.autogenesis.dev_loop_closeout.v1"
    );
    assert_eq!(
        report["default_dev_iteration_route"]["documented_first_route"],
        true
    );
    assert_eq!(
        report["default_dev_iteration_route"]["release_strict_boundary"]["fast_path_release_proof"],
        false
    );
    assert!(
        report["strict_release_gates_remaining"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gate| gate["gate_id"] == "strict-boundary-policy")
    );
}

#[test]
fn gate_plan_completion_cannot_succeed_before_invalidated_gates_run() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        vec!["xtask/src/cmd/autogenesis/target/run.rs".to_string()],
        accepted_test_diff_source(),
    );
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);

    let report = gate_plan_report_value(&args(), &git, &impact, &selection, &invalidation);

    assert_eq!(report["acceptance_eligible"], true);
    assert_eq!(report["completion_acceptance_eligible"], false);
    assert_eq!(
        report["completion_blocking_reason"],
        "GATE_PLAN_INVALIDATED_GATES_NOT_EXECUTED"
    );
    assert_eq!(report["release_proof"], false);
}

#[test]
fn nonempty_gate_plan_rejects_source_generation_changed_after_inventory() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "HEAD",
        vec!["docs/goal.md".to_string()],
        json!({
            "generation_before": "inventory-generation-a",
            "generation_after": "inventory-generation-a",
            "stable_source_generation": "inventory-generation-a",
            "source_generation_stable": true,
            "acceptance_eligible": true,
            "blocking_reason": "not_applicable"
        }),
    );
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);
    let mut rejected_args = args();
    rejected_args.run_invalidated = true;

    let mut report = gate_plan_report_value_with_generation(
        &rejected_args,
        &git,
        &impact,
        &selection,
        &invalidation,
        "recaptured-generation-b",
    );

    assert!(report["gate_count"].as_u64().is_some_and(|count| count > 0));
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(
        report["blocking_reason"],
        "IMPACT_SOURCE_GENERATION_CHANGED_AFTER_INVENTORY"
    );
    assert_eq!(report["completion_acceptance_eligible"], false);
    assert_eq!(report["role"], DIAGNOSTIC_ROLE);

    let initial_blocking_reason = report["blocking_reason"].clone();
    let initial_completion_blocking_reason = report["completion_blocking_reason"].clone();
    let timing = reject_unaccepted_plan_execution(
        &mut report,
        Path::new("out/test/gate-plan-rejected"),
        GateExecutionPolicy::StopAfterFirstFailure,
    );

    assert_eq!(timing["executed"], false);
    assert_eq!(timing["measurements"], json!([]));
    assert_eq!(timing["acceptance_eligible"], false);
    assert_eq!(timing["role"], DIAGNOSTIC_ROLE);
    assert_eq!(timing["blocking_reason"], initial_blocking_reason);
    assert_eq!(report["run_invalidated"]["execution_required"], false);
    assert_eq!(report["run_invalidated"]["executed"], false);
    assert_eq!(report["run_invalidated"]["all_passed"], false);
    assert_eq!(report["run_invalidated"]["completion_status"], "blocked");
    assert_eq!(report["acceptance_eligible"], false);
    assert_eq!(report["completion_acceptance_eligible"], false);
    assert_eq!(report["blocking_reason"], initial_blocking_reason);
    assert_eq!(
        report["completion_blocking_reason"],
        initial_completion_blocking_reason
    );
}

fn typed_gate_for_test(path: &Path) -> Value {
    json!({
        "gate_id": "typed-child",
        "command": "cargo run --package xtask -- autogenesis preflight",
        "completion_contract": "typed_artifact",
        "expected_artifact": {
            "path": path_str(path),
            "schema": "kagiroi.autogenesis.preflight.v1",
            "verdict_pointer": "/evidence_verdict",
        },
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    })
}

fn typed_child_artifact(source_generation: &str, accepted: bool) -> Value {
    let mut artifact = json!({
        "schema": "kagiroi.autogenesis.preflight.v1",
        "run_id": "typed-child-test-run",
    });
    let subject_digest = artifact_subject_digest(&artifact);
    artifact["evidence_verdict"] = json!({
        "schema": EVIDENCE_VERDICT_V1_SCHEMA,
        "producer_schema": "kagiroi.autogenesis.preflight.v1",
        "producer_run_id": "typed-child-test-run",
        "execution_nonce": TEST_EXECUTION_NONCE,
        "subject_digest": subject_digest,
        "work_item_id": null,
        "verdict_scope": "development_verification",
        "evidence_class": "structured_verification",
        "lane": "local_interactive",
        "strictness": "non_strict",
        "source_generation": source_generation,
        "verdict": if accepted { "pass" } else { "blocked" },
        "status": if accepted { "done" } else { "awaiting_review" },
        "blocked": !accepted,
        "acceptance_eligible": accepted,
        "release_proof": false,
        "role": if accepted { "preflight_development_verdict" } else { DIAGNOSTIC_ROLE },
        "blocking_reason": if accepted { "not_applicable" } else { "FAST_PATH_PREFLIGHT_NOT_READY" },
    });
    artifact
}

#[test]
fn recursive_cargo_removes_only_outer_package_metadata_environment() {
    let mut cargo = Command::new("sh");
    for (key, value) in [
        ("CARGO_MANIFEST_DIR", "/outer/xtask"),
        ("CARGO_MANIFEST_LINKS", "outer-native-library"),
        ("CARGO_MANIFEST_PATH", "/outer/xtask/Cargo.toml"),
        ("CARGO_BIN_NAME", "xtask"),
        ("CARGO_CRATE_NAME", "xtask"),
        ("CARGO_PRIMARY_PACKAGE", "1"),
        ("CARGO_PKG_NAME", "xtask"),
        ("CARGO_PKG_CUSTOM", "outer-package-metadata"),
        // Set on the command only, not in the ambient keys below.
        ("CARGO_PKG_SET_ON_THE_COMMAND_ONLY", "outer"),
        ("CARGO_HOME", "/cargo-home"),
        ("CARGO_TARGET_DIR", "/cargo-target"),
        ("CARGO_PROFILE_DEV_DEBUG", "1"),
        ("RUSTFLAGS", "-C target-cpu=native"),
        ("KAGIROI_SOURCE_GENERATION", TEST_GENERATION),
        ("KAGIROI_EVIDENCE_NONCE", TEST_EXECUTION_NONCE),
    ] {
        cargo.env(key, value);
    }
    sanitize_recursive_cargo_package_metadata_env(
        &mut cargo,
        "cargo run --package xtask -- autogenesis host-gate",
        ["CARGO_PKG_NAME", "CARGO_PKG_CUSTOM"]
            .into_iter()
            .map(std::ffi::OsString::from),
    );
    let cargo_env = cargo
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for key in [
        "CARGO_MANIFEST_DIR",
        "CARGO_MANIFEST_LINKS",
        "CARGO_MANIFEST_PATH",
        "CARGO_BIN_NAME",
        "CARGO_CRATE_NAME",
        "CARGO_PRIMARY_PACKAGE",
        "CARGO_PKG_NAME",
        "CARGO_PKG_CUSTOM",
        "CARGO_PKG_SET_ON_THE_COMMAND_ONLY",
    ] {
        assert_eq!(cargo_env.get(key), Some(&None), "removed {key}");
    }
    for (key, value) in [
        ("CARGO_HOME", "/cargo-home"),
        ("CARGO_TARGET_DIR", "/cargo-target"),
        ("CARGO_PROFILE_DEV_DEBUG", "1"),
        ("RUSTFLAGS", "-C target-cpu=native"),
        ("KAGIROI_SOURCE_GENERATION", TEST_GENERATION),
        ("KAGIROI_EVIDENCE_NONCE", TEST_EXECUTION_NONCE),
    ] {
        assert_eq!(
            cargo_env.get(key),
            Some(&Some(value.to_string())),
            "preserved {key}"
        );
    }

    let mut non_cargo = Command::new("sh");
    non_cargo
        .env("CARGO_MANIFEST_DIR", "/outer/xtask")
        .env("CARGO_PKG_NAME", "xtask");
    sanitize_recursive_cargo_package_metadata_env(
        &mut non_cargo,
        "echo host-gate-complete",
        ["CARGO_PKG_NAME"].into_iter().map(std::ffi::OsString::from),
    );
    let non_cargo_env = non_cargo
        .get_envs()
        .map(|(key, value)| {
            (
                key.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(
        non_cargo_env.get("CARGO_MANIFEST_DIR"),
        Some(&Some("/outer/xtask".to_string()))
    );
    assert_eq!(
        non_cargo_env.get("CARGO_PKG_NAME"),
        Some(&Some("xtask".to_string()))
    );
    assert!(!is_direct_cargo_invocation("cargo check; echo forged-pass"));
}

#[test]
fn managed_native_cargo_gate_child_receives_the_bounded_artifact_settings() {
    // The direct cargo gates of a normal `dev --changed` route to the managed
    // native branch; this is the environment that branch hands its child.
    let parent = [
        ("CARGO_INCREMENTAL", "1"),
        ("CARGO_PROFILE_DEV_DEBUG", "2"),
        ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "unpacked"),
        ("CARGO_PROFILE_TEST_DEBUG", "2"),
        ("CARGO_BUILD_JOBS", "16"),
        ("RUSTUP_TOOLCHAIN", "owner-selection"),
        ("PATH", "/usr/bin:/bin"),
    ]
    .map(|(key, value)| {
        (
            std::ffi::OsString::from(key),
            std::ffi::OsString::from(value),
        )
    });
    let env_of = |command: &str| -> BTreeMap<String, String> {
        assert!(
            autogenesis_core::gate_executor::cargo_gate_args(command).is_some(),
            "{command} must take the managed native branch"
        );
        native_cargo_gate_child_env(command, "sha256:generation", "sha256:nonce", parent.clone())
            .into_iter()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.to_string_lossy().into_owned(),
                )
            })
            .collect()
    };
    let check = env_of("cargo check --package xtask");
    for (key, value) in [
        ("CARGO_INCREMENTAL", "0"),
        ("CARGO_PROFILE_DEV_DEBUG", "0"),
        ("CARGO_PROFILE_DEV_SPLIT_DEBUGINFO", "off"),
        ("KAGIROI_SOURCE_GENERATION", "sha256:generation"),
        ("KAGIROI_EVIDENCE_NONCE", "sha256:nonce"),
        ("PATH", "/usr/bin:/bin"),
    ] {
        assert_eq!(
            check.get(key).map(String::as_str),
            Some(value),
            "check {key}"
        );
    }
    assert!(!check.contains_key("CARGO_BUILD_JOBS"));
    assert!(!check.contains_key("RUSTUP_TOOLCHAIN"));

    let test = env_of("cargo test --package xtask gate_plan");
    for (key, value) in [
        ("CARGO_INCREMENTAL", "0"),
        ("CARGO_PROFILE_TEST_DEBUG", "0"),
        ("CARGO_PROFILE_TEST_SPLIT_DEBUGINFO", "off"),
    ] {
        assert_eq!(test.get(key).map(String::as_str), Some(value), "test {key}");
    }
}

#[test]
fn recursive_cargo_impact_manifest_commands_normalize_to_direct_sanitized_route() {
    use autogenesis_core::impact_manifest::expanded_impact_rules;
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask workspace root")
        .join(AUTOGENESIS_IMPACT_MANIFEST_PATH);
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(&manifest_path).expect("read tracked autogenesis impact manifest"),
    )
    .expect("parse tracked autogenesis impact manifest");
    let input = gate_plan_input(&args());
    let rules = expanded_impact_rules(&manifest).expect("impact rules");
    // Routing depends only on the trimmed command and this one plan input.
    let mut seen = BTreeSet::new();
    let mut cargo_gate_count = 0usize;
    for verification in rules
        .iter()
        .filter_map(|rule| rule.get("verification").and_then(Value::as_str))
    {
        for raw_command in verification.split(';').map(str::trim) {
            if !seen.insert(raw_command) {
                continue;
            }
            let command = normalize_gate_command(raw_command, &input);
            if command.is_empty() {
                continue;
            }
            validate_gate_command_cargo_routing(&command).unwrap_or_else(|error| {
                panic!("current manifest gate rejected: {command}: {error}")
            });
            if command_contains_cargo_token(&command) {
                cargo_gate_count += 1;
                assert!(
                    is_direct_cargo_invocation(&command),
                    "Cargo gate bypasses package-metadata sanitization: {command}"
                );
            }
        }
    }
    assert!(cargo_gate_count > 0, "manifest must exercise Cargo routing");

    for command in [
        "env FEATURE=1 cargo check --workspace",
        "/usr/bin/cargo check --workspace",
        "cargo check --workspace; echo forged-pass",
        "cargo check --workspace > out/check.log",
        "echo cargo check --workspace",
    ] {
        assert!(command_contains_cargo_token(command), "fixture: {command}");
        assert!(!is_direct_cargo_invocation(command), "fixture: {command}");
        let error = validate_gate_command_cargo_routing(command)
            .expect_err("non-direct Cargo gate must fail before spawn");
        assert!(error.to_string().contains("NON_DIRECT_CARGO_GATE_REJECTED"));
    }
    for command in ["$CARGO check --workspace", "${CARGO} check --workspace"] {
        assert!(!is_direct_cargo_invocation(command), "fixture: {command}");
        let error = validate_gate_command_cargo_routing(command)
            .expect_err("shell-indirect executable must fail before spawn");
        assert!(error.to_string().contains("NON_DIRECT_CARGO_GATE_REJECTED"));
    }
    validate_gate_command_cargo_routing("echo host-gate-complete")
        .expect("non-Cargo gate remains unaffected");
}

#[test]
fn host_test_gate_evidence_binds_to_child_execution_verdict() {
    let dir = tempfile::tempdir().expect("host test gate tempdir");
    let path = dir.path().join("host-test.json");
    let command = "cargo test --package xtask";
    let gate_id = gate_id_for_command(command);
    let stdout = b"running 1 test\ntest gate_plan_fixture ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    write_host_test_gate_artifact(
        &path,
        &gate_id,
        command,
        None,
        TEST_PARENT_RUN_ID,
        TEST_EXECUTION_NONCE,
        TEST_GENERATION,
        true,
        true,
        Some(0),
        false,
        true,
        false,
        true,
        stdout,
        b"",
    )
    .expect("write host test gate artifact");

    let artifact = read_json(&path).expect("read host test gate artifact");
    let evidence = validate_evidence_verdict_v1(&artifact["evidence_verdict"])
        .expect("host test evidence must validate before child binding");
    assert_eq!(evidence.role, STRUCTURED_VERIFICATION_RECEIPT_ROLE);
    assert!(evidence.acceptance_eligible);
    assert!(!evidence.release_proof);

    let gate = json!({
        "gate_id": gate_id,
        "command": command,
        "completion_contract": "typed_artifact",
        "expected_artifact": {
            "path": path_str(&path),
            "schema": HOST_TEST_GATE_SCHEMA,
            "verdict_pointer": "/evidence_verdict",
        },
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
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
        stdout,
        stderr: b"",
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(verdict["acceptance_eligible"], true);
    assert_eq!(verdict["blocking_reason"], "not_applicable");
    assert_eq!(
        verdict["child_evidence_verdict"]["role"],
        STRUCTURED_VERIFICATION_RECEIPT_ROLE
    );
    validate_child_execution_verdict_v1(&verdict)
        .expect("host test child execution verdict must validate");
}

#[test]
fn host_test_failure_preserves_process_and_test_causes_without_role_mismatch() {
    let dir = tempfile::tempdir().expect("host test failure tempdir");
    let path = dir.path().join("host-test-failed.json");
    let command = "cargo test --package xtask";
    let gate_id = gate_id_for_command(command);
    let stdout = b"running 1 test\n\
test cmd::autogenesis::gate_plan::tests::fixture ... FAILED\n\n\
failures:\n\n\
---- cmd::autogenesis::gate_plan::tests::fixture stdout ----\n\
thread 'cmd::autogenesis::gate_plan::tests::fixture' panicked at xtask/src/cmd/autogenesis/gate_plan.rs:10:20:\n\
assertion failed: failure body must remain digest-only\n\n\
failures:\n\
    cmd::autogenesis::gate_plan::tests::fixture\n\n\
test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    write_host_test_gate_artifact(
        &path,
        &gate_id,
        command,
        None,
        TEST_PARENT_RUN_ID,
        TEST_EXECUTION_NONCE,
        TEST_GENERATION,
        true,
        false,
        Some(101),
        false,
        true,
        false,
        true,
        stdout,
        b"",
    )
    .expect("write failed host test gate artifact");

    let artifact = read_json(&path).expect("read failed host test gate artifact");
    assert_eq!(artifact["role"], DIAGNOSTIC_ROLE);
    assert_eq!(artifact["blocking_reason"], "CHILD_PROCESS_EXIT_FAILED");
    assert_eq!(
        artifact["producer_blocking_reason"],
        "CHILD_PROCESS_EXIT_FAILED"
    );
    assert_eq!(artifact["test_blocking_reason"], "TEST_EXECUTION_FAILED");
    assert_eq!(
        artifact["evidence_verdict"]["subject_digest"],
        artifact_subject_digest(&artifact)
    );
    assert!(
        !serde_json::to_string(&artifact)
            .expect("serialize failed host test artifact")
            .contains("failure body must remain digest-only")
    );

    let gate = json!({
        "gate_id": gate_id,
        "command": command,
        "completion_contract": "typed_artifact",
        "expected_artifact": {
            "path": path_str(&path),
            "schema": HOST_TEST_GATE_SCHEMA,
            "verdict_pointer": "/evidence_verdict",
        },
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
        gate: &gate,
        plan_input_digest: TEST_PLAN_DIGEST,
        producer_run_id: TEST_PARENT_RUN_ID,
        execution_nonce: TEST_EXECUTION_NONCE,
        preexisting_artifact_digest: None,
        expected_source_generation: TEST_GENERATION,
        observed_source_generation: TEST_GENERATION,
        process_executed: true,
        process_success: false,
        process_code: Some(101),
        deadline_exceeded: false,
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
    assert_eq!(verdict["acceptance_eligible"], false);
    assert_eq!(verdict["blocking_reason"], "CHILD_PROCESS_EXIT_FAILED");
    assert_eq!(
        verdict["child_evidence_verdict"]["blocking_reason"],
        "CHILD_PROCESS_EXIT_FAILED"
    );
    assert_eq!(verdict["child_evidence_verdict"]["role"], DIAGNOSTIC_ROLE);
    validate_child_execution_verdict_v1(&verdict)
        .expect("failed host test child verdict must remain schema-valid");
}

#[test]
fn exit_zero_host_test_with_failed_suite_remains_typed_blocked() {
    let dir = tempfile::tempdir().expect("host test typed blocked tempdir");
    let path = dir.path().join("host-test-typed-blocked.json");
    let command = "cargo test --package xtask";
    let gate_id = gate_id_for_command(command);
    let stdout = b"running 1 test\ntest fixture ... FAILED\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    write_host_test_gate_artifact(
        &path,
        &gate_id,
        command,
        None,
        TEST_PARENT_RUN_ID,
        TEST_EXECUTION_NONCE,
        TEST_GENERATION,
        true,
        true,
        Some(0),
        false,
        true,
        false,
        true,
        stdout,
        b"",
    )
    .expect("write typed blocked host test gate artifact");
    let artifact = read_json(&path).expect("read typed blocked host test gate artifact");
    assert_eq!(
        artifact["producer_blocking_reason"],
        "TEST_EXECUTION_FAILED"
    );
    assert_eq!(artifact["test_blocking_reason"], "TEST_EXECUTION_FAILED");

    let gate = json!({
        "gate_id": gate_id,
        "command": command,
        "completion_contract": "typed_artifact",
        "expected_artifact": {
            "path": path_str(&path),
            "schema": HOST_TEST_GATE_SCHEMA,
            "verdict_pointer": "/evidence_verdict",
        },
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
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
        stdout,
        stderr: b"",
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(verdict["acceptance_eligible"], false);
    assert_eq!(verdict["blocking_reason"], "CHILD_TYPED_ARTIFACT_BLOCKED");
    assert_eq!(
        verdict["child_evidence_verdict"]["blocking_reason"],
        "TEST_EXECUTION_FAILED"
    );
    validate_child_execution_verdict_v1(&verdict)
        .expect("typed blocked host test child verdict must remain schema-valid");
}

#[test]
fn host_test_gate_rejects_other_allowlisted_development_role() {
    let dir = tempfile::tempdir().expect("host test gate tempdir");
    let path = dir.path().join("host-test-wrong-role.json");
    let command = "cargo test --package xtask";
    let gate_id = gate_id_for_command(command);
    let stdout = b"running 1 test\ntest gate_plan_fixture ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    write_host_test_gate_artifact(
        &path,
        &gate_id,
        command,
        None,
        TEST_PARENT_RUN_ID,
        TEST_EXECUTION_NONCE,
        TEST_GENERATION,
        true,
        true,
        Some(0),
        false,
        true,
        false,
        true,
        stdout,
        b"",
    )
    .expect("write host test gate artifact");

    let mut artifact = read_json(&path).expect("read host test gate artifact");
    artifact["evidence_verdict"]["role"] = json!("development_verification_receipt");
    validate_evidence_verdict_v1(&artifact["evidence_verdict"])
        .expect("alternate role is valid for the broad development evidence schema");
    write_json(&path, &artifact).expect("write host test gate with wrong producer role");

    let gate = json!({
        "gate_id": gate_id,
        "command": command,
        "completion_contract": "typed_artifact",
        "expected_artifact": {
            "path": path_str(&path),
            "schema": HOST_TEST_GATE_SCHEMA,
            "verdict_pointer": "/evidence_verdict",
        },
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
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
        stdout,
        stderr: b"",
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(verdict["acceptance_eligible"], false);
    assert_eq!(verdict["blocking_reason"], "CHILD_EVIDENCE_ROLE_MISMATCH");
    assert_eq!(verdict["child_evidence_verdict"], Value::Null);
    validate_child_execution_verdict_v1(&verdict)
        .expect("wrong-role rejection must remain schema-valid");
}

#[test]
fn gate_plan_deadline_kills_the_child_group_and_stays_blocked() {
    let started = Instant::now();
    let output = run_gate_command_bounded(
        "sleep 30",
        TEST_GENERATION,
        TEST_EXECUTION_NONCE,
        Duration::from_millis(20),
    )
    .expect("bounded command result");
    assert!(output.deadline_exceeded);
    assert!(output.cleanup_complete);
    assert!(started.elapsed() < Duration::from_secs(5));

    let gate = json!({
        "gate_id": "cargo-check",
        "command": "cargo check --package xtask",
        "completion_contract": "process_exit",
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
        gate: &gate,
        plan_input_digest: TEST_PLAN_DIGEST,
        producer_run_id: TEST_PARENT_RUN_ID,
        execution_nonce: TEST_EXECUTION_NONCE,
        preexisting_artifact_digest: None,
        expected_source_generation: TEST_GENERATION,
        observed_source_generation: TEST_GENERATION,
        process_executed: true,
        process_success: false,
        process_code: output.status.and_then(|status| status.code()),
        deadline_exceeded: true,
        output_limit_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        stdout: &output.stdout,
        stderr: &output.stderr,
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(
        verdict["blocking_reason"],
        "CHILD_PROCESS_DEADLINE_EXCEEDED"
    );
    assert_eq!(verdict["acceptance_eligible"], false);
    validate_child_execution_verdict_v1(&verdict).expect("schema-valid timeout receipt");
}

#[test]
fn gate_plan_normal_exit_with_background_descendant_is_blocked_and_cleaned() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_path = dir.path().join("background.pid");
    // The finite gate grammar (8e420f3e9 / 6b4af42f4) refuses shell syntax
    // before any child starts, so an inline background job is no longer a
    // gate command at all.
    let inline = format!(
        "sleep 30 >/dev/null 2>&1 & echo $! > '{}' ; exit 0",
        path_str(&pid_path)
    );
    let refused = run_gate_command_bounded(
        &inline,
        TEST_GENERATION,
        TEST_EXECUTION_NONCE,
        Duration::from_secs(5),
    )
    .map(|_| ())
    .expect_err("shell syntax is not a finite gate command");
    assert_eq!(refused.to_string(), "GATE_EXECUTOR_COMMAND_NOT_FINITE");
    assert!(!pid_path.exists(), "a refused command must not start");
    // The same leader exit with a surviving background descendant, reached
    // through a finite command: a script the gate's process group runs.
    let script = dir.path().join("background.sh");
    fs::write(
        &script,
        format!(
            "sleep 30 >/dev/null 2>&1 &\necho $! > '{}'\nexit 0\n",
            path_str(&pid_path)
        ),
    )
    .expect("write background script");
    let command = format!("/bin/sh {}", path_str(&script));
    assert_eq!(
        autogenesis_core::gate_executor::host_dispatch(&command),
        Ok(None),
        "finite non-host-gate command"
    );
    let output = run_gate_command_bounded(
        &command,
        TEST_GENERATION,
        TEST_EXECUTION_NONCE,
        Duration::from_secs(5),
    )
    .expect("bounded background command result");
    assert!(pid_path.exists(), "the script started its background job");
    assert!(!output.deadline_exceeded);
    assert!(output.process_group_survived_leader_exit);
    assert!(output.process_group_quiescent);
    assert!(output.cleanup_complete);

    let gate = json!({
        "gate_id": "cargo-check",
        "command": "cargo check --package xtask",
        "completion_contract": "process_exit",
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict = child_execution_verdict_value(ChildExecutionInput {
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
        process_group_survived_leader_exit: true,
        process_group_quiescent: true,
        stdout: &output.stdout,
        stderr: &output.stderr,
        launch_error: None,
        candidate_execution: None,
        isolated_tree_kept: true,
    });
    assert_eq!(
        verdict["blocking_reason"],
        "CHILD_PROCESS_GROUP_SURVIVED_LEADER_EXIT"
    );
    assert_eq!(verdict["acceptance_eligible"], false);
    validate_child_execution_verdict_v1(&verdict)
        .expect("schema-valid background descendant receipt");
}

// #195: an isolated run the supervisor stopped is never a success, whatever
// exit code it left, and its outcome stays in the measurement.
#[test]
fn an_isolated_run_that_did_not_exit_on_its_own_is_not_a_success() {
    let run = |outcome: &str| {
        kagiroi_task_runtime::isolated::GateRun {
        exit_code: Some(0),
        outcome: outcome.to_string(),
        stdout: b"running 1 test\ntest probe ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n".to_vec(),
        stderr: Vec::new(),
        child_reaped: true,
        descendants_survived_exit: false,
        tree_kept: true,
        elapsed_ms: 1,
        peak_observed_tree_resident_bytes: Some(5 << 30),
    }
    };
    // A process-exit gate, as the descendant test above: its verdict follows
    // the exit status alone.
    let gate = json!({
        "gate_id": "cargo-check-probe",
        "command": "cargo check --package probe",
        "completion_contract": "process_exit",
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict_for = |output: &BoundedGateOutput| {
        child_execution_verdict_value(ChildExecutionInput {
            gate: &gate,
            plan_input_digest: TEST_PLAN_DIGEST,
            producer_run_id: TEST_PARENT_RUN_ID,
            execution_nonce: TEST_EXECUTION_NONCE,
            preexisting_artifact_digest: None,
            expected_source_generation: TEST_GENERATION,
            observed_source_generation: TEST_GENERATION,
            process_executed: true,
            process_success: output.status.is_some_and(|status| status.success()),
            process_code: output.status.and_then(|status| status.code()),
            deadline_exceeded: output.deadline_exceeded,
            output_limit_exceeded: output.output_limit_exceeded,
            cleanup_complete: output.cleanup_complete,
            process_group_survived_leader_exit: output.process_group_survived_leader_exit,
            process_group_quiescent: output.process_group_quiescent,
            stdout: &output.stdout,
            stderr: &output.stderr,
            launch_error: None,
            candidate_execution: Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO),
            isolated_tree_kept: true,
        })
    };
    for outcome in [
        "memory_budget_exceeded",
        "timed_out",
        "output_budget_exceeded",
        "cancelled",
    ] {
        let output = isolated_gate_output(run(outcome));
        assert!(output.status.is_none(), "{outcome}");
        assert_eq!(output.child_outcome.as_deref(), Some(outcome));
        let verdict = verdict_for(&output);
        assert_eq!(verdict["acceptance_eligible"], false, "{outcome}");
        assert_ne!(verdict["verdict"], "pass", "{outcome}");
    }
    let exited = isolated_gate_output(run("exited"));
    assert!(exited.status.is_some_and(|status| status.success()));
    assert_eq!(exited.child_outcome.as_deref(), Some("exited"));
    assert_eq!(verdict_for(&exited)["acceptance_eligible"], true);
}

// #144 re-review: an isolated gate that exits 0 while a descendant still runs
// is blocked like a host gate, although the supervisor reaped the descendant.
#[test]
fn isolated_gate_with_a_descendant_that_outlived_it_is_blocked() {
    let run = |survived: bool| {
        kagiroi_task_runtime::isolated::GateRun {
        exit_code: Some(0),
        outcome: "exited".to_string(),
        stdout: b"running 1 test\ntest probe ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n".to_vec(),
        stderr: Vec::new(),
        child_reaped: true,
        descendants_survived_exit: survived,
        tree_kept: true,
        elapsed_ms: 1,
        peak_observed_tree_resident_bytes: None,
    }
    };
    let gate = json!({
        "gate_id": "cargo-check-probe",
        "command": "cargo check --package probe",
        "completion_contract": "process_exit",
        "expected_verdict_scope": "development_verification",
        "expected_evidence_class": "structured_verification",
        "expected_lane": "local_interactive",
        "expected_strictness": "non_strict",
    });
    let verdict_for = |output: &BoundedGateOutput| {
        child_execution_verdict_value(ChildExecutionInput {
            gate: &gate,
            plan_input_digest: TEST_PLAN_DIGEST,
            producer_run_id: TEST_PARENT_RUN_ID,
            execution_nonce: TEST_EXECUTION_NONCE,
            preexisting_artifact_digest: None,
            expected_source_generation: TEST_GENERATION,
            observed_source_generation: TEST_GENERATION,
            process_executed: true,
            process_success: output.status.is_some_and(|status| status.success()),
            process_code: output.status.and_then(|status| status.code()),
            deadline_exceeded: output.deadline_exceeded,
            output_limit_exceeded: output.output_limit_exceeded,
            cleanup_complete: output.cleanup_complete,
            process_group_survived_leader_exit: output.process_group_survived_leader_exit,
            process_group_quiescent: output.process_group_quiescent,
            stdout: &output.stdout,
            stderr: &output.stderr,
            launch_error: None,
            candidate_execution: Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO),
            isolated_tree_kept: true,
        })
    };

    let left_behind = isolated_gate_output(run(true));
    assert!(left_behind.process_group_survived_leader_exit);
    assert!(left_behind.cleanup_complete && left_behind.process_group_quiescent);
    let verdict = verdict_for(&left_behind);
    assert_eq!(
        verdict["blocking_reason"],
        "CHILD_PROCESS_GROUP_SURVIVED_LEADER_EXIT"
    );
    assert_eq!(verdict["acceptance_eligible"], false);
    validate_child_execution_verdict_v1(&verdict).expect("schema-valid isolated receipt");

    let clean = isolated_gate_output(run(false));
    assert!(!clean.process_group_survived_leader_exit);
    assert_eq!(verdict_for(&clean)["blocking_reason"], "not_applicable");
}

#[test]
fn gate_plan_exit_zero_with_typed_blocked_child_is_blocked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("child.json");
    write_json(&path, &typed_child_artifact(TEST_GENERATION, false)).expect("write child");
    let gate = typed_gate_for_test(&path);
    let verdict = child_execution_verdict_value(ChildExecutionInput {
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
    assert_eq!(verdict["acceptance_eligible"], false);
    assert_eq!(verdict["blocked"], true);
    assert_eq!(verdict["blocking_reason"], "CHILD_TYPED_ARTIFACT_BLOCKED");
    validate_child_execution_verdict_v1(&verdict).expect("schema-valid blocked receipt");

    write_json(&path, &typed_child_artifact(TEST_GENERATION, true)).expect("write child");
    let accepted = child_execution_verdict_value(ChildExecutionInput {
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
    assert_eq!(accepted["acceptance_eligible"], true);
    assert_eq!(accepted["blocking_reason"], "not_applicable");
    assert_eq!(accepted["evidence_class"], "typed_artifact");
    assert_eq!(accepted["lane"], "local_interactive");
    assert_eq!(accepted["strictness"], "non_strict");
    assert_eq!(
        accepted["child_evidence_verdict"]["evidence_class"],
        "structured_verification"
    );
    validate_child_execution_verdict_v1(&accepted).expect("schema-valid accepted receipt");
}

#[test]
fn gate_plan_rejects_preexisting_or_wrong_nonce_typed_artifact() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("child.json");
    write_json(&path, &typed_child_artifact(TEST_GENERATION, true)).expect("write child");
    let gate = typed_gate_for_test(&path);
    let before = format!(
        "sha256:{}",
        sha256_file(&path).expect("digest preexisting child")
    );
    let reused = child_execution_verdict_value(ChildExecutionInput {
        gate: &gate,
        plan_input_digest: TEST_PLAN_DIGEST,
        producer_run_id: TEST_PARENT_RUN_ID,
        execution_nonce: TEST_EXECUTION_NONCE,
        preexisting_artifact_digest: Some(&before),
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
    assert_eq!(
        reused["blocking_reason"],
        "CHILD_TYPED_ARTIFACT_NOT_REFRESHED"
    );
    validate_child_execution_verdict_v1(&reused)
        .expect("reused artifact yields a schema-valid blocked receipt");

    let wrong_nonce = child_execution_verdict_value(ChildExecutionInput {
        gate: &gate,
        plan_input_digest: TEST_PLAN_DIGEST,
        producer_run_id: TEST_PARENT_RUN_ID,
        execution_nonce: "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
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
    assert_eq!(
        wrong_nonce["blocking_reason"],
        "CHILD_EXECUTION_NONCE_MISMATCH"
    );
    validate_child_execution_verdict_v1(&wrong_nonce)
        .expect("wrong nonce yields a schema-valid blocked receipt");
}

#[test]
fn gate_plan_missing_malformed_and_stale_children_fail_closed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("child.json");
    let gate = typed_gate_for_test(&path);
    let evaluate = |observed_generation: &str| {
        child_execution_verdict_value(ChildExecutionInput {
            gate: &gate,
            plan_input_digest: TEST_PLAN_DIGEST,
            producer_run_id: TEST_PARENT_RUN_ID,
            execution_nonce: TEST_EXECUTION_NONCE,
            preexisting_artifact_digest: None,
            expected_source_generation: TEST_GENERATION,
            observed_source_generation: observed_generation,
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
        })
    };

    let missing = evaluate(TEST_GENERATION);
    assert_eq!(missing["blocking_reason"], "CHILD_TYPED_ARTIFACT_MISSING");
    validate_child_execution_verdict_v1(&missing).expect("schema-valid missing receipt");
    fs::write(&path, b"{").expect("write malformed child");
    let malformed = evaluate(TEST_GENERATION);
    assert_eq!(
        malformed["blocking_reason"],
        "CHILD_TYPED_ARTIFACT_MALFORMED"
    );
    validate_child_execution_verdict_v1(&malformed).expect("schema-valid malformed receipt");
    write_json(&path, &typed_child_artifact(TEST_GENERATION, true)).expect("write child");
    let stale = evaluate("sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd");
    assert_eq!(stale["blocking_reason"], "STALE_SOURCE_GENERATION");
    validate_child_execution_verdict_v1(&stale).expect("schema-valid stale receipt");
}

/// Issue #239: the invalidated gate commands of the plan of a changed set,
/// through the repository's impact manifest.
fn invalidated_commands_for_paths(paths: &[&str]) -> Vec<String> {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"});
    let impact = autogenesis_impact_report_from_paths(
        &git,
        "fixture",
        paths.iter().map(|path| path.to_string()).collect(),
        accepted_test_diff_source(),
    );
    assert_eq!(impact["acceptance_eligible"], true, "{paths:?}");
    let selection = scenario_selection_report_value(&impact, "frontier-only");
    let invalidation = baseline_invalidation_from_impact_engine_value(&impact);
    let plan = gate_plan_report_value(&args(), &git, &impact, &selection, &invalidation);
    plan["gates"]
        .as_array()
        .expect("gates")
        .iter()
        .filter(|gate| gate["invalidated"] == true)
        .map(|gate| gate["command"].as_str().expect("command").to_string())
        .collect()
}

/// Issue #239: a change to scripts only the whole-lane matrices run selects
/// the whole-lane fault gates and the Task tests, not the payload gates; a
/// change to the retirement itself still selects all four.
#[test]
fn script_only_changes_select_the_whole_lane_fault_gates_without_the_payload_gates() {
    use autogenesis_core::fault_matrix_gate::FAULT_MATRIX_GATES;
    let fault = |commands: &[String]| {
        FAULT_MATRIX_GATES
            .iter()
            .filter(|gate| commands.iter().any(|command| command == gate.command))
            .map(|gate| gate.name)
            .collect::<Vec<_>>()
    };
    let runtime_tests = "cargo test --package kagiroi_task_runtime --lib --tests";
    let scripts = invalidated_commands_for_paths(&[
        "scripts/kagiroi_storage_lifecycle.py",
        "scripts/tests/kagiroi_storage_lifecycle_test.py",
        "scripts/kagiroi_reuse_retention_lifecycle.py",
        "scripts/kagiroi_dependency_area_lifecycle.py",
        "scripts/kagiroi_parallel_workspace.py",
    ]);
    assert_eq!(
        fault(&scripts),
        ["whole_lane_a", "whole_lane_b"],
        "{scripts:?}"
    );
    assert!(
        scripts.iter().any(|command| command == runtime_tests),
        "{scripts:?}"
    );
    for paths in [
        &["crates/kagiroi_task_runtime/src/lane_sweep.rs"][..],
        &[
            "scripts/kagiroi_storage_lifecycle.py",
            "scripts/kagiroi_task_lane_release.py",
        ][..],
    ] {
        let commands = invalidated_commands_for_paths(paths);
        assert_eq!(fault(&commands).len(), 4, "{paths:?}: {commands:?}");
        assert!(
            commands.iter().any(|command| command == runtime_tests),
            "{paths:?}"
        );
    }
}

/// Issue #239: a changed set selecting `autogenesis` and filters nested in
/// it runs each of their tests once (in the `autogenesis` gate); a filter
/// selected alone is still its own gate.
#[test]
fn nested_xtask_filters_of_the_repository_manifest_run_once() {
    let xtask = |commands: Vec<String>| {
        commands
            .into_iter()
            .filter(|command| command.starts_with("cargo test --package xtask"))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        xtask(invalidated_commands_for_paths(&[
            "crates/autogenesis_core/src/constants.rs",
            "xtask/src/cmd/autogenesis/host_gate.rs",
            "xtask/src/cmd/autogenesis/development_cycle_failed_archive.rs",
        ])),
        ["cargo test --package xtask autogenesis"]
    );
    for (path, own) in [
        (
            "xtask/src/cmd/autogenesis/host_gate.rs",
            "cargo test --package xtask cmd::autogenesis::host_gate::tests",
        ),
        (
            "xtask/src/cmd/autogenesis/development_cycle_failed_archive.rs",
            "cargo test --package xtask cmd::autogenesis::development_cycle::failed_archive::tests",
        ),
    ] {
        assert_eq!(xtask(invalidated_commands_for_paths(&[path])), [own]);
    }
}

#[test]
fn kernel_source_feedback_is_exact_and_keeps_full_closeout() {
    let command = "cargo run --package xtask -- autogenesis host-gate --gate-id kernel-source-inventory --artifact-dir out/test";
    assert!(impacted_semantic_feedback_eligible(command));
    assert_eq!(gate_id_for_command(command), "kernel-source-inventory");
    assert_eq!(
        failure_bucket_for_command(command, "kernel-abi-runtime"),
        "exokernel_boundary"
    );
    for invalid in [
        format!("{command} --strict"),
        format!("{command} --gate-id kernel-source-inventory"),
        command.replace("inventory --", "inventory-suffix --"),
        command.replace("out/test", "out/../test"),
    ] {
        assert!(!impacted_semantic_feedback_selected(&invalid), "{invalid}");
    }
    let receipt = json!({"gate_id":"kernel-source-inventory", "validator":"boundary_policy::check_kernel_source_inventory_development",
        "validator_executed":true, "typed_schema_valid":true, "verdict":"pass", "blocked":false,
        "role":STRUCTURED_VERIFICATION_RECEIPT_ROLE});
    assert_eq!(
        host_gate_receipt_identity_blocking_reason(&receipt, command, HOST_GATE_SCHEMA),
        None
    );
    let mut wrong = receipt.clone();
    wrong["validator"] = json!("boundary_policy::run");
    assert_eq!(
        host_gate_receipt_identity_blocking_reason(&wrong, command, HOST_GATE_SCHEMA),
        Some("CHILD_HOST_GATE_VALIDATOR_MISMATCH")
    );
    for path in [
        "kernel/src/sched/execution_creation.rs",
        "kernel/build.rs",
        "xtask/support/boundary-policy/kernel_linux_policy_backflow_counts.txt",
    ] {
        let impact = autogenesis_impact_report_from_paths(
            &json!({"status_digest":"test"}),
            "fixture",
            vec![path.into()],
            accepted_test_diff_source(),
        );
        let gates = invalidated_gate_specs(&gate_plan_input(&args()), &impact);
        assert!(gates.iter().any(
            |g| g.gate_id == "kernel-source-inventory" && g.impacted_semantic_feedback_eligible
        ));
        assert!(gates.iter().any(|g| !g.impacted_semantic_feedback_eligible));
        if path.starts_with("kernel/") {
            assert!(
                gates
                    .iter()
                    .any(|g| g.command == "cargo test --package kagiroi_kernel --lib --tests")
            );
            assert_eq!(impact["classifications"][0]["requires_live"], true);
        }
    }
}

/// #160 E11a review 9 (§20.4): the fault matrix's gate is accepted only when
/// its run covered the plan, combination by combination; passing tests alone
/// (here without any combination's line) are blocked. Other cargo tests are
/// judged as before.
#[test]
fn the_fault_matrix_gate_receipt_needs_every_planned_combination() {
    use autogenesis_core::fault_matrix_gate::FAULT_MATRIX_GATES;
    let dir = tempfile::tempdir().expect("tempdir");
    let stdout = b"running 1 test\ntest runner::canonical_verify::lane_sweep::tests::fault::every_point_stopped_by_a_stop_request_settles ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    // #160 E11a review 13/14 (§23.4a, §24.8): four dedicated gates.
    assert_eq!(FAULT_MATRIX_GATES.len(), 4);
    for (command, accepted) in FAULT_MATRIX_GATES
        .iter()
        .map(|gate| (gate.command, false))
        .chain([(
            "cargo test --package kagiroi_task_runtime --lib --tests",
            true,
        )])
    {
        let path = dir
            .path()
            .join(format!("{}.json", gate_id_for_command(command)));
        write_host_test_gate_artifact(
            &path,
            &gate_id_for_command(command),
            command,
            None,
            TEST_PARENT_RUN_ID,
            TEST_EXECUTION_NONCE,
            TEST_GENERATION,
            true,
            true,
            Some(0),
            false,
            true,
            false,
            true,
            stdout,
            b"",
        )
        .expect("write host test gate artifact");
        let artifact = read_json(&path).expect("read artifact");
        assert_eq!(artifact["acceptance_eligible"], accepted, "{artifact}");
        if !accepted {
            assert!(
                artifact["blocking_reason"]
                    .as_str()
                    .unwrap()
                    .starts_with("FAULT_MATRIX_"),
                "{artifact}"
            );
            assert_eq!(
                artifact["fault_matrix_coverage"]["acceptance_eligible"], false,
                "{artifact}"
            );
            // #160 E11a review 12 (§22.6, L3): the receipt names the plan it
            // compared the run with, by path and digest, and the source
            // generation it ran on.
            let coverage = &artifact["fault_matrix_coverage"];
            assert_eq!(
                coverage["plan_path"],
                autogenesis_core::fault_matrix_gate::FAULT_MATRIX_PLAN_PATH,
                "{artifact}"
            );
            let plan = fs::read_to_string(
                crate::env::env_utils::try_workspace_root()
                    .unwrap()
                    .join(autogenesis_core::fault_matrix_gate::FAULT_MATRIX_PLAN_PATH),
            )
            .unwrap();
            assert_eq!(
                coverage["plan_sha256"],
                format!("sha256:{}", sha256_text(&plan)),
                "{artifact}"
            );
            assert_eq!(coverage["source_generation"], TEST_GENERATION, "{artifact}");
            // §28.3: the combinations' lines are read from the child's
            // stderr, which the receipt binds by digest.
            assert_eq!(coverage["case_stream"], "stderr", "{artifact}");
        }
    }
}

/// The scenario selection and baseline invalidation copies that
/// `dev_loop/support.rs` keeps give the same values as
/// `kagiroi_gate_plan_report`, which the production gate plan calls.
#[test]
fn support_selection_and_invalidation_copies_match_the_report_crate() {
    let git = json!({"schema": "kagiroi.git_provenance.v1", "commit": "copies"});
    let mut impacts = [
        &["kernel/src/main.rs"][..],
        &["libraryOS/displayos/src/lib.rs"],
        &["libraryOS/storageos/src/lib.rs", "abi/src/lib.rs"],
        &["xtask/src/main.rs"],
        &["docs/README.md"],
        &["an/unmapped/path"],
        &[],
    ]
    .iter()
    .map(|paths| {
        autogenesis_impact_report_from_paths(
            &git,
            "copies-base",
            paths.iter().map(|path| (*path).to_string()).collect(),
            accepted_test_diff_source(),
        )
    })
    .collect::<Vec<_>>();
    // An impact without classifications.
    let mut unclassified = impacts[0].clone();
    unclassified
        .as_object_mut()
        .expect("impact object")
        .remove("classifications");
    // Docs-only change sets, with and without classifications.
    let docs_only = impacts
        .iter()
        .chain([&unclassified])
        .map(|impact| {
            let mut impact = impact.clone();
            impact["docs_only_change_set"] = json!(true);
            impact
        })
        .collect::<Vec<_>>();
    impacts.push(unclassified);
    impacts.extend(docs_only);
    for impact in &impacts {
        for requested in [
            "frontier-only",
            "autogenesis-controller-focused",
            "autogenesis-qemu-control-plane",
            "boot-to-dawn-screen",
        ] {
            assert_eq!(
                scenario_selection_report_value(impact, requested),
                kagiroi_gate_plan_report::scenario_selection_report_value(impact, requested),
                "scenario selection for {requested}"
            );
        }
        assert_eq!(
            baseline_invalidation_from_impact_engine_value(impact),
            kagiroi_gate_plan_report::baseline_invalidation_value(
                impact,
                &git_provenance_from_sources(&[impact]),
            ),
            "baseline invalidation"
        );
    }
}

// Issue #239 a: the canonical cycle collects independent ordinary failures.

#[cfg(unix)]
#[test]
fn collect_policy_keeps_the_boundary_stop_of_a_command_outside_the_allowlist() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("later-effect");
    let quoted = format!("'{}'", marker.to_string_lossy().replace('\'', "'\\''"));
    let plan = json!({"plan_input_digest": TEST_PLAN_DIGEST, "gates": [
        {"gate_id":"early", "invalidated":true, "command":"exit 7", "completion_contract":"process_exit"},
        {"gate_id":"late", "invalidated":true, "command":format!("printf reached > {quoted}"), "completion_contract":"process_exit"},
    ]});
    let source = workspace_generation().unwrap();
    let summary = run_invalidated_gate_commands_with_policy(
        &plan,
        root.path(),
        &source,
        None,
        None,
        GateExecutionPolicy::CollectIndependentFailures,
        None,
    )
    .unwrap();
    assert!(!marker.exists());
    assert_eq!(summary.measurements.len(), 1);
    assert_eq!(
        summary.measurements[0]["blocking_reason"],
        "PROCESS_EXIT_CONTRACT_NOT_ALLOWLISTED"
    );
    let stop = summary.stopped.expect("stop record");
    assert_eq!(stop["gate_id"], "early");
    assert_eq!(stop["stop"], "GATE_STOP_EXECUTION_BOUNDARY");
    assert_eq!(stop["gate_executed"], true);
    assert_eq!(summary.not_run.len(), 1);
    assert_eq!(summary.not_run[0]["gate_id"], "late");
    assert!(root.path().join("gate-executions/early.json").exists());
    assert!(!root.path().join("gate-executions/late.json").exists());
}

// #239 P10 a2: the runner decides, prepares and finalizes each gate itself
// and leaves only the execution to a `GateExecutor`. These tests drive it
// with an executor that launches nothing.

/// Returns the scripted result for each dispatched gate, in order, and
/// records which gates it was asked to execute.
#[derive(Default)]
struct ScriptedExecutor {
    script: std::collections::VecDeque<(&'static str, Result<BoundedGateOutput>)>,
    calls: Vec<String>,
    /// Gates answered with a verified reuse of the power gate's pass
    /// instead of a scripted output.
    reused: Vec<&'static str>,
    /// What `finish` hands back, and how often it was called.
    finish_record: Option<Value>,
    finished: usize,
}

impl GateExecutor for ScriptedExecutor {
    fn execute(
        &mut self,
        dispatch: &GateDispatch<'_>,
        _launch: &GateLaunch,
    ) -> GateExecutionResult {
        let gate_id = dispatch.planned.gate_id;
        self.calls.push(gate_id.to_string());
        if self.reused.contains(&gate_id) {
            // The power gate's verified reuse, whichever gate it is answered
            // for: only the runner can then refuse it (an observation with
            // other ids cannot be made into this type).
            let reuse = kagiroi_task_runtime::verification_reuse::VerifiedPowerReuse::verify(
                autogenesis_core::gate_reuse::POWER_GATE_ID,
                scripted_reuse_observation(),
            )
            .expect("power gate reuse fixture");
            return GateExecutionResult::Reused(reuse);
        }
        let (expected, output) = self
            .script
            .pop_front()
            .unwrap_or_else(|| panic!("unscripted gate dispatched: {gate_id}"));
        assert_eq!(expected, gate_id, "dispatch order");
        GateExecutionResult::Ran {
            output,
            isolated_tree_kept: true,
        }
    }

    fn finish(&mut self) -> Option<Value> {
        self.finished += 1;
        self.finish_record.clone()
    }
}

/// A reuse observation in the shape the Task reuse session returns; the
/// runner only records it, so the values need not verify.
fn scripted_reuse_observation() -> kagiroi_task_runtime::verification_reuse::GateReuseObservationV1
{
    let power = autogenesis_core::gate_reuse::POWER_GATE_ID;
    let artifact = json!({"name": "receipt.json", "sha256": TEST_PLAN_DIGEST, "bytes": 1});
    serde_json::from_value(json!({
        "schema": "kagiroi.autogenesis.gate_reuse_observation.v1",
        "current": {
            "cycle_id": "cycle-a2", "source_generation": TEST_GENERATION,
            "plan_sha256": TEST_PLAN_DIGEST, "plan_input_digest": TEST_PLAN_DIGEST,
            "context": {
                "gate_id": power, "semantic_version": 1, "input_contract": "test",
                "executor_kind": "cargo", "verifier_sha256": TEST_PLAN_DIGEST,
                "policy_sha256": TEST_PLAN_DIGEST, "executor_sha256": TEST_PLAN_DIGEST,
                "toolchain_sha256": TEST_PLAN_DIGEST, "public_environment_sha256": TEST_PLAN_DIGEST,
                "effective_argv": ["cargo", "test"], "scope": "development_verification",
                "lane": "local_interactive", "strictness": "non_strict",
                "execution_class": "authority-free-local-diagnostic",
                "candidate_execution": "seatbelt-rust-cargo",
            },
        },
        "input_contract_sha256": TEST_PLAN_DIGEST, "input_key": TEST_PLAN_DIGEST,
        "original": {"store_identity_sha256": TEST_PLAN_DIGEST, "task_id": "task-a2", "record": artifact},
        "original_receipt": artifact,
        "original_binding": {
            "producer_run_id": "run-a2", "execution_nonce": TEST_PLAN_DIGEST,
            "source_generation": TEST_GENERATION, "plan_input_digest": TEST_PLAN_DIGEST,
            "gate_id": power, "execution_class": "authority-free-local-diagnostic",
            "candidate_execution": "seatbelt-rust-cargo",
        },
        "input_equivalent": true, "execution_kind": "reused_result",
        "original_process_executed_this_cycle": false, "verification_elapsed_ns": 1,
        "role": "diagnostic_fallback", "adoption_scope": "isolated_diagnostic",
        "acceptance_eligible": false, "release_proof": false, "direct_merge": false,
    }))
    .expect("reuse observation fixture")
}

#[cfg(unix)]
fn scripted_exit(code: i32) -> BoundedGateOutput {
    use std::os::unix::process::ExitStatusExt as _;
    BoundedGateOutput {
        status: Some(std::process::ExitStatus::from_raw((code & 0xff) << 8)),
        stdout: Vec::new(),
        stderr: Vec::new(),
        deadline_exceeded: false,
        cleanup_complete: true,
        process_group_survived_leader_exit: false,
        process_group_quiescent: true,
        output_limit_exceeded: false,
        managed: None,
        child_outcome: None,
    }
}

/// Stopped at its deadline, group reaped: an ordinary, fully observed timeout.
#[cfg(unix)]
fn scripted_timeout() -> BoundedGateOutput {
    BoundedGateOutput {
        status: None,
        deadline_exceeded: true,
        ..scripted_exit(0)
    }
}

/// The leader exited, but the end of its process group was not confirmed.
#[cfg(unix)]
fn scripted_unconfirmed_end() -> BoundedGateOutput {
    BoundedGateOutput {
        cleanup_complete: false,
        process_group_quiescent: false,
        ..scripted_exit(1)
    }
}

fn scripted_fmt(gate_id: &str) -> Value {
    json!({"gate_id": gate_id, "invalidated": true, "completion_contract": "process_exit",
        "command": format!("cargo fmt --check --manifest-path /i239-a2/{gate_id}/Cargo.toml")})
}

#[cfg(unix)]
fn scripted_host_gate(gate_id: &str, host_gate: &str) -> Value {
    json!({"gate_id": gate_id, "invalidated": true, "completion_contract": "typed_artifact",
        "command": format!("cargo run --package xtask -- autogenesis host-gate --gate-id {host_gate} --artifact-dir out/review/host-gates"),
        "expected_artifact": {"path": format!("/i239-a2/{host_gate}.json"), "schema": HOST_GATE_SCHEMA}})
}

fn run_scripted(
    gates: Vec<Value>,
    root: &Path,
    source_generation: &str,
    policy: GateExecutionPolicy,
    script: Vec<(&'static str, Result<BoundedGateOutput>)>,
) -> (Result<GateRunSummary>, Vec<String>) {
    let mut executor = ScriptedExecutor {
        script: script.into(),
        ..ScriptedExecutor::default()
    };
    let summary = run_scripted_with(gates, root, source_generation, policy, &mut executor);
    (summary, executor.calls)
}

/// Runs the plan through the same entry the cycle uses after its executor
/// exists: the schedule, then the executor's `finish` and its record.
fn run_scripted_with(
    gates: Vec<Value>,
    root: &Path,
    source_generation: &str,
    policy: GateExecutionPolicy,
    executor: &mut ScriptedExecutor,
) -> Result<GateRunSummary> {
    let plan = json!({"plan_input_digest": TEST_PLAN_DIGEST, "gates": gates});
    let execution_dir = root.join("gate-executions");
    fs::create_dir_all(&execution_dir).unwrap();
    let summary = run_gate_schedule_and_finish(
        &plan,
        &execution_dir,
        source_generation,
        None,
        policy,
        executor,
        None,
    );
    assert!(
        executor.script.is_empty(),
        "scripted gates left undispatched"
    );
    summary
}

#[cfg(unix)]
fn measured(summary: &GateRunSummary, key: &str) -> Vec<Value> {
    summary
        .measurements
        .iter()
        .map(|m| m[key].clone())
        .collect()
}

fn receipt_exists(root: &Path, gate_id: &str) -> bool {
    root.join(format!("gate-executions/{gate_id}.json"))
        .exists()
}

#[cfg(unix)]
#[test]
fn managed_measurement_preserves_actual_start_and_interruption() {
    let source = workspace_generation().unwrap();
    for (launched, interrupted_by, output_limit_exceeded, passed) in [
        (Some(100), None, false, true),
        (None, None, false, false),
        (Some(100), Some(libc::SIGTERM), false, false),
        (Some(100), None, true, false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let mut result = scripted_exit(0);
        if launched.is_none() {
            result.status = None;
        }
        result.output_limit_exceeded = output_limit_exceeded;
        result.managed = Some(ManagedGateObservation {
            child_started: launched.is_some(),
            child_started_at_monotonic_ms: launched,
            interrupted_by,
            captured_output: json!({"limit_exceeded": output_limit_exceeded}),
        });
        let (summary, calls) = run_scripted(
            vec![scripted_fmt("managed")],
            root.path(),
            &source,
            GateExecutionPolicy::StopAfterFirstFailure,
            vec![("managed", Ok(result))],
        );
        let summary = summary.unwrap();
        assert_eq!(calls, ["managed"]);
        let measurement = &summary.measurements[0];
        assert_eq!(measurement["process_executed"], launched.is_some());
        assert_eq!(measurement["acceptance_eligible"], passed);
        assert_eq!(
            measurement["managed_supervision"]["child_started_at_monotonic_ms"],
            json!(launched)
        );
        assert_eq!(
            measurement["managed_supervision"]["interrupted_by"],
            json!(interrupted_by)
        );
        assert!(receipt_exists(root.path(), "managed"));
    }
}

#[cfg(unix)]
#[test]
fn managed_interruption_stops_independent_gate_collection() {
    let source = workspace_generation().unwrap();
    let root = tempfile::tempdir().unwrap();
    let mut result = scripted_exit(130);
    result.managed = Some(ManagedGateObservation {
        child_started: true,
        child_started_at_monotonic_ms: Some(100),
        interrupted_by: Some(libc::SIGINT),
        captured_output: json!({"limit_exceeded":false}),
    });
    let (summary, calls) = run_scripted(
        vec![scripted_fmt("managed"), scripted_fmt("later")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![("managed", Ok(result))],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["managed"]);
    assert_eq!(summary.stopped.unwrap()["stop"], "GATE_STOP_CANCELLED");
    assert!(!receipt_exists(root.path(), "later"));
}

#[cfg(unix)]
#[test]
fn scripted_collect_run_records_passes_ordinary_failures_and_timeouts_in_plan_order() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let (summary, calls) = run_scripted(
        ["a", "b", "c", "d"].map(scripted_fmt).to_vec(),
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![
            ("a", Ok(scripted_exit(0))),
            ("b", Ok(scripted_exit(1))),
            ("c", Ok(scripted_timeout())),
            ("d", Ok(scripted_exit(0))),
        ],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a", "b", "c", "d"]);
    assert_eq!(
        measured(&summary, "gate_id"),
        [json!("a"), json!("b"), json!("c"), json!("d")]
    );
    assert_eq!(
        measured(&summary, "acceptance_eligible"),
        [json!(true), json!(false), json!(false), json!(true)]
    );
    assert_eq!(
        measured(&summary, "blocking_reason"),
        [
            json!("not_applicable"),
            json!("CHILD_PROCESS_EXIT_FAILED"),
            json!("CHILD_PROCESS_DEADLINE_EXCEEDED"),
            json!("not_applicable"),
        ]
    );
    assert_eq!(
        measured(&summary, "status_code"),
        [json!(0), json!(1), Value::Null, json!(0)]
    );
    assert_eq!(summary.measurements[2]["deadline_exceeded"], true);
    assert!(summary.stopped.is_none(), "{:?}", summary.stopped);
    assert!(summary.not_run.is_empty());
    for id in ["a", "b", "c", "d"] {
        assert!(receipt_exists(root.path(), id), "{id}");
    }
}

#[cfg(unix)]
#[test]
fn scripted_isolated_run_leaves_what_it_cannot_isolate_and_goes_on() {
    let source = workspace_generation().unwrap();
    let test = |gate_id: &str| {
        json!({"gate_id": gate_id, "invalidated": true, "completion_contract": "process_exit",
            "command": format!("cargo check --package {gate_id}")})
    };
    let exited = |code| BoundedGateOutput {
        child_outcome: Some("exited".to_string()),
        ..scripted_exit(code)
    };
    let run = |script: Vec<(&'static str, Result<BoundedGateOutput>)>| {
        let root = tempfile::tempdir().unwrap();
        let mut executor = ScriptedExecutor {
            script: script.into(),
            ..ScriptedExecutor::default()
        };
        let plan = json!({"plan_input_digest": TEST_PLAN_DIGEST, "gates": [
            test("a"), scripted_host_gate("host", "doc-index"), test("b"),
        ]});
        let execution_dir = root.path().join("gate-executions");
        fs::create_dir_all(&execution_dir).unwrap();
        let summary = run_gate_schedule_and_finish(
            &plan,
            &execution_dir,
            &source,
            Some(CandidateExecution::SeatbeltCargo),
            GateExecutionPolicy::CollectIndependentFailures,
            &mut executor,
            None,
        )
        .unwrap();
        assert!(receipt_exists(root.path(), "host"));
        (summary, executor.calls)
    };
    let accepted = |m: &Value| m["acceptance_eligible"] == true;
    // It never starts, is recorded as unmet, and the next gate runs.
    let (summary, calls) = run(vec![("a", Ok(exited(0))), ("b", Ok(exited(0)))]);
    assert_eq!(calls, ["a", "b"]);
    assert!(summary.stopped.is_none(), "{:?}", summary.stopped);
    assert!(summary.not_run.is_empty());
    assert_eq!(
        measured(&summary, "blocking_reason"),
        [
            json!("not_applicable"),
            json!(CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON),
            json!("not_applicable"),
        ]
    );
    assert!(only_gates_left_outside_isolation(
        &summary.measurements,
        accepted
    ));
    // A failure beside it stays a failure.
    let (summary, calls) = run(vec![("a", Ok(exited(0))), ("b", Ok(exited(1)))]);
    assert_eq!(calls, ["a", "b"]);
    assert!(!only_gates_left_outside_isolation(
        &summary.measurements,
        accepted
    ));
}

#[cfg(unix)]
#[test]
fn scripted_unconfirmed_end_stops_the_run_and_later_gates_are_not_run() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let (summary, calls) = run_scripted(
        vec![
            scripted_fmt("a"),
            scripted_fmt("b"),
            scripted_host_gate("c", "doc-index"),
            scripted_fmt("d"),
        ],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![
            ("a", Ok(scripted_exit(1))),
            ("b", Ok(scripted_unconfirmed_end())),
        ],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a", "b"]);
    assert_eq!(measured(&summary, "gate_id"), [json!("a"), json!("b")]);
    assert_eq!(
        summary.measurements[1]["blocking_reason"],
        "CHILD_PROCESS_GROUP_CLEANUP_INCOMPLETE"
    );
    let stop = summary.stopped.expect("stop record");
    assert_eq!(stop["gate_id"], "b");
    assert_eq!(stop["stop"], "GATE_STOP_TERMINATION_UNCONFIRMED");
    assert_eq!(stop["gate_executed"], true);
    assert_eq!(stop["collected_failure_gate_ids"], json!(["a", "b"]));
    assert_eq!(
        summary.not_run,
        vec![
            json!({"gate_id":"c","reason":"stopped","cause_gate_id":"b","cause":"GATE_STOP_TERMINATION_UNCONFIRMED"}),
            json!({"gate_id":"d","reason":"stopped","cause_gate_id":"b","cause":"GATE_STOP_TERMINATION_UNCONFIRMED"}),
        ]
    );
    assert!(receipt_exists(root.path(), "a") && receipt_exists(root.path(), "b"));
    assert!(!receipt_exists(root.path(), "c") && !receipt_exists(root.path(), "d"));
}

/// A run that was handed no host RAM admission starts no child: the gate is
/// a launch that failed, with nothing left to clean up, and the run stops
/// there (every later gate would be refused the same way).
#[cfg(unix)]
#[test]
fn scripted_parent_admission_refusal_is_a_failed_launch_with_no_child_left() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let refused = ParentAdmissionRefused::observe(
        "NATIVE_CARGO_PARENT_ADMISSION_INVALID",
        root.path(),
        std::io::Error::other("host_admission_fd_missing_or_writable"),
    );
    let text = format!("{refused:#}");
    assert!(text.starts_with(
        "NATIVE_CARGO_PARENT_ADMISSION_INVALID: host_admission_fd_missing_or_writable; no child was started"
    ));
    assert!(text.contains(".git/kagiroi/host-admission.json") && text.contains("doctor"));
    let (summary, calls) = run_scripted(
        vec![scripted_fmt("a"), scripted_fmt("b")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![("a", Err(refused))],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a"]);
    let a = &summary.measurements[0];
    assert_eq!(a["blocking_reason"], "CHILD_PROCESS_LAUNCH_FAILED");
    assert_eq!(a["process_executed"], false);
    assert_eq!(a["acceptance_eligible"], false);
    assert_eq!(a["process_group_quiescent"], true);
    assert_eq!(a["timeout_cleanup_complete"], true);
    assert_eq!(
        summary.stopped.expect("stop record")["stop"],
        "GATE_STOP_TERMINATION_UNCONFIRMED"
    );
    assert!(receipt_exists(root.path(), "a") && !receipt_exists(root.path(), "b"));
}

/// #293 review 1: only the entry pre-check's refusal means that nothing
/// happened, and the runner cannot tell it from a refusal after a recorded
/// effect (discovery ran, then the build was refused). An executor error is
/// therefore an execution whose end is not attested: it gets a receipt, it is
/// never a not-run gate, and a collecting run stops there.
#[cfg(unix)]
#[test]
fn scripted_executor_error_is_an_unattested_execution_never_a_gate_not_run() {
    for policy in [
        GateExecutionPolicy::CollectIndependentFailures,
        GateExecutionPolicy::StopAfterFirstFailure,
    ] {
        let root = tempfile::tempdir().unwrap();
        let source = workspace_generation().unwrap();
        let (summary, calls) = run_scripted(
            vec![scripted_fmt("a"), scripted_fmt("b")],
            root.path(),
            &source,
            policy,
            vec![(
                "a",
                Err(anyhow::anyhow!(
                    "host_ram_parent_budget_exceeded after the discovery child"
                )),
            )],
        );
        let summary = summary.unwrap();
        assert_eq!(calls, ["a"]);
        assert_eq!(summary.measurements.len(), 1);
        let a = &summary.measurements[0];
        assert_eq!(a["gate_id"], "a");
        assert_eq!(a["process_executed"], false);
        assert_eq!(a["acceptance_eligible"], false);
        assert_eq!(a["timeout_cleanup_complete"], false);
        assert_eq!(a["process_group_quiescent"], false);
        assert!(receipt_exists(root.path(), "a"));
        assert!(!receipt_exists(root.path(), "b"));
        if policy == GateExecutionPolicy::CollectIndependentFailures {
            let stop = summary.stopped.expect("stop record");
            assert_eq!(stop["gate_id"], "a");
            assert_eq!(stop["stop"], "GATE_STOP_TERMINATION_UNCONFIRMED");
            assert_eq!(
                summary.not_run,
                vec![
                    json!({"gate_id":"b","reason":"stopped","cause_gate_id":"a","cause":"GATE_STOP_TERMINATION_UNCONFIRMED"}),
                ]
            );
        } else {
            assert!(summary.stopped.is_none() && summary.not_run.is_empty());
        }
    }
}

#[cfg(unix)]
#[test]
fn scripted_source_change_stops_the_run() {
    let root = tempfile::tempdir().unwrap();
    // The run expects a generation this checkout does not have.
    let (summary, calls) = run_scripted(
        vec![scripted_fmt("a"), scripted_fmt("b")],
        root.path(),
        TEST_GENERATION,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![("a", Ok(scripted_exit(0)))],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a"]);
    assert_eq!(
        summary.measurements[0]["blocking_reason"],
        "STALE_SOURCE_GENERATION"
    );
    let stop = summary.stopped.expect("stop record");
    assert_eq!(stop["stop"], "GATE_STOP_SOURCE_CHANGED");
    assert_eq!(summary.not_run.len(), 1);
    assert_eq!(summary.not_run[0]["gate_id"], "b");
}

/// The first host gate after a failure stops all remaining dispatches.
#[cfg(unix)]
#[test]
fn scripted_host_gate_after_a_failure_stops_remaining_host_and_cargo_gates() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let (summary, calls) = run_scripted(
        vec![
            scripted_fmt("a"),
            scripted_host_gate("b", "doc-index"),
            scripted_host_gate("c", "doc-lint"),
            scripted_fmt("d"),
        ],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        vec![("a", Ok(scripted_exit(1)))],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a"]);
    let stop = summary.stopped.expect("stop record");
    assert_eq!(stop["gate_id"], "b");
    assert_eq!(stop["stop"], "GATE_STOP_INDEPENDENCE_UNCONFIRMED");
    assert_eq!(stop["gate_executed"], false);
    assert_eq!(stop["collected_failure_gate_ids"], json!(["a"]));
    let cause = "GATE_STOP_INDEPENDENCE_UNCONFIRMED";
    assert_eq!(
        summary.not_run,
        ["b", "c", "d"]
            .map(|id| json!({"gate_id":id,"reason":"stopped","cause_gate_id":"b","cause":cause}))
            .to_vec()
    );
    assert!(receipt_exists(root.path(), "a"));
    for id in ["b", "c", "d"] {
        assert!(!receipt_exists(root.path(), id), "{id}");
    }
}

/// A gate whose typed expectation is incomplete is never handed to the
/// executor; its receipt says so and the collecting run stops there.
#[cfg(unix)]
#[test]
fn scripted_gate_without_its_typed_expectation_is_not_dispatched() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let mut incomplete = scripted_fmt("a");
    incomplete["completion_contract"] = json!("typed_artifact");
    let (summary, calls) = run_scripted(
        vec![incomplete, scripted_fmt("b")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        Vec::new(),
    );
    let summary = summary.unwrap();
    assert!(calls.is_empty());
    assert_eq!(summary.measurements[0]["process_executed"], false);
    assert_eq!(
        summary.measurements[0]["blocking_reason"],
        "CHILD_TYPED_ARTIFACT_EXPECTATION_MISSING"
    );
    let stop = summary.stopped.expect("stop record");
    assert_eq!(stop["stop"], "GATE_STOP_NOT_ORDINARY_FAILURE");
    assert_eq!(stop["gate_executed"], false);
    assert_eq!(summary.not_run.len(), 1);
    assert!(receipt_exists(root.path(), "a"));
}

#[cfg(unix)]
#[test]
fn scripted_stop_after_first_failure_dispatches_nothing_after_it() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let (summary, calls) = run_scripted(
        vec![scripted_fmt("a"), scripted_fmt("b")],
        root.path(),
        &source,
        GateExecutionPolicy::StopAfterFirstFailure,
        vec![("a", Ok(scripted_exit(1)))],
    );
    let summary = summary.unwrap();
    assert_eq!(calls, ["a"]);
    assert_eq!(measured(&summary, "gate_id"), [json!("a")]);
    assert!(summary.stopped.is_none() && summary.not_run.is_empty());
    assert!(!receipt_exists(root.path(), "b"));
}

/// The plan is read for every gate before the first one starts: a malformed
/// later gate or a repeated gate id fails the run with no gate dispatched
/// and no receipt written.
#[test]
fn a_malformed_or_ambiguous_plan_fails_before_any_gate_is_dispatched() {
    let mut no_command = scripted_fmt("b");
    no_command.as_object_mut().unwrap().remove("command");
    for gates in [
        vec![scripted_fmt("a"), no_command],
        vec![scripted_fmt("a"), scripted_fmt("a")],
    ] {
        let root = tempfile::tempdir().unwrap();
        let (summary, calls) = run_scripted(
            gates,
            root.path(),
            TEST_GENERATION,
            GateExecutionPolicy::CollectIndependentFailures,
            Vec::new(),
        );
        assert!(summary.is_err());
        assert!(calls.is_empty());
        assert!(!receipt_exists(root.path(), "a"));
    }
}

// #312 review: the outcome ids come from the stored records, the executor
// always finishes, and the power gate's reuse is recorded like a gate run.

#[cfg(unix)]
#[test]
fn scripted_power_gate_reuse_is_recorded_and_the_run_goes_on() {
    let power = autogenesis_core::gate_reuse::POWER_GATE_ID;
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let mut executor = ScriptedExecutor {
        script: vec![("b", Ok(scripted_exit(0)))].into(),
        reused: vec![power],
        ..ScriptedExecutor::default()
    };
    let summary = run_scripted_with(
        vec![scripted_fmt(power), scripted_fmt("b")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        &mut executor,
    )
    .unwrap();
    assert_eq!(executor.calls, [power, "b"]);
    assert_eq!(executor.finished, 1);
    assert_eq!(measured(&summary, "gate_id"), [json!(power), json!("b")]);
    assert_eq!(summary.measurements[0]["execution_kind"], "reused_result");
    assert_eq!(summary.measurements[0]["process_executed"], false);
    assert_eq!(summary.measurements[1]["acceptance_eligible"], true);
    assert!(summary.stopped.is_none() && summary.not_run.is_empty());
    assert!(
        root.path()
            .join(format!("gate-executions/{power}.reuse.json"))
            .is_file()
    );
    assert!(!receipt_exists(root.path(), power));
    assert!(receipt_exists(root.path(), "b"));
}

/// A measurement that names another gate than the one it is recorded for
/// (here the power gate's reuse answered for gate `a`) fails the run before
/// the next gate is dispatched; the executor still finishes and its record
/// is written.
#[cfg(unix)]
#[test]
fn scripted_record_for_another_gate_fails_the_run_and_the_executor_still_finishes() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let record =
        json!({"cleanup": {"status": "kept", "reason": "isolated_lane_gate_end_unconfirmed"}});
    let mut executor = ScriptedExecutor {
        reused: vec!["a"],
        finish_record: Some(record.clone()),
        ..ScriptedExecutor::default()
    };
    let error = run_scripted_with(
        vec![scripted_fmt("a"), scripted_fmt("b")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        &mut executor,
    )
    .err()
    .expect("the run fails");
    assert!(
        format!("{error:#}").contains("GATE_RESULT_ID_MISMATCH"),
        "{error:#}"
    );
    assert_eq!(executor.calls, ["a"]);
    assert_eq!(executor.finished, 1);
    let written: Value = serde_json::from_slice(
        &fs::read(
            root.path()
                .join("gate-executions/isolated-candidate-lane.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(written, record);
    // #312 review P2-3: the refused reuse wrote nothing for any gate.
    assert_eq!(
        gate_execution_entries(root.path()),
        ["isolated-candidate-lane.json"]
    );
}

/// The files a run left in its gate execution directory, sorted.
fn gate_execution_entries(root: &Path) -> Vec<String> {
    let mut names = fs::read_dir(root.join("gate-executions"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn stored_outcomes_must_name_their_gate_and_the_checked_ids_are_read_from_them() {
    let gate = scripted_fmt("a");
    let planned = PlannedGate::from_value(&gate).unwrap();
    let mut state = GateRunState::default();
    for (record, reason) in [
        (json!({}), "GATE_RESULT_ID_MISSING"),
        (json!({"gate_id": 7}), "GATE_RESULT_ID_MISSING"),
        (json!({"gate_id": "b"}), "GATE_RESULT_ID_MISMATCH"),
    ] {
        let error = state.record_measurement(&planned, record).unwrap_err();
        assert!(format!("{error:#}").contains(reason), "{error:#}");
    }
    let other = not_run_gate_value("b", "stopped", "b", "GATE_STOP_POLICY");
    let error = state.record_not_run(&planned, other).unwrap_err();
    assert!(
        format!("{error:#}").contains("GATE_RESULT_ID_MISMATCH"),
        "{error:#}"
    );
    // A refused record is not stored.
    assert!(state.measurements.is_empty() && state.not_run.is_empty());
    assert!(state.recorded_outcome_ids().unwrap().is_empty());
    // The ids checked against the plan are what the records hold now.
    state
        .record_measurement(&planned, json!({"gate_id": "a"}))
        .unwrap();
    assert_eq!(state.recorded_outcome_ids().unwrap(), ["a"]);
    state.measurements[0]["gate_id"] = json!(7);
    assert!(state.recorded_outcome_ids().is_err());
    state.measurements[0]["gate_id"] = json!("b");
    assert_eq!(
        gate_outcomes_in_plan_order(&["a"], state.recorded_outcome_ids().unwrap(), true),
        Err(autogenesis_core::gate_schedule::GATE_RESULT_UNKNOWN_ID)
    );
}

/// A run that fails still lets the executor finish and writes its record;
/// the run's own error is returned, also when the record cannot be written.
#[test]
fn a_failed_run_still_finishes_and_keeps_its_own_error() {
    for record_writable in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let record = json!({"cleanup": {"status": "removed"}});
        if !record_writable {
            // A directory where the record goes: writing it fails.
            fs::create_dir_all(
                root.path()
                    .join("gate-executions/isolated-candidate-lane.json"),
            )
            .unwrap();
        }
        let mut executor = ScriptedExecutor {
            finish_record: Some(record.clone()),
            ..ScriptedExecutor::default()
        };
        let error = run_scripted_with(
            vec![scripted_fmt("a"), scripted_fmt("a")],
            root.path(),
            TEST_GENERATION,
            GateExecutionPolicy::CollectIndependentFailures,
            &mut executor,
        )
        .err()
        .expect("the run fails");
        assert!(
            format!("{error:#}").contains("REQUIRED_GATE_DUPLICATE_OR_EMPTY"),
            "{error:#}"
        );
        assert!(executor.calls.is_empty());
        assert_eq!(executor.finished, 1);
        let path = root
            .path()
            .join("gate-executions/isolated-candidate-lane.json");
        if record_writable {
            let written: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(written, record);
        } else {
            assert!(path.is_dir());
        }
    }
}

#[cfg(unix)]
#[test]
fn a_successful_run_finishes_once_and_writes_the_record() {
    let root = tempfile::tempdir().unwrap();
    let source = workspace_generation().unwrap();
    let record = json!({"cleanup": {"status": "removed"}});
    let mut executor = ScriptedExecutor {
        script: vec![("a", Ok(scripted_exit(0)))].into(),
        finish_record: Some(record.clone()),
        ..ScriptedExecutor::default()
    };
    run_scripted_with(
        vec![scripted_fmt("a")],
        root.path(),
        &source,
        GateExecutionPolicy::CollectIndependentFailures,
        &mut executor,
    )
    .unwrap();
    assert_eq!(executor.finished, 1);
    let written: Value = serde_json::from_slice(
        &fs::read(
            root.path()
                .join("gate-executions/isolated-candidate-lane.json"),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(written, record);
}

#[test]
fn a_plans_digest_follows_its_paths_its_source_and_whether_it_runs() {
    let source = format!("sha256:{}", "5".repeat(64));
    let other_source = format!("sha256:{}", "7".repeat(64));
    let one = ["scripts/kagiroi_storage_budget.py"];
    let two = [one[0], "scripts/kagiroi_parallel_workspace.py"];
    let digest = |source: &str, paths: &[&str], run_invalidated: bool| {
        let args = GatePlanArgs {
            run_invalidated,
            ..args()
        };
        let (_, _, _, report) = planned_gate_report(
            &args,
            &json!({"schema": "kagiroi.git_provenance.v1", "commit": "test"}),
            paths.iter().map(|path| (*path).to_string()).collect(),
            json!({
                "generation_before": source,
                "generation_after": source,
                "stable_source_generation": source,
                "source_generation_stable": true,
                "acceptance_eligible": true,
                "blocking_reason": "not_applicable",
            }),
            source,
            true,
        );
        assert!(report["invalidated_gate_count"].as_u64().unwrap() > 0);
        report["plan_input_digest"].as_str().unwrap().to_string()
    };
    let plan = digest(&source, &one, true);
    assert_eq!(plan, digest(&source, &one, true));
    assert_ne!(plan, digest(&source, &two, true));
    assert_ne!(plan, digest(&other_source, &one, true));
    assert_ne!(plan, digest(&source, &one, false));
}

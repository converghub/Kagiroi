use super::*;
#[test]
fn diagnostic_evidence_marked_acceptance_eligible_is_counted() {
    let value = json!({
        "role": DIAGNOSTIC_ROLE,
        "acceptance_eligible": true,
        "nested": [{
            "role": DIAGNOSTIC_ROLE,
            "acceptance_eligible": false
        }]
    });
    assert_eq!(count_diagnostic_acceptance(&value), 1);
}

#[test]
fn parent_observation_requires_current_cycle_and_source_generation() {
    let cycle = json!({
        "cycle_id": "cycle-current",
        "source_generation": "sha256:current",
    });
    let current = json!({
        "schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
        "cycle_id": "cycle-current",
        "source_generation": "sha256:current",
        "terminal_to_process_exit_ms": 401,
        "release_proof": false,
    });
    let stale_cycle = json!({
        "schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
        "cycle_id": "cycle-prior",
        "source_generation": "sha256:current",
        "terminal_to_process_exit_ms": 650,
        "release_proof": false,
    });
    let stale_generation = json!({
        "schema": "kagiroi.build_flight_broker.development_cycle_process_exit.v1",
        "cycle_id": "cycle-current",
        "source_generation": "sha256:prior",
        "terminal_to_process_exit_ms": 650,
        "release_proof": false,
    });

    assert!(parent_observation_matches_cycle(&current, &cycle));
    assert!(!parent_observation_matches_cycle(&stale_cycle, &cycle));
    assert!(!parent_observation_matches_cycle(&stale_generation, &cycle));
}

#[test]
fn local_merge_only_exempts_typed_unstarted_checks() {
    let contract = "kagiroi.autogenesis.dev_loop_closeout.v1";
    let source = "current";
    let mut report = json!({
        "schema":"kagiroi.autogenesis.development_cycle_live_requirements.v1",
        "source_generation": source, "required": true, "source_probe_failure": null,
        "required_requirement_count": 2, "completed_requirement_count": 1,
        "acceptance_eligible": false, "release_proof": false,
        "requirements": [
            {"scenario":"image","evidence_contract":contract,"changed_paths":["input"]},
            {"scenario":"running","evidence_contract":contract,"changed_paths":["display"]}
        ],
        "requirement_evaluations": [
            {"scenario":"image","acceptance_eligible":false},
            {"scenario":"running","evaluation":"executed","preselection_path":"boot","acceptance_eligible":true,"blocking_reason":"not_applicable"}
        ],
        "results":[{"scenario":"running","requirement_index":1,"evidence_contract":contract,
            "preselection":{"path":"boot"},"command_result_ok":true,"changed_paths":["display"],
            "validation":{"acceptance_eligible":true,"expected_source_generation":source,
                "expected_evidence_contract":contract,"scenario":"running","failures":[],"release_proof":false},
            "acceptance_eligible":true,"blocking_reason":"not_applicable"}],
        "unevaluated_requirements":[{"scenario":"image","requirement_index":0,"evidence_contract":contract,
            "acceptance_eligible":false,"stopped_after_scenario":null,"preselection":{"target_started":false}}]
    });
    for (unsupported, path, reason, allowed) in [
        (true, "missing", "LIVE_VERIFICATION_PATH_MISSING", true),
        (true, "missing", "LIVE_KERNEL_ABI_PATH_UNSUPPORTED", true),
        (
            true,
            "missing",
            "LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED",
            true,
        ),
        (true, "missing", "LIVE_TARGET_SESSION_MISSING", false),
        (true, "missing", "LIVE_CLOSEOUT_NOT_ACCEPTED", false),
        (false, "boot", "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED", false),
        (
            false,
            "swap_supervisor_handoff_rollback_and_restore",
            "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED",
            true,
        ),
        (
            false,
            "self_host_image_cold_boot_readback_restore",
            "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED",
            true,
        ),
    ] {
        let status = if unsupported {
            "not_started_no_live_path"
        } else {
            "not_started_founder_unregistered"
        };
        report["blocking_reason"] = json!(reason);
        let summary = &mut report["requirement_evaluations"][0];
        summary["evaluation"] = json!(status);
        summary["preselection_path"] = json!(path);
        summary["blocking_reason"] = json!(reason);
        let skip = &mut report["unevaluated_requirements"][0];
        skip["evaluation"] = json!(status);
        skip["blocking_reason"] = json!(reason);
        skip["preselection"]["blocking_reason"] = json!(reason);
        skip["preselection"]["path"] = json!(path);
        skip["preselection"]["structurally_unsupported"] = json!(unsupported);
        assert_eq!(
            local_merge_warnings_only(&report),
            allowed,
            "{reason} {path}"
        );
    }
    for (pointer, value) in [
        ("/results/0/command_result_ok", json!(false)),
        ("/results/0/validation/acceptance_eligible", json!(false)),
        ("/results/0/validation/failures", json!(["timeout"])),
        (
            "/results/0/validation/expected_source_generation",
            json!("old"),
        ),
        ("/results/0/acceptance_eligible", json!(false)),
        ("/source_probe_failure", json!({})),
        (
            "/unevaluated_requirements/0/preselection/target_started",
            json!(true),
        ),
        ("/unevaluated_requirements/0/requirement_index", json!(1)),
        (
            "/unevaluated_requirements/0/stopped_after_scenario",
            json!("running"),
        ),
        (
            "/requirement_evaluations/0/evaluation",
            json!("not_evaluated_after_stop"),
        ),
        ("/results", json!([])),
        ("/required_requirement_count", json!(1)),
        ("/release_proof", json!(true)),
        ("/acceptance_eligible", json!(true)),
    ] {
        let mut bad = report.clone();
        *bad.pointer_mut(pointer).unwrap() = value;
        assert!(!local_merge_warnings_only(&bad), "{pointer}");
    }
    report["results"] = json!([]);
    report["completed_requirement_count"] = json!(0);
    report["required_requirement_count"] = json!(1);
    for key in ["requirements", "requirement_evaluations"] {
        report[key].as_array_mut().unwrap().pop();
    }
    assert!(local_merge_warnings_only(&report));
}

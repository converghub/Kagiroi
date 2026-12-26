use super::*;

const SOURCE: &str = "sha256:5555555555555555555555555555555555555555555555555555555555555555";
const PHASES: [&str; 8] = [
    "generation_preparation",
    "goal_current",
    "impact",
    "preflight",
    "gate_plan",
    "live",
    "cleanup",
    "review_decision",
];

fn measurement(gate_id: &str, impacted: bool, started: u64, terminal: u64) -> Value {
    json!({
        "gate_id": gate_id,
        "command": format!("cargo test --package xtask {gate_id}"),
        "failure_bucket": "host_tests",
        "impacted_semantic_feedback_eligible": impacted,
        "elapsed_ms": terminal - started,
        "started_at_monotonic_ms": started,
        "terminal_at_monotonic_ms": terminal,
        "acceptance_eligible": true,
        "release_proof": false,
        "blocking_reason": "not_applicable",
    })
}

/// PR #213's first attempt: all gates passed, the controller (xtask) build made the
/// request-clock first feedback 52,964 ms.
fn pr213_clocks() -> TimingClocks {
    TimingClocks {
        request_accepted_ms: Some(868_977_618),
        cycle_entry_ms: Some(869_027_022),
        completion_ms: Some(869_506_710),
    }
}

fn pr213_measurements() -> Vec<Value> {
    vec![
        measurement(
            "build-source-regular-development",
            true,
            869_028_148,
            869_030_582,
        ),
        measurement("cargo-test-c058800f055a", false, 869_030_600, 869_100_000),
    ]
}

struct ClockGuard;
impl ClockGuard {
    fn set(clocks: TimingClocks) -> Self {
        TEST_CLOCKS.with(|slot| slot.set(Some(clocks)));
        Self
    }
}
impl Drop for ClockGuard {
    fn drop(&mut self) {
        TEST_CLOCKS.with(|slot| slot.set(None));
    }
}

fn test_args(artifact_dir: &Path) -> DevelopmentCycleArgs {
    DevelopmentCycleArgs {
        changed: true,
        base: "f7af85b980a5273e5ee1cfc069a8ae7954751425".to_string(),
        goal: PathBuf::from("docs/goal.md"),
        artifact_dir: artifact_dir.to_path_buf(),
        target: None,
        ensure_target: false,
        baseline: "dawn-ready".to_string(),
        hotload: "changed".to_string(),
        plan_only: false,
        no_live: false,
        apply_owned_orphan_cleanup: false,
        strict: false,
        allow_blocked_exit_zero: true,
        isolated_candidate_execution: None,
        no_gate_reuse: false,
        guest_slot_ticket: None,
        merge_gates: false,
        local_merge_warnings: false,
    }
}

fn broker_context(semantic: char) -> Value {
    json!({
        "action_id": format!("sha256:{}", "a".repeat(64)),
        "owner_episode_digest": format!("sha256:{}", "b".repeat(64)),
        "semantic_env_digest": format!("sha256:{}", semantic.to_string().repeat(64)),
        "source_generation": SOURCE,
    })
}

/// Run `finish_development_cycle` on a fixture root whose gates all passed,
/// with fixed clocks and gate measurements; return the published cycle.
fn finish_fixture(
    root: &Path,
    cycle_id: &str,
    clocks: TimingClocks,
    measurements: Vec<Value>,
) -> Value {
    fs::create_dir_all(root.join("gate-plan")).unwrap();
    write_json(
        &root.join("gate-plan/gate-timing-report.json"),
        &json!({"measurements": measurements, "acceptance_eligible": true}),
    )
    .unwrap();
    write_json(
        &root.join("artifact-lifecycle-closeout.json"),
        &json!({
            "cycle_owned_ram_backing_survivors": 0,
            "orphan_postcondition_met_within_deadline": true,
        }),
    )
    .unwrap();
    let phases = PHASES
        .iter()
        .map(|phase| {
            json!({
                "phase": phase,
                "status": "passed",
                "source_generation_matches": true,
                "acceptance_eligible": true,
                "artifact": {
                    "path": path_str(&root.join(format!("{phase}-missing.json"))),
                    "exists": true,
                    "digest": format!("sha256:{}", "c".repeat(64)),
                },
            })
        })
        .collect::<Vec<_>>();
    let _clocks = ClockGuard::set(clocks);
    let args = test_args(root);
    finish_development_cycle(
        &args,
        &broker_context('d'),
        cycle_id,
        1,
        Duration::from_millis(479_482),
        &json!({}),
        SOURCE,
        phases,
        true,
        "not_applicable",
        Some(SOURCE),
    )
    .expect("blocked exits zero only with --allow-blocked-exit-zero");
    read_json(&root.join("development-cycle.json")).unwrap()
}

#[test]
fn cycle_with_passed_gates_is_done_on_the_split_of_its_time() {
    let dir = tempfile::tempdir().unwrap();
    let cycle = finish_fixture(
        dir.path(),
        "development-cycle-pr213-attempt-one",
        pr213_clocks(),
        pr213_measurements(),
    );
    assert_eq!(cycle["status"], "done");
    assert_eq!(cycle["blocking_reason"], "not_applicable");
    let slo = read_json(&dir.path().join("development-cycle-slo.json")).unwrap();
    assert_eq!(slo["impacted_test_feedback"]["current_cycle_ms"], 2_434);
    assert_eq!(
        slo["impacted_test_feedback"]["request_to_first_impacted_feedback_ms"],
        52_964
    );
    assert_eq!(slo["preparation"]["observed_ms"], 50_530);
    assert_eq!(slo["timing_split"]["request_to_completion_ms"], 529_092);
    assert_eq!(slo["cycle_duration_informational_ms"], 479_482);
    assert_eq!(slo["timing_slo_met"], true);
    assert_eq!(slo["local_cycle_acceptance_eligible"], true);
    // The history sample keeps its broker-owned request clock.
    let sample = read_json(
        &dir.path()
            .join("history/development-cycle-pr213-attempt-one.json"),
    )
    .unwrap();
    assert_eq!(sample["impacted_feedback_ms"], 52_964);
}

#[test]
fn unmet_required_timing_slos_keep_the_cycle_from_done_with_typed_reasons() {
    let over_budget = tempfile::tempdir().unwrap();
    let clocks = TimingClocks {
        request_accepted_ms: Some(1_000_000),
        cycle_entry_ms: Some(1_070_000),
        completion_ms: Some(1_500_000),
    };
    let cycle = finish_fixture(
        over_budget.path(),
        "development-cycle-preparation-over-budget",
        clocks,
        vec![measurement("first", true, 1_080_000, 1_082_000)],
    );
    assert_eq!(cycle["status"], "blocked");
    assert_eq!(cycle["acceptance_eligible"], false);
    assert_eq!(cycle["functional_acceptance_eligible"], true);
    assert_eq!(cycle["blocking_reason"], PREPARATION_BUDGET_NOT_MET);

    let slow_first_feedback = tempfile::tempdir().unwrap();
    let cycle = finish_fixture(
        slow_first_feedback.path(),
        "development-cycle-first-feedback-over-threshold",
        clocks,
        vec![measurement("first", true, 1_005_000, 1_061_265)],
    );
    assert_eq!(cycle["status"], "blocked");
    assert_eq!(cycle["blocking_reason"], IMPACTED_FEEDBACK_SLO_NOT_MET);
    let slo = read_json(
        &slow_first_feedback
            .path()
            .join("development-cycle-slo.json"),
    )
    .unwrap();
    assert_eq!(slo["impacted_test_feedback"]["current_cycle_ms"], 56_265);
    assert_eq!(slo["local_cycle_acceptance_eligible"], false);
    assert_eq!(slo["non_timing_slo_met"], true);
    assert_eq!(slo["timing_slo_met"], false);
}

#[cfg(unix)]
#[test]
fn first_feedback_history_comes_only_from_bound_snapshots_measured_from_gate_start() {
    use std::os::unix::fs::PermissionsExt as _;
    let workspace = tempfile::tempdir().unwrap();
    let workspace_root = workspace.path().canonicalize().unwrap();
    let snapshot = workspace_root.join("out/reactor/development-cycle-v1/cycles/c1");
    fs::create_dir_all(&snapshot).unwrap();
    let write_private = |path: &Path, value: &Value| -> String {
        let bytes = serde_json::to_vec(value).unwrap();
        fs::write(path, &bytes).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
        hex::encode(Sha256::digest(&bytes))
    };
    let sample_for = |slo: &Value| -> Value {
        let slo_digest = write_private(&snapshot.join("development-cycle-slo.json"), slo);
        let manifest_digest = write_private(
            &snapshot.join("cycle-manifest.json"),
            &json!({"files": [{"path": "development-cycle-slo.json", "sha256": slo_digest}]}),
        );
        json!({
            "cycle_id": "c1",
            "source_generation": SOURCE,
            "impacted_feedback_applicable": true,
            "impacted_feedback_route_digest": "sha256:route",
            "snapshot_manifest": {
                "path": "out/reactor/development-cycle-v1/cycles/c1/cycle-manifest.json",
                "digest": format!("sha256:{manifest_digest}"),
            },
        })
    };
    let measured = json!({
        "cycle_id": "c1",
        "source_generation": SOURCE,
        "impacted_test_feedback": {"measured_clock": FIRST_FEEDBACK_CLOCK, "current_cycle_ms": 2_434},
    });
    let record = bound_history_first_feedback_record_in(&workspace_root, &sample_for(&measured))
        .expect("first feedback record");
    assert_eq!(record["first_feedback_after_gate_start_ms"], 2_434);
    // A snapshot that recorded only the request clock is not converted.
    let request_clock = json!({
        "cycle_id": "c1",
        "source_generation": SOURCE,
        "impacted_test_feedback": {"current_cycle_ms": 52_964},
    });
    assert!(
        bound_history_first_feedback_record_in(&workspace_root, &sample_for(&request_clock))
            .is_none()
    );
    // The snapshot file must be the one its manifest names.
    let sample = sample_for(&measured);
    fs::write(snapshot.join("development-cycle-slo.json"), b"{}").unwrap();
    assert!(bound_history_first_feedback_record_in(&workspace_root, &sample).is_none());
}

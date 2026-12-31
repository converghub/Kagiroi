//! Cycle and dependency record collection fixtures. They do not mint an authenticated reuse
//! proof: absent original history always refuses after saving review bytes.
use super::*;
use crate::domain::write_new;
use crate::verification_reuse::{OBSERVATION_SCHEMA, POWER_GATE_ID};
use std::fs;

fn exited() -> CommandReceipt {
    CommandReceipt {
        argv: Vec::new(),
        exit_code: Some(0),
        outcome: "exited".into(),
        elapsed_ms: 0,
        child_reaped: true,
        child_started: true,
        stdout: Vec::new(),
        stderr: Vec::new(),
        output_bytes_observed: 0,
        output_failure: None,
        execution_domain: "test".into(),
        acceptance_eligible: false,
        release_proof: false,
        guest_actual: false,
        supervisor: None,
        supervisor_wait: None,
    }
}

fn subject(root: &Path) -> Subject<'_> {
    Subject {
        source: root,
        lanes_root: root,
        commit: "base",
        format: "sha1",
        patch: "none",
        verified_tree: "tree",
        dependencies: "vendor",
    }
}

fn collected(
    reused: bool,
    tampered: bool,
) -> (tempfile::TempDir, Value, Result<Collected, TaskError>) {
    collected_from(c::Gates::Isolated, reused, tampered)
}

fn collected_from(
    ran: c::Gates,
    reused: bool,
    tampered: bool,
) -> (tempfile::TempDir, Value, Result<Collected, TaskError>) {
    let host = ran == c::Gates::Host;
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let lane = root.join("lane");
    let task = root.join("task");
    fs::create_dir_all(lane.join(ran.cycle_dir()).join("gate-plan/gate-executions")).unwrap();
    fs::create_dir_all(&task).unwrap();
    let store = crate::FileTaskStore::open(root.join("store")).unwrap();
    let generation = format!("sha256:{}", "a".repeat(64));
    let cycle = json!({"schema":c::CYCLE_SCHEMA,"base":"base","cycle_id":"cycle",
        "source_generation":generation,"final_source_generation":generation,
        "phases":[{"phase":"gate_plan","status":"passed"}],"verdict":"diagnostic_only",
        "status":"done","blocking_reason":"NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF"});
    let bytes=serde_json::to_vec(&if reused {
        json!({"schema":OBSERVATION_SCHEMA,"execution_kind":"reused_result","acceptance_eligible":false})
    } else {
        let mut verdict = json!({"gate_id":POWER_GATE_ID,"acceptance_eligible":true});
        if !host {
            verdict["candidate_execution"] = json!("seatbelt_rust_cargo");
        }
        verdict
    }).unwrap();
    let suffix = if reused { "reuse.json" } else { "json" };
    let relative = format!(
        "{}/gate-plan/gate-executions/{POWER_GATE_ID}.{suffix}",
        ran.cycle_dir()
    );
    let digest = format!(
        "sha256:{}",
        crate::sha256(if tampered { b"different" } else { &bytes })
    );
    let reference = json!({"path":relative,"digest":digest,"exists":true});
    let measurement = if reused {
        json!({"gate_id":POWER_GATE_ID,"execution_kind":"reused_result","process_executed":false,
            "original_process_executed_this_cycle":false,"status_success":true,"diagnostic_obligation_satisfied":true,
            "role":"diagnostic_fallback","adoption_scope":"isolated_diagnostic","acceptance_eligible":false,
            "release_proof":false,"direct_merge":false,"deadline_exceeded":false,"reuse_observation":reference})
    } else {
        json!({"gate_id":POWER_GATE_ID,"execution_receipt":reference})
    };
    write_new(
        &lane.join(ran.cycle_dir()).join(c::CYCLE_RECORD),
        &serde_json::to_vec(&cycle).unwrap(),
    )
    .unwrap();
    write_new(
        &lane.join(ran.cycle_dir()).join(c::CYCLE_TIMING),
        &serde_json::to_vec(&json!({"measurements":[measurement]})).unwrap(),
    )
    .unwrap();
    write_new(&lane.join(relative), &bytes).unwrap();
    let cycled = exited();
    let subject = subject(&root);
    let (receipt, result) = collect_and_check(
        &task,
        &lane,
        &subject,
        &generation,
        &cycled,
        &store,
        None,
        ran,
    );
    if host && reused {
        return (temp, receipt, result);
    }
    let name = format!(
        "gate-{POWER_GATE_ID}.{}.json",
        if reused { "reuse" } else { "verdict" }
    );
    assert_eq!(fs::read(task.join(&name)).unwrap(), bytes);
    assert!(
        receipt["artifacts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == name && v["sha256"] == crate::sha256(&bytes))
    );
    (temp, receipt, result)
}

#[test]
fn fresh_collection_keeps_the_existing_no_reuse_success() {
    let (_temp, receipt, result) = collected(false, false);
    let collected = result.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(receipt["outcome"], "passed");
    assert!(collected.pending_original.is_none());
    assert_eq!(collected.reuse_summary["original"]["requested"], false);
}

#[test]
fn the_owners_run_is_collected_from_its_own_place_and_never_reuses_a_result() {
    let (_temp, receipt, result) = collected_from(c::Gates::Host, false, false);
    let collected = result.unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(receipt["outcome"], "passed");
    assert_eq!(collected.cycle.gates.len(), 1);
    assert_eq!(collected.cycle.gates[0].candidate_execution, "host");
    let (_temp, receipt, result) = collected_from(c::Gates::Host, true, false);
    assert_eq!(receipt["outcome"], "blocked");
    assert!(
        matches!(result,Err(TaskError::Rejected(reason)) if reason=="development_cycle_result_kind_invalid")
    );
}

#[test]
fn reuse_without_current_request_or_history_is_saved_then_refused() {
    let (_temp, receipt, result) = collected(true, false);
    assert_eq!(receipt["outcome"], "blocked");
    assert!(
        matches!(result,Err(TaskError::Rejected(reason)) if reason=="development_cycle_reuse_not_requested")
    );
}

#[test]
fn digest_mismatch_keeps_the_exact_failed_bytes_for_review() {
    for reused in [false, true] {
        let (_temp, receipt, result) = collected(reused, true);
        assert_eq!(receipt["outcome"], "blocked");
        assert!(
            matches!(result,Err(TaskError::Rejected(reason)) if reason=="development_cycle_result_digest_mismatch")
        );
    }
}

#[test]
fn missing_dependency_record_and_wrong_tree_leave_distinct_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let lane = temp.path().join("lane");
    let task = temp.path().join("task");
    let path = lane.join(GATE_LANE_RECORD);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::create_dir(&task).unwrap();
    let subject = subject(temp.path());
    let (missing, result) = gate_lane_dependencies(&task, &lane, &subject, false);
    assert!(
        matches!(result, Err(TaskError::Rejected(reason)) if reason == "canonical_gate_lane_record_missing")
    );
    assert_eq!(missing["outcome"], "stopped");
    assert_eq!(fs::read_dir(&task).unwrap().count(), 0);

    let bytes = serde_json::to_vec(&json!({
        "schema": GATE_LANE_SCHEMA,
        "candidate_execution": crate::isolated::SEATBELT_RUST_CARGO,
        "tree": "other",
        "dependencies": {"schema": crate::deps::SCHEMA, "outcome": "prepared", "vendor_sha256": subject.dependencies}
    })).unwrap();
    fs::write(&path, &bytes).unwrap();
    let (wrong_tree, result) = gate_lane_dependencies(&task, &lane, &subject, false);
    assert!(
        matches!(result, Err(TaskError::Rejected(reason)) if reason == "canonical_gate_lane_tree_differs_from_verified_tree")
    );
    assert_eq!(wrong_tree["outcome"], "stopped");
    assert_eq!(wrong_tree["tree"], "other");
    assert_eq!(wrong_tree["artifacts"][0]["sha256"], crate::sha256(&bytes));
    assert_eq!(
        fs::read(task.join("isolated-candidate-lane.json")).unwrap(),
        bytes
    );
}

#[test]
fn missing_cycle_record_stops_collection_before_publishing_artifacts() {
    let temp = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let lane = root.join("lane");
    let task = root.join("task");
    fs::create_dir(&lane).unwrap();
    fs::create_dir(&task).unwrap();
    let store = crate::FileTaskStore::open(root.join("store")).unwrap();
    let mut run = exited();
    run.exit_code = Some(70);
    let (receipt, result) = collect_and_check(
        &task,
        &lane,
        &subject(&root),
        "generation",
        &run,
        &store,
        None,
        c::Gates::Isolated,
    );
    assert!(
        matches!(result, Err(TaskError::Rejected(reason)) if reason == "development_cycle_record_missing:unknown")
    );
    assert_eq!(receipt["outcome"], "blocked");
    assert_eq!(receipt["artifacts"], json!([]));
    assert_eq!(fs::read_dir(task).unwrap().count(), 0);
}

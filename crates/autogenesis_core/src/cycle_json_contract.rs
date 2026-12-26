//! Pure cycle JSON/timing contracts extracted without changing verdict rules.
//! Clocks, environment, filesystem reads and publication stay with the caller.
use crate::constants::DIAGNOSTIC_ROLE;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// Threshold of the first feedback after gate start (inclusive).
pub const FIRST_FEEDBACK_THRESHOLD_MS: u64 = 30_000;
/// Provisional operational budget of preparation (inclusive), decided by the
/// user's review of #224 on 2026-11-13. It is a policy value, not a statistic
/// of the reference corpus. Together with the 30 s first feedback it allows
/// up to 90 s from broker acceptance to first feedback (the old single rule
/// allowed 30 s). The controller cold-build target (D4b, 15 s) is a separate
/// sub-target of this time.
pub const PREPARATION_BUDGET_MS: u64 = 60_000;
pub const PREPARATION_REFERENCE_CORPUS: &str =
    "docs/plans/evidence/issue195/runs/cycle-timing/preparation-reference-corpus-20261113.json";
pub const FIRST_FEEDBACK_CLOCK: &str =
    "gate_executor_first_gate_start_to_first_impacted_semantic_terminal_monotonic";
pub const TIMING_SPLIT_SCHEMA: &str = "kagiroi.autogenesis.development_cycle_timing_split.v1";
pub const IMPACTED_FEEDBACK_SLO_NOT_MET: &str = "IMPACTED_TEST_FEEDBACK_SLO_NOT_MET";
pub const PREPARATION_BUDGET_NOT_MET: &str = "PREPARATION_BUDGET_NOT_MET";
/// SLO components that describe the functional run, not its speed.
pub const NON_TIMING_SLO_KEYS: &[&str] = &[
    "receipt_phase_coverage",
    "deadline_and_suspend",
    "runtime_only_env_no_rebuild",
    "proof_boundary",
    "source_generation_integrity",
    "service_local_no_build_rate",
    "artifact_lifecycle",
];
/// Host monotonic clocks of one attempt. `None` when not observed.
#[derive(Clone, Copy, Debug, Default)]
pub struct TimingClocks {
    pub request_accepted_ms: Option<u64>,
    pub cycle_entry_ms: Option<u64>,
    pub completion_ms: Option<u64>,
}

pub fn later(start: Option<u64>, end: Option<u64>) -> Option<u64> {
    start
        .zip(end)
        .and_then(|(start, end)| end.checked_sub(start))
}

pub fn timing_split_value(clocks: &TimingClocks, measurements: &[Value]) -> Value {
    let first_gate_start = measurements
        .iter()
        .filter_map(|measurement| {
            measurement
                .get("started_at_monotonic_ms")
                .and_then(Value::as_u64)
        })
        .min();
    let impacted = first_impacted_semantic_measurement(measurements);
    let impacted_terminal = impacted
        .and_then(|measurement| measurement.get("terminal_at_monotonic_ms"))
        .and_then(Value::as_u64);
    json!({
        "schema": TIMING_SPLIT_SCHEMA,
        "clock": "host_monotonic",
        "request_accepted_ms": clocks.request_accepted_ms,
        "request_accepted_owner": "BuildFlightBrokerV1",
        "cycle_entry_ms": clocks.cycle_entry_ms,
        "gate_executor_first_gate_start_ms": first_gate_start,
        "first_impacted_semantic_gate_id": impacted.and_then(|measurement| measurement.get("gate_id")).cloned(),
        "first_impacted_semantic_terminal_ms": impacted_terminal,
        "completion_ms": clocks.completion_ms,
        "impacted_feedback_applicable": impacted.is_some(),
        "preparation_ms": later(clocks.request_accepted_ms, first_gate_start),
        "preparation_scope": "broker request accepted to the gate executor's first gate start",
        "preparation_parts": {
            "controller_start_ms": later(clocks.request_accepted_ms, clocks.cycle_entry_ms),
            "controller_start_scope": "broker request accepted to cycle entry: broker setup, controller (xtask) build and process start",
            "cycle_pre_gate_ms": later(clocks.cycle_entry_ms, first_gate_start),
            "cycle_pre_gate_scope": "cycle entry to the gate executor's first gate start: reset, preparation, impact, preflight and planning",
        },
        "first_feedback_after_gate_start_ms": later(first_gate_start, impacted_terminal),
        "first_feedback_after_gate_start_clock": FIRST_FEEDBACK_CLOCK,
        "first_feedback_after_gate_start_scope": "the gate executor's first gate start to the first impacted semantic gate's terminal; includes compiles done by the gates and any gate that runs before the first impacted semantic gate",
        "request_to_first_impacted_feedback_ms": later(clocks.request_accepted_ms, impacted_terminal),
        "request_to_completion_ms": later(clocks.request_accepted_ms, clocks.completion_ms),
        "request_to_completion_scope": {
            "start_event": "broker_request_accepted",
            "end_event": "attempt_slo_evaluation",
            "wait_before_broker_start_included": false,
            "broker_exit_included": false,
        },
        "acceptance_eligible": false,
        "release_proof": false,
    })
}

pub fn preparation_slo_value(split: &Value) -> Value {
    let applicable = split
        .get("impacted_feedback_applicable")
        .and_then(Value::as_bool)
        == Some(true);
    let observed = split.get("preparation_ms").and_then(Value::as_u64);
    let slo_met = !applicable || observed.is_some_and(|observed| observed <= PREPARATION_BUDGET_MS);
    json!({
        "interval": "preparation",
        "required": true,
        "applicable": applicable,
        "start_event": "broker_request_accepted",
        "end_event": "gate_executor_first_gate_start",
        "observed_ms": observed,
        "budget_ms_inclusive": PREPARATION_BUDGET_MS,
        "budget_basis": {
            "kind": "provisional_operational_budget",
            "provisional": true,
            "decided_on": "2026-11-13",
            "decided_by": "user review of #224",
            "rule_change": "old: preparation + first feedback <= 30,000 ms; new: preparation <= 60,000 ms and first feedback after gate start <= 30,000 ms (up to 90,000 ms from broker acceptance to first feedback)",
            "sub_targets": "the controller cold build target (D4b, 15,000 ms) is a sub-target of preparation, managed separately",
            "reference_data": {
                "evidence": PREPARATION_REFERENCE_CORPUS,
                "sample_count": 91,
                "preparation_p50_ms": 5_064,
                "preparation_p95_ms": 55_790,
                "preparation_max_ms": 70_369,
                "within_budget_count": 88,
                "derived_from_reference_data": false,
            },
        },
        "verdict": if !applicable { "not_applicable" } else if observed.is_none() { "unbound" } else if slo_met { "met" } else { "not_met" },
        "slo_met": slo_met,
    })
}

pub fn slo_component_met(slo: &Value, key: &str) -> bool {
    slo.get(key)
        .and_then(|component| component.get("slo_met"))
        .and_then(Value::as_bool)
        == Some(true)
}

pub fn non_timing_slo_met(slo: &Value) -> bool {
    NON_TIMING_SLO_KEYS
        .iter()
        .all(|key| slo_component_met(slo, key))
}

pub fn timing_slo_met(slo: &Value) -> bool {
    slo_component_met(slo, "impacted_test_feedback") && slo_component_met(slo, "preparation")
}

pub fn first_feedback_slo_value(
    split: &Value,
    first_feedback_history: &[Value],
    route_digest: &str,
    first_host_test_feedback_ms: Option<u64>,
    active_impacted_semantic_gate_ms: Option<u64>,
) -> Value {
    let applicable = split
        .get("impacted_feedback_applicable")
        .and_then(Value::as_bool)
        == Some(true);
    let observed_ms = split
        .get("first_feedback_after_gate_start_ms")
        .and_then(Value::as_u64);
    let mut slo = impacted_feedback_slo_value(
        first_feedback_history,
        route_digest,
        applicable,
        observed_ms,
    );
    slo["interval"] = json!("first_feedback_after_gate_start");
    slo["measured_clock"] = json!(FIRST_FEEDBACK_CLOCK);
    slo["interval_includes"] = json!(
        "compiles done by the gates and any gate run before the first impacted semantic gate"
    );
    slo["request_to_first_impacted_feedback_ms"] = split
        .get("request_to_first_impacted_feedback_ms")
        .cloned()
        .unwrap_or(Value::Null);
    slo["clock"] = json!({
        "domain": "host_monotonic",
        "start_owner": "DevelopmentCycleV1.gate_plan",
        "start_event": "gate_executor_first_gate_start",
        "start_ms": split.get("gate_executor_first_gate_start_ms"),
        "terminal_owner": "DevelopmentCycleV1.gate_plan",
        "first_impacted_semantic_gate_id": split.get("first_impacted_semantic_gate_id"),
        "first_impacted_semantic_terminal_ms": split.get("first_impacted_semantic_terminal_ms"),
        "request_accepted_owner": "BuildFlightBrokerV1",
        "request_accepted_ms": split.get("request_accepted_ms"),
        "bound": !applicable || observed_ms.is_some(),
    });
    slo["active_impacted_semantic_gate_ms"] = json!(active_impacted_semantic_gate_ms);
    slo["first_host_test_feedback_ms"] = json!(first_host_test_feedback_ms);
    slo
}

pub fn nearest_rank_p95(samples: &[u64]) -> Option<u64> {
    let mut samples = samples.to_vec();
    samples.sort_unstable();
    let rank = (samples.len() * 95).div_ceil(100).max(1);
    samples.get(rank.saturating_sub(1)).copied()
}

pub fn first_impacted_semantic_measurement(measurements: &[Value]) -> Option<&Value> {
    measurements.iter().find(|measurement| {
        measurement
            .get("impacted_semantic_feedback_eligible")
            .and_then(Value::as_bool)
            == Some(true)
    })
}

pub fn impacted_feedback_slo_value(
    history: &[Value],
    route_digest: &str,
    current_applicable: bool,
    current_feedback_ms: Option<u64>,
) -> Value {
    const THRESHOLD_MS: u64 = FIRST_FEEDBACK_THRESHOLD_MS;
    const BASELINE_MIN_SAMPLES: usize = 20;

    let feedback_samples = history
        .iter()
        .filter(|sample| {
            sample
                .get("impacted_feedback_applicable")
                .and_then(Value::as_bool)
                == Some(true)
                && sample
                    .get("impacted_feedback_route_digest")
                    .and_then(Value::as_str)
                    == Some(route_digest)
        })
        .filter_map(|sample| {
            sample
                .get("first_feedback_after_gate_start_ms")
                .and_then(Value::as_u64)
        })
        .collect::<Vec<_>>();
    let p95_ms = nearest_rank_p95(&feedback_samples);
    let baseline_established = feedback_samples.len() >= BASELINE_MIN_SAMPLES;
    let observed_threshold_met =
        !current_applicable || p95_ms.is_some_and(|p95| p95 <= THRESHOLD_MS);
    let current_cycle_threshold_met =
        !current_applicable || current_feedback_ms.is_some_and(|value| value <= THRESHOLD_MS);
    let slo_met = !current_applicable
        || (current_cycle_threshold_met && (!baseline_established || observed_threshold_met));
    json!({
        "estimator": "nearest-rank-p95",
        "route_digest": route_digest,
        "sample_count": feedback_samples.len(),
        "baseline_min_samples": BASELINE_MIN_SAMPLES,
        "baseline_established": baseline_established,
        "p95_ms": p95_ms,
        "current_cycle_ms": current_feedback_ms,
        "current_cycle_threshold_met": current_cycle_threshold_met,
        "threshold_ms_inclusive": THRESHOLD_MS,
        "observed_threshold_met": observed_threshold_met,
        "provisional": !baseline_established,
        "slo_met": slo_met,
    })
}

pub fn count_diagnostic_acceptance(value: &Value) -> u64 {
    match value {
        Value::Object(object) => {
            let self_count = u64::from(
                object.get("role").and_then(Value::as_str) == Some(DIAGNOSTIC_ROLE)
                    && object.get("acceptance_eligible").and_then(Value::as_bool) == Some(true),
            );
            self_count
                + object
                    .values()
                    .map(count_diagnostic_acceptance)
                    .sum::<u64>()
        }
        Value::Array(values) => values.iter().map(count_diagnostic_acceptance).sum(),
        _ => 0,
    }
}

pub fn parent_observation_matches_cycle(observation: &Value, cycle: &Value) -> bool {
    observation.get("schema").and_then(Value::as_str)
        == Some("kagiroi.build_flight_broker.development_cycle_process_exit.v1")
        && observation.get("cycle_id").and_then(Value::as_str)
            == cycle.get("cycle_id").and_then(Value::as_str)
        && observation.get("source_generation").and_then(Value::as_str)
            == cycle.get("source_generation").and_then(Value::as_str)
        && observation.get("release_proof").and_then(Value::as_bool) == Some(false)
}

/// A local merge may report a coverage gap only before starting the operation.
/// Callers bind the report to their cycle and source. This never grants live
/// acceptance or release proof.
pub fn local_merge_warnings_only(live: &Value) -> bool {
    let (Some(required), Some(results), Some(skips), Some(evaluations)) = (
        live["requirements"].as_array(),
        live["results"].as_array(),
        live["unevaluated_requirements"].as_array(),
        live["requirement_evaluations"].as_array(),
    ) else {
        return false;
    };
    if live["schema"] != "kagiroi.autogenesis.development_cycle_live_requirements.v1"
        || live["required"] != true
        || live["release_proof"] != false
        || live["acceptance_eligible"] != false
        || live.get("source_probe_failure") != Some(&Value::Null)
        || skips.is_empty()
        || live["blocking_reason"] != skips[0]["blocking_reason"]
        || live["required_requirement_count"].as_u64() != Some(required.len() as u64)
        || live["completed_requirement_count"].as_u64() != Some(results.len() as u64)
        || required.len() != results.len() + skips.len()
        || required.len() != evaluations.len()
    {
        return false;
    }

    // Both lists preserve requirement order. Consume one row per index so a
    // duplicate, missing or unexamined row can never explain a failed result.
    let mut names = BTreeSet::new();
    let mut executed = results.iter();
    let mut skipped = skips.iter();
    for (index, (req, summary)) in required.iter().zip(evaluations).enumerate() {
        let ran = summary["evaluation"] == "executed";
        let Some(row) = (if ran { executed.next() } else { skipped.next() }) else {
            return false;
        };
        let scenario = req["scenario"].as_str().unwrap_or_default();
        if scenario.trim().is_empty()
            || scenario == "INVALID_LIVE_SCENARIO"
            || !names.insert(scenario)
            || req["evidence_contract"] != "kagiroi.autogenesis.dev_loop_closeout.v1"
            || !req["changed_paths"].as_array().is_some_and(|paths| {
                !paths.is_empty()
                    && paths.iter().all(|p| {
                        p.as_str()
                            .is_some_and(|s| !s.trim().is_empty() && s != "unknown")
                    })
            })
            || row["requirement_index"].as_u64() != Some(index as u64)
            || row["scenario"] != scenario
            || row["evidence_contract"] != req["evidence_contract"]
            || row["acceptance_eligible"] != ran
            || summary["scenario"] != scenario
            || summary["acceptance_eligible"] != ran
            || summary["preselection_path"] != row["preselection"]["path"]
            || summary["blocking_reason"] != row["blocking_reason"]
        {
            return false;
        }
        if ran {
            let validation = &row["validation"];
            if row["command_result_ok"] != true
                || row["changed_paths"] != req["changed_paths"]
                || row["blocking_reason"] != "not_applicable"
                || validation["acceptance_eligible"] != true
                || validation["release_proof"] != false
                || validation["scenario"] != scenario
                || validation["expected_evidence_contract"] != req["evidence_contract"]
                || validation["expected_source_generation"] != live["source_generation"]
                || !validation["failures"].as_array().is_some_and(Vec::is_empty)
            {
                return false;
            }
        } else if row["evaluation"] != summary["evaluation"] || !unstarted_merge_warning(row) {
            return false;
        }
    }
    true
}

fn unstarted_merge_warning(row: &Value) -> bool {
    let pre = &row["preselection"];
    if row.get("stopped_after_scenario") != Some(&Value::Null)
        || row.get("command_result_ok").is_some()
        || row.get("validation").is_some()
        || row.get("artifact").is_some()
        || pre["target_started"] != false
        || pre["blocking_reason"] != row["blocking_reason"]
    {
        return false;
    }
    match row["evaluation"].as_str() {
        Some("not_started_no_live_path") => {
            pre["structurally_unsupported"] == true
                && pre["path"] == "missing"
                && matches!(
                    row["blocking_reason"].as_str(),
                    Some(
                        "LIVE_VERIFICATION_PATH_MISSING"
                            | "LIVE_KERNEL_ABI_PATH_UNSUPPORTED"
                            | "LIVE_STORAGE_KERNEL_ABI_PATH_UNSUPPORTED"
                    )
                )
        }
        Some("not_started_founder_unregistered") => {
            pre["structurally_unsupported"] == false
                && row["blocking_reason"] == "SELF_HOST_DEV_FOUNDER_NOT_REGISTERED"
                && matches!(
                    pre["path"].as_str(),
                    Some(
                        "self_host_image_cold_boot_readback_restore"
                            | "swap_supervisor_handoff_rollback_and_restore"
                            | "self_host_compiler_runtime_and_restore"
                            | "self_host_embedded_orchestrator_and_restore"
                    )
                )
        }
        _ => false,
    }
}

#[cfg(test)]
#[path = "cycle_json_contract_tests.rs"]
mod tests;

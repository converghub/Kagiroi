//! Scenario selection and baseline invalidation derived from an impact
//! report: the two plan inputs that xtask and the development controller
//! each kept a copy of. Moved without behaviour change.

use crate::sha256_json;
use serde_json::{Value, json};

pub fn scenario_selection_report_value(impact: &Value, requested: &str) -> Value {
    let scenarios = impact
        .get("classifications")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("scenario").and_then(Value::as_str))
                .filter(|scenario| *scenario != "frontier-only")
                .fold(vec![requested.to_string()], |mut acc, scenario| {
                    if !acc.iter().any(|item| item == scenario) {
                        acc.push(scenario.to_string());
                    }
                    acc
                })
        })
        .unwrap_or_else(|| vec![requested.to_string()]);
    let full_qemu_run_required = scenarios.iter().any(|scenario| {
        scenario == "autogenesis-qemu-control-plane" || scenario == "boot-to-dawn-screen"
    });
    json!({
        "schema": "kagiroi.autogenesis.scenario_selection_report.v1",
        "requested_scenario": requested,
        "selected_scenarios": scenarios,
        "impact_digest": sha256_json(impact),
        "full_qemu_run_required": full_qemu_run_required,
        "docs_only_change_set": impact.get("docs_only_change_set").cloned().unwrap_or(json!(false)),
        "docs_only_triggers_full_qemu": impact.get("docs_only_change_set").and_then(Value::as_bool) == Some(true) && full_qemu_run_required,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}

/// `git` is the provenance the caller resolved for `impact` (its own Git
/// provenance when it carries one).
pub fn baseline_invalidation_value(impact: &Value, git: &Value) -> Value {
    let invalidating = impact
        .get("classifications")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter(|item| {
                    matches!(
                        item.get("baseline_effect").and_then(Value::as_str),
                        Some("display-ready-and-later-invalid")
                            | Some("artifact-stream-ready-and-later-invalid")
                            | Some("storage-domain-baseline-invalid")
                            | Some("impact-review-required")
                            | Some("controller-cache-invalid")
                    )
                })
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let baseline_stale = invalidating.iter().any(|item| {
        !matches!(
            item.get("baseline_effect").and_then(Value::as_str),
            Some("controller-cache-invalid")
        )
    });
    json!({
        "schema": "kagiroi.autogenesis.impact_engine.v1",
        "git": git,
        "artifact_kind": "baseline-invalidation-from-impact",
        "artifacts": ["baseline-invalidation-from-impact.json"],
        "impact_digest": sha256_json(impact),
        "invalidating_classifications": invalidating,
        "baseline_stale": baseline_stale,
        "docs_only_changes_do_not_invalidate_guest_baseline": true,
        "controller_cache_invalidation_is_not_guest_baseline_stale": true,
        "baseline_invalidation_generated": true,
        "release_proof": false,
        "role": "fast_path_structured_receipt",
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}

//! Gate-plan report assembly (Issue #239 P5a).
//!
//! The production report that `xtask autogenesis gate-plan` and the
//! development controller write, moved here without behaviour change from
//! `xtask/src/cmd/autogenesis/gate_plan.rs`. Every input is explicit: the
//! caller resolves the Git provenance, the broker binding (from its own
//! environment) and the run identifier (it carries the wall clock), and this
//! crate reads no environment, clock, working directory or file.

use autogenesis_core::constants::DIAGNOSTIC_ROLE;
use autogenesis_core::gate_plan::{
    GatePlanInput, GateSpec, cache_reuse_decisions, changed_path_gate_mapping, gate_value,
    invalidated_gate_specs_for_execution, scheduler_plan_value, strict_release_gate_values,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

mod selection;
mod verification_stage;
pub use selection::{baseline_invalidation_value, scenario_selection_report_value};
pub use verification_stage::covered_tests_passed;

pub const GATE_PLAN_SCHEMA: &str = "kagiroi.autogenesis.gate_plan.v1";

/// The values of the `gate-plan` command line that the report reads.
#[derive(Clone, Debug)]
pub struct PlanOptions {
    pub isolated_candidate: bool,
    pub verification_stage: Option<String>,
    pub base: String,
    pub target: Option<PathBuf>,
    pub full: bool,
    pub artifact_dir: PathBuf,
    pub run_invalidated: bool,
}

/// Every input of one plan report.
#[derive(Clone, Copy, Debug)]
pub struct PlanReportInput<'a> {
    pub options: &'a PlanOptions,
    pub git: &'a Value,
    pub impact: &'a Value,
    pub selection: &'a Value,
    pub invalidation: &'a Value,
    pub source_generation: &'a str,
    /// The trusted planner observed a closed contract-check target inventory.
    pub audited_contract_pair: bool,
    pub run_id: &'a str,
}

/// The values of `PlanOptions` that the core gate selection reads.
fn gate_plan_input(args: &PlanOptions) -> GatePlanInput {
    GatePlanInput {
        artifact_dir: args.artifact_dir.clone(),
        full: args.full,
    }
}

pub(crate) fn sha256_json(value: &Value) -> String {
    use sha2::{Digest, Sha256};
    format!("sha256:{:x}", Sha256::digest(value.to_string().as_bytes()))
}

fn path_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

pub fn gate_plan_is_accepted_noop(
    args: &PlanOptions,
    impact: &Value,
    selection: &Value,
    invalidation: &Value,
    source_generation: &str,
) -> bool {
    !args.full
        && impact.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && selection
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && invalidation
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && impact_has_accepted_empty_changed_path_inventory(impact, &args.base, source_generation)
        && selection
            .get("selected_scenarios")
            .and_then(Value::as_array)
            .is_some_and(|scenarios| scenarios == &[json!("frontier-only")])
}

fn impact_has_accepted_empty_changed_path_inventory(
    impact: &Value,
    base: &str,
    source_generation: &str,
) -> bool {
    let Some(diff_source) = impact.get("diff_source") else {
        return false;
    };
    let source_is_accepted = |source: &Value, expected: &str| {
        source.get("source").and_then(Value::as_str) == Some(expected)
            && source.get("status_success").and_then(Value::as_bool) == Some(true)
            && source.get("status_code").and_then(Value::as_i64) == Some(0)
            && source.get("stdout_utf8_valid").and_then(Value::as_bool) == Some(true)
            && source.get("nul_framing_valid").and_then(Value::as_bool) == Some(true)
            && source.get("path_count").and_then(Value::as_u64) == Some(0)
            && source.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
            && source.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
    };
    impact.get("base").and_then(Value::as_str) == Some(base)
        && impact
            .get("changed_paths")
            .and_then(Value::as_array)
            .is_some_and(|paths| paths.is_empty())
        && impact
            .get("classifications")
            .and_then(Value::as_array)
            .is_some_and(|items| items.is_empty())
        && impact.get("changed_path_count").and_then(Value::as_u64) == Some(0)
        && impact.get("delta_present").and_then(Value::as_bool) == Some(false)
        && impact.get("no_delta_observed").and_then(Value::as_bool) == Some(true)
        && diff_source.get("source").and_then(Value::as_str)
            == Some("tracked diff plus untracked files")
        && diff_source.get("base").and_then(Value::as_str) == Some(base)
        && diff_source
            .get("base_argument_valid")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("includes_untracked_paths")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("tracked_diff_status_success")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("untracked_files_status_success")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("source_generation_stable")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("stable_source_generation")
            .and_then(Value::as_str)
            == Some(source_generation)
        && diff_source.get("generation_before").and_then(Value::as_str) == Some(source_generation)
        && diff_source.get("generation_after").and_then(Value::as_str) == Some(source_generation)
        && diff_source
            .get("changed_path_count")
            .and_then(Value::as_u64)
            == Some(0)
        && diff_source.get("delta_present").and_then(Value::as_bool) == Some(false)
        && diff_source
            .get("no_delta_observed")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && diff_source.get("blocking_reason").and_then(Value::as_str) == Some("not_applicable")
        && diff_source.get("tracked_diff").is_some_and(|source| {
            source_is_accepted(
                source,
                autogenesis_core::impact_manifest::LEGACY_TRACKED_DIFF_SOURCE,
            ) || (source_is_accepted(
                source,
                autogenesis_core::impact_manifest::TRACKED_DIFF_SOURCE,
            ) && source["modified_regular_paths"]
                .as_array()
                .is_some_and(Vec::is_empty))
        })
        && diff_source.get("untracked_files").is_some_and(|source| {
            source_is_accepted(source, "git ls-files --others --exclude-standard -z")
        })
}

fn impact_source_generation_binding_reason(
    impact: &Value,
    source_generation: &str,
) -> Option<&'static str> {
    let Some(diff_source) = impact.get("diff_source") else {
        return Some("IMPACT_SOURCE_GENERATION_UNSTABLE");
    };
    if diff_source
        .get("source_generation_stable")
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Some("IMPACT_SOURCE_GENERATION_UNSTABLE");
    }
    let bound_generations = [
        diff_source
            .get("stable_source_generation")
            .and_then(Value::as_str),
        diff_source.get("generation_before").and_then(Value::as_str),
        diff_source.get("generation_after").and_then(Value::as_str),
    ];
    if bound_generations.iter().any(Option::is_none) {
        return Some("IMPACT_SOURCE_GENERATION_UNSTABLE");
    }
    if bound_generations
        .iter()
        .any(|generation| *generation != Some(source_generation))
    {
        return Some("IMPACT_SOURCE_GENERATION_CHANGED_AFTER_INVENTORY");
    }
    None
}

pub fn assemble_gate_plan(input: &PlanReportInput<'_>) -> Value {
    let PlanReportInput {
        options: args,
        git,
        impact,
        selection,
        invalidation,
        source_generation,
        audited_contract_pair,
        run_id,
    } = *input;
    let all_gates = invalidated_gate_specs_for_execution(
        &gate_plan_input(args),
        impact,
        args.isolated_candidate,
    );
    let mut all_gates = if audited_contract_pair {
        autogenesis_core::gate_plan::split_audited_contract_check_targets(
            all_gates,
            &gate_plan_input(args),
        )
    } else {
        all_gates
    };
    if args.verification_stage.as_deref() == Some("merge") && !args.full && !args.isolated_candidate
    {
        verification_stage::focus_broker_tests(&mut all_gates, &gate_plan_input(args), impact);
    }
    let full_ids: Vec<_> = all_gates.iter().map(|g| g.gate_id.clone()).collect();
    let mut all_gates = match args.verification_stage.as_deref() {
        Some("development") => verification_stage::development(
            &all_gates,
            &gate_plan_input(args),
            &autogenesis_core::impact_manifest::observed_modified_regular(impact)
                .unwrap_or_default(),
        ),
        Some("merge") => verification_stage::merge(all_gates, &gate_plan_input(args)),
        Some("exhaustive") => verification_stage::exhaustive(all_gates, &gate_plan_input(args)),
        _ => all_gates,
    };
    // Isolated candidates have their own frozen execution contract.
    let covered = if args.isolated_candidate {
        Default::default()
    } else {
        verification_stage::combine_tests(&mut all_gates, &gate_plan_input(args))
    };
    let gates = all_gates;
    let accepted_noop = gates.is_empty()
        && gate_plan_is_accepted_noop(args, impact, selection, invalidation, source_generation);
    let mut gate_values = gates.iter().map(gate_value).collect::<Vec<_>>();
    let mut executor_contract_error = None;
    for (value, gate) in gate_values.iter_mut().zip(&gates) {
        if let Some(commands) = covered.get(&gate.gate_id) {
            value["covered_tests"] = json!(commands);
        }
        match autogenesis_core::gate_executor::contract(gate) {
            Ok(contract) => value["execution_contract"] = json!(contract),
            Err(reason) => {
                executor_contract_error.get_or_insert(reason);
                value["execution_contract"] = json!({"blocked":true,"blocking_reason":reason});
            }
        }
    }
    let mut plan_input = json!({
        "source_generation": source_generation,
        "base": args.base,
        "verification_scope": {
            "full_local_cycle": args.full,
            "changed_only": !args.full,
            "base": args.base,
            "requires_nonempty_execution_set": args.run_invalidated && !accepted_noop,
            "accepted_noop": accepted_noop,
            "noop_contract": if accepted_noop {
                "exact accepted empty tracked-and-untracked inventory at the bound source generation"
            } else {
                "not_applicable"
            },
            "feedback_only": false,
        },
        "target": args.target.as_ref().map(|path| path_str(path)),
        "gates": &gate_values,
        "deferred_gates": Value::Null,
        "broker_action_id": Value::Null,
        "broker_semantic_env_digest": Value::Null,
        "broker_owner_episode_digest": Value::Null,
        "broker_source_generation": Value::Null,
    });
    if let Some(stage) = &args.verification_stage {
        let completed_by_package: std::collections::BTreeSet<_> = covered
            .values()
            .flatten()
            .map(|command| autogenesis_core::gate_plan::gate_id_for_command(command))
            .collect();
        plan_input["verification_scope"]["stage"] = json!(stage);
        plan_input["deferred_gates"] = json!(
            full_ids
                .iter()
                .filter(|id| !completed_by_package.contains(*id)
                    && !gates.iter().any(|g| &g.gate_id == *id))
                .collect::<Vec<_>>()
        );
    }
    let plan_input_digest = if args.verification_stage.is_some() {
        sha256_json(&plan_input)
    } else {
        let canonical_input = json!({
            "source_generation": source_generation,
            "base": args.base,
            "verification_scope": {
                "full_local_cycle": args.full,
                "changed_only": !args.full,
                "base": args.base,
                "requires_nonempty_execution_set": args.run_invalidated && !accepted_noop,
                "accepted_noop": accepted_noop,
                "noop_contract": if accepted_noop {
                    "exact accepted empty tracked-and-untracked inventory at the bound source generation"
                } else {
                    "not_applicable"
                },
            },
            "target": args.target.as_ref().map(|path| path_str(path)),
            "gates": &gate_values,
        });
        sha256_json(&canonical_input)
    };
    let changed_path_mapping = changed_path_gate_mapping(impact, &gates);
    let source_generation_binding_reason =
        impact_source_generation_binding_reason(impact, source_generation);
    let accepted = source_generation_binding_reason.is_none()
        && executor_contract_error.is_none()
        && impact.get("acceptance_eligible").and_then(Value::as_bool) == Some(true)
        && selection
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true)
        && invalidation
            .get("acceptance_eligible")
            .and_then(Value::as_bool)
            == Some(true);
    let input_blocking_reason = if let Some(reason) = source_generation_binding_reason {
        reason
    } else if let Some(reason) = executor_contract_error {
        reason
    } else if accepted {
        "not_applicable"
    } else {
        [&impact, selection, invalidation]
            .iter()
            .find_map(|value| {
                value
                    .get("blocking_reason")
                    .and_then(Value::as_str)
                    .filter(|reason| *reason != "not_applicable")
            })
            .unwrap_or("GATE_PLAN_INPUT_INCOMPLETE")
    };
    let blocking_reason = input_blocking_reason;
    let total_estimated_ms = gates
        .iter()
        .filter(|gate| gate.invalidated)
        .map(|gate| gate.estimated_ms)
        .sum::<u64>();
    let reusable_estimated_ms = strict_release_gate_values()
        .iter()
        .filter_map(|gate| gate.get("estimated_ms").and_then(Value::as_u64))
        .sum::<u64>();

    let mut report = json!({
        "schema": GATE_PLAN_SCHEMA,
        "run_id": run_id,
        "git": git,
        "base": args.base,
        "verification_scope": {
            "full_local_cycle": args.full,
            "changed_only": !args.full,
            "base": args.base,
            "requires_nonempty_execution_set": args.run_invalidated && !accepted_noop,
            "accepted_noop": accepted_noop,
            "noop_contract": if accepted_noop {
                "exact accepted empty tracked-and-untracked inventory at the bound source generation"
            } else {
                "not_applicable"
            },
        },
        "target": args.target.as_ref().map(|path| path_str(path)),
        "source_generation": source_generation,
        "plan_input_digest": plan_input_digest,
        "impact_digest": sha256_json(impact),
        "scenario_selection_digest": sha256_json(selection),
        "baseline_invalidation_digest": sha256_json(invalidation),
        "changed_path_mapping": changed_path_mapping,
        "gates": gate_values,
        "gate_count": gates.len(),
        "invalidated_gate_count": gates.iter().filter(|gate| gate.invalidated).count(),
        "cache_reuse_decisions": cache_reuse_decisions(&gates),
        "elapsed_time_model": {
            "model": "deterministic_estimate_ms_by_gate_bucket",
            "invalidated_estimated_ms": total_estimated_ms,
            "strict_release_estimated_ms_remaining": reusable_estimated_ms,
            "measured_timings_available": args.run_invalidated,
            "timing_report_path": path_str(&args.artifact_dir.join("gate-timing-report.json")),
        },
        "scheduler": scheduler_plan_value(&gates),
        "default_dev_iteration_route": default_dev_iteration_route_value(args, &gates),
        "strict_release_gates_remaining": strict_release_gate_values(),
        "fast_to_strict_conversion_checklist": fast_to_strict_conversion_checklist(),
        "run_invalidated": {
            "supported": true,
            "requested": args.run_invalidated,
            "execution_required": args.run_invalidated && !accepted_noop,
            "executed": false,
            "completion_status": if accepted_noop { "not_required" } else { "not_run" },
            "command": format!(
                "cargo run --package xtask -- autogenesis gate-plan --base {} --artifact-dir {} --run-invalidated",
                args.base,
                args.artifact_dir.display()
            ),
            "all_passed": Value::Null,
            "timing_report_path": Value::Null,
            "execution_receipt_dir": path_str(&args.artifact_dir.join("gate-executions")),
        },
        "release_proof": false,
        "release_proof_boundary": "fast-path gate planning and timing are speed evidence only; release proof still requires strict release gates and governed artifacts",
        "completion_acceptance_eligible": false,
        "completion_blocking_reason": "GATE_PLAN_INVALIDATED_GATES_NOT_EXECUTED",
        "role": if accepted { "fast_path_structured_receipt" } else { DIAGNOSTIC_ROLE },
        "acceptance_eligible": accepted,
        "blocking_reason": blocking_reason,
    });
    if args.verification_stage.is_some() {
        report["verification_scope"]["stage"] = plan_input["verification_scope"]["stage"].clone();
        report["deferred_to_merge"] = plan_input["deferred_gates"].clone();
        report["live_closeout_required"] = json!(
            impact["classifications"]
                .as_array()
                .is_none_or(|rows| rows.iter().any(|row| row["requires_live"] != false))
        );
        report["direct_merge"] = json!(false);
    }
    report
}

fn default_dev_iteration_route_value(args: &PlanOptions, gates: &[GateSpec]) -> Value {
    let dev_loop_gates = gates
        .iter()
        .filter(|gate| gate.gate_id == "autogenesis-dev-loop")
        .map(|gate| gate.gate_id.clone())
        .collect::<Vec<_>>();
    json!({
        "schema": "kagiroi.autogenesis.default_dev_iteration_route.v1",
        "documented_first_route": true,
        "route": "development-cycle preflight -> run invalidated local gates -> cycle-level autogenesis dev-loop --hotload changed when impact requires_live",
        "commands": {
            "preflight": format!(
                "cargo run --package xtask -- autogenesis preflight --mode fast-interactive --artifact-dir {}",
                args.artifact_dir.join("preflight").display()
            ),
            "dev_loop_hotload_default": format!(
                "cargo run --package xtask -- autogenesis dev-loop --ensure-target --baseline dawn-ready --hotload changed --hotload-require-guest-receipt --artifact-dir {}",
                args.artifact_dir.join("dev-loop").display()
            ),
            "gate_plan_run_invalidated": format!(
                "cargo run --package xtask -- autogenesis gate-plan --base {} --artifact-dir {} --run-invalidated",
                args.base,
                args.artifact_dir.display()
            ),
        },
        "invalidated_dev_loop_gate_ids": dev_loop_gates,
        "hotload_auto_discovery": {
            "source": "dev-hotload registry from cargo metadata package.metadata.kagiroi.hotload",
            "operator_evidence_command": "cargo run --package xtask -- dev-hotload discover --arch aarch64 --json --out out/reactor/hotload-registry/current/hotload-service-registry.json",
            "later_libos_apps_visible_without_gate_plan_rewrite": true,
            "unsupported_or_missing_metadata_entries_blocked": true,
        },
        "release_strict_boundary": {
            "fast_path_release_proof": false,
            "release_strict_required": true,
        },
        "acceptance_eligible": true,
        "blocking_reason": "not_applicable",
    })
}

fn fast_to_strict_conversion_checklist() -> Value {
    json!([
        "schema-valid fast-path artifacts have digest-bound inputs",
        "gate timing report is used only as speed evidence",
        "KLog2/Contract VM/autogenesis structured artifacts remain primary live proof",
        "serial/text/screenshot/host-only observations remain diagnostic-only"
    ])
}

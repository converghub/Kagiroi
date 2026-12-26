//! The non-execution DevelopmentCycle plan contract, shared by producer,
//! immutable snapshot validation and final-terminal binding.

use super::data::{self, Blob};
use crate::fsio;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

pub const PHASES: [(&str, &str); 8] = [
    ("generation_preparation", "generation-preparation.json"),
    ("goal_current", "goal-current.json"),
    ("impact", "impact/autogenesis-impact-report.json"),
    ("preflight", "preflight/autogenesis-preflight.json"),
    ("gate_plan", "gate-plan/autogenesis-gate-plan.json"),
    ("live", "live/development-cycle-live-requirements.json"),
    ("cleanup", "artifact-lifecycle-closeout.json"),
    ("review_decision", "review-decision.json"),
];
pub const REASON: &str = "DEVELOPMENT_CYCLE_PLAN_ONLY";

pub struct Input {
    pub relative_path: &'static str,
    pub blob: Blob,
    pub value: Value,
}
pub struct Inputs(pub BTreeMap<&'static str, Input>);
impl Inputs {
    pub fn read(root: &Path) -> io::Result<Self> {
        let mut inputs = BTreeMap::new();
        for (name, path) in PHASES {
            let blob = Blob::read(&root.join(path), data::INPUT_MAX_BYTES, None)?;
            let value = blob.json()?;
            inputs.insert(
                name,
                Input {
                    relative_path: path,
                    blob,
                    value,
                },
            );
        }
        Ok(Self(inputs))
    }
    pub fn unchanged(&self) -> bool {
        self.0.values().all(|v| v.blob.unchanged())
    }
}
fn require(condition: bool, reason: &'static str) -> io::Result<()> {
    if condition {
        Ok(())
    } else {
        Err(data::invalid(reason))
    }
}
fn accepted(v: &Value, schema: &str, source: &Value) -> bool {
    v.is_object()
        && v["schema"] == schema
        && v["acceptance_eligible"] == true
        && v["release_proof"] == false
        && v["blocking_reason"] == "not_applicable"
        && v["blocked"] != true
        && !matches!(v["status"].as_str(), Some("blocked" | "awaiting_review"))
        && v["verdict"] != "blocked"
        && v.get("source_generation").unwrap_or(source) == source
}
fn nonempty(v: &Value, key: &str) -> bool {
    v[key].as_str().is_some_and(|s| !s.is_empty())
}

pub fn validate(
    cycle: &Value,
    slo: &Value,
    inputs: &Inputs,
    artifact_root: &Path,
    workspace_root: &Path,
) -> io::Result<()> {
    require(
        inputs.0.len() == PHASES.len()
            && PHASES.iter().all(|(name, _)| inputs.0.contains_key(name)),
        "development_plan_input_set_invalid",
    )?;
    let value = |name| &inputs.0[name].value;
    let preparation = value("generation_preparation");
    let goal = value("goal_current");
    let impact = value("impact");
    let preflight = value("preflight");
    let gate = value("gate_plan");
    let live = value("live");
    let cleanup = value("cleanup");
    let review = value("review_decision");
    let source = &cycle["source_generation"];
    require(
        data::digest(source)
            && accepted(
                preparation,
                "kagiroi.autogenesis.generation_preparation.v1",
                source,
            )
            && preparation["post_source_generation"] == *source
            && preparation["pre_source_generation"] == cycle["broker_context"]["source_generation"]
            && preparation["base"] == cycle["base"]
            && preparation["docs_changed"].is_boolean()
            && preparation["changed_paths"].is_array()
            && preparation["error"].is_null()
            && matches!(
                preparation["generator"].as_str(),
                Some(
                    "not_required"
                        | "doc_governance::docgen_doc_index"
                        | "prior_digest_bound_preparation_reused"
                )
            )
            && accepted(goal, "kagiroi.autogenesis.goal_current.v1", source)
            && goal["source_generation"] == *source
            && goal["status"] == "done"
            && goal["verdict"] == "pass"
            && goal["blocked"] == false
            && goal["role"] == "goal_ssot_projection"
            && goal["verdict_scope"] == "goal_projection"
            && goal["selection_policy"] == "explicit_active_execution_goal_pointer"
            && goal["error"].is_null()
            && [
                "execution_goal_id_matches",
                "execution_goal_status_matches",
                "execution_goal_proof_posture_valid",
            ]
            .iter()
            .all(|k| goal[*k] == true)
            && accepted(impact, "kagiroi.autogenesis.impact_engine.v1", source)
            && impact["base"] == cycle["base"]
            && impact["changed_paths_categorized"] == true
            && accepted(
                cleanup,
                "kagiroi.autogenesis.artifact_lifecycle_closeout.v1",
                source,
            )
            && cleanup["cycle_id"] == cycle["cycle_id"],
        "development_plan_foundations_invalid",
    )?;
    if preparation["generator"] == "not_required" {
        require(
            preparation["docs_changed"] == false && preparation["pre_source_generation"] == *source,
            "development_plan_preparation_not_required_invalid",
        )?;
    } else {
        require(
            preparation["docs_changed"] == true
                && preparation["outputs"].as_array().is_some_and(|items| {
                    items.len() == 5
                        && items
                            .iter()
                            .all(|item| item["exists"] == true && data::digest(&item["digest"]))
                }),
            "development_plan_preparation_outputs_invalid",
        )?;
        let no_write = [
            "canonical_write_performed",
            "canonical_write_authorized",
            "mutation_authority",
            "ownership_authority",
        ]
        .iter()
        .all(|k| preparation[*k] == false);
        if preparation["generator"] == "prior_digest_bound_preparation_reused" {
            require(
                preparation["pre_source_generation"] == *source && no_write,
                "development_plan_reused_preparation_invalid",
            )?;
        } else if preparation["execution_mode"] == "isolated_staged_currentness" {
            let a = &preparation["staged_currentness_attestation"];
            require(
                a["schema"] == "kagiroi.autogenesis.generated_docs_staged_currentness.v1"
                    && a["complete"] == true
                    && a["acceptance_eligible"] == true
                    && a["release_proof"] == false
                    && a["blocking_reason"] == "not_applicable"
                    && a["source_generation_before"] == *source
                    && a["source_generation_after"] == *source
                    && a["source_generation_unchanged"] == true
                    && no_write,
                "development_plan_staged_currentness_invalid",
            )?;
        } else {
            require(
                preparation["generated_paths_were_clean_before_write"] == true
                    && preparation["authorized_generation_transition"]
                        == json!(preparation["pre_source_generation"] != *source),
                "development_plan_generated_transition_invalid",
            )?;
        }
    }
    let product = &goal["product_goal"];
    let execution_goal = &goal["execution_goal"];
    require(
        [
            "goal_id",
            "ssot_path",
            "status",
            "phase",
            "primary_blocker",
            "evidence_root",
        ]
        .iter()
        .all(|k| nonempty(product, k))
            && product["ssot_path"] == cycle["goal"]
            && [
                "goal_id",
                "ssot_path",
                "status",
                "source_of_truth",
                "artifact_root",
            ]
            .iter()
            .all(|k| nonempty(execution_goal, k))
            && execution_goal["source_of_truth"] == execution_goal["ssot_path"]
            && execution_goal["release_proof"] == false
            && execution_goal["proof_posture_valid"] == true
            && execution_goal["acceptance_eligible"].is_boolean()
            && execution_goal["progress"].is_object()
            && execution_goal["local_acceptance"].is_object()
            && data::digest(&product["ssot_digest"])
            && data::digest(&execution_goal["ssot_digest"])
            && data::digest(&goal["composite_ssot_digest"]),
        "development_plan_goal_invalid",
    )?;
    let composite = json!({"product_goal_digest":product["ssot_digest"],"execution_goal_digest":execution_goal["ssot_digest"]});
    require(
        goal["composite_ssot_digest"]
            == fsio::sha256_label(fsio::canonical_json(&composite).as_bytes()),
        "development_plan_goal_digest_invalid",
    )?;
    let diff = &impact["diff_source"];
    let manifest = &impact["manifest"];
    let paths = impact["changed_paths"]
        .as_array()
        .ok_or_else(|| data::invalid("development_plan_changed_paths_invalid"))?;
    let classifications = impact["classifications"]
        .as_array()
        .ok_or_else(|| data::invalid("development_plan_classifications_invalid"))?;
    require(
        diff["acceptance_eligible"] == true
            && diff["blocking_reason"] == "not_applicable"
            && diff["source_generation_stable"] == true
            && [
                "stable_source_generation",
                "generation_before",
                "generation_after",
            ]
            .iter()
            .all(|k| diff[*k] == *source)
            && manifest["schema"] == "kagiroi.autogenesis.impact_manifest.v1"
            && manifest["acceptance_eligible"] == true
            && manifest["blocking_reason"] == "not_applicable"
            && paths.iter().all(Value::is_string)
            && paths.len() == classifications.len()
            && impact["changed_path_count"].as_u64() == Some(paths.len() as u64)
            && paths.iter().zip(classifications).all(|(p, c)| {
                c["path"] == *p
                    && c["acceptance_eligible"] == true
                    && c["blocking_reason"] == "not_applicable"
            }),
        "development_plan_impact_invalid",
    )?;
    let mut required_live: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    for item in classifications {
        let required = item["requires_live"]
            .as_bool()
            .ok_or_else(|| data::invalid("development_plan_requires_live_invalid"))?;
        if required {
            let scenario = item["scenario"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| data::invalid("development_plan_live_scenario_missing"))?;
            let contract = item["live_evidence_contract"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| data::invalid("development_plan_live_contract_missing"))?;
            required_live
                .entry((scenario.into(), contract.into()))
                .or_default()
                .insert(item["path"].as_str().unwrap().into());
        }
    }
    let requirements:Vec<_>=required_live.into_iter().map(|((scenario,contract),paths)|json!({"scenario":scenario,"evidence_contract":contract,"changed_paths":paths.into_iter().collect::<Vec<_>>()})).collect();
    require(
        live["requirements"] == json!(requirements),
        "development_plan_live_projection_invalid",
    )?;
    let applied = cleanup["ownership_fenced_orphan_cleanup_applied"]
        .as_bool()
        .ok_or_else(|| data::invalid("development_plan_cleanup_authorization_invalid"))?;
    let eligible = cleanup["global_cleanup_acceptance_eligible"]
        .as_bool()
        .ok_or_else(|| data::invalid("development_plan_cleanup_verdict_invalid"))?;
    require(
        [
            "cycle_owned_ram_backing_survivors",
            "newly_unclassified_resource_count",
        ]
        .iter()
        .all(|k| cleanup[*k].as_u64() == Some(0))
            && cleanup["newly_unclassified_resources"] == json!([])
            && cleanup["orphan_postcondition_met_within_deadline"] == true
            && cleanup["orphan_resource_state_stable"] == true
            && cleanup["orphan_postcondition_deadline_ms"] == 60000
            && cleanup["orphan_zero_stability_window_ms"] == 500
            && cleanup["orphan_postcondition_observed_after_ms"]
                .as_u64()
                .is_some_and(|n| (500..=60000).contains(&n))
            && data::digest(&cleanup["orphan_resource_state_first_digest"])
            && cleanup["orphan_resource_state_first_digest"]
                == cleanup["orphan_resource_state_final_digest"]
            && (!applied || eligible)
            && cleanup["unknown_resource_gc_applied"] == false,
        "development_plan_cleanup_invalid",
    )?;
    let orphan = &cleanup["orphan_target_resource_cleanup"];
    require(
        orphan["schema"] == "kagiroi.autogenesis.orphan_target_resource_cleanup.v1"
            && orphan["release_proof"] == false
            && orphan["acceptance_eligible"] == json!(eligible)
            && orphan["apply_authorized"] == json!(applied)
            && orphan["resources"].as_array().is_some_and(|items| {
                items.iter().all(|v| {
                    !(v["parent_cycle_id"] == cycle["cycle_id"]
                        && v["active_owner"] != true
                        && v["retained_evidence"] != true
                        && v["exists_after"] == true)
                })
            }),
        "development_plan_orphan_cleanup_invalid",
    )?;
    let live_required = !requirements.is_empty();
    require(
        cycle["schema"] == "kagiroi.autogenesis.development_cycle.v1"
            && slo["schema"] == "kagiroi.autogenesis.development_cycle_slo.v1"
            && cycle["plan_only"] == true
            && cycle["status"] == "planned"
            && cycle["verdict"] == "diagnostic_planned"
            && cycle["blocked"] == false
            && cycle["blocking_reason"] == REASON
            && cycle["acceptance_eligible"] == false
            && cycle["functional_acceptance_eligible"] == false
            && cycle["release_proof"] == false
            && cycle["role"] == "diagnostic_fallback"
            && cycle["source_generation_stale"] == false
            && cycle["final_source_generation"] == *source
            && cycle["structured_terminal_event"]["event"] == "DevelopmentCyclePlanned"
            && slo["execution_metrics_applicable"] == false
            && slo["local_cycle_acceptance_eligible"] == false
            && slo["acceptance_eligible"] == false
            && slo["release_proof"] == false
            && slo["terminal_to_process_exit"]["applicable"] == false
            && gate["schema"] == "kagiroi.autogenesis.gate_plan.v1"
            && gate["acceptance_eligible"] == true
            && gate["blocking_reason"] == "not_applicable"
            && gate["completion_acceptance_eligible"] == false
            && gate["release_proof"] == false
            && gate["source_generation"] == *source
            && gate["gates"]
                .as_array()
                .is_some_and(|items| gate["gate_count"].as_u64() == Some(items.len() as u64))
            && live["schema"] == "kagiroi.autogenesis.development_cycle_live_requirements.v1"
            && live["required"] == json!(live_required)
            && live["results"] == json!([])
            && live["completed_requirement_count"].as_u64() == Some(0)
            && live["required_requirement_count"].as_u64() == Some(requirements.len() as u64)
            && live["acceptance_eligible"] == json!(!live_required)
            && live["blocking_reason"]
                == if live_required {
                    REASON
                } else {
                    "not_applicable"
                }
            && live["release_proof"] == false
            && review["schema"] == "kagiroi.autogenesis.development_cycle_review_decision.v1"
            && review["decision"] == "plan_ready"
            && review["blocking_reason"] == REASON
            && review["acceptance_eligible"] == false
            && review["release_proof"] == false
            && review["direct_merge"] == false
            && preflight["schema"] == "kagiroi.autogenesis.development_cycle_preflight.v1"
            && preflight["required"] == false
            && preflight["verdict"]
                == if live_required {
                    "planned"
                } else {
                    "not_required"
                }
            && preflight["acceptance_eligible"] == json!(!live_required)
            && preflight["release_proof"] == false
            && [slo, live, review, preflight]
                .iter()
                .all(|v| v["cycle_id"] == cycle["cycle_id"] && v["source_generation"] == *source),
        "development_plan_execution_posture_invalid",
    )?;
    let execution = &gate["run_invalidated"];
    require(
        ["requested", "executed", "execution_required"]
            .iter()
            .all(|k| execution[*k] == false)
            && matches!(
                execution["completion_status"].as_str(),
                Some("not_run" | "not_required")
            )
            && execution["all_passed"].is_null(),
        "development_plan_gate_was_executed",
    )?;
    let phases = cycle["phases"]
        .as_array()
        .ok_or_else(|| data::invalid("development_plan_phases_missing"))?;
    require(
        phases.len() == PHASES.len(),
        "development_plan_phase_count_invalid",
    )?;
    let statuses: &[&[&str]] = &[
        &["passed"],
        &["passed"],
        &["passed"],
        &["planned", "not_required"],
        &["planned", "not_required"],
        &["planned", "not_required"],
        &["passed"],
        &["planned"],
    ];
    for (index, (phase, (name, relative))) in phases.iter().zip(PHASES).enumerate() {
        let reference = &phase["artifact"];
        let path = reference["path"]
            .as_str()
            .ok_or_else(|| data::invalid("development_plan_artifact_path_missing"))?;
        let expected = data::absolute(workspace_root, artifact_root)?.join(relative);
        require(
            data::normalized(Path::new(path))?.as_os_str() == Path::new(path).as_os_str()
                && data::absolute(workspace_root, Path::new(path))? == expected
                && inputs.0[name].relative_path == relative
                && reference["digest"] == inputs.0[name].blob.digest
                && phase["source_generation"] == *source
                && phase["phase"] == name
                && phase["status"]
                    .as_str()
                    .is_some_and(|s| statuses[index].contains(&s))
                && phase["source_generation_matches"] == true
                && phase["release_proof"] == false
                && phase["acceptance_eligible"]
                    == json!(matches!(
                        phase["status"].as_str(),
                        Some("passed" | "not_required")
                    ))
                && reference["exists"] == true,
            "development_plan_phase_reference_invalid",
        )?;
    }
    Ok(())
}

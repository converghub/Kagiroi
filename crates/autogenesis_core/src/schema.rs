use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const DEV_LOOP_CLOSEOUT_V1_SCHEMA: &str = "kagiroi.autogenesis.dev_loop_closeout.v1";
pub const GOAL_CURRENT_V1_SCHEMA: &str = "kagiroi.autogenesis.goal_current.v1";
pub const EVIDENCE_VERDICT_V1_SCHEMA: &str = "kagiroi.autogenesis.evidence_verdict.v1";
pub const CHILD_EXECUTION_VERDICT_V1_SCHEMA: &str =
    "kagiroi.autogenesis.child_execution_verdict.v1";

#[derive(Debug, Deserialize)]
pub struct DevLoopCloseoutV1 {
    pub schema: String,
    pub run_id: String,
    pub git: Value,
    pub scenario: String,
    pub baseline: String,
    pub release_proof: bool,
    pub fast_path_is_release_proof: bool,
    pub release_closeout_requires_release_verify: bool,
    pub hotload_require_guest_receipt: bool,
    pub hotload_only_closeout: bool,
    pub hotload_proof_boundary_ok: bool,
    pub hotload_is_release_proof: bool,
    pub acceptance_eligible: bool,
    pub role: String,
    pub blocking_reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EvidenceVerdictV1 {
    pub schema: String,
    pub producer_schema: String,
    pub producer_run_id: String,
    pub execution_nonce: String,
    pub subject_digest: String,
    pub work_item_id: Option<String>,
    pub verdict_scope: String,
    pub evidence_class: String,
    pub lane: String,
    pub strictness: String,
    pub source_generation: String,
    pub verdict: String,
    pub status: String,
    pub blocked: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub role: String,
    pub blocking_reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChildExecutionArtifactRefV1 {
    pub path: String,
    pub schema: String,
    pub sha256: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChildExecutionVerdictV1 {
    pub schema: String,
    pub producer_run_id: String,
    pub execution_nonce: String,
    pub subject_digest: String,
    pub work_item_id: Option<String>,
    pub gate_id: String,
    pub command_digest: String,
    pub plan_input_digest: String,
    pub completion_contract: String,
    pub evidence_class: String,
    pub lane: String,
    pub strictness: String,
    pub expected_verdict_scope: String,
    pub source_generation: String,
    pub process_exit_code: Option<i32>,
    pub process_exit_success: bool,
    pub deadline_exceeded: bool,
    pub timeout_cleanup_complete: bool,
    pub process_group_survived_leader_exit: bool,
    pub process_group_quiescent: bool,
    pub child_artifact: Option<ChildExecutionArtifactRefV1>,
    pub child_evidence_verdict: Option<EvidenceVerdictV1>,
    pub stdout_digest: String,
    pub stderr_digest: String,
    pub verdict: String,
    pub status: String,
    pub blocked: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub role: String,
    pub blocking_reason: String,
    /// Where the gate's candidate code ran when the cycle isolates candidate
    /// execution (`dev --isolated-candidate-execution seatbelt-cargo`):
    /// `seatbelt_rust_cargo` (a private copy of the candidate tree in the
    /// Rust/Cargo Seatbelt domain) or `not_isolatable` (not run, blocked).
    /// Absent for ordinary host gate execution. Bound into `subject_digest`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_execution: Option<String>,
}

/// Isolated candidate execution of a child gate.
pub const CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO: &str = "seatbelt_rust_cargo";
pub const CANDIDATE_EXECUTION_NOT_ISOLATABLE: &str = "not_isolatable";
pub const CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON: &str = "CANDIDATE_EXECUTION_NOT_ISOLATABLE";
pub const ISOLATED_CANDIDATE_TREE_CHANGED_REASON: &str = "ISOLATED_CANDIDATE_TREE_CHANGED";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCurrentProductGoalV1 {
    pub goal_id: Option<String>,
    pub ssot_path: String,
    pub ssot_digest: String,
    pub status: Option<String>,
    pub phase: Option<String>,
    pub review_lineage_phase: Option<String>,
    pub primary_blocker: Option<String>,
    pub runtime_blocker: Option<String>,
    pub evidence_root: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCurrentExecutionGoalV1 {
    pub goal_id: String,
    pub ssot_path: String,
    pub ssot_digest: String,
    pub status: String,
    pub source_of_truth: String,
    pub artifact_root: Option<String>,
    pub parent_goal_id: Option<String>,
    pub current_phase: Option<String>,
    pub current_work_item: Option<String>,
    pub primary_blocker: Option<String>,
    pub evidence_root: Option<String>,
    pub progress: GoalCurrentProgressV1,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub local_acceptance: GoalCurrentLocalAcceptanceV1,
    pub proof_posture_valid: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCurrentLocalAcceptanceV1 {
    pub schema: Option<String>,
    pub cycle_id: Option<String>,
    pub source_generation: Option<String>,
    pub commit: Option<String>,
    pub manifest_path: Option<String>,
    pub manifest_sha256: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCurrentProgressV1 {
    pub implementation: Option<String>,
    pub local_runtime: Option<String>,
    pub review_lineage: Option<String>,
    pub governed_release: Option<String>,
    pub cycle_health: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalCurrentV1 {
    pub schema: String,
    pub product_goal: GoalCurrentProductGoalV1,
    pub execution_goal: Option<GoalCurrentExecutionGoalV1>,
    pub composite_ssot_digest: String,
    pub source_generation: String,
    pub selection_policy: String,
    pub execution_goal_id_matches: bool,
    pub execution_goal_status_matches: bool,
    pub execution_goal_proof_posture_valid: bool,
    pub verdict_scope: String,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub status: String,
    pub verdict: String,
    pub blocked: bool,
    pub role: String,
    pub blocking_reason: String,
    pub error: Option<String>,
}

pub fn validate_dev_loop_closeout_v1(value: &Value) -> Result<DevLoopCloseoutV1> {
    let closeout: DevLoopCloseoutV1 = serde_json::from_value(value.clone())
        .context("DevLoopCloseoutV1 schema validation failed")?;
    if closeout.schema != DEV_LOOP_CLOSEOUT_V1_SCHEMA {
        bail!("DevLoopCloseoutV1 schema mismatch: {}", closeout.schema);
    }
    require_non_empty("DevLoopCloseoutV1.run_id", &closeout.run_id)?;
    require_non_empty("DevLoopCloseoutV1.scenario", &closeout.scenario)?;
    require_non_empty("DevLoopCloseoutV1.baseline", &closeout.baseline)?;
    require_non_empty("DevLoopCloseoutV1.role", &closeout.role)?;
    require_non_empty(
        "DevLoopCloseoutV1.blocking_reason",
        &closeout.blocking_reason,
    )?;
    require_json_object("DevLoopCloseoutV1.git", &closeout.git)?;
    require_false("DevLoopCloseoutV1.release_proof", closeout.release_proof)?;
    require_false(
        "DevLoopCloseoutV1.fast_path_is_release_proof",
        closeout.fast_path_is_release_proof,
    )?;
    require_true(
        "DevLoopCloseoutV1.release_closeout_requires_release_verify",
        closeout.release_closeout_requires_release_verify,
    )?;
    require_false(
        "DevLoopCloseoutV1.hotload_is_release_proof",
        closeout.hotload_is_release_proof,
    )?;
    if closeout.acceptance_eligible && closeout.blocking_reason != "not_applicable" {
        bail!(
            "DevLoopCloseoutV1.blocking_reason must be not_applicable when acceptance_eligible=true"
        );
    }
    if !closeout.acceptance_eligible && closeout.blocking_reason == "not_applicable" {
        bail!(
            "DevLoopCloseoutV1.blocking_reason must explain blocked closeout when acceptance_eligible=false"
        );
    }
    if closeout.hotload_only_closeout && closeout.acceptance_eligible {
        require_true(
            "DevLoopCloseoutV1.hotload_require_guest_receipt",
            closeout.hotload_require_guest_receipt,
        )?;
        require_true(
            "DevLoopCloseoutV1.hotload_proof_boundary_ok",
            closeout.hotload_proof_boundary_ok,
        )?;
    }
    Ok(closeout)
}

pub fn validate_evidence_verdict_v1(value: &Value) -> Result<EvidenceVerdictV1> {
    let verdict: EvidenceVerdictV1 = serde_json::from_value(value.clone())
        .context("EvidenceVerdictV1 schema validation failed")?;
    if verdict.schema != EVIDENCE_VERDICT_V1_SCHEMA {
        bail!("EvidenceVerdictV1 schema mismatch: {}", verdict.schema);
    }
    validate_evidence_verdict_contract(&verdict)?;
    Ok(verdict)
}

pub fn validate_child_execution_verdict_v1(value: &Value) -> Result<ChildExecutionVerdictV1> {
    let verdict: ChildExecutionVerdictV1 = serde_json::from_value(value.clone())
        .context("ChildExecutionVerdictV1 schema validation failed")?;
    if verdict.schema != CHILD_EXECUTION_VERDICT_V1_SCHEMA {
        bail!(
            "ChildExecutionVerdictV1 schema mismatch: {}",
            verdict.schema
        );
    }
    require_non_placeholder_identity(
        "ChildExecutionVerdictV1.producer_run_id",
        &verdict.producer_run_id,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.execution_nonce",
        &verdict.execution_nonce,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.subject_digest",
        &verdict.subject_digest,
    )?;
    if let Some(work_item_id) = verdict.work_item_id.as_deref() {
        require_non_placeholder_identity("ChildExecutionVerdictV1.work_item_id", work_item_id)?;
    }
    require_non_empty("ChildExecutionVerdictV1.gate_id", &verdict.gate_id)?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.command_digest",
        &verdict.command_digest,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.plan_input_digest",
        &verdict.plan_input_digest,
    )?;
    require_known_value(
        "ChildExecutionVerdictV1.completion_contract",
        &verdict.completion_contract,
        &["process_exit", "typed_artifact"],
    )?;
    require_known_value(
        "ChildExecutionVerdictV1.evidence_class",
        &verdict.evidence_class,
        &["process_exit", "typed_artifact"],
    )?;
    if verdict.evidence_class != verdict.completion_contract {
        bail!("ChildExecutionVerdictV1 evidence_class must match completion_contract");
    }
    validate_local_evidence_lane(
        "ChildExecutionVerdictV1",
        &verdict.lane,
        &verdict.strictness,
    )?;
    require_evidence_verdict_scope(
        "ChildExecutionVerdictV1.expected_verdict_scope",
        &verdict.expected_verdict_scope,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.source_generation",
        &verdict.source_generation,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.stdout_digest",
        &verdict.stdout_digest,
    )?;
    require_exact_sha256_digest(
        "ChildExecutionVerdictV1.stderr_digest",
        &verdict.stderr_digest,
    )?;
    let expected_subject_digest = child_execution_subject_digest_v1(
        &verdict.producer_run_id,
        &verdict.execution_nonce,
        verdict.work_item_id.as_deref(),
        &verdict.gate_id,
        &verdict.command_digest,
        &verdict.plan_input_digest,
        &verdict.completion_contract,
        &verdict.source_generation,
        verdict.process_exit_code,
        verdict.process_exit_success,
        verdict.deadline_exceeded,
        verdict.timeout_cleanup_complete,
        verdict.process_group_survived_leader_exit,
        verdict.process_group_quiescent,
        verdict
            .child_artifact
            .as_ref()
            .map(|artifact| artifact.sha256.as_str()),
        verdict
            .child_evidence_verdict
            .as_ref()
            .map(|child| child.subject_digest.as_str()),
        &verdict.stdout_digest,
        &verdict.stderr_digest,
    );
    let expected_subject_digest = bind_candidate_execution_v1(
        &expected_subject_digest,
        verdict.candidate_execution.as_deref(),
    );
    if verdict.subject_digest != expected_subject_digest {
        bail!("ChildExecutionVerdictV1 subject_digest does not bind execution inputs");
    }
    match verdict.candidate_execution.as_deref() {
        None | Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO) => {}
        Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE) => {
            if !verdict.blocked
                || verdict.blocking_reason != CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON
                || verdict.process_exit_code.is_some()
                || verdict.process_exit_success
            {
                bail!(
                    "ChildExecutionVerdictV1 not_isolatable gate must be blocked without a process"
                );
            }
        }
        Some(other) => bail!("ChildExecutionVerdictV1.candidate_execution unknown: {other}"),
    }
    validate_child_execution_role(&verdict)?;
    validate_outcome_contract(
        "ChildExecutionVerdictV1",
        &verdict.verdict,
        &verdict.status,
        verdict.blocked,
        verdict.acceptance_eligible,
        verdict.release_proof,
        &verdict.role,
        &verdict.blocking_reason,
    )?;

    if verdict.process_exit_success && verdict.process_exit_code != Some(0) {
        bail!("ChildExecutionVerdictV1.process_exit_code must be 0 when process_exit_success=true");
    }
    if verdict.acceptance_eligible && !verdict.process_exit_success {
        bail!("ChildExecutionVerdictV1 cannot be acceptance_eligible when process exit failed");
    }
    if verdict.deadline_exceeded && verdict.process_exit_success {
        bail!("ChildExecutionVerdictV1 deadline_exceeded cannot pass process exit");
    }
    if verdict.acceptance_eligible
        && (verdict.deadline_exceeded
            || !verdict.timeout_cleanup_complete
            || verdict.process_group_survived_leader_exit
            || !verdict.process_group_quiescent)
    {
        bail!(
            "ChildExecutionVerdictV1 cannot be acceptance_eligible after deadline, survivor, or incomplete cleanup"
        );
    }

    match verdict.completion_contract.as_str() {
        "process_exit" => {
            if verdict.child_artifact.is_some() || verdict.child_evidence_verdict.is_some() {
                bail!(
                    "ChildExecutionVerdictV1 process_exit contract must not carry typed child evidence"
                );
            }
        }
        "typed_artifact" => {
            if let Some(artifact) = verdict.child_artifact.as_ref() {
                require_non_empty(
                    "ChildExecutionVerdictV1.child_artifact.path",
                    &artifact.path,
                )?;
                require_non_empty(
                    "ChildExecutionVerdictV1.child_artifact.schema",
                    &artifact.schema,
                )?;
                require_exact_sha256_digest(
                    "ChildExecutionVerdictV1.child_artifact.sha256",
                    &artifact.sha256,
                )?;
            }
            if let Some(child) = verdict.child_evidence_verdict.as_ref() {
                validate_evidence_verdict_contract(child)?;
                if child.verdict_scope != verdict.expected_verdict_scope {
                    bail!("ChildExecutionVerdictV1 child verdict scope mismatch");
                }
                if child.source_generation != verdict.source_generation {
                    bail!("ChildExecutionVerdictV1 child source generation mismatch");
                }
                if child.execution_nonce != verdict.execution_nonce {
                    bail!("ChildExecutionVerdictV1 child execution nonce mismatch");
                }
                if child.work_item_id != verdict.work_item_id {
                    bail!("ChildExecutionVerdictV1 child work item binding mismatch");
                }
                if verdict
                    .child_artifact
                    .as_ref()
                    .is_some_and(|artifact| artifact.schema != child.producer_schema)
                {
                    bail!("ChildExecutionVerdictV1 child producer schema mismatch");
                }
            }
            if verdict.acceptance_eligible {
                verdict.child_artifact.as_ref().context(
                    "ChildExecutionVerdictV1.child_artifact required for accepted typed_artifact contract",
                )?;
                let child = verdict.child_evidence_verdict.as_ref().context(
                    "ChildExecutionVerdictV1.child_evidence_verdict required for accepted typed_artifact contract",
                )?;
                if child.lane != verdict.lane || child.strictness != verdict.strictness {
                    bail!("ChildExecutionVerdictV1 child evidence lane/strictness mismatch");
                }
                if !child.acceptance_eligible {
                    bail!(
                        "ChildExecutionVerdictV1 cannot pass when typed child verdict is not acceptance eligible"
                    );
                }
            }
        }
        _ => unreachable!("completion contract validated above"),
    }
    Ok(verdict)
}

pub fn validate_goal_current_v1(value: &Value) -> Result<GoalCurrentV1> {
    let current: GoalCurrentV1 =
        serde_json::from_value(value.clone()).context("GoalCurrentV1 schema validation failed")?;
    if current.schema != GOAL_CURRENT_V1_SCHEMA {
        bail!("GoalCurrentV1 schema mismatch: {}", current.schema);
    }
    require_non_empty(
        "GoalCurrentV1.product_goal.ssot_path",
        &current.product_goal.ssot_path,
    )?;
    require_non_empty_digest(
        "GoalCurrentV1.product_goal.ssot_digest",
        &current.product_goal.ssot_digest,
    )?;
    require_non_empty_digest(
        "GoalCurrentV1.composite_ssot_digest",
        &current.composite_ssot_digest,
    )?;
    require_non_empty_digest(
        "GoalCurrentV1.source_generation",
        &current.source_generation,
    )?;
    require_known_value(
        "GoalCurrentV1.selection_policy",
        &current.selection_policy,
        &["explicit_active_execution_goal_pointer"],
    )?;
    require_known_value(
        "GoalCurrentV1.verdict_scope",
        &current.verdict_scope,
        &["goal_projection"],
    )?;
    require_false("GoalCurrentV1.release_proof", current.release_proof)?;
    validate_goal_current_outcome(&current)?;
    for (field, value) in [
        (
            "GoalCurrentV1.product_goal.goal_id",
            current.product_goal.goal_id.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.status",
            current.product_goal.status.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.phase",
            current.product_goal.phase.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.review_lineage_phase",
            current.product_goal.review_lineage_phase.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.primary_blocker",
            current.product_goal.primary_blocker.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.runtime_blocker",
            current.product_goal.runtime_blocker.as_deref(),
        ),
        (
            "GoalCurrentV1.product_goal.evidence_root",
            current.product_goal.evidence_root.as_deref(),
        ),
        ("GoalCurrentV1.error", current.error.as_deref()),
    ] {
        if let Some(value) = value {
            require_non_empty(field, value)?;
        }
    }
    if let Some(execution) = current.execution_goal.as_ref() {
        require_non_empty("GoalCurrentV1.execution_goal.goal_id", &execution.goal_id)?;
        require_non_empty(
            "GoalCurrentV1.execution_goal.ssot_path",
            &execution.ssot_path,
        )?;
        require_non_empty_digest(
            "GoalCurrentV1.execution_goal.ssot_digest",
            &execution.ssot_digest,
        )?;
        require_non_empty("GoalCurrentV1.execution_goal.status", &execution.status)?;
        require_non_empty(
            "GoalCurrentV1.execution_goal.source_of_truth",
            &execution.source_of_truth,
        )?;
        if execution.source_of_truth != execution.ssot_path {
            bail!("GoalCurrentV1 execution goal source_of_truth must match ssot_path");
        }
        if let Some(artifact_root) = execution.artifact_root.as_deref() {
            require_non_empty("GoalCurrentV1.execution_goal.artifact_root", artifact_root)?;
        }
        for (field, value) in [
            (
                "GoalCurrentV1.execution_goal.parent_goal_id",
                execution.parent_goal_id.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.current_phase",
                execution.current_phase.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.current_work_item",
                execution.current_work_item.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.primary_blocker",
                execution.primary_blocker.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.evidence_root",
                execution.evidence_root.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.progress.implementation",
                execution.progress.implementation.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.progress.local_runtime",
                execution.progress.local_runtime.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.progress.review_lineage",
                execution.progress.review_lineage.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.progress.governed_release",
                execution.progress.governed_release.as_deref(),
            ),
            (
                "GoalCurrentV1.execution_goal.progress.cycle_health",
                execution.progress.cycle_health.as_deref(),
            ),
        ] {
            if let Some(value) = value {
                require_non_empty(field, value)?;
            }
        }
        if execution.proof_posture_valid != current.execution_goal_proof_posture_valid {
            bail!("GoalCurrentV1 execution proof posture projection mismatch");
        }
    }

    if current.acceptance_eligible {
        require_optional_non_empty_present(
            "GoalCurrentV1.product_goal.goal_id",
            current.product_goal.goal_id.as_deref(),
        )?;
        require_optional_non_empty_present(
            "GoalCurrentV1.product_goal.status",
            current.product_goal.status.as_deref(),
        )?;
        require_optional_non_empty_present(
            "GoalCurrentV1.product_goal.phase",
            current.product_goal.phase.as_deref(),
        )?;
        require_optional_non_empty_present(
            "GoalCurrentV1.product_goal.primary_blocker",
            current.product_goal.primary_blocker.as_deref(),
        )?;
        require_optional_non_empty_present(
            "GoalCurrentV1.product_goal.evidence_root",
            current.product_goal.evidence_root.as_deref(),
        )?;
        let execution = current
            .execution_goal
            .as_ref()
            .context("GoalCurrentV1.execution_goal required when acceptance_eligible=true")?;
        require_false(
            "GoalCurrentV1.execution_goal.release_proof",
            execution.release_proof,
        )?;
        if !execution.proof_posture_valid || !current.execution_goal_proof_posture_valid {
            bail!("GoalCurrentV1 accepted execution goal proof posture must be valid");
        }
        require_optional_non_empty_present(
            "GoalCurrentV1.execution_goal.artifact_root",
            execution.artifact_root.as_deref(),
        )?;
        if !current.execution_goal_id_matches || !current.execution_goal_status_matches {
            bail!("GoalCurrentV1 accepted projection requires matching execution goal id/status");
        }
        if current.error.is_some() {
            bail!("GoalCurrentV1 accepted projection must not carry error");
        }
    }
    Ok(current)
}

pub fn validate_goal_current_v1_for_source_generation(
    value: &Value,
    expected_source_generation: &str,
) -> Result<GoalCurrentV1> {
    require_non_empty_digest(
        "GoalCurrentV1.expected_source_generation",
        expected_source_generation,
    )?;
    let current = validate_goal_current_v1(value)?;
    if current.source_generation != expected_source_generation {
        bail!("GoalCurrentV1 source generation stale");
    }
    Ok(current)
}

fn validate_goal_current_outcome(current: &GoalCurrentV1) -> Result<()> {
    require_known_value(
        "GoalCurrentV1.verdict",
        &current.verdict,
        &["pass", "blocked"],
    )?;
    require_known_value(
        "GoalCurrentV1.status",
        &current.status,
        &["done", "blocked"],
    )?;
    require_non_empty("GoalCurrentV1.role", &current.role)?;
    require_non_empty("GoalCurrentV1.blocking_reason", &current.blocking_reason)?;
    if current.acceptance_eligible {
        if current.verdict != "pass" || current.status != "done" || current.blocked {
            bail!(
                "GoalCurrentV1 accepted projection requires verdict=pass, status=done, blocked=false"
            );
        }
        if current.role != "goal_ssot_projection" {
            bail!("GoalCurrentV1 accepted projection requires goal_ssot_projection role");
        }
        if current.blocking_reason != "not_applicable" {
            bail!("GoalCurrentV1 accepted projection requires blocking_reason=not_applicable");
        }
    } else {
        if current.verdict != "blocked" || current.status != "blocked" || !current.blocked {
            bail!(
                "GoalCurrentV1 incomplete projection requires verdict=blocked, status=blocked, blocked=true"
            );
        }
        if current.role != "diagnostic_fallback" {
            bail!("GoalCurrentV1 incomplete projection must use diagnostic_fallback role");
        }
        if current.blocking_reason == "not_applicable" {
            bail!("GoalCurrentV1 incomplete projection must explain blocking reason");
        }
    }
    Ok(())
}

fn validate_evidence_verdict_contract(verdict: &EvidenceVerdictV1) -> Result<()> {
    if verdict.schema != EVIDENCE_VERDICT_V1_SCHEMA {
        bail!("EvidenceVerdictV1 schema mismatch: {}", verdict.schema);
    }
    require_producer_schema(
        "EvidenceVerdictV1.producer_schema",
        &verdict.producer_schema,
    )?;
    require_non_placeholder_identity(
        "EvidenceVerdictV1.producer_run_id",
        &verdict.producer_run_id,
    )?;
    require_exact_sha256_digest(
        "EvidenceVerdictV1.execution_nonce",
        &verdict.execution_nonce,
    )?;
    require_exact_sha256_digest("EvidenceVerdictV1.subject_digest", &verdict.subject_digest)?;
    if let Some(work_item_id) = verdict.work_item_id.as_deref() {
        require_non_placeholder_identity("EvidenceVerdictV1.work_item_id", work_item_id)?;
    }
    require_evidence_verdict_scope("EvidenceVerdictV1.verdict_scope", &verdict.verdict_scope)?;
    require_known_value(
        "EvidenceVerdictV1.evidence_class",
        &verdict.evidence_class,
        &[
            "ssot_projection",
            "workflow_accounting_receipt",
            "structured_verification",
            "review_decision",
        ],
    )?;
    let expected_class = match verdict.verdict_scope.as_str() {
        "goal_projection" => "ssot_projection",
        "workflow_accounting" => "workflow_accounting_receipt",
        "development_verification" => "structured_verification",
        "review_lineage" => "review_decision",
        _ => unreachable!("verdict scope validated above"),
    };
    if verdict.evidence_class != expected_class {
        bail!(
            "EvidenceVerdictV1 evidence_class mismatch for verdict_scope={}",
            verdict.verdict_scope
        );
    }
    validate_local_evidence_lane("EvidenceVerdictV1", &verdict.lane, &verdict.strictness)?;
    require_exact_sha256_digest(
        "EvidenceVerdictV1.source_generation",
        &verdict.source_generation,
    )?;
    validate_outcome_contract(
        "EvidenceVerdictV1",
        &verdict.verdict,
        &verdict.status,
        verdict.blocked,
        verdict.acceptance_eligible,
        verdict.release_proof,
        &verdict.role,
        &verdict.blocking_reason,
    )?;
    validate_evidence_work_item_binding(verdict)?;
    validate_evidence_role(verdict)
}

fn validate_evidence_work_item_binding(verdict: &EvidenceVerdictV1) -> Result<()> {
    match verdict.evidence_class.as_str() {
        "workflow_accounting_receipt" | "review_decision" => {
            if verdict.work_item_id.is_none() {
                bail!(
                    "EvidenceVerdictV1 {} requires work_item_id binding",
                    verdict.evidence_class
                );
            }
        }
        "ssot_projection" => {
            if verdict.work_item_id.is_some() {
                bail!("EvidenceVerdictV1 ssot_projection must not bind a work item");
            }
        }
        "structured_verification" => {}
        _ => unreachable!("evidence class validated above"),
    }
    Ok(())
}

fn validate_evidence_role(verdict: &EvidenceVerdictV1) -> Result<()> {
    if verdict.verdict != "pass" {
        if verdict.role != "diagnostic_fallback" {
            bail!("EvidenceVerdictV1 non-pass verdict requires diagnostic_fallback role");
        }
        return Ok(());
    }
    let allowed_roles: &[&str] = match verdict.verdict_scope.as_str() {
        "goal_projection" => &["goal_ssot_projection"],
        "workflow_accounting" => &["workflow_accounting_receipt"],
        "development_verification" => &[
            "preflight_development_verdict",
            "dev_loop_development_verdict",
            "development_verification_receipt",
            "structured_verification_receipt",
        ],
        "review_lineage" => &["review_lineage_decision"],
        _ => unreachable!("verdict scope validated above"),
    };
    require_known_value("EvidenceVerdictV1.role", &verdict.role, allowed_roles)
}

fn validate_child_execution_role(verdict: &ChildExecutionVerdictV1) -> Result<()> {
    if verdict.verdict == "pass" {
        require_known_value(
            "ChildExecutionVerdictV1.role",
            &verdict.role,
            &["child_execution_verdict"],
        )
    } else {
        require_known_value(
            "ChildExecutionVerdictV1.role",
            &verdict.role,
            &["diagnostic_fallback"],
        )
    }
}

/// Binds the isolated candidate execution of a gate into its subject digest;
/// ordinary host execution (`None`) keeps the digest unchanged.
pub fn bind_candidate_execution_v1(
    subject_digest: &str,
    candidate_execution: Option<&str>,
) -> String {
    match candidate_execution {
        None => subject_digest.to_string(),
        Some(execution) => sha256_json(&serde_json::json!({
            "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
            "subject_digest": subject_digest,
            "candidate_execution": execution,
        })),
    }
}

pub fn child_execution_subject_digest_v1(
    producer_run_id: &str,
    execution_nonce: &str,
    work_item_id: Option<&str>,
    gate_id: &str,
    command_digest: &str,
    plan_input_digest: &str,
    completion_contract: &str,
    source_generation: &str,
    process_exit_code: Option<i32>,
    process_exit_success: bool,
    deadline_exceeded: bool,
    timeout_cleanup_complete: bool,
    process_group_survived_leader_exit: bool,
    process_group_quiescent: bool,
    child_artifact_sha256: Option<&str>,
    child_subject_digest: Option<&str>,
    stdout_digest: &str,
    stderr_digest: &str,
) -> String {
    sha256_json(&serde_json::json!({
        "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
        "producer_run_id": producer_run_id,
        "execution_nonce": execution_nonce,
        "work_item_id": work_item_id,
        "gate_id": gate_id,
        "command_digest": command_digest,
        "plan_input_digest": plan_input_digest,
        "completion_contract": completion_contract,
        "source_generation": source_generation,
        "process_exit_code": process_exit_code,
        "process_exit_success": process_exit_success,
        "deadline_exceeded": deadline_exceeded,
        "timeout_cleanup_complete": timeout_cleanup_complete,
        "process_group_survived_leader_exit": process_group_survived_leader_exit,
        "process_group_quiescent": process_group_quiescent,
        "child_artifact_sha256": child_artifact_sha256,
        "child_subject_digest": child_subject_digest,
        "stdout_digest": stdout_digest,
        "stderr_digest": stderr_digest,
    }))
}

fn validate_local_evidence_lane(prefix: &str, lane: &str, strictness: &str) -> Result<()> {
    require_known_value(&format!("{prefix}.lane"), lane, &["local_interactive"])?;
    require_known_value(&format!("{prefix}.strictness"), strictness, &["non_strict"])
}

fn require_evidence_verdict_scope(field: &str, value: &str) -> Result<()> {
    require_known_value(
        field,
        value,
        &[
            "goal_projection",
            "workflow_accounting",
            "development_verification",
            "review_lineage",
        ],
    )
}

#[allow(clippy::too_many_arguments)]
fn validate_outcome_contract(
    prefix: &str,
    verdict: &str,
    status: &str,
    blocked: bool,
    acceptance_eligible: bool,
    release_proof: bool,
    role: &str,
    blocking_reason: &str,
) -> Result<()> {
    require_known_value(
        &format!("{prefix}.verdict"),
        verdict,
        &["pass", "blocked", "invalid", "awaiting_review"],
    )?;
    require_known_value(
        &format!("{prefix}.status"),
        status,
        &["done", "awaiting_review"],
    )?;
    require_false(&format!("{prefix}.release_proof"), release_proof)?;
    require_non_empty(&format!("{prefix}.role"), role)?;
    require_non_empty(&format!("{prefix}.blocking_reason"), blocking_reason)?;
    if role == "diagnostic_fallback" && acceptance_eligible {
        bail!("{prefix} diagnostic_fallback cannot be acceptance_eligible");
    }
    if role == "diagnostic_fallback" && verdict == "pass" {
        bail!("{prefix} diagnostic_fallback cannot carry verdict=pass");
    }
    match verdict {
        "pass" => {
            if status != "done" || blocked || !acceptance_eligible {
                bail!(
                    "{prefix} verdict=pass requires status=done, blocked=false, acceptance_eligible=true"
                );
            }
            if blocking_reason != "not_applicable" {
                bail!("{prefix} verdict=pass requires blocking_reason=not_applicable");
            }
        }
        "blocked" | "invalid" => {
            if status != "awaiting_review" || !blocked || acceptance_eligible {
                bail!(
                    "{prefix} blocked/invalid verdict requires status=awaiting_review, blocked=true, acceptance_eligible=false"
                );
            }
            if blocking_reason == "not_applicable" {
                bail!("{prefix} blocked/invalid verdict requires a blocking reason");
            }
        }
        "awaiting_review" => {
            if status != "awaiting_review" || blocked || acceptance_eligible {
                bail!(
                    "{prefix} awaiting_review verdict requires status=awaiting_review, blocked=false, acceptance_eligible=false"
                );
            }
            if blocking_reason == "not_applicable" {
                bail!("{prefix} awaiting_review verdict requires a review reason");
            }
        }
        _ => unreachable!("verdict validated above"),
    }
    Ok(())
}

fn require_non_empty_digest(field: &str, value: &str) -> Result<()> {
    require_non_empty(field, value)?;
    if !value.starts_with("sha256:") {
        bail!("{field} must start with sha256:");
    }
    Ok(())
}

fn require_exact_sha256_digest(field: &str, value: &str) -> Result<()> {
    let Some(hex) = value.strip_prefix("sha256:") else {
        bail!("{field} must start with sha256:");
    };
    if hex.len() != 64
        || !hex
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        bail!("{field} must be sha256: followed by exactly 64 lowercase hexadecimal characters");
    }
    Ok(())
}

fn require_non_placeholder_identity(field: &str, value: &str) -> Result<()> {
    require_non_empty(field, value)?;
    if matches!(value.trim(), "unknown" | "unknown-run" | "not_applicable") {
        bail!("{field} must identify the concrete producer execution");
    }
    Ok(())
}

fn require_producer_schema(field: &str, value: &str) -> Result<()> {
    require_non_empty(field, value)?;
    if !value.starts_with("kagiroi.autogenesis.") || !value.ends_with(".v1") {
        bail!("{field} must be a versioned kagiroi.autogenesis schema");
    }
    Ok(())
}

fn require_non_empty(field: &str, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("{field} must be non-empty");
    }
    Ok(())
}

fn require_optional_non_empty_present(field: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => require_non_empty(field, value),
        None => bail!("{field} must be present"),
    }
}

fn require_known_value(field: &str, value: &str, allowed: &[&str]) -> Result<()> {
    require_non_empty(field, value)?;
    if !allowed.contains(&value) {
        bail!("{field} has unknown value: {value}");
    }
    Ok(())
}

fn require_json_object(field: &str, value: &Value) -> Result<()> {
    if !value.is_object() {
        bail!("{field} must be a JSON object");
    }
    Ok(())
}

fn require_false(field: &str, value: bool) -> Result<()> {
    if value {
        bail!("{field} must be false");
    }
    Ok(())
}

fn require_true(field: &str, value: bool) -> Result<()> {
    if !value {
        bail!("{field} must be true");
    }
    Ok(())
}

fn sha256_json(value: &Value) -> String {
    format!("sha256:{}", sha256_text(&value.to_string()))
}

fn sha256_text(value: &str) -> String {
    let digest = Sha256::digest(value.as_bytes());
    format!("{digest:x}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn truth_contract_evidence_verdict(
        scope: &str,
        verdict: &str,
        role: &str,
        blocking_reason: &str,
    ) -> Value {
        let pass = verdict == "pass";
        let evidence_class = match scope {
            "goal_projection" => "ssot_projection",
            "workflow_accounting" => "workflow_accounting_receipt",
            "development_verification" => "structured_verification",
            "review_lineage" => "review_decision",
            _ => "invalid",
        };
        let producer_schema = match scope {
            "goal_projection" => GOAL_CURRENT_V1_SCHEMA,
            "workflow_accounting" => "kagiroi.autogenesis.workflow_accounting.v1",
            "development_verification" => "kagiroi.autogenesis.preflight.v1",
            "review_lineage" => "kagiroi.autogenesis.review_decision_receipt.v1",
            _ => "kagiroi.autogenesis.invalid.v1",
        };
        json!({
            "schema": EVIDENCE_VERDICT_V1_SCHEMA,
            "producer_schema": producer_schema,
            "producer_run_id": "truth-contract-run-1",
            "execution_nonce": "sha256:abababababababababababababababababababababababababababababababab",
            "subject_digest": "sha256:bcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbc",
            "work_item_id": if matches!(scope, "workflow_accounting" | "review_lineage") {
                json!("truth-contract-work-item-1")
            } else {
                Value::Null
            },
            "verdict_scope": scope,
            "evidence_class": evidence_class,
            "lane": "local_interactive",
            "strictness": "non_strict",
            "source_generation": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "verdict": verdict,
            "status": if pass { "done" } else { "awaiting_review" },
            "blocked": !pass,
            "acceptance_eligible": pass,
            "release_proof": false,
            "role": role,
            "blocking_reason": blocking_reason,
        })
    }

    fn truth_contract_goal_current() -> Value {
        json!({
            "schema": GOAL_CURRENT_V1_SCHEMA,
            "product_goal": {
                "goal_id": "GOAL-PRODUCT-V1",
                "ssot_path": "docs/goal.md",
                "ssot_digest": "sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                "status": "active",
                "phase": "p16_release_strict",
                "review_lineage_phase": "development_cycle_truth_contract",
                "primary_blocker": "governed_release_inputs_missing",
                "runtime_blocker": "not_applicable",
                "evidence_root": "out/review/product-goal"
            },
            "execution_goal": {
                "goal_id": "GOAL-EXECUTION-V1",
                "ssot_path": "docs/goals/development-cycle-reactor-v1.md",
                "ssot_digest": "sha256:cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
                "status": "active",
                "source_of_truth": "docs/goals/development-cycle-reactor-v1.md",
                "artifact_root": "out/review/development-cycle-reactor-v1",
                "parent_goal_id": "GOAL-PRODUCT-V1",
                "current_phase": "p0_truth_contract",
                "current_work_item": "CYCLE-P0-TRUTH-CONTRACT",
                "primary_blocker": "development_cycle_truth_contract_missing",
                "evidence_root": "out/review/development-cycle-reactor-v1",
                "progress": {
                    "implementation": "in_progress",
                    "local_runtime": "not_started",
                    "review_lineage": "in_progress",
                    "governed_release": "not_applicable_release_proof_false",
                    "cycle_health": "baseline_regression"
                },
                "release_proof": false,
                "acceptance_eligible": false,
                "local_acceptance": {
                    "schema": null,
                    "cycle_id": null,
                    "source_generation": null,
                    "commit": null,
                    "manifest_path": null,
                    "manifest_sha256": null
                },
                "proof_posture_valid": true
            },
            "composite_ssot_digest": "sha256:dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "source_generation": "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
            "selection_policy": "explicit_active_execution_goal_pointer",
            "execution_goal_id_matches": true,
            "execution_goal_status_matches": true,
            "execution_goal_proof_posture_valid": true,
            "verdict_scope": "goal_projection",
            "release_proof": false,
            "acceptance_eligible": true,
            "status": "done",
            "verdict": "pass",
            "blocked": false,
            "role": "goal_ssot_projection",
            "blocking_reason": "not_applicable",
            "error": null
        })
    }

    fn bind_child_execution_subject(value: &mut Value) {
        if value.get("deadline_exceeded").is_none() {
            value["deadline_exceeded"] = json!(false);
        }
        if value.get("timeout_cleanup_complete").is_none() {
            value["timeout_cleanup_complete"] = json!(true);
        }
        if value.get("process_group_survived_leader_exit").is_none() {
            value["process_group_survived_leader_exit"] = json!(false);
        }
        if value.get("process_group_quiescent").is_none() {
            value["process_group_quiescent"] = json!(true);
        }
        let digest = child_execution_subject_digest_v1(
            value["producer_run_id"].as_str().expect("producer run id"),
            value["execution_nonce"].as_str().expect("execution nonce"),
            value["work_item_id"].as_str(),
            value["gate_id"].as_str().expect("gate id"),
            value["command_digest"].as_str().expect("command digest"),
            value["plan_input_digest"]
                .as_str()
                .expect("plan input digest"),
            value["completion_contract"]
                .as_str()
                .expect("completion contract"),
            value["source_generation"]
                .as_str()
                .expect("source generation"),
            value["process_exit_code"].as_i64().map(|code| code as i32),
            value["process_exit_success"]
                .as_bool()
                .expect("process exit success"),
            value["deadline_exceeded"]
                .as_bool()
                .expect("deadline exceeded"),
            value["timeout_cleanup_complete"]
                .as_bool()
                .expect("timeout cleanup complete"),
            value["process_group_survived_leader_exit"]
                .as_bool()
                .expect("process group survivor"),
            value["process_group_quiescent"]
                .as_bool()
                .expect("process group quiescent"),
            value
                .pointer("/child_artifact/sha256")
                .and_then(Value::as_str),
            value
                .pointer("/child_evidence_verdict/subject_digest")
                .and_then(Value::as_str),
            value["stdout_digest"].as_str().expect("stdout digest"),
            value["stderr_digest"].as_str().expect("stderr digest"),
        );
        value["subject_digest"] = json!(digest);
    }

    #[test]
    fn isolated_candidate_execution_is_bound_into_the_child_verdict() {
        let digest = |c: char| format!("sha256:{}", c.to_string().repeat(64));
        let base = json!({
            "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
            "producer_run_id": "gate-plan-execution-host-gate-docs-1-2",
            "execution_nonce": digest('1'),
            "subject_digest": "",
            "work_item_id": null,
            "gate_id": "host-gate-docs",
            "command_digest": digest('2'),
            "plan_input_digest": digest('3'),
            "completion_contract": "process_exit",
            "evidence_class": "process_exit",
            "lane": "local_interactive",
            "strictness": "non_strict",
            "expected_verdict_scope": "development_verification",
            "source_generation": digest('4'),
            "process_exit_code": null,
            "process_exit_success": false,
            "child_artifact": null,
            "child_evidence_verdict": null,
            "stdout_digest": digest('5'),
            "stderr_digest": digest('6'),
            "verdict": "blocked",
            "status": "awaiting_review",
            "blocked": true,
            "acceptance_eligible": false,
            "release_proof": false,
            "role": "diagnostic_fallback",
            "blocking_reason": CANDIDATE_EXECUTION_NOT_ISOLATABLE_REASON,
        });
        let bound = |mut value: Value, execution: Option<&str>| {
            bind_child_execution_subject(&mut value);
            let subject = value["subject_digest"].as_str().unwrap().to_string();
            value["subject_digest"] = json!(bind_candidate_execution_v1(&subject, execution));
            if let Some(execution) = execution {
                value["candidate_execution"] = json!(execution);
            }
            value
        };
        let blocked = bound(base.clone(), Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE));
        let validated =
            validate_child_execution_verdict_v1(&blocked).expect("typed isolated block");
        assert_eq!(
            validated.candidate_execution.as_deref(),
            Some("not_isolatable")
        );
        // Ordinary host execution keeps its digest and has no field.
        let host = bound(base.clone(), None);
        assert!(validate_child_execution_verdict_v1(&host).is_ok());
        assert!(
            serde_json::to_value(validate_child_execution_verdict_v1(&host).unwrap())
                .unwrap()
                .get("candidate_execution")
                .is_none()
        );
        // The mode cannot be dropped or relabeled under the same digest.
        let mut dropped = blocked.clone();
        dropped
            .as_object_mut()
            .unwrap()
            .remove("candidate_execution");
        let mut relabeled = blocked.clone();
        relabeled["candidate_execution"] = json!(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO);
        for value in [dropped, relabeled] {
            let err = validate_child_execution_verdict_v1(&value)
                .unwrap_err()
                .to_string();
            assert!(err.contains("subject_digest"), "{err}");
        }
        // A not_isolatable gate never has a process or another reason.
        let mut ran = base.clone();
        ran["process_exit_code"] = json!(1);
        let ran = bound(ran, Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE));
        assert!(validate_child_execution_verdict_v1(&ran).is_err());
        let mut other_reason = base.clone();
        other_reason["blocking_reason"] = json!("CHILD_PROCESS_EXIT_FAILED");
        let other_reason = bound(other_reason, Some(CANDIDATE_EXECUTION_NOT_ISOLATABLE));
        assert!(validate_child_execution_verdict_v1(&other_reason).is_err());
        let unknown = bound(base.clone(), Some("host_unsandboxed"));
        assert!(validate_child_execution_verdict_v1(&unknown).is_err());
        // An isolated run carries its mode like any other execution.
        let mut isolated = base;
        isolated["blocking_reason"] = json!(ISOLATED_CANDIDATE_TREE_CHANGED_REASON);
        isolated["process_exit_code"] = json!(0);
        let isolated = bound(isolated, Some(CANDIDATE_EXECUTION_SEATBELT_RUST_CARGO));
        assert!(validate_child_execution_verdict_v1(&isolated).is_ok());
    }

    #[test]
    fn truth_contract_evidence_verdict_rejects_diagnostic_acceptance() {
        validate_evidence_verdict_v1(&truth_contract_evidence_verdict(
            "workflow_accounting",
            "pass",
            "workflow_accounting_receipt",
            "not_applicable",
        ))
        .expect("scoped workflow accounting receipt validates");

        let mut diagnostic = truth_contract_evidence_verdict(
            "workflow_accounting",
            "pass",
            "diagnostic_fallback",
            "not_applicable",
        );
        let err = validate_evidence_verdict_v1(&diagnostic)
            .expect_err("diagnostic acceptance must fail closed")
            .to_string();
        assert!(err.contains("diagnostic_fallback"));

        diagnostic["role"] = json!("workflow_accounting_receipt");
        diagnostic["verdict_scope"] = json!("governed_release");
        assert!(validate_evidence_verdict_v1(&diagnostic).is_err());

        for (scope, evidence_class) in [
            ("goal_projection", "ssot_projection"),
            ("workflow_accounting", "workflow_accounting_receipt"),
            ("development_verification", "structured_verification"),
            ("review_lineage", "review_decision"),
        ] {
            let role = match scope {
                "goal_projection" => "goal_ssot_projection",
                "workflow_accounting" => "workflow_accounting_receipt",
                "development_verification" => "development_verification_receipt",
                "review_lineage" => "review_lineage_decision",
                _ => unreachable!(),
            };
            let verdict = truth_contract_evidence_verdict(scope, "pass", role, "not_applicable");
            let validated = validate_evidence_verdict_v1(&verdict)
                .expect("scope-specific evidence class validates");
            assert_eq!(validated.evidence_class, evidence_class);
            assert_eq!(validated.lane, "local_interactive");
            assert_eq!(validated.strictness, "non_strict");
        }

        let mut mismatched = truth_contract_evidence_verdict(
            "workflow_accounting",
            "pass",
            "workflow_accounting_receipt",
            "not_applicable",
        );
        mismatched["evidence_class"] = json!("structured_verification");
        let err = validate_evidence_verdict_v1(&mismatched)
            .expect_err("scope/class mismatch must fail closed")
            .to_string();
        assert!(err.contains("evidence_class mismatch"));

        mismatched["evidence_class"] = json!("workflow_accounting_receipt");
        mismatched["lane"] = json!("governed_release");
        assert!(validate_evidence_verdict_v1(&mismatched).is_err());
        mismatched["lane"] = json!("local_interactive");
        mismatched["strictness"] = json!("strict");
        assert!(validate_evidence_verdict_v1(&mismatched).is_err());

        let mut malformed_digest = truth_contract_evidence_verdict(
            "development_verification",
            "pass",
            "development_verification_receipt",
            "not_applicable",
        );
        malformed_digest["subject_digest"] = json!("sha256:abc");
        assert!(validate_evidence_verdict_v1(&malformed_digest).is_err());
        malformed_digest["subject_digest"] =
            json!("sha256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert!(validate_evidence_verdict_v1(&malformed_digest).is_err());

        let mut arbitrary_role = truth_contract_evidence_verdict(
            "development_verification",
            "pass",
            "self_asserted_success",
            "not_applicable",
        );
        assert!(validate_evidence_verdict_v1(&arbitrary_role).is_err());
        arbitrary_role["role"] = json!("development_verification_receipt");
        arbitrary_role["work_item_id"] = json!("optional-dev-item");
        validate_evidence_verdict_v1(&arbitrary_role)
            .expect("structured verification may bind a concrete work item");

        let mut unbound_accounting = truth_contract_evidence_verdict(
            "workflow_accounting",
            "pass",
            "workflow_accounting_receipt",
            "not_applicable",
        );
        unbound_accounting["work_item_id"] = Value::Null;
        assert!(validate_evidence_verdict_v1(&unbound_accounting).is_err());
    }

    #[test]
    fn truth_contract_goal_current_rejects_stale_source_generation() {
        let current = truth_contract_goal_current();
        validate_goal_current_v1_for_source_generation(
            &current,
            "sha256:eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        )
        .expect("matching source generation validates");

        let err = validate_goal_current_v1_for_source_generation(
            &current,
            "sha256:ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
        )
        .expect_err("stale source generation must fail closed")
        .to_string();
        assert!(err.contains("source generation stale"));
    }

    #[test]
    fn truth_contract_child_exit_zero_typed_blocked_is_not_pass() {
        let child = truth_contract_evidence_verdict(
            "development_verification",
            "blocked",
            "diagnostic_fallback",
            "CHILD_TYPED_BLOCKED",
        );
        let mut parent = json!({
            "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
            "producer_run_id": "gate-plan-run-1",
            "execution_nonce": "sha256:abababababababababababababababababababababababababababababababab",
            "subject_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "work_item_id": null,
            "gate_id": "autogenesis-preflight",
            "command_digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "plan_input_digest": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "completion_contract": "typed_artifact",
            "evidence_class": "typed_artifact",
            "lane": "local_interactive",
            "strictness": "non_strict",
            "expected_verdict_scope": "development_verification",
            "source_generation": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "process_exit_code": 0,
            "process_exit_success": true,
            "deadline_exceeded": false,
            "timeout_cleanup_complete": true,
            "process_group_survived_leader_exit": false,
            "process_group_quiescent": true,
            "child_artifact": {
                "path": "out/reactor/preflight/autogenesis-preflight.json",
                "schema": "kagiroi.autogenesis.preflight.v1",
                "sha256": "sha256:3333333333333333333333333333333333333333333333333333333333333333"
            },
            "child_evidence_verdict": child,
            "stdout_digest": "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "stderr_digest": "sha256:5555555555555555555555555555555555555555555555555555555555555555",
            "verdict": "blocked",
            "status": "awaiting_review",
            "blocked": true,
            "acceptance_eligible": false,
            "release_proof": false,
            "role": "diagnostic_fallback",
            "blocking_reason": "CHILD_TYPED_BLOCKED"
        });
        parent["subject_digest"] = json!(child_execution_subject_digest_v1(
            "gate-plan-run-1",
            "sha256:abababababababababababababababababababababababababababababababab",
            None,
            "autogenesis-preflight",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "typed_artifact",
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            Some(0),
            true,
            false,
            true,
            false,
            true,
            Some("sha256:3333333333333333333333333333333333333333333333333333333333333333"),
            Some("sha256:bcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbcbc"),
            "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "sha256:5555555555555555555555555555555555555555555555555555555555555555",
        ));
        let validated = validate_child_execution_verdict_v1(&parent)
            .expect("typed blocked child remains a valid fail-closed receipt");
        assert!(!validated.acceptance_eligible);

        let mut replayed_parent = parent.clone();
        replayed_parent["producer_run_id"] = json!("different-gate-plan-run");
        let err = validate_child_execution_verdict_v1(&replayed_parent)
            .expect_err("parent receipt cannot be replayed under another run id")
            .to_string();
        assert!(err.contains("subject_digest"));

        let mut missing_child_evidence = parent.clone();
        missing_child_evidence["child_artifact"] = Value::Null;
        missing_child_evidence["child_evidence_verdict"] = Value::Null;
        bind_child_execution_subject(&mut missing_child_evidence);
        validate_child_execution_verdict_v1(&missing_child_evidence)
            .expect("typed blocked receipt may explain missing or malformed child evidence");

        let mut stale = parent.clone();
        stale["child_evidence_verdict"]["source_generation"] =
            json!("sha256:9999999999999999999999999999999999999999999999999999999999999999");
        let err = validate_child_execution_verdict_v1(&stale)
            .expect_err("stale typed child generation must fail closed")
            .to_string();
        assert!(err.contains("source generation mismatch"));

        parent["verdict"] = json!("pass");
        parent["status"] = json!("done");
        parent["blocked"] = json!(false);
        parent["acceptance_eligible"] = json!(true);
        parent["role"] = json!("child_execution_verdict");
        parent["blocking_reason"] = json!("not_applicable");
        let err = validate_child_execution_verdict_v1(&parent)
            .expect_err("exit zero must not promote a blocked typed child")
            .to_string();
        assert!(err.contains("typed child verdict"));

        parent["child_evidence_verdict"] = truth_contract_evidence_verdict(
            "development_verification",
            "pass",
            "development_verification_receipt",
            "not_applicable",
        );
        validate_child_execution_verdict_v1(&parent)
            .expect("accepted typed child receipt validates with both evidence fields");

        let mut accepted_without_artifact = parent.clone();
        accepted_without_artifact["child_artifact"] = Value::Null;
        bind_child_execution_subject(&mut accepted_without_artifact);
        let err = validate_child_execution_verdict_v1(&accepted_without_artifact)
            .expect_err("accepted typed receipt requires child artifact")
            .to_string();
        assert!(err.contains("child_artifact required for accepted"));

        let mut accepted_without_verdict = parent;
        accepted_without_verdict["child_evidence_verdict"] = Value::Null;
        bind_child_execution_subject(&mut accepted_without_verdict);
        let err = validate_child_execution_verdict_v1(&accepted_without_verdict)
            .expect_err("accepted typed receipt requires child evidence verdict")
            .to_string();
        assert!(err.contains("child_evidence_verdict required for accepted"));
    }

    #[test]
    fn truth_contract_child_process_exit_pass_requires_exit_zero() {
        let mut parent = json!({
            "schema": CHILD_EXECUTION_VERDICT_V1_SCHEMA,
            "producer_run_id": "gate-plan-run-2",
            "execution_nonce": "sha256:abababababababababababababababababababababababababababababababab",
            "subject_digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
            "work_item_id": null,
            "gate_id": "cargo-check",
            "command_digest": "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "plan_input_digest": "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "completion_contract": "process_exit",
            "evidence_class": "process_exit",
            "lane": "local_interactive",
            "strictness": "non_strict",
            "expected_verdict_scope": "development_verification",
            "source_generation": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "process_exit_code": 0,
            "process_exit_success": true,
            "deadline_exceeded": false,
            "timeout_cleanup_complete": true,
            "process_group_survived_leader_exit": false,
            "process_group_quiescent": true,
            "child_artifact": null,
            "child_evidence_verdict": null,
            "stdout_digest": "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "stderr_digest": "sha256:5555555555555555555555555555555555555555555555555555555555555555",
            "verdict": "pass",
            "status": "done",
            "blocked": false,
            "acceptance_eligible": true,
            "release_proof": false,
            "role": "child_execution_verdict",
            "blocking_reason": "not_applicable"
        });
        parent["subject_digest"] = json!(child_execution_subject_digest_v1(
            "gate-plan-run-2",
            "sha256:abababababababababababababababababababababababababababababababab",
            None,
            "cargo-check",
            "sha256:1111111111111111111111111111111111111111111111111111111111111111",
            "sha256:2222222222222222222222222222222222222222222222222222222222222222",
            "process_exit",
            "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            Some(0),
            true,
            false,
            true,
            false,
            true,
            None,
            None,
            "sha256:4444444444444444444444444444444444444444444444444444444444444444",
            "sha256:5555555555555555555555555555555555555555555555555555555555555555",
        ));
        validate_child_execution_verdict_v1(&parent).expect("exit-zero process receipt validates");
        parent["evidence_class"] = json!("typed_artifact");
        let err = validate_child_execution_verdict_v1(&parent)
            .expect_err("child class must match completion contract")
            .to_string();
        assert!(err.contains("evidence_class must match completion_contract"));
        parent["evidence_class"] = json!("process_exit");
        parent["process_exit_code"] = json!(1);
        assert!(validate_child_execution_verdict_v1(&parent).is_err());
    }
}

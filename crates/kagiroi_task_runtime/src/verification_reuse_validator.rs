//! Strict original-cycle adapter for the one audited reusable source gate.
//!
//! Original broker history is reopened at its original location and checked
//! with `devcycle::history::validate_bundle`. A copied receipt or a `pass`
//! field is never a substitute. The original owner/snapshot skeleton must be
//! pinned by the caller's existing lifecycle; removing it makes reuse refuse.

use crate::verification_reuse::{
    DIAGNOSTIC_CLASS, ISOLATED_CANDIDATE, OriginalBindingV1, OriginalReceiptValidator,
    POWER_COMMAND, POWER_CONTRACT, POWER_GATE_ID, Refusal, ReuseResult,
};
use autogenesis_core::gate_plan::{HOST_TEST_GATE_SCHEMA, artifact_subject_digest};
use autogenesis_core::libtest::libtest_report_value;
use autogenesis_core::schema::{validate_child_execution_verdict_v1, validate_evidence_verdict_v1};
use kagiroi_broker::{devcycle::history, protected_data::Blob};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

pub const REFERENCE_SCHEMA: &str = "kagiroi.autogenesis.gate_reuse_original_cycle.v1";
const MAX_ARTIFACT: usize = 8 << 20;
const ROLES: [&str; 8] = [
    "original_cycle",
    "cycle",
    "plan",
    "timing",
    "isolated_lane",
    "host_test",
    "stdout",
    "stderr",
];

/// A locator saved by the original Task, not execution/release authority.
/// The consumer loads it through an independently digest-bound ArtifactRef.
/// `candidate_tree` comes from the Task's original lane-tree observation,
/// never the cycle's HEAD provenance or the candidate's own declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalCycleReferenceV1 {
    pub schema: String,
    pub workspace: PathBuf,
    pub terminal_relative_path: PathBuf,
    pub terminal_sha256: String,
    pub manifest_sha256: String,
    pub cycle_id: String,
    pub source_generation: String,
    pub candidate_tree: String,
    pub object_format: String,
}

/// Exact original bytes for saving through the existing Task artifact/event
/// protocol. No fresh receipt, source/nonce rewrite, or parallel cache store.
pub struct OriginalGateBytes {
    pub receipt: Vec<u8>,
    pub artifacts: BTreeMap<String, Vec<u8>>,
    pub binding: OriginalBindingV1,
}

pub struct StrictOriginalValidator {
    verifier_sha256: String,
    original: OriginalCycleReferenceV1,
}

/// #239 P4: whether an isolated lane record carries a gate target seed
/// opt-in (`target_seed` at the lane, whatever its outcome) or any run of it
/// carries a seed record.
pub(crate) fn lane_seeded(lane: &Value) -> bool {
    lane.get("target_seed").is_some_and(|seed| !seed.is_null())
        || lane["runs"]
            .as_array()
            .is_some_and(|runs| runs.iter().any(|run| run.get("target_seed").is_some()))
}

impl StrictOriginalValidator {
    pub fn new(verifier_sha256: String, original: OriginalCycleReferenceV1) -> ReuseResult<Self> {
        if !digest(&verifier_sha256)
            || original.schema != REFERENCE_SCHEMA
            || !absolute_normal(&original.workspace)
            || !relative_normal(&original.terminal_relative_path)
            || !digest(&original.terminal_sha256)
            || !digest(&original.manifest_sha256)
            || !digest(&original.source_generation)
        {
            return Err(Refusal::InvalidIdentity);
        }
        Ok(Self {
            verifier_sha256,
            original,
        })
    }

    pub fn original_reference(&self) -> &OriginalCycleReferenceV1 {
        &self.original
    }

    /// Runtime context authenticated by the original broker snapshot. A
    /// legacy gate with no pre-exec context is ineligible for this request
    /// protocol even if its older execution receipt remains valid.
    pub fn captured_power_context(
        &self,
    ) -> ReuseResult<crate::verification_reuse_context::PowerExecutionContextV1> {
        let bundle = self.open_bundle()?;
        let bytes = read_snapshot(
            &bundle,
            "gate-plan/gate-executions/isolated-candidate-lane.json",
        )?;
        let lane: Value = serde_json::from_slice(&bytes).map_err(|_| Refusal::OriginalMalformed)?;
        let args =
            crate::isolated::cargo_gate_args(POWER_COMMAND).ok_or(Refusal::UnsupportedContext)?;
        let matches = lane["runs"]
            .as_array()
            .ok_or(Refusal::OriginalMalformed)?
            .iter()
            .filter(|run| run["cargo_args"] == json!(args))
            .collect::<Vec<_>>();
        if matches.len() != 1 {
            return Err(Refusal::OriginalBindingMismatch);
        }
        let run = matches[0];
        let context =
            crate::verification_reuse_context::validate_record(&run["reuse_execution_context"])?;
        let mut argv: Vec<String> = serde_json::from_value(run["command_receipt"]["argv"].clone())
            .map_err(|_| Refusal::OriginalMalformed)?;
        if argv.len() < 4 {
            return Err(Refusal::OriginalBindingMismatch);
        }
        argv[2] = "$SEATBELT_PROFILE".into();
        if context.context.verifier_sha256 != self.verifier_sha256
            || context.normalized_spec["argv"] != json!(argv)
            || run["tree_kept"] != true
            // #239 P4: no run of a lane with a gate target seed opt-in is
            // reuse evidence (a seed changes the lane's shared target for
            // its run and every later run; it is not in this context).
            || lane_seeded(&lane)
            || !bundle.unchanged()
        {
            return Err(Refusal::OriginalBindingMismatch);
        }
        Ok(context)
    }

    /// Capture only after the original broker has sealed its complete cycle.
    /// Existing old cycles without saved streams/supervisor are ineligible.
    pub fn capture(&self) -> ReuseResult<OriginalGateBytes> {
        let bundle = self.open_bundle()?;
        let mut artifacts = BTreeMap::new();
        artifacts.insert(
            "original_cycle".into(),
            serde_json::to_vec(&self.original).map_err(|_| Refusal::OriginalMalformed)?,
        );
        for (role, relative) in files() {
            artifacts.insert(role.into(), read_snapshot(&bundle, &relative)?);
        }
        let receipt = read_snapshot(&bundle, &receipt_file())?;
        let binding = self.validate_with_bundle(&bundle, &receipt, &artifacts)?;
        Ok(OriginalGateBytes {
            receipt,
            artifacts,
            binding,
        })
    }

    pub(crate) fn open_bundle(&self) -> ReuseResult<history::Bundle> {
        // Canonical Task lanes are independent repositories with an actual
        // .git directory. Do not inherit ambient state/evidence overrides.
        let terminal = self
            .original
            .workspace
            .join(&self.original.terminal_relative_path);
        let bundle = history::validate_bundle(
            &self.original.workspace,
            &self
                .original
                .workspace
                .join(".git/kagiroi/build-broker/flights"),
            &terminal,
        )
        .map_err(|_| Refusal::OriginalValidatorRejected)?;
        let cycle = &bundle.closeout.cycle;
        let terminal_value = bundle
            .terminal
            .json()
            .map_err(|_| Refusal::OriginalMalformed)?;
        if bundle.terminal.digest != self.original.terminal_sha256
            || bundle.manifest.digest != self.original.manifest_sha256
            || bundle.manifest_value["cycle_id"] != self.original.cycle_id
            || bundle.manifest_value["source_generation"] != self.original.source_generation
            || cycle["cycle_id"] != self.original.cycle_id
            || cycle["source_generation"] != self.original.source_generation
            || cycle["final_source_generation"] != self.original.source_generation
            || cycle["source_generation_stale"] != false
            || cycle["functional_acceptance_eligible"] != true
            || cycle["slo_local_acceptance_eligible"] != true
            || cycle["structured_terminal_event"]["event"] != "DevelopmentCycleAccepted"
            || bundle.closeout.plan_only
            || bundle.result["action_identity"]["execution_class"] != DIAGNOSTIC_CLASS
            || terminal_value["captured_stdout_control_terminal"]["required"] != false
            || terminal_value["wrapper_capsule_custody"]["required"] != false
            || !bundle.unchanged()
        {
            return Err(Refusal::OriginalNotSuccessful);
        }
        Ok(bundle)
    }

    fn validate_with_bundle(
        &self,
        bundle: &history::Bundle,
        receipt: &[u8],
        artifacts: &BTreeMap<String, Vec<u8>>,
    ) -> ReuseResult<OriginalBindingV1> {
        let keys: BTreeSet<_> = artifacts.keys().map(String::as_str).collect();
        if keys != ROLES.into_iter().collect()
            || receipt.len() > MAX_ARTIFACT
            || artifacts.values().any(|v| v.len() > MAX_ARTIFACT)
            || serde_json::from_value::<OriginalCycleReferenceV1>(json(
                &artifacts["original_cycle"],
            )?)
            .map_err(|_| Refusal::OriginalMalformed)?
                != self.original
            || read_snapshot(bundle, &receipt_file())? != receipt
        {
            return Err(Refusal::OriginalBindingMismatch);
        }
        for (role, relative) in files() {
            if read_snapshot(bundle, &relative)? != artifacts[role] {
                return Err(Refusal::ArtifactDigestMismatch);
            }
        }
        let binding = validate_gate_bytes(receipt, artifacts, &self.original, &bundle.artifact)?;
        if !bundle.unchanged() {
            return Err(Refusal::ArtifactDigestMismatch);
        }
        Ok(binding)
    }
}

impl OriginalReceiptValidator for StrictOriginalValidator {
    fn verifier_sha256(&self) -> &str {
        &self.verifier_sha256
    }

    fn validate(
        &self,
        receipt: &[u8],
        artifacts: &BTreeMap<String, Vec<u8>>,
    ) -> ReuseResult<OriginalBindingV1> {
        let bundle = self.open_bundle()?;
        self.validate_with_bundle(&bundle, receipt, artifacts)
    }
}

fn files() -> [(&'static str, String); 7] {
    [
        ("cycle", "development-cycle.json".into()),
        ("plan", "gate-plan/autogenesis-gate-plan.json".into()),
        ("timing", "gate-plan/gate-timing-report.json".into()),
        (
            "isolated_lane",
            "gate-plan/gate-executions/isolated-candidate-lane.json".into(),
        ),
        (
            "host_test",
            format!("gate-plan/host-tests/{POWER_GATE_ID}.json"),
        ),
        (
            "stdout",
            format!("gate-plan/gate-executions/{POWER_GATE_ID}.stdout.bin"),
        ),
        (
            "stderr",
            format!("gate-plan/gate-executions/{POWER_GATE_ID}.stderr.bin"),
        ),
    ]
}

fn receipt_file() -> String {
    format!("gate-plan/gate-executions/{POWER_GATE_ID}.json")
}

pub(crate) fn read_snapshot(bundle: &history::Bundle, relative: &str) -> ReuseResult<Vec<u8>> {
    let mut entries = bundle.manifest_value["files"]
        .as_array()
        .ok_or(Refusal::OriginalMalformed)?
        .iter()
        .filter(|e| e["path"] == relative);
    let entry = entries.next().ok_or(Refusal::ArtifactUnavailable)?;
    if entries.next().is_some() || !relative_normal(Path::new(relative)) {
        return Err(Refusal::OriginalMalformed);
    }
    let root = bundle
        .manifest
        .path
        .parent()
        .ok_or(Refusal::OriginalMalformed)?;
    let blob = Blob::read(&root.join(relative), MAX_ARTIFACT, None)
        .map_err(|_| Refusal::ArtifactUnavailable)?;
    if entry["sha256"] != blob.digest.strip_prefix("sha256:").unwrap_or("")
        || entry["size"].as_u64() != Some(blob.bytes.len() as u64)
        || !blob.unchanged()
    {
        return Err(Refusal::ArtifactDigestMismatch);
    }
    Ok(blob.bytes)
}

fn json(bytes: &[u8]) -> ReuseResult<Value> {
    kagiroi_broker::protected_data::unique_json(bytes).map_err(|_| Refusal::OriginalMalformed)
}

fn validate_gate_bytes(
    receipt: &[u8],
    artifacts: &BTreeMap<String, Vec<u8>>,
    original: &OriginalCycleReferenceV1,
    artifact_root: &Path,
) -> ReuseResult<OriginalBindingV1> {
    let raw = json(receipt)?;
    let checked = validate_child_execution_verdict_v1(&raw)
        .map_err(|_| Refusal::OriginalValidatorRejected)?;
    let get = |role: &str| artifacts.get(role).ok_or(Refusal::ArtifactUnavailable);
    let host = json(get("host_test")?)?;
    let report = libtest_report_value(get("stdout")?, 1);
    let evidence = validate_evidence_verdict_v1(&host["evidence_verdict"])
        .map_err(|_| Refusal::OriginalValidatorRejected)?;
    if checked.gate_id != POWER_GATE_ID
        || checked.source_generation != original.source_generation
        || checked.command_digest != sha256(POWER_COMMAND.as_bytes())
        || checked.candidate_execution.as_deref() != Some(ISOLATED_CANDIDATE)
        || !checked.acceptance_eligible
        || checked.blocked
        || checked.release_proof
        || checked.completion_contract != "typed_artifact"
        || checked.child_artifact.as_ref().is_none_or(|a| {
            a.schema != HOST_TEST_GATE_SCHEMA || a.sha256 != sha256(get("host_test").unwrap())
        })
        || host["schema"] != HOST_TEST_GATE_SCHEMA
        || host["run_id"] != checked.producer_run_id
        || host["source_generation"] != checked.source_generation
        || host["gate_id"] != POWER_GATE_ID
        || host["evidence_verdict"] != raw["child_evidence_verdict"]
        || evidence.subject_digest != artifact_subject_digest(&host)
        || host["test_report"] != report
        || report["executed_test_count"] != 3
        || report["passed"] != 3
        || report["failed"] != 0
        || report["ignored"] != 0
        || report["filtered_out"] != 0
    {
        return Err(Refusal::OriginalNotSuccessful);
    }
    for role in ["stdout", "stderr"] {
        let digest = sha256(String::from_utf8_lossy(get(role)?).as_bytes());
        if raw[format!("{role}_digest")] != digest || host[format!("{role}_digest")] != digest {
            return Err(Refusal::ArtifactDigestMismatch);
        }
    }
    let plan = json(get("plan")?)?;
    let timing = json(get("timing")?)?;
    let cycle = json(get("cycle")?)?;
    let gates = plan["gates"].as_array().ok_or(Refusal::OriginalMalformed)?;
    let measures = timing["measurements"]
        .as_array()
        .ok_or(Refusal::OriginalMalformed)?;
    let required: Vec<_> = gates
        .iter()
        .filter(|g| g["invalidated"] == true)
        .map(|g| g["gate_id"].as_str().ok_or(Refusal::OriginalMalformed))
        .collect::<ReuseResult<_>>()?;
    let results: Vec<_> = measures
        .iter()
        .map(|m| m["gate_id"].as_str().ok_or(Refusal::OriginalMalformed))
        .collect::<ReuseResult<_>>()?;
    autogenesis_core::gate_executor::result_set(required.iter().copied(), results.iter().copied())
        .map_err(|_| Refusal::RequiredGateSetMismatch)?;
    let gate = gates
        .iter()
        .find(|g| g["gate_id"] == POWER_GATE_ID && g["invalidated"] == true)
        .ok_or(Refusal::RequiredGateSetMismatch)?;
    let measurement = measures
        .iter()
        .find(|m| m["gate_id"] == POWER_GATE_ID)
        .ok_or(Refusal::RequiredGateSetMismatch)?;
    let contract = &gate["execution_contract"];
    if cycle["cycle_id"] != original.cycle_id
        || cycle["source_generation"] != original.source_generation
        || plan["source_generation"] != original.source_generation
        || plan["plan_input_digest"] != checked.plan_input_digest
        || plan["schema"] != "kagiroi.autogenesis.gate_plan.v1"
        // Canonical plans omit this field; feedback adds exactly true. Do
        // not invent a false field that the actual original never produced.
        || plan.get("feedback_only").is_some()
        || plan["verification_scope"]["requires_nonempty_execution_set"] != true
        || plan["verification_scope"]["accepted_noop"] != false
        || plan["run_invalidated"]["all_passed"] != true
        || gate["command"] != POWER_COMMAND
        || contract["gate_id"] != POWER_GATE_ID
        || contract["semantic_version"] != 1
        || contract["input_contract"] != POWER_CONTRACT
        || contract["result_reuse_eligible"] != true
        || contract["executor_kind"] != "cargo"
        || contract["execution_class"] != DIAGNOSTIC_CLASS
        || contract["completion_contract"] != "typed_artifact"
        || contract["artifact_schema"] != HOST_TEST_GATE_SCHEMA
        || contract["scope"] != "development_verification"
        || contract["lane"] != "local_interactive"
        || contract["strictness"] != "non_strict"
        || contract["obligation_argv"] != json!(POWER_COMMAND.split(' ').collect::<Vec<_>>())
        || timing["executed"] != true
        || timing["acceptance_eligible"] != true
        || timing["deferred_gate_ids"] != json!([])
        || measurement["process_executed"] != true
        || measurement["process_status_success"] != true
        || measurement["status_code"] != 0
        || measurement["child_outcome"] != "exited"
        || measurement["execution_receipt"]["digest"] != sha256(receipt)
        || logical_path(
            &original.workspace,
            &measurement["execution_receipt"]["path"],
        )? != artifact_root.join(receipt_file())
        || logical_path(&original.workspace, &gate["expected_artifact"]["path"])?
            != artifact_root.join(format!("gate-plan/host-tests/{POWER_GATE_ID}.json"))
    {
        return Err(Refusal::OriginalBindingMismatch);
    }
    let output_bytes = get("stdout")?
        .len()
        .checked_add(get("stderr")?.len())
        .ok_or(Refusal::InputBudgetExceeded)? as u64;
    crate::verification_reuse_custody::validate_power_isolated_run(
        &json(get("isolated_lane")?)?,
        &original.workspace,
        &original.candidate_tree,
        &original.object_format,
        output_bytes,
    )?;
    Ok(OriginalBindingV1 {
        producer_run_id: checked.producer_run_id,
        execution_nonce: checked.execution_nonce,
        source_generation: checked.source_generation,
        plan_input_digest: checked.plan_input_digest,
        gate_id: checked.gate_id,
        execution_class: DIAGNOSTIC_CLASS.into(),
        candidate_execution: ISOLATED_CANDIDATE.into(),
    })
}

fn logical_path(workspace: &Path, value: &Value) -> ReuseResult<PathBuf> {
    let path = Path::new(value.as_str().ok_or(Refusal::OriginalMalformed)?);
    if relative_normal(path) {
        Ok(workspace.join(path))
    } else if absolute_normal(path) && path.starts_with(workspace) {
        Ok(path.into())
    } else {
        Err(Refusal::OriginalBindingMismatch)
    }
}
fn absolute_normal(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
}
fn relative_normal(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}
fn digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

#[cfg(test)]
#[path = "verification_reuse_validator_tests.rs"]
mod tests;

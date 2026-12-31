//! Task-side proof boundary for diagnostic gate-result reuse.
//! A current pointer is only a locator. The existing broker history verifier
//! authenticates its terminal and complete snapshot before any result counts.
use crate::canonical as c;
use crate::domain::rejected;
use crate::reservation::Lease;
use crate::storage::StorageBudget;
use crate::verification_reuse::{
    self as reuse, CapturedInputs, FreshOriginal, Refusal, RetainedOriginalV1,
};
use crate::verification_reuse_execution as execution;
use crate::verification_reuse_request::TrustedReuseRequest;
use crate::verification_reuse_retention;
use crate::verification_reuse_validator::{
    self, OriginalCycleReferenceV1, StrictOriginalValidator,
};
use crate::{ArtifactRefV1, FileTaskStore, TaskError};
use kagiroi_broker::{
    devcycle::{history, pointer},
    protected_data as data,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(crate) struct CandidateCapture {
    request: TrustedReuseRequest,
    before: Result<CapturedInputs, Refusal>,
}
/// Called after candidate application, before the cycle starts. A closed
/// closure is optional for fresh execution but mandatory for any reuse.
pub(crate) fn begin(
    store: &FileTaskStore,
    lease: &Lease,
    lane: &Path,
) -> Result<Option<CandidateCapture>, TaskError> {
    Ok(
        TrustedReuseRequest::from_owner(store, lease, lane)?.map(|request| CandidateCapture {
            request,
            before: reuse::capture_power_inputs(lane),
        }),
    )
}

/// No Deserialize, public fields or production constructor. The bytes and
/// nonempty obligation set have passed current and original strict readers.
#[derive(Debug)]
pub(crate) struct ValidatedReuse {
    cycle_digest: String,
    timing_digest: String,
    source_generation: String,
    results: BTreeMap<String, String>,
    reused: BTreeSet<String>,
    required: BTreeSet<String>,
}
impl ValidatedReuse {
    pub(crate) fn check(
        &self,
        record: &[u8],
        gates: &[(String, Vec<u8>)],
        generation: &str,
    ) -> Result<(), TaskError> {
        let results = gates
            .iter()
            .map(|(id, bytes)| (id.clone(), crate::sha256(bytes)))
            .collect::<BTreeMap<_, _>>();
        if self.cycle_digest != crate::sha256(record)
            || generation != self.source_generation
            || results.len() != gates.len()
            || results != self.results
            || self.required.is_empty()
            || self.required != results.keys().cloned().collect()
            || self.reused.is_empty()
        {
            return Err(rejected("development_cycle_reuse_binding_mismatch"));
        }
        Ok(())
    }
    pub(crate) fn contains(&self, id: &str, bytes: &[u8]) -> bool {
        self.reused.contains(id) && self.results.get(id) == Some(&crate::sha256(bytes))
    }
    pub(crate) fn summary(&self) -> Value {
        json!({"required_gate_count":self.required.len(),"fresh_count":self.required.len()-self.reused.len(),
            "reused_count":self.reused.len(),"all_reused":self.required==self.reused,
            "timing_sha256":format!("sha256:{}",self.timing_digest),
            "execution_contract":"nonempty_required_set_fresh_or_strict_reuse",
            "acceptance_eligible":false,"release_proof":false})
    }
}

/// Save all safe result bytes before calling this; only the saved current
/// bytes and their corresponding signed snapshot are accepted together.
pub(crate) fn validate_results(
    capture: Option<&CandidateCapture>,
    lane: &Path,
    record: &[u8],
    timing: &[u8],
    gates: &[(String, Vec<u8>)],
    generation: &str,
) -> Result<Option<ValidatedReuse>, TaskError> {
    let refs = c::gate_receipts(timing, c::Gates::Isolated)?;
    if !refs.iter().any(|r| r.kind == c::GateResultKind::Reuse) {
        return Ok(None);
    }
    let capture = capture.ok_or_else(|| rejected("development_cycle_reuse_not_requested"))?;
    capture.request.recheck()?;
    let inputs = capture
        .before
        .as_ref()
        .map_err(|_| rejected("development_cycle_reuse_inputs_unclosed"))?;
    inputs.recheck().map_err(reuse_error)?;
    let cycle = data::unique_json(record).map_err(|_| rejected("development_cycle_unreadable"))?;
    let cycle_id = cycle["cycle_id"]
        .as_str()
        .ok_or_else(|| rejected("development_cycle_id_missing"))?;
    let bundle = current_bundle(lane, cycle_id, generation)?;
    require_snapshot_bytes(&bundle, "development-cycle.json", record)?;
    require_snapshot_bytes(&bundle, "gate-plan/gate-timing-report.json", timing)?;
    let plan_bytes = load(&bundle, "gate-plan/autogenesis-gate-plan.json")?;
    let plan = data::unique_json(&plan_bytes)
        .map_err(|_| rejected("development_cycle_plan_unreadable"))?;
    let frozen = load(&bundle, execution::FROZEN_PLAN_PATH)?;
    let binding = execution::binding_from_frozen(&frozen, &plan, cycle_id, generation)?;
    let required = plan["gates"]
        .as_array()
        .ok_or_else(|| rejected("development_cycle_plan_missing_gates"))?
        .iter()
        .filter(|g| g["invalidated"] == true)
        .map(|g| g["gate_id"].as_str().unwrap_or("").to_string())
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    let mut fresh = Vec::new();
    let mut reused = Vec::new();
    let mut results = BTreeMap::new();
    if refs.len() != gates.len() {
        return Err(rejected("development_cycle_result_count_mismatch"));
    }
    for reference in refs {
        let matches = gates
            .iter()
            .filter(|(id, _)| id == &reference.gate_id)
            .collect::<Vec<_>>();
        if matches.len() != 1 || !seen.insert(reference.gate_id.clone()) {
            return Err(rejected("development_cycle_result_set_invalid"));
        }
        let bytes = &matches[0].1;
        reference.check_digest(bytes)?;
        let relative = Path::new(&reference.path)
            .strip_prefix(c::CYCLE_DIR)
            .ok()
            .and_then(Path::to_str)
            .ok_or_else(|| rejected("development_cycle_result_path_invalid"))?;
        require_snapshot_bytes(&bundle, relative, bytes)?;
        let value = data::unique_json(bytes)
            .map_err(|_| rejected("development_cycle_result_unreadable"))?;
        match reference.kind {
            c::GateResultKind::Fresh => fresh.push(value),
            c::GateResultKind::Reuse => {
                let validated = execution::validate_current_observation(
                    &bundle,
                    &capture.request,
                    cycle_id,
                    generation,
                    inputs,
                )?;
                if serde_json::to_value(&validated).map_err(|e| rejected(e.to_string()))? != value {
                    return Err(rejected("development_cycle_reuse_saved_bytes_mismatch"));
                }
                reused.push(value);
            }
        }
        results.insert(reference.gate_id, crate::sha256(bytes));
    }
    let shape = autogenesis_core::gate_reuse::validate_result_shapes(
        &required,
        &fresh,
        &reused,
        &autogenesis_core::gate_reuse::CurrentBinding {
            cycle_id,
            source_generation: generation,
            plan_sha256: &binding.plan_sha256,
            plan_input_digest: &binding.plan_input_digest,
        },
        true,
    )
    .map_err(rejected)?;
    let expected = json!({"schema":"kagiroi.autogenesis.diagnostic_gate_results.v1","mode":"isolated_diagnostic",
        "binding":binding,"shape":shape,"original_revalidation_owner":"canonical_task_reader",
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false});
    let timing_value =
        data::unique_json(timing).map_err(|_| rejected("development_cycle_timing_unreadable"))?;
    if plan["gate_result_contract"] != expected
        || timing_value["gate_result_contract"] != expected
        || plan["completion_diagnostic_eligible"] != true
        || plan["completion_acceptance_eligible"] != false
        || timing_value["diagnostic_obligations_satisfied"] != true
        || timing_value["acceptance_eligible"] != false
    {
        return Err(rejected(
            "development_cycle_reuse_aggregate_contract_mismatch",
        ));
    }
    inputs.recheck().map_err(reuse_error)?;
    capture.request.recheck()?;
    if !bundle.unchanged() {
        return Err(rejected("development_cycle_reuse_bundle_changed"));
    }
    Ok(Some(ValidatedReuse {
        cycle_digest: crate::sha256(record),
        timing_digest: crate::sha256(timing),
        source_generation: generation.into(),
        reused: reused
            .iter()
            .map(|v| {
                v["current"]["context"]["gate_id"]
                    .as_str()
                    .unwrap_or("")
                    .into()
            })
            .collect(),
        required: required.into_iter().collect(),
        results,
    }))
}

/// A prepared original is still not retained until the caller has durably
/// appended its ArtifactRefs in ToolCompleted and then calls register().
pub(crate) struct PendingOriginal {
    original: RetainedOriginalV1,
    validator: StrictOriginalValidator,
}
impl PendingOriginal {
    pub(crate) fn register(
        &self,
        store: &FileTaskStore,
        lease: &Lease,
        budget: &StorageBudget,
    ) -> Result<Value, TaskError> {
        verification_reuse_retention::register_original(
            store,
            lease,
            &self.original,
            &self.validator,
            budget,
        )
    }
}

/// Called only after the current cycle and broker succeeded. Original proof
/// refusal is recorded without turning a successful fresh gate into failure.
/// The sink must use normal Task artifact publication and collect every ref,
/// including partial saves if a later storage write fails.
pub(crate) fn prepare_original(
    capture: Option<&CandidateCapture>,
    store: &FileTaskStore,
    lane: &Path,
    record: &[u8],
    timing: &[u8],
    candidate_tree: &str,
    object_format: &str,
    generation: &str,
    save: &mut dyn FnMut(&str, &[u8]) -> Result<ArtifactRefV1, TaskError>,
) -> Result<(Value, Option<PendingOriginal>), TaskError> {
    let Some(capture) = capture else {
        return Ok((json!({"requested":false}), None));
    };
    capture.request.recheck()?;
    let before = match &capture.before {
        Ok(value) => value,
        Err(reason) => return Ok(refused_original(reason.clone())),
    };
    let refs = c::gate_receipts(timing, c::Gates::Isolated)?;
    if !refs
        .iter()
        .any(|r| r.gate_id == reuse::POWER_GATE_ID && r.kind == c::GateResultKind::Fresh)
    {
        return Ok((
            json!({"requested":true,"original_recorded":false,"reason":"power_gate_not_fresh","acceptance_eligible":false,"release_proof":false}),
            None,
        ));
    }
    let after = match reuse::capture_power_inputs(lane) {
        Ok(value) => value,
        Err(reason) => return Ok(refused_original(reason)),
    };
    before.recheck().map_err(reuse_error)?;
    after.recheck().map_err(reuse_error)?;
    let cycle =
        data::unique_json(record).map_err(|_| rejected("reuse_original_cycle_unreadable"))?;
    let cycle_id = cycle["cycle_id"]
        .as_str()
        .ok_or_else(|| rejected("reuse_original_cycle_id_missing"))?;
    let bundle = current_bundle(lane, cycle_id, generation)?;
    require_snapshot_bytes(&bundle, "development-cycle.json", record)?;
    require_snapshot_bytes(&bundle, "gate-plan/gate-timing-report.json", timing)?;
    let reference = OriginalCycleReferenceV1 {
        schema: verification_reuse_validator::REFERENCE_SCHEMA.into(),
        workspace: lane.into(),
        terminal_relative_path: bundle
            .terminal
            .path
            .strip_prefix(lane)
            .map_err(|_| rejected("reuse_original_terminal_outside_lane"))?
            .into(),
        terminal_sha256: bundle.terminal.digest.clone(),
        manifest_sha256: bundle.manifest.digest.clone(),
        cycle_id: cycle_id.into(),
        source_generation: generation.into(),
        candidate_tree: candidate_tree.into(),
        object_format: object_format.into(),
    };
    let validator =
        StrictOriginalValidator::new(capture.request.request().verifier_sha256.clone(), reference)
            .map_err(reuse_error)?;
    let checked = (|| {
        let context = validator.captured_power_context()?;
        let original = validator.capture()?;
        Ok::<_, Refusal>((context, original))
    })();
    let (context, original) = match checked {
        Ok(value) => value,
        Err(reason) => return Ok(refused_original(reason)),
    };
    let receipt_ref = save("gate-reuse-original-receipt.json", &original.receipt)?;
    let mut artifacts = BTreeMap::new();
    for (role, bytes) in original.artifacts {
        let extension = if matches!(role.as_str(), "stdout" | "stderr") {
            "bin"
        } else {
            "json"
        };
        let reference = save(&format!("gate-reuse-original-{role}.{extension}"), &bytes)?;
        artifacts.insert(role, (reference, bytes));
    }
    let fresh = FreshOriginal {
        binding: original.binding,
        receipt_ref,
        receipt: &original.receipt,
        artifacts,
    };
    let saved = reuse::record_original(&context.context, before, &after, &fresh, &validator)
        .map_err(reuse_error)?;
    let record_ref = save(
        "gate-reuse-original.json",
        &serde_json::to_vec(&saved).map_err(|e| rejected(e.to_string()))?,
    )?;
    let original =
        RetainedOriginalV1::new(store, capture.request.request().task_id.clone(), record_ref)
            .map_err(reuse_error)?;
    capture.request.recheck()?;
    before.recheck().map_err(reuse_error)?;
    if !bundle.unchanged() {
        return Err(rejected("reuse_original_bundle_changed"));
    }
    Ok((
        json!({"requested":true,"original_recorded":true,"original":original,
        "pending_retention_registration":true,"acceptance_eligible":false,"release_proof":false}),
        Some(PendingOriginal {
            original,
            validator,
        }),
    ))
}
fn refused_original(reason: Refusal) -> (Value, Option<PendingOriginal>) {
    (
        json!({"requested":true,"original_recorded":false,"reason":reason,"acceptance_eligible":false,"release_proof":false}),
        None,
    )
}
fn reuse_error(reason: Refusal) -> TaskError {
    rejected(format!("canonical_reuse:{reason:?}"))
}
fn load(bundle: &history::Bundle, relative: &str) -> Result<Vec<u8>, TaskError> {
    verification_reuse_validator::read_snapshot(bundle, relative).map_err(reuse_error)
}
fn require_snapshot_bytes(
    bundle: &history::Bundle,
    relative: &str,
    bytes: &[u8],
) -> Result<(), TaskError> {
    if load(bundle, relative)? != bytes {
        return Err(rejected("development_cycle_saved_snapshot_mismatch"));
    }
    Ok(())
}
fn current_bundle(
    lane: &Path,
    cycle_id: &str,
    generation: &str,
) -> Result<history::Bundle, TaskError> {
    let pointer::Pointer::Bound(current) = pointer::read(lane, &lane.join(c::CYCLE_DIR)) else {
        return Err(rejected("development_cycle_current_locator_invalid"));
    };
    let terminal = current["final_broker_terminal"]["path"]
        .as_str()
        .ok_or_else(|| rejected("development_cycle_terminal_locator_missing"))?;
    let path = Path::new(terminal);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        lane.join(path)
    };
    let bundle =
        history::validate_bundle(lane, &lane.join(".git/kagiroi/build-broker/flights"), &path)
            .map_err(|e| rejected(format!("development_cycle_current_history_invalid:{e}")))?;
    if bundle.manifest_value["cycle_id"] != cycle_id
        || bundle.manifest_value["source_generation"] != generation
        || bundle.closeout.cycle["cycle_id"] != cycle_id
        || bundle.closeout.cycle["source_generation"] != generation
        || bundle.closeout.cycle["final_source_generation"] != generation
        || bundle.result["action_identity"]["execution_class"] != reuse::DIAGNOSTIC_CLASS
        || current["final_broker_terminal"]["digest"] != bundle.terminal.digest
        || current["snapshot_manifest"]["digest"] != bundle.manifest.digest
        || !bundle.unchanged()
    {
        return Err(rejected(
            "development_cycle_current_history_binding_mismatch",
        ));
    }
    Ok(bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// This is a parser-boundary unit fixture, not an authenticated reuse
    /// execution. Production has no constructor other than validate_results.
    fn parser_fixture() -> (Vec<u8>, Vec<(String, Vec<u8>)>, ValidatedReuse) {
        let generation = format!("sha256:{}", "a".repeat(64));
        let record=serde_json::to_vec(&json!({"schema":c::CYCLE_SCHEMA,"base":"base","cycle_id":"cycle",
            "source_generation":generation,"final_source_generation":generation,"phases":[{"phase":"gate_plan","status":"passed"}],
            "verdict":"diagnostic_only","status":"done","blocking_reason":"NATIVE_EXECUTION_NOT_DESCENDANT_LIFETIME_PROOF"})).unwrap();
        let bytes = serde_json::to_vec(
            &json!({"schema":reuse::OBSERVATION_SCHEMA,"execution_kind":"reused_result"}),
        )
        .unwrap();
        let gates: Vec<(String, Vec<u8>)> = vec![(reuse::POWER_GATE_ID.into(), bytes)];
        let proof = ValidatedReuse {
            cycle_digest: crate::sha256(&record),
            timing_digest: crate::sha256(b"fixture timing"),
            source_generation: generation,
            results: gates
                .iter()
                .map(|(id, bytes)| (id.clone(), crate::sha256(bytes)))
                .collect(),
            reused: BTreeSet::from([reuse::POWER_GATE_ID.into()]),
            required: BTreeSet::from([reuse::POWER_GATE_ID.into()]),
        };
        (record, gates, proof)
    }
    #[test]
    fn opaque_proof_keeps_all_reuse_distinct_from_a_fresh_isolated_execution() {
        let (record, gates, proof) = parser_fixture();
        let cycle = c::parse_cycle(
            &record,
            &gates,
            "base",
            &proof.source_generation,
            Some(&proof),
        )
        .unwrap();
        assert_eq!(cycle.gates.len(), 1);
        assert_eq!(cycle.gates[0].execution_kind, "reused_result");
        assert_eq!(cycle.gates[0].candidate_execution, "reused_result");
        assert!(cycle.gates[0].obligation_satisfied);
        assert!(!cycle.gates[0].accepted);
        assert_eq!(proof.summary()["all_reused"], true);
        assert_eq!(proof.summary()["fresh_count"], 0);
    }
    #[test]
    fn opaque_proof_binds_saved_bytes_source_and_nonempty_exact_set() {
        let (record, gates, proof) = parser_fixture();
        assert!(
            proof
                .check(&record, &gates, &proof.source_generation)
                .is_ok()
        );
        assert!(
            proof
                .check(b"other cycle", &gates, &proof.source_generation)
                .is_err()
        );
        assert!(proof.check(&record, &gates, "foreign source").is_err());
        assert!(proof.check(&record, &[], &proof.source_generation).is_err());
        let mut changed = gates.clone();
        changed[0].1.push(b' ');
        assert!(
            proof
                .check(&record, &changed, &proof.source_generation)
                .is_err()
        );
        let mut repeated = gates.clone();
        repeated.extend_from_slice(&gates);
        assert!(
            proof
                .check(&record, &repeated, &proof.source_generation)
                .is_err()
        );
        let mut foreign = gates.clone();
        foreign[0].0 = "unknown".into();
        assert!(
            proof
                .check(&record, &foreign, &proof.source_generation)
                .is_err()
        );
        let mut empty = proof;
        empty.required.clear();
        assert!(
            empty
                .check(&record, &gates, &empty.source_generation)
                .is_err()
        );
    }

    #[test]
    fn a_current_pointer_is_not_a_terminal_or_original_proof() {
        let temp = tempfile::tempdir().unwrap();
        let lane = std::fs::canonicalize(temp.path()).unwrap();
        std::fs::create_dir_all(lane.join(c::CYCLE_DIR)).unwrap();
        std::fs::write(
            lane.join(c::CYCLE_DIR)
                .join("broker-process-exit-current.json"),
            br#"{"cycle_id":"cycle","source_generation":"same","acceptance_eligible":true}"#,
        )
        .unwrap();
        assert!(current_bundle(&lane, "cycle", "same").is_err());
    }
}

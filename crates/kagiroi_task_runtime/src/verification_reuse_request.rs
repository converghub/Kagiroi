//! A Task-recorded request for isolated diagnostic result reuse.
//!
//! The runner holds the original primary storage lease while issuing/pinning.
//! A controller can only read its own recorded artifact after adopting FD 201;
//! no ambient variable, candidate JSON, argv or arbitrary store path grants use.
use crate::dependency_references::ConsumerLane;
use crate::domain::{regular, rejected};
use crate::reservation::{self, Lease, ReferenceOwnerV1};
use crate::storage::StorageBudget;
use crate::verification_reuse::{
    CapturedInputs, CurrentGateV1, GateReuseDecisionV1, GateReuseObservationV1, Refusal,
    RetainedEvidence, RetainedOriginalV1,
};
use crate::verification_reuse_retention;
use crate::verification_reuse_validator::{OriginalCycleReferenceV1, StrictOriginalValidator};
use crate::{ArtifactRefV1, FileTaskStore, TaskError};
use kagiroi_broker::host_admission::{self, TaskStorageContext};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

pub const REQUEST_NAME: &str = "gate-reuse-request.json";
pub const REQUEST_SCHEMA: &str = "kagiroi.task.gate_reuse_request.v1";
const MAX_REQUEST: usize = 64 << 10;
const MAX_CANDIDATES: usize = 8;

/// Explicit runner opt-in, never read from the candidate or an environment.
/// Empty candidates still capture/pin a fresh original for a later Task.
#[derive(Clone, Debug, Default)]
pub struct GateReuseConfig {
    pub candidates: Vec<RetainedOriginalV1>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReuseRequestV1 {
    pub schema: String,
    pub mode: String,
    pub task_id: String,
    pub owner: ReferenceOwnerV1,
    pub consumer: Value,
    pub verifier_sha256: String,
    pub candidates: Vec<RetainedOriginalV1>,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub direct_merge: bool,
}

pub struct BuiltReuseRequest {
    pub request: GateReuseRequestV1,
    pub pin_receipts: Vec<Value>,
}

/// Call before candidate application, then save `request` as REQUEST_NAME and
/// append that ArtifactRef in the Task's existing ToolCompleted event. Do not
/// start the cycle until this durable publication completes.
pub fn build_request(
    store: &FileTaskStore,
    lease: &Lease,
    checkout: &Path,
    config: &GateReuseConfig,
    verifier_sha256: &str,
    budget: &StorageBudget,
) -> Result<BuiltReuseRequest, TaskError> {
    if !digest(verifier_sha256) || config.candidates.len() > MAX_CANDIDATES {
        return Err(rejected("gate_reuse_request_invalid"));
    }
    require_isolated_config(checkout)?;
    let consumer = ConsumerLane::observe(checkout)?.binding();
    let owner = reservation::reference_owner(store, lease)?;
    check_current(store, &owner, &consumer)?;
    let mut seen = BTreeSet::new();
    let mut pin_receipts = Vec::new();
    let mut candidates = Vec::new();
    for original in &config.candidates {
        if !seen.insert((original.task_id.clone(), original.record.sha256.clone())) {
            return Err(rejected("gate_reuse_duplicate_candidate"));
        }
        let checked = (|| {
            let retained = RetainedEvidence::load(store, original).map_err(reuse_error)?;
            let validator = validator(&retained, verifier_sha256)?;
            retained.validated_record(&validator).map_err(reuse_error)?;
            Ok::<_, TaskError>((retained, validator))
        })();
        let (retained, validator) = match checked {
            Ok(value) => value,
            Err(error) => {
                check_current(
                    store,
                    &reservation::reference_owner(store, lease)?,
                    &consumer,
                )?;
                pin_receipts.push(candidate_refusal(original, &error));
                continue;
            }
        };
        match verification_reuse_retention::pin_consumer(
            store, lease, store, original, &validator, budget,
        ) {
            Ok(receipt) => {
                pin_receipts.push(receipt);
                candidates.push(original.clone());
            }
            Err(error) => {
                check_current(
                    store,
                    &reservation::reference_owner(store, lease)?,
                    &consumer,
                )?;
                // A disappearing original is not a failure of this candidate.
                // A storage/publication error with a still-valid original is
                // not silently recast as a cache miss; preserve its stop.
                if let Err(reason) = retained.validated_record(&validator) {
                    pin_receipts.push(candidate_refusal(original, &reuse_error(reason)));
                } else {
                    return Err(error);
                }
            }
        }
    }
    let owner = reservation::reference_owner(store, lease)?;
    check_current(store, &owner, &consumer)?;
    Ok(BuiltReuseRequest {
        request: GateReuseRequestV1 {
            schema: REQUEST_SCHEMA.into(),
            mode: "isolated_diagnostic".into(),
            task_id: owner.task_id.clone(),
            owner,
            consumer,
            verifier_sha256: verifier_sha256.into(),
            candidates,
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        },
        pin_receipts,
    })
}

fn candidate_refusal(original: &RetainedOriginalV1, error: &TaskError) -> Value {
    json!({"schema":"kagiroi.task.gate_reuse_candidate_refusal.v1",
        "original":original,"decision":"refused","reason":"original_evidence_unusable",
        "diagnostic_detail":error.to_string(),"fallback":"fresh_execution",
        "original_process_executed_this_cycle":false,
        "acceptance_eligible":false,"release_proof":false,"direct_merge":false})
}

/// Non-Deserialize: constructed only by the current owner or its validated
/// inherited broker capability, followed by primary-lane and Task-ref checks.
pub struct TrustedReuseRequest {
    store: FileTaskStore,
    checkout: PathBuf,
    request: GateReuseRequestV1,
    reference: ArtifactRefV1,
    inherited: bool,
}

impl TrustedReuseRequest {
    /// Missing fixed-name recorded artifact means opt-in absent. An invalid
    /// inherited handoff is an error, never an unmanaged/fresh fallback.
    pub fn from_inherited(checkout: &Path) -> Result<Option<Self>, TaskError> {
        let parent = host_admission::adopt_parent_from_inherited_fd(checkout)
            .map_err(|e| rejected(format!("gate_reuse_parent_invalid:{e}")))?;
        let binding = parent
            .storage_parent()
            .ok_or_else(|| rejected("gate_reuse_parent_storage_missing"))?;
        let (store, owner, consumer) = bound_storage(checkout, binding)?;
        Self::load(store, checkout, &owner, &consumer, true)
    }

    /// The canonical reader runs under the runner's original storage lease.
    pub fn from_owner(
        store: &FileTaskStore,
        lease: &Lease,
        checkout: &Path,
    ) -> Result<Option<Self>, TaskError> {
        let owner = reservation::reference_owner(store, lease)?;
        let consumer = ConsumerLane::observe(checkout)?.binding();
        Self::load(store.clone(), checkout, &owner, &consumer, false)
    }

    fn load(
        store: FileTaskStore,
        checkout: &Path,
        owner: &ReferenceOwnerV1,
        consumer: &Value,
        inherited: bool,
    ) -> Result<Option<Self>, TaskError> {
        check_current(&store, owner, consumer)?;
        let snapshot = store.load(&owner.task_id)?;
        let refs = crate::runner::artifact_refs(&snapshot)?;
        let Some(reference) = refs.into_iter().find(|r| r.name == REQUEST_NAME) else {
            return Ok(None);
        };
        require_isolated_config(checkout)?;
        if reference.bytes > MAX_REQUEST as u64 {
            return Err(rejected("gate_reuse_request_too_large"));
        }
        let bytes = crate::runner::read_artifact_for_snapshot(&store, &snapshot, REQUEST_NAME)?;
        let request: GateReuseRequestV1 =
            serde_json::from_slice(&bytes).map_err(|_| rejected("gate_reuse_request_malformed"))?;
        if request.schema != REQUEST_SCHEMA
            || request.mode != "isolated_diagnostic"
            || request.task_id != owner.task_id
            || request.owner.task_id != owner.task_id
            || request.owner.generation != owner.generation
            || request.owner.owner_nonce != owner.owner_nonce
            || &request.consumer != consumer
            || !digest(&request.verifier_sha256)
            || request.candidates.len() > MAX_CANDIDATES
            || request.acceptance_eligible
            || request.release_proof
            || request.direct_merge
        {
            return Err(rejected("gate_reuse_request_binding_mismatch"));
        }
        check_current(&store, &request.owner, consumer)?;
        let mut seen = BTreeSet::new();
        for candidate in &request.candidates {
            if !seen.insert((&candidate.task_id, &candidate.record.sha256)) {
                return Err(rejected("gate_reuse_duplicate_candidate"));
            }
        }
        Ok(Some(Self {
            store,
            checkout: checkout.into(),
            request,
            reference,
            inherited,
        }))
    }

    pub fn request(&self) -> &GateReuseRequestV1 {
        &self.request
    }
    pub fn checkout(&self) -> &Path {
        &self.checkout
    }
    pub fn artifact_reference(&self) -> &ArtifactRefV1 {
        &self.reference
    }

    /// This is also called at the last adoption point and by the reader.
    pub fn recheck(&self) -> Result<(), TaskError> {
        if self.inherited {
            let parent = host_admission::adopt_parent_from_inherited_fd(&self.checkout)
                .map_err(|e| rejected(format!("gate_reuse_parent_invalid:{e}")))?;
            let binding = parent
                .storage_parent()
                .ok_or_else(|| rejected("gate_reuse_parent_storage_missing"))?;
            let (_, owner, consumer) = bound_storage(&self.checkout, binding)?;
            if owner.task_id != self.request.owner.task_id
                || owner.generation != self.request.owner.generation
                || owner.owner_nonce != self.request.owner.owner_nonce
                || consumer != self.request.consumer
            {
                return Err(rejected("gate_reuse_parent_changed"));
            }
        }
        check_current(&self.store, &self.request.owner, &self.request.consumer)?;
        if ConsumerLane::observe(&self.checkout)?.binding() != self.request.consumer {
            return Err(rejected("gate_reuse_consumer_changed"));
        }
        require_isolated_config(&self.checkout)?;
        let snapshot = self.store.load(&self.request.task_id)?;
        if !crate::runner::artifact_refs(&snapshot)?.contains(&self.reference) {
            return Err(rejected("gate_reuse_request_unrecorded"));
        }
        let bytes =
            crate::runner::read_artifact_for_snapshot(&self.store, &snapshot, REQUEST_NAME)?;
        let after: GateReuseRequestV1 =
            serde_json::from_slice(&bytes).map_err(|_| rejected("gate_reuse_request_malformed"))?;
        if after != self.request {
            return Err(rejected("gate_reuse_request_changed"));
        }
        Ok(())
    }

    fn original(
        &self,
        original: &RetainedOriginalV1,
    ) -> Result<(RetainedEvidence, StrictOriginalValidator), TaskError> {
        self.recheck()?;
        if !self.request.candidates.contains(original) {
            return Err(rejected("gate_reuse_original_not_requested"));
        }
        let retained = RetainedEvidence::load(&self.store, original).map_err(reuse_error)?;
        let validator = validator(&retained, &self.request.verifier_sha256)?;
        let original_lane = &validator.original_reference().workspace;
        let identity = std::fs::symlink_metadata(original_lane)?;
        let lane = &self.request.consumer["lane"];
        reservation::borrow_evidence_reference(
            &self.store,
            &self.request.owner,
            original_lane,
            &original.record.sha256,
            (identity.dev(), identity.ino()),
            &self.request.task_id,
            &self.checkout,
            (
                lane["device"]
                    .as_u64()
                    .ok_or_else(|| rejected("gate_reuse_consumer_invalid"))?,
                lane["inode"]
                    .as_u64()
                    .ok_or_else(|| rejected("gate_reuse_consumer_invalid"))?,
            ),
        )?;
        Ok((retained, validator))
    }

    /// Identity/context capture is owned by the verifier. Refused candidate
    /// evidence becomes a normal fresh-run decision; a lost current owner is
    /// always a Task error before any new work starts.
    pub fn try_adopt(
        &self,
        current: &CurrentGateV1,
        inputs: &CapturedInputs,
    ) -> Result<(Vec<GateReuseDecisionV1>, Option<GateReuseObservationV1>), TaskError> {
        let started = std::time::Instant::now();
        self.recheck()?;
        if current.context.verifier_sha256 != self.request.verifier_sha256 {
            return Err(rejected("gate_reuse_current_verifier_mismatch"));
        }
        let mut decisions = Vec::new();
        for original in &self.request.candidates {
            let (retained, validator) = match self.original(original) {
                Ok(value) => value,
                Err(_) => {
                    self.recheck()?;
                    decisions.push(
                        crate::verification_reuse::refusal_decision(
                            current,
                            inputs,
                            Refusal::OriginalValidatorRejected,
                        )
                        .map_err(reuse_error)?,
                    );
                    continue;
                }
            };
            let (decision, hit) =
                crate::verification_reuse::probe(current, inputs, Some(&retained), &validator);
            decisions.push(decision);
            if let Some(hit) = hit {
                let mut observation = match hit.adopt_isolated_diagnostic(&validator) {
                    Ok(value) => value,
                    Err(reason) => {
                        self.recheck()?;
                        decisions.push(
                            crate::verification_reuse::refusal_decision(current, inputs, reason)
                                .map_err(reuse_error)?,
                        );
                        continue;
                    }
                };
                if self.original(original).is_err() {
                    self.recheck()?;
                    decisions.push(
                        crate::verification_reuse::refusal_decision(
                            current,
                            inputs,
                            Refusal::OriginalValidatorRejected,
                        )
                        .map_err(reuse_error)?,
                    );
                    continue;
                }
                self.recheck()?;
                observation.verification_elapsed_ns =
                    started.elapsed().as_nanos().min(u64::MAX as u128) as u64;
                return Ok((decisions, Some(observation)));
            }
        }
        Ok((decisions, None))
    }

    pub fn validate_observation(
        &self,
        bytes: &[u8],
        current: &CurrentGateV1,
        inputs: &CapturedInputs,
    ) -> Result<GateReuseObservationV1, TaskError> {
        let observation: GateReuseObservationV1 = serde_json::from_slice(bytes)
            .map_err(|_| rejected("gate_reuse_observation_malformed"))?;
        let (retained, validator) = self.original(&observation.original)?;
        let validated = crate::verification_reuse::validate_observation(
            bytes, current, inputs, &retained, &validator,
        )
        .map_err(reuse_error)?;
        self.recheck()?;
        Ok(validated)
    }
}

fn bound_storage(
    checkout: &Path,
    binding: &TaskStorageContext,
) -> Result<(FileTaskStore, ReferenceOwnerV1, Value), TaskError> {
    if binding.lane_path != checkout {
        return Err(rejected("gate_reuse_parent_checkout_mismatch"));
    }
    let consumer = ConsumerLane::observe(checkout)?.binding();
    let expected = json!({"task_id":binding.task_id,"lane":{"path":binding.lane_path,
        "device":binding.lane_device,"inode":binding.lane_inode},
        "lease_generation":binding.lane_lease_generation,"lease_sha256":binding.lane_lease_sha256});
    if consumer != expected {
        return Err(rejected("gate_reuse_parent_consumer_mismatch"));
    }
    let store = FileTaskStore::open(&binding.store_root)?;
    let meta = std::fs::symlink_metadata(store.root())?;
    if (meta.dev(), meta.ino()) != (binding.store_device, binding.store_inode) {
        return Err(rejected("gate_reuse_parent_store_changed"));
    }
    let owner = ReferenceOwnerV1 {
        task_id: binding.task_id.clone(),
        generation: binding.reservation_generation,
        owner_nonce: binding.owner_nonce.clone(),
        ledger_revision: binding.ledger_revision,
    };
    check_current(&store, &owner, &consumer)?;
    Ok((store, owner, consumer))
}

fn check_current(
    store: &FileTaskStore,
    owner: &ReferenceOwnerV1,
    consumer: &Value,
) -> Result<(), TaskError> {
    let inventory = reservation::reference_inventory(store)?;
    let entry = inventory["reservations"]
        .as_array()
        .and_then(|entries| {
            entries.iter().find(|r| {
                r["task_id"] == owner.task_id
                    && r["generation"] == owner.generation
                    && r["owner_nonce"] == owner.owner_nonce
            })
        })
        .ok_or_else(|| rejected("gate_reuse_current_owner_missing"))?;
    let lane = &consumer["lane"];
    if consumer["task_id"] != owner.task_id
        || inventory["ledger_revision"].as_u64().unwrap_or(0) < owner.ledger_revision
        || !entry["hold"].is_null()
        || entry["phase"] == "closing"
        || entry["expires_unix_ms"].as_u64().unwrap_or(0) <= crate::closeout::now_unix_ms()
        || !entry["resources"].as_array().is_some_and(|resources| {
            resources.iter().any(|r| {
                r["kind"] == "task_lane"
                    && r["path"] == lane["path"]
                    && r["identity"] == json!([lane["device"], lane["inode"]])
            })
        })
    {
        return Err(rejected("gate_reuse_current_owner_invalid"));
    }
    let task = store.load(&owner.task_id)?;
    if task.cancel_requested || task.state.is_terminal() {
        return Err(rejected("gate_reuse_current_task_inactive"));
    }
    Ok(())
}

fn require_isolated_config(checkout: &Path) -> Result<(), TaskError> {
    let bytes = regular(
        &checkout.join(host_admission::CONFIG_PATH),
        MAX_REQUEST as u64,
    )?;
    let config: host_admission::CheckoutConfig = serde_json::from_slice(&bytes)
        .map_err(|_| rejected("gate_reuse_admission_config_invalid"))?;
    if config.mode != "isolated_fixture" || config.acceptance_eligible || config.release_proof {
        return Err(rejected("gate_reuse_shared_activation_not_authorized"));
    }
    Ok(())
}

fn validator(
    retained: &RetainedEvidence,
    verifier: &str,
) -> Result<StrictOriginalValidator, TaskError> {
    let (_, artifacts) = retained.original_bytes();
    let bytes = artifacts
        .get("original_cycle")
        .ok_or_else(|| rejected("gate_reuse_original_cycle_missing"))?;
    let reference: OriginalCycleReferenceV1 = serde_json::from_slice(bytes)
        .map_err(|_| rejected("gate_reuse_original_cycle_malformed"))?;
    let validator =
        StrictOriginalValidator::new(verifier.into(), reference).map_err(reuse_error)?;
    let captured = validator.captured_power_context().map_err(reuse_error)?;
    if retained
        .validated_record(&validator)
        .map_err(reuse_error)?
        .context
        != captured.context
    {
        return Err(rejected("gate_reuse_original_context_mismatch"));
    }
    Ok(validator)
}
fn digest(value: &str) -> bool {
    value.strip_prefix("sha256:").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn reuse_error(reason: Refusal) -> TaskError {
    rejected(format!("gate_reuse:{reason:?}"))
}

#[cfg(test)]
#[path = "verification_reuse_request_tests.rs"]
mod tests;

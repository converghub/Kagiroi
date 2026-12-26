//! Input-equivalent reuse of one audited, pure contract gate (#195).
//!
//! This is neither a fresh ChildExecutionVerdictV1 nor execution authority.
//! Original receipts remain byte-for-byte artifacts of the original Task.
//! A trusted controller must supply its existing strict receipt/custody
//! validator; this module additionally checks content, origin, cleanup and
//! the original HostTestGateV1's three executed tests (zero tests never pass).
//! No environment variable enables adoption. The caller explicitly chooses
//! shadow comparison or isolated, non-release diagnostic adoption.

use crate::{ArtifactRefV1, FileTaskStore, TaskError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Instant;

#[path = "verification_reuse_inputs.rs"]
mod inputs;
pub use inputs::{CapturedInputs, InputEntryV1, InputSnapshotV1, capture_power_inputs};

pub use autogenesis_core::gate_reuse::POWER_GATE_ID;
pub const POWER_COMMAND: &str =
    "cargo test --package kagiroi_contract_checks --test power_controller_retirement";
pub const POWER_CONTRACT: &str = "power_controller_retirement.v1";
pub const OBSERVATION_SCHEMA: &str = "kagiroi.autogenesis.gate_reuse_observation.v1";
pub const ORIGINAL_SCHEMA: &str = "kagiroi.autogenesis.gate_reuse_original.v1";
pub const DIAGNOSTIC_CLASS: &str = "authority-free-local-diagnostic";
pub const ISOLATED_CANDIDATE: &str = "seatbelt_rust_cargo";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    NotReusableGate,
    UnsupportedContext,
    InvalidIdentity,
    UnauditedChecker,
    UnauditedBuildGraph,
    InputUnavailable,
    InputChangedDuringRead,
    InputBudgetExceeded,
    OriginalNotRecorded,
    ArtifactUnavailable,
    ArtifactDigestMismatch,
    OriginalMalformed,
    OriginalNotSuccessful,
    OriginalBindingMismatch,
    OriginalValidatorRejected,
    InputNotEquivalent,
    ObservationMismatch,
    RequiredGateSetMismatch,
}

pub type ReuseResult<T> = Result<T, Refusal>;

/// Supplied by the trusted planner/executor, never by candidate JSON. The
/// environment digest covers the executor's complete *public* effective
/// environment; a secret or an unclassified input makes this gate ineligible.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReuseContextV1 {
    pub gate_id: String,
    pub semantic_version: u32,
    pub input_contract: String,
    pub executor_kind: String,
    pub verifier_sha256: String,
    pub policy_sha256: String,
    pub executor_sha256: String,
    pub toolchain_sha256: String,
    pub public_environment_sha256: String,
    pub effective_argv: Vec<String>,
    pub scope: String,
    pub lane: String,
    pub strictness: String,
    pub execution_class: String,
    pub candidate_execution: String,
}

impl ReuseContextV1 {
    pub fn validate(&self) -> ReuseResult<()> {
        if self.gate_id != POWER_GATE_ID
            || self.semantic_version != 1
            || self.input_contract != POWER_CONTRACT
        {
            return Err(Refusal::NotReusableGate);
        }
        if self.executor_kind != "cargo"
            || self.effective_argv
                != POWER_COMMAND
                    .split(' ')
                    .map(String::from)
                    .collect::<Vec<_>>()
            || self.scope != "local"
            || self.lane != "local_interactive"
            || self.strictness != "non_strict"
            || self.execution_class != DIAGNOSTIC_CLASS
            || self.candidate_execution != ISOLATED_CANDIDATE
        {
            return Err(Refusal::UnsupportedContext);
        }
        for digest in [
            &self.verifier_sha256,
            &self.policy_sha256,
            &self.executor_sha256,
            &self.toolchain_sha256,
            &self.public_environment_sha256,
        ] {
            require_digest(digest)?;
        }
        Ok(())
    }
}

/// A binding retained independently by the controller. Source need not equal
/// the original source: equality is proven for the audited input closure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CurrentGateV1 {
    pub cycle_id: String,
    pub source_generation: String,
    pub plan_sha256: String,
    pub plan_input_digest: String,
    pub context: ReuseContextV1,
}

impl CurrentGateV1 {
    fn validate(&self) -> ReuseResult<()> {
        require_id(&self.cycle_id)?;
        require_digest(&self.source_generation)?;
        require_digest(&self.plan_sha256)?;
        require_digest(&self.plan_input_digest)?;
        self.context.validate()
    }
}

/// These fields must be derived by the existing strict validator from the
/// original receipt and original process/custody artifacts. In particular
/// `execution_class` is not a field of ChildExecutionVerdictV1 itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalBindingV1 {
    pub producer_run_id: String,
    pub execution_nonce: String,
    pub source_generation: String,
    pub plan_input_digest: String,
    pub gate_id: String,
    pub execution_class: String,
    pub candidate_execution: String,
}

/// The adapter must call the existing ChildExecutionVerdict validator and
/// validate its HostTestGateV1 using the existing libtest report parser and
/// artifact subject-digest verifier, plus original execution/custody
/// references. Returning Ok because
/// JSON says `pass` is not a valid implementation. The callback sees bounded,
/// digest-checked, immutable bytes, not paths it could reopen differently.
pub trait OriginalReceiptValidator {
    fn verifier_sha256(&self) -> &str;
    fn validate(
        &self,
        receipt: &[u8],
        artifacts: &BTreeMap<String, Vec<u8>>,
    ) -> ReuseResult<OriginalBindingV1>;
}

/// Original evidence held by the caller during a fresh gate. The role map
/// binds stdout/stderr and any validator-required custody/terminal artifacts
/// to the Task's ordinary ArtifactRefV1 records. It is not a second store.
pub struct FreshOriginal<'a> {
    pub binding: OriginalBindingV1,
    pub receipt_ref: ArtifactRefV1,
    pub receipt: &'a [u8],
    pub artifacts: BTreeMap<String, (ArtifactRefV1, Vec<u8>)>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OriginalRecordV1 {
    pub schema: String,
    pub context: ReuseContextV1,
    pub input_snapshot: InputSnapshotV1,
    pub input_key: String,
    pub binding: OriginalBindingV1,
    pub receipt: ArtifactRefV1,
    pub artifacts: BTreeMap<String, ArtifactRefV1>,
}

/// Construct only after a fresh run; the two captures fence its input reads.
/// The caller saves the returned record and every referenced original artifact
/// in the same Task event before making it available for lookup.
pub fn record_original(
    context: &ReuseContextV1,
    before: &CapturedInputs,
    after: &CapturedInputs,
    original: &FreshOriginal<'_>,
    validator: &impl OriginalReceiptValidator,
) -> ReuseResult<OriginalRecordV1> {
    context.validate()?;
    before.recheck()?;
    after.recheck()?;
    if before.snapshot() != after.snapshot() {
        return Err(Refusal::InputChangedDuringRead);
    }
    verify_artifact(&original.receipt_ref, original.receipt)?;
    let mut bytes = BTreeMap::new();
    let mut refs = BTreeMap::new();
    for (role, (reference, value)) in &original.artifacts {
        require_id(role)?;
        verify_artifact(reference, value)?;
        bytes.insert(role.clone(), value.clone());
        refs.insert(role.clone(), reference.clone());
    }
    verify_original(
        context,
        &original.binding,
        original.receipt,
        &bytes,
        validator,
    )?;
    Ok(OriginalRecordV1 {
        schema: ORIGINAL_SCHEMA.into(),
        context: context.clone(),
        input_snapshot: before.snapshot().clone(),
        input_key: input_key(context, before.snapshot())?,
        binding: original.binding.clone(),
        receipt: original.receipt_ref.clone(),
        artifacts: refs,
    })
}

/// Reference into an existing, strictly replayed Task log. No candidate-owned
/// directory or self-reported list of input/artifact paths is accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedOriginalV1 {
    pub store_identity_sha256: String,
    pub task_id: String,
    pub record: ArtifactRefV1,
}

impl RetainedOriginalV1 {
    pub fn new(store: &FileTaskStore, task_id: String, record: ArtifactRefV1) -> ReuseResult<Self> {
        require_id(&task_id)?;
        Ok(Self {
            store_identity_sha256: store_identity(store)?,
            task_id,
            record,
        })
    }
}

fn store_identity(store: &FileTaskStore) -> ReuseResult<String> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(store.root())
        .map_err(|_| Refusal::ArtifactUnavailable)?;
    store
        .validate_root_descriptor(&file)
        .map_err(|_| Refusal::ArtifactUnavailable)?;
    let meta = file.metadata().map_err(|_| Refusal::ArtifactUnavailable)?;
    Ok(sha256(
        &serde_json::to_vec(&(store.root(), meta.dev(), meta.ino()))
            .map_err(|_| Refusal::InvalidIdentity)?,
    ))
}

/// Lifetime pin: a strict Task snapshot records the references, and the reader
/// holds all verified artifact bytes until the adoption observation is saved.
/// Task closeout removes only SCRATCH_AREAS, never these recorded artifacts.
/// Future evidence GC must use this same retention contract; it must not
/// infer deletability from an absent reuse index.
pub struct RetainedEvidence {
    pub reference: RetainedOriginalV1,
    store: FileTaskStore,
    record: OriginalRecordV1,
    receipt: Vec<u8>,
    artifacts: BTreeMap<String, Vec<u8>>,
}

impl RetainedEvidence {
    pub(crate) fn validated_record(
        &self,
        validator: &impl OriginalReceiptValidator,
    ) -> ReuseResult<&OriginalRecordV1> {
        self.recheck()?;
        verify_original(
            &self.record.context,
            &self.record.binding,
            &self.receipt,
            &self.artifacts,
            validator,
        )?;
        if self.record.schema != ORIGINAL_SCHEMA
            || input_key(&self.record.context, &self.record.input_snapshot)?
                != self.record.input_key
        {
            return Err(Refusal::OriginalBindingMismatch);
        }
        self.recheck()?;
        Ok(&self.record)
    }

    pub fn load(store: &FileTaskStore, reference: &RetainedOriginalV1) -> ReuseResult<Self> {
        require_id(&reference.task_id)?;
        if store_identity(store)? != reference.store_identity_sha256 {
            return Err(Refusal::OriginalNotRecorded);
        }
        let snapshot = store
            .load(&reference.task_id)
            .map_err(|_| Refusal::OriginalNotRecorded)?;
        let recorded =
            crate::runner::artifact_refs(&snapshot).map_err(|_| Refusal::OriginalNotRecorded)?;
        let read = |expected: &ArtifactRefV1| {
            if !recorded.contains(expected) {
                return Err(Refusal::OriginalNotRecorded);
            }
            let bytes = crate::runner::read_artifact_for_snapshot(store, &snapshot, &expected.name)
                .map_err(|_| Refusal::ArtifactUnavailable)?;
            verify_artifact(expected, &bytes)?;
            Ok(bytes)
        };
        let record_bytes = read(&reference.record)?;
        let record: OriginalRecordV1 =
            serde_json::from_slice(&record_bytes).map_err(|_| Refusal::OriginalMalformed)?;
        if record.schema != ORIGINAL_SCHEMA || record.artifacts.len() > 16 {
            return Err(Refusal::OriginalMalformed);
        }
        let receipt = read(&record.receipt)?;
        let mut artifacts = BTreeMap::new();
        for (role, expected) in &record.artifacts {
            require_id(role)?;
            artifacts.insert(role.clone(), read(expected)?);
        }
        Ok(Self {
            reference: reference.clone(),
            store: store.clone(),
            record,
            receipt,
            artifacts,
        })
    }

    /// Original byte copies to retain in the consuming Task before lane/store
    /// cleanup. Returning them does not change their original source/nonce.
    pub fn original_bytes(&self) -> (&[u8], &BTreeMap<String, Vec<u8>>) {
        (&self.receipt, &self.artifacts)
    }

    fn recheck(&self) -> ReuseResult<()> {
        let after = Self::load(&self.store, &self.reference)?;
        if after.record != self.record
            || after.receipt != self.receipt
            || after.artifacts != self.artifacts
        {
            return Err(Refusal::ArtifactDigestMismatch);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Hit,
    Miss,
    Refused,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReuseDecisionV1 {
    pub schema: String,
    pub current: CurrentGateV1,
    pub input_contract_sha256: String,
    pub input_key: String,
    pub decision: DecisionKind,
    pub reason: Option<Refusal>,
    pub verification_elapsed_ns: u64,
}

/// A request/evidence loader refusal is still a recorded current decision,
/// never a fabricated successful observation or a claim of saved execution.
pub(crate) fn refusal_decision(
    current: &CurrentGateV1,
    inputs: &CapturedInputs,
    reason: Refusal,
) -> ReuseResult<GateReuseDecisionV1> {
    current.validate()?;
    inputs.recheck()?;
    Ok(GateReuseDecisionV1 {
        schema: "kagiroi.autogenesis.gate_reuse_decision.v1".into(),
        current: current.clone(),
        input_contract_sha256: inputs.snapshot().contract_sha256.clone(),
        input_key: input_key(&current.context, inputs.snapshot())?,
        decision: DecisionKind::Refused,
        reason: Some(reason),
        verification_elapsed_ns: 0,
    })
}

/// A non-serializable capability to emit one reuse observation after a second
/// input check. Raw JSON saying `decision=hit` cannot construct this value.
pub struct ReuseHit<'a> {
    decision: GateReuseDecisionV1,
    inputs: &'a CapturedInputs,
    original: &'a RetainedEvidence,
}

/// Misses/refusals request ordinary fresh execution; they are never passes.
pub fn probe<'a>(
    current: &CurrentGateV1,
    inputs: &'a CapturedInputs,
    original: Option<&'a RetainedEvidence>,
    validator: &impl OriginalReceiptValidator,
) -> (GateReuseDecisionV1, Option<ReuseHit<'a>>) {
    let started = Instant::now();
    let key = input_key(&current.context, inputs.snapshot()).unwrap_or_default();
    let checked = (|| {
        current.validate()?;
        inputs.recheck()?;
        let original = original.ok_or(Refusal::OriginalNotRecorded)?;
        original.recheck()?;
        if original.record.schema != ORIGINAL_SCHEMA {
            return Err(Refusal::OriginalMalformed);
        }
        verify_original(
            &original.record.context,
            &original.record.binding,
            &original.receipt,
            &original.artifacts,
            validator,
        )?;
        let original_key = input_key(&original.record.context, &original.record.input_snapshot)?;
        if original_key != original.record.input_key {
            return Err(Refusal::OriginalBindingMismatch);
        }
        if key != original_key {
            return Err(Refusal::InputNotEquivalent);
        }
        Ok(())
    })();
    let decision = GateReuseDecisionV1 {
        schema: "kagiroi.autogenesis.gate_reuse_decision.v1".into(),
        current: current.clone(),
        input_contract_sha256: inputs.snapshot().contract_sha256.clone(),
        input_key: key,
        decision: match &checked {
            Ok(()) => DecisionKind::Hit,
            Err(Refusal::OriginalNotRecorded | Refusal::InputNotEquivalent) => DecisionKind::Miss,
            Err(_) => DecisionKind::Refused,
        },
        reason: checked.err(),
        verification_elapsed_ns: started.elapsed().as_nanos().min(u64::MAX as u128) as u64,
    };
    let hit = if decision.decision == DecisionKind::Hit {
        Some(ReuseHit {
            decision: decision.clone(),
            inputs,
            original: original.unwrap(),
        })
    } else {
        None
    };
    (decision, hit)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GateReuseObservationV1 {
    pub schema: String,
    pub current: CurrentGateV1,
    pub input_contract_sha256: String,
    pub input_key: String,
    pub original: RetainedOriginalV1,
    pub original_receipt: ArtifactRefV1,
    pub original_binding: OriginalBindingV1,
    pub input_equivalent: bool,
    pub execution_kind: String,
    pub original_process_executed_this_cycle: bool,
    pub verification_elapsed_ns: u64,
    pub role: String,
    pub adoption_scope: String,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub direct_merge: bool,
}

/// A reuse observation whose gate ids are all the power gate: the gate the
/// plan dispatched, the current context the observation names, and the
/// original binding it names (#312 review P2-3/P2-4). [`Self::verify`] is
/// the only way to make one, and every place that stores or writes an
/// observation (the isolated lane's `runs[]`, the `.reuse.json`, the
/// measurement) takes this type, so an observation cannot be persisted
/// before its ids are checked. The reuse session already builds the current
/// context with the power gate id and checks the original binding against it
/// (`verification_reuse_context::capture_power_execution`,
/// `ReuseContextV1::validate`, `probe`); this check does not rely on that.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct VerifiedPowerReuse(GateReuseObservationV1);

impl VerifiedPowerReuse {
    /// Checks the three gate ids. The refusal names the id that differs,
    /// never its value: the error text can reach a gate receipt.
    pub fn verify(
        planned_gate_id: &str,
        observation: GateReuseObservationV1,
    ) -> Result<Self, TaskError> {
        for (what, id) in [
            ("planned_gate", planned_gate_id),
            (
                "current_context",
                observation.current.context.gate_id.as_str(),
            ),
            (
                "original_binding",
                observation.original_binding.gate_id.as_str(),
            ),
        ] {
            if id != POWER_GATE_ID {
                return Err(crate::domain::rejected(format!(
                    "{}:gate_reuse_{what}_gate_id_is_not_the_power_gate",
                    autogenesis_core::gate_schedule::GATE_RESULT_ID_MISMATCH
                )));
            }
        }
        Ok(Self(observation))
    }

    pub fn observation(&self) -> &GateReuseObservationV1 {
        &self.0
    }
}

impl ReuseHit<'_> {
    /// Only the isolated diagnostic caller may use this to skip the fresh
    /// gate.
    pub fn adopt_isolated_diagnostic(
        mut self,
        validator: &impl OriginalReceiptValidator,
    ) -> ReuseResult<GateReuseObservationV1> {
        self.revalidate_original(validator)?;
        Ok(GateReuseObservationV1 {
            schema: OBSERVATION_SCHEMA.into(),
            current: self.decision.current,
            input_contract_sha256: self.decision.input_contract_sha256,
            input_key: self.decision.input_key,
            original: self.original.reference.clone(),
            original_receipt: self.original.record.receipt.clone(),
            original_binding: self.original.record.binding.clone(),
            input_equivalent: true,
            execution_kind: "reused_result".into(),
            original_process_executed_this_cycle: false,
            verification_elapsed_ns: self.decision.verification_elapsed_ns,
            role: "diagnostic_fallback".into(),
            adoption_scope: "isolated_diagnostic".into(),
            acceptance_eligible: false,
            release_proof: false,
            direct_merge: false,
        })
    }

    fn revalidate_original(
        &mut self,
        validator: &impl OriginalReceiptValidator,
    ) -> ReuseResult<()> {
        let started = Instant::now();
        self.inputs.recheck()?;
        self.original.recheck()?;
        // The strict adapter also checks external original-owner/snapshot
        // custody. Keeping Task copies unchanged does not prove that this
        // original chain survived between probe and the actual adoption.
        verify_original(
            &self.original.record.context,
            &self.original.record.binding,
            &self.original.receipt,
            &self.original.artifacts,
            validator,
        )?;
        self.inputs.recheck()?;
        self.original.recheck()?;
        self.decision.verification_elapsed_ns = self
            .decision
            .verification_elapsed_ns
            .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
        Ok(())
    }
}

/// Canonical readers repeat input and original-evidence verification against
/// their independently retained current binding. Observation flags alone do
/// not grant acceptance or claim an isolated process ran in this cycle.
pub fn validate_observation(
    bytes: &[u8],
    current: &CurrentGateV1,
    inputs: &CapturedInputs,
    original: &RetainedEvidence,
    validator: &impl OriginalReceiptValidator,
) -> ReuseResult<GateReuseObservationV1> {
    let observed: GateReuseObservationV1 =
        serde_json::from_slice(bytes).map_err(|_| Refusal::ObservationMismatch)?;
    let (decision, hit) = probe(current, inputs, Some(original), validator);
    let mut expected = hit
        .ok_or_else(|| decision.reason.unwrap())?
        .adopt_isolated_diagnostic(validator)?;
    // Timing belongs to this observation, not to the old process. It is
    // diagnostic data; the reader neither sums it with nor trusts it as the
    // old runtime. Identity validation does not manufacture a new timing.
    expected.verification_elapsed_ns = observed.verification_elapsed_ns;
    if observed != expected {
        return Err(Refusal::ObservationMismatch);
    }
    Ok(observed)
}

fn verify_original(
    context: &ReuseContextV1,
    expected: &OriginalBindingV1,
    receipt: &[u8],
    artifacts: &BTreeMap<String, Vec<u8>>,
    validator: &impl OriginalReceiptValidator,
) -> ReuseResult<()> {
    context.validate()?;
    if validator.verifier_sha256() != context.verifier_sha256 {
        return Err(Refusal::OriginalValidatorRejected);
    }
    let checked = validator.validate(receipt, artifacts)?;
    if &checked != expected
        || expected.gate_id != context.gate_id
        || expected.execution_class != context.execution_class
        || expected.candidate_execution != context.candidate_execution
    {
        return Err(Refusal::OriginalBindingMismatch);
    }
    require_id(&expected.producer_run_id)?;
    for digest in [
        &expected.execution_nonce,
        &expected.source_generation,
        &expected.plan_input_digest,
    ] {
        require_digest(digest)?;
    }
    let value: Value = serde_json::from_slice(receipt).map_err(|_| Refusal::OriginalMalformed)?;
    for (key, binding) in [
        ("producer_run_id", &expected.producer_run_id),
        ("execution_nonce", &expected.execution_nonce),
        ("source_generation", &expected.source_generation),
        ("plan_input_digest", &expected.plan_input_digest),
        ("gate_id", &expected.gate_id),
        ("candidate_execution", &expected.candidate_execution),
    ] {
        if value[key].as_str() != Some(binding.as_str()) {
            return Err(Refusal::OriginalBindingMismatch);
        }
    }
    if value["schema"] != "kagiroi.autogenesis.child_execution_verdict.v1"
        || value["command_digest"] != sha256(POWER_COMMAND.as_bytes())
        || value["completion_contract"] != "typed_artifact"
        || value["evidence_class"] != "typed_artifact"
        || value["expected_verdict_scope"] != "development_verification"
        || value["lane"] != context.lane
        || value["strictness"] != context.strictness
        || value["process_exit_code"] != 0
        || value["process_exit_success"] != true
        || value["deadline_exceeded"] != false
        || value["timeout_cleanup_complete"] != true
        || value["process_group_survived_leader_exit"] != false
        || value["process_group_quiescent"] != true
        || value["verdict"] != "pass"
        || value["status"] != "done"
        || value["blocked"] != false
        || value["acceptance_eligible"] != true
        || value["release_proof"] != false
        || value["blocking_reason"] != "not_applicable"
        || value["child_artifact"]["schema"] != "kagiroi.autogenesis.host_test_gate.v1"
        || !value["child_evidence_verdict"].is_object()
    {
        return Err(Refusal::OriginalNotSuccessful);
    }
    for role in ["stdout", "stderr"] {
        let bytes = artifacts.get(role).ok_or(Refusal::ArtifactUnavailable)?;
        // Existing ChildExecutionVerdictV1 uses lossy UTF-8 stream digests.
        // Retained ArtifactRefV1 separately binds the exact raw bytes.
        if value[format!("{role}_digest")] != sha256(String::from_utf8_lossy(bytes).as_bytes()) {
            return Err(Refusal::ArtifactDigestMismatch);
        }
    }
    let child_bytes = artifacts
        .get("host_test")
        .ok_or(Refusal::ArtifactUnavailable)?;
    let child: Value =
        serde_json::from_slice(child_bytes).map_err(|_| Refusal::OriginalMalformed)?;
    if value["child_artifact"]["sha256"] != sha256(child_bytes)
        || child["schema"] != "kagiroi.autogenesis.host_test_gate.v1"
        || child["run_id"] != expected.producer_run_id
        || child["gate_id"] != expected.gate_id
        || child["command_digest"] != value["command_digest"]
        || child["source_generation"] != expected.source_generation
        || child["evidence_verdict"] != value["child_evidence_verdict"]
        || child["evidence_verdict"]["evidence_class"] != "structured_verification"
        || child["process_exit_code"] != 0
        || child["process_exit_success"] != true
        || child["deadline_exceeded"] != false
        || child["cleanup_complete"] != true
        || child["process_group_survived_leader_exit"] != false
        || child["process_group_quiescent"] != true
        || child["stdout_digest"] != value["stdout_digest"]
        || child["stderr_digest"] != value["stderr_digest"]
        || child["acceptance_eligible"] != true
        || child["release_proof"] != false
        || child["role"] != "structured_verification_receipt"
        || child["blocking_reason"] != "not_applicable"
        || child["test_report"]["parse_complete"] != true
        || child["test_report"]["summary_statuses_ok"] != true
        || child["test_report"]["acceptance_eligible"] != true
        || child["test_report"]["discovered_test_count"] != 3
        || child["test_report"]["executed_test_count"] != 3
        || child["test_report"]["passed"] != 3
        || child["test_report"]["failed"] != 0
        || child["test_report"]["ignored"] != 0
        || child["test_report"]["measured"] != 0
        || child["test_report"]["filtered_out"] != 0
    {
        return Err(Refusal::OriginalNotSuccessful);
    }
    Ok(())
}

fn input_key(context: &ReuseContextV1, snapshot: &InputSnapshotV1) -> ReuseResult<String> {
    context.validate()?;
    snapshot.validate()?;
    let bytes = serde_json::to_vec(&(context, snapshot)).map_err(|_| Refusal::InvalidIdentity)?;
    Ok(sha256(&bytes))
}

fn verify_artifact(reference: &ArtifactRefV1, bytes: &[u8]) -> ReuseResult<()> {
    require_id(&reference.name)?;
    // Task ArtifactRefV1 uses bare hex; Autogenesis identities use sha256:.
    // Preserve both owning schemas rather than relabeling old references.
    require_digest(&format!("sha256:{}", reference.sha256))?;
    if reference.bytes > 8 << 20
        || reference.bytes != bytes.len() as u64
        || reference.sha256 != crate::sha256(bytes)
    {
        return Err(Refusal::ArtifactDigestMismatch);
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{}", crate::sha256(bytes))
}

fn require_digest(value: &str) -> ReuseResult<()> {
    if value.len() == 71
        && value.starts_with("sha256:")
        && value[7..]
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        Ok(())
    } else {
        Err(Refusal::InvalidIdentity)
    }
}

fn require_id(value: &str) -> ReuseResult<()> {
    if !value.is_empty()
        && value.len() <= 240
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.'))
    {
        Ok(())
    } else {
        Err(Refusal::InvalidIdentity)
    }
}

impl From<TaskError> for Refusal {
    fn from(_: TaskError) -> Self {
        Self::ArtifactUnavailable
    }
}

#[cfg(test)]
#[path = "verification_reuse_tests.rs"]
mod tests;

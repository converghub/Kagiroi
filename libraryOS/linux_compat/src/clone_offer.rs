//! Private ThreadClone offer parser and endpoint-decision encoder for the A4.2
//! contract (`docs/plans/linux-process-lifecycle-transport-v1.md` section 7.2).
//!
//! The Kernel builds a ThreadClone offer itself at the parent's capture: there
//! is no userspace submit and no creation binding, the Kernel-internal creator
//! is the parked parent, and the policy envelope carries the raw syscall
//! arguments opaquely. This module validates one copied endpoint event
//! completely before any registry step and encodes the single endpoint
//! decision LinuxCompat answers with: Permit carrying the policy-free
//! `ExecutionCloneMechanismPlanV1` envelope, or Reject carrying the negative
//! Linux errno in `reserved1`.
//!
//! Parsing is pure and mutation-zero. Copied bytes are never authority: the
//! Kernel slot and the LinuxCompat registry owners decide duplicate, replay and
//! reorder verdicts. The single production caller is the LinuxCompat lifecycle
//! endpoint's ThreadClone serve path; the InitialProcess parser still rejects
//! every ThreadClone event mutation-zero, and the Kernel publishes no
//! ThreadClone offer before the A4.2-5 cutover.
//!
//! The Kernel answers a ThreadClone Permit synchronously (628): it builds the
//! closed child first and, on success, installs the permit, commits admission
//! and writes the exact admitted receipt to the decision output. A refused
//! Permit leaves the offer delivered for one Reject. Every ThreadClone
//! invalidation therefore precedes any permit, and the endpoint answers it
//! with the exact InvalidationAck the Kernel prebuilt.
#![allow(dead_code)]

use abi::execution_creation::ExecutionCreationBindingV1;
use abi::execution_lifecycle::{
    EXECUTION_LIFECYCLE_ABI_VERSION_V1, EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1, EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
    EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1, EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1,
    EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1, EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1,
    EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
    EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1, EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
    EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1, EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
    EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1, ExecutionLifecycleAdmittedReceiptV1,
    ExecutionLifecycleDecisionKindV1, ExecutionLifecycleDigestContextV1,
    ExecutionLifecycleDigestLaneV1, ExecutionLifecycleDigestRecordKindV1,
    ExecutionLifecycleEndpointDecisionV1, ExecutionLifecycleEndpointDescriptorV1,
    ExecutionLifecycleEndpointEventV1, ExecutionLifecycleEventKindV1,
    ExecutionLifecycleInvalidationV1, ExecutionLifecycleLastTransitionV1,
    ExecutionLifecycleMechanismPlanEnvelopeV1, ExecutionLifecycleMechanismReceiptV1,
    ExecutionLifecycleObservedClosedPhaseV1, ExecutionLifecycleOfferSubmitV1,
    ExecutionLifecycleOperationV1, ExecutionLifecyclePolicyEnvelopeV1, ExecutionLifecycleReasonV1,
    ExecutionLifecycleTargetDispositionV1,
};
use abi::execution_lifecycle_clone::{
    EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
    EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1, ExecutionCloneMechanismPlanPayloadV1,
    ExecutionLifecycleThreadCloneDecisionV1, ExecutionLifecycleThreadClonePolicyPayloadV1,
    validate_execution_clone_mechanism_plan_payload_v1,
    validate_execution_lifecycle_thread_clone_endpoint_decision_v1,
    validate_thread_clone_policy_payload_v1,
};
use abi::execution_lifecycle_digest::{
    decode_execution_lifecycle_invalidation_v1, encode_execution_lifecycle_invalidation_v1,
    encode_execution_lifecycle_mechanism_receipt_v1, encode_execution_lifecycle_offer_submit_v1,
    execution_lifecycle_endpoint_decision_digest_v1,
    execution_lifecycle_mechanism_plan_envelope_digest_v1,
    execution_lifecycle_policy_envelope_digest_v1,
    validate_execution_lifecycle_endpoint_descriptor_v1,
};
use abi::proc::{exact_pid_identity_is_valid_v1, is_dynamic_pid_v1};
use abi::proof::{Correlation128, Digest256};

use crate::clone_plan::{LinuxCloneErrnoV1, LinuxClonePlanCorrelationV1};

const OFFER_BYTES_V1: usize = EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1 as usize;
const RECEIPT_BYTES_V1: usize = EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1 as usize;
const OFFER_EVENT_PAYLOAD_LEN_V1: u32 = (OFFER_BYTES_V1 + RECEIPT_BYTES_V1) as u32;
const CREATION_BINDING_OFFSET_V1: usize = 88;
const POLICY_ENVELOPE_OFFSET_V1: usize = 192;
const POLICY_PAYLOAD_BYTES_V1: usize =
    EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1 as usize;
const PLAN_PAYLOAD_BYTES_V1: usize = EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1 as usize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxCompatThreadCloneOfferErrorV1 {
    InvalidEvent,
    WrongEndpointBinding,
    InvalidOffer,
    InvalidPolicyEnvelope,
    InvalidPolicyPayload,
    InvalidMechanismReceipt,
    InvalidMechanismPlan,
}

type OfferError = LinuxCompatThreadCloneOfferErrorV1;

/// Fully validated copy of one delivered ThreadClone offer. Copied data only;
/// it cannot mint registry or Kernel authority.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxCompatParsedThreadCloneOfferV1 {
    event: ExecutionLifecycleEndpointEventV1,
    offer: ExecutionLifecycleOfferSubmitV1,
    receipt: ExecutionLifecycleMechanismReceiptV1,
    policy: ExecutionLifecycleThreadClonePolicyPayloadV1,
}

impl LinuxCompatParsedThreadCloneOfferV1 {
    pub(crate) const fn policy_payload(&self) -> &ExecutionLifecycleThreadClonePolicyPayloadV1 {
        &self.policy
    }

    pub(crate) const fn child_pid(&self) -> u32 {
        self.policy.child_pid
    }

    pub(crate) const fn parent_pid(&self) -> u32 {
        self.policy.parent_pid
    }

    /// Exact copied mechanism receipt, compared by the endpoint adapter with
    /// its opaque Kernel delivery custody before any registry step.
    pub(crate) const fn mechanism_receipt(&self) -> &ExecutionLifecycleMechanismReceiptV1 {
        &self.receipt
    }

    /// A ThreadClone receipt has no creation transaction (its
    /// `transaction_generation` is zero), so the registry binds the child
    /// registration to the exact nonzero Kernel slot generation instead.
    pub(crate) const fn mechanism_generation(&self) -> u64 {
        self.receipt.slot_generation
    }

    /// Correlation half of the mechanism plan for one exact registry identity.
    pub(crate) const fn plan_correlation(
        &self,
        registry_generation: u64,
        topology_sequence: u64,
    ) -> LinuxClonePlanCorrelationV1 {
        LinuxClonePlanCorrelationV1 {
            registry_generation,
            topology_sequence,
            endpoint_binding_generation: self.event.binding_generation,
            mechanism_receipt_digest: self.receipt.receipt_digest,
            policy_envelope_digest: self.offer.policy_envelope.envelope_digest,
            offer_digest: self.receipt.offer_digest,
        }
    }
}

/// Why LinuxCompat refuses a parsed ThreadClone offer. A Reject never retains
/// registry custody, so its registry identity is always zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxCompatThreadCloneRejectReasonV1 {
    /// Linux clone policy rejected the flags or arguments.
    PolicyRejected,
    /// The LinuxCompat registry refused the parent or child identity, so no
    /// registration custody is retained.
    RegistryConflict,
    /// The Kernel refused the exact Permit before installing it (628 returned
    /// the carried errno) and left the offer delivered for this Reject.
    MechanismRejected,
}

impl LinuxCompatThreadCloneRejectReasonV1 {
    const fn wire(self) -> ExecutionLifecycleReasonV1 {
        match self {
            Self::PolicyRejected => ExecutionLifecycleReasonV1::PolicyRejected,
            Self::RegistryConflict => ExecutionLifecycleReasonV1::RegistryConflict,
            Self::MechanismRejected => ExecutionLifecycleReasonV1::MechanismRejected,
        }
    }
}

/// Kernel outcome named by one pre-permit ThreadClone invalidation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxCompatThreadCloneInvalidationOutcomeV1 {
    /// `ClosedPresent` or `TargetAbsent`: the reserved child never runs.
    Closed,
    /// `OutcomeUnknown`: the Kernel quarantined the reserved target.
    OutcomeUnknown,
}

/// Fully validated copy of one delivered ThreadClone invalidation. Copied
/// data only; it cannot retire or quarantine registry state by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxCompatParsedThreadCloneInvalidationV1 {
    event: ExecutionLifecycleEndpointEventV1,
    invalidation: ExecutionLifecycleInvalidationV1,
    outcome: LinuxCompatThreadCloneInvalidationOutcomeV1,
}

impl LinuxCompatParsedThreadCloneInvalidationV1 {
    pub(crate) const fn invalidation(&self) -> &ExecutionLifecycleInvalidationV1 {
        &self.invalidation
    }

    pub(crate) const fn child_pid(&self) -> u32 {
        self.invalidation.target_pid
    }

    pub(crate) const fn outcome(&self) -> LinuxCompatThreadCloneInvalidationOutcomeV1 {
        self.outcome
    }
}

/// Exact child execution identity copied from one admitted receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LinuxCompatThreadCloneAdmittedIdentityV1 {
    pub(crate) child_root: u64,
    pub(crate) child_address_space_incarnation: u64,
}

/// Validates every byte of one copied ThreadClone endpoint event against the
/// exact bound endpoint descriptor. Mutation-zero on every path.
pub(crate) fn parse_thread_clone_offer_event_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
    event: &ExecutionLifecycleEndpointEventV1,
) -> Result<LinuxCompatParsedThreadCloneOfferV1, LinuxCompatThreadCloneOfferErrorV1> {
    if event.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || event.size != EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1
        || event.event_kind != ExecutionLifecycleEventKindV1::Offer as u16
        || event.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || event.acceptance_eligible != 0
        || event.release_proof != 0
        || event.reserved0 != [0; 6]
        || usize::try_from(event.slot_index)
            .ok()
            .is_none_or(|slot| slot >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1)
        || !is_dynamic_pid_v1(event.target_pid)
        || !exact_pid_identity_is_valid_v1(event.endpoint_pid)
        || !is_dynamic_pid_v1(event.creator_pid)
        || event.target_pid == event.creator_pid
        || event.target_pid == event.endpoint_pid
        || event.creator_pid == event.endpoint_pid
        || event.slot_generation == 0
        || event.binding_generation == 0
        || event.endpoint_delivery_generation == 0
        || event.event_sequence == 0
        || event.payload_len != OFFER_EVENT_PAYLOAD_LEN_V1
        || event.reserved1 != 0
        || event.event_digest.is_zero()
        || event.reserved2 != [0; 24]
    {
        return Err(OfferError::InvalidEvent);
    }
    validate_execution_lifecycle_endpoint_descriptor_v1(descriptor)
        .map_err(|_| OfferError::WrongEndpointBinding)?;
    if event.endpoint_pid != descriptor.endpoint_pid
        || event.binding_generation != descriptor.binding_generation
    {
        return Err(OfferError::WrongEndpointBinding);
    }

    let offer = decode_thread_clone_offer_v1(&event.body[..OFFER_BYTES_V1])?;
    let receipt = decode_mechanism_receipt_v1(&event.body[OFFER_BYTES_V1..])?;
    if offer.endpoint_pid != descriptor.endpoint_pid
        || offer.binding_generation != descriptor.binding_generation
        || offer.endpoint_role_digest != descriptor.endpoint_role_digest
        || receipt.endpoint_binding_digest != descriptor.binding_digest
    {
        return Err(OfferError::WrongEndpointBinding);
    }
    if offer.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || offer.size != EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1
        || offer.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || offer.policy_schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1
        || offer.acceptance_eligible != 0
        || offer.release_proof != 0
        || offer.reserved0 != [0; 6]
        || offer.operation_sequence == 0
        || offer.correlation_nonce.is_zero()
        || offer.reserved1 != 0
    {
        return Err(OfferError::InvalidOffer);
    }
    let policy = parse_thread_clone_policy_envelope_v1(&offer.policy_envelope)?;
    // The Kernel-internal creator is the parked parent; the target is the
    // reserved closed child.
    if policy.child_pid != event.target_pid || policy.parent_pid != event.creator_pid {
        return Err(OfferError::InvalidOffer);
    }
    // At capture the child is not built yet, so the receipt names the exact
    // captured parent origin, and there is no creation transaction.
    if receipt.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || receipt.size != EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1
        || receipt.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || receipt.observed_closed_phase
            != ExecutionLifecycleObservedClosedPhaseV1::ThreadParentCapturedClosed as u16
        || receipt.acceptance_eligible != 0
        || receipt.release_proof != 0
        || receipt.reserved0 != [0; 6]
        || receipt.slot_index != event.slot_index
        || receipt.target_pid != event.target_pid
        || receipt.endpoint_pid != event.endpoint_pid
        || receipt.creator_pid != event.creator_pid
        || receipt.slot_generation != event.slot_generation
        || receipt.binding_generation != event.binding_generation
        || receipt.endpoint_delivery_generation != event.endpoint_delivery_generation
        || receipt.transaction_generation != 0
        || receipt.target_root != policy.parent_root
        || receipt.target_address_revision != policy.parent_address_revision
        || receipt.target_address_space_incarnation != policy.parent_address_space_incarnation
        || receipt.offer_digest.is_zero()
        || receipt.receipt_digest.is_zero()
        || receipt.reserved1 != [0; 8]
    {
        return Err(OfferError::InvalidMechanismReceipt);
    }
    let parsed = LinuxCompatParsedThreadCloneOfferV1 {
        event: *event,
        offer,
        receipt,
        policy,
    };
    if execution_lifecycle_policy_envelope_digest_v1(
        &offer.policy_envelope,
        &policy_envelope_context_v1(&parsed),
    ) != offer.policy_envelope.envelope_digest
    {
        return Err(OfferError::InvalidPolicyEnvelope);
    }
    // The decoded records must re-encode to the exact delivered bytes.
    if event.body[..OFFER_BYTES_V1] != encode_execution_lifecycle_offer_submit_v1(&offer)
        || event.body[OFFER_BYTES_V1..] != encode_execution_lifecycle_mechanism_receipt_v1(&receipt)
    {
        return Err(OfferError::InvalidEvent);
    }
    Ok(parsed)
}

/// Encodes the Permit decision carrying one exact clone mechanism plan.
pub(crate) fn build_thread_clone_permit_decision_v1(
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
    plan: &ExecutionCloneMechanismPlanPayloadV1,
) -> Result<ExecutionLifecycleEndpointDecisionV1, LinuxCompatThreadCloneOfferErrorV1> {
    validate_execution_clone_mechanism_plan_payload_v1(plan)
        .map_err(|_| OfferError::InvalidMechanismPlan)?;
    let event = parsed.event;
    let receipt = parsed.receipt;
    if plan.child_pid != event.target_pid
        || plan.parent_pid != event.creator_pid
        || plan.endpoint_binding_generation != event.binding_generation
        || plan.mechanism_receipt_digest != receipt.receipt_digest
        || plan.policy_envelope_digest != parsed.offer.policy_envelope.envelope_digest
        || plan.offer_digest != receipt.offer_digest
    {
        return Err(OfferError::InvalidMechanismPlan);
    }
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    payload[..PLAN_PAYLOAD_BYTES_V1].copy_from_slice(&plan.to_le_bytes());
    let mut mechanism_plan = ExecutionLifecycleMechanismPlanEnvelopeV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
        schema: EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        payload_len: EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload,
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    };
    mechanism_plan.envelope_digest = execution_lifecycle_mechanism_plan_envelope_digest_v1(
        &mechanism_plan,
        &endpoint_input_context_v1(
            parsed,
            ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
            receipt.offer_digest,
            receipt.receipt_digest,
        ),
    );
    let mut decision = decision_header_v1(
        parsed,
        ExecutionLifecycleDecisionKindV1::Permit,
        ExecutionLifecycleReasonV1::None,
        0,
    );
    decision.registry_generation = plan.registry_generation;
    decision.topology_sequence = plan.topology_sequence;
    decision.mechanism_plan_or_invalidation_digest = mechanism_plan.envelope_digest;
    decision.mechanism_plan = mechanism_plan;
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(
        &decision,
        &endpoint_input_context_v1(
            parsed,
            ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
            event.event_digest,
            mechanism_plan.envelope_digest,
        ),
    );
    if mechanism_plan.envelope_digest.is_zero() || decision.decision_digest.is_zero() {
        return Err(OfferError::InvalidMechanismPlan);
    }
    Ok(decision)
}

/// Encodes the Reject decision. `reserved1` carries `-errno`; the plan body,
/// plan digest, and registry identity stay zero.
pub(crate) fn build_thread_clone_reject_decision_v1(
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
    reason: LinuxCompatThreadCloneRejectReasonV1,
    errno: LinuxCloneErrnoV1,
) -> ExecutionLifecycleEndpointDecisionV1 {
    let mut decision = decision_header_v1(
        parsed,
        ExecutionLifecycleDecisionKindV1::Reject,
        reason.wire(),
        errno.decision_word(),
    );
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(
        &decision,
        &endpoint_input_context_v1(
            parsed,
            ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
            parsed.event.event_digest,
            Digest256::zero(),
        ),
    );
    decision
}

/// Validates the admitted receipt the Kernel wrote to the output of one
/// accepted ThreadClone Permit against that exact decision, and returns the
/// child's actual execution identity. The receipt digest is Kernel-authored
/// over creator identity this endpoint cannot see, so only its presence and
/// every copied identity field are checked; the registry owner decides.
pub(crate) fn validate_thread_clone_admitted_receipt_v1(
    decision: &ExecutionLifecycleEndpointDecisionV1,
    receipt: &ExecutionLifecycleAdmittedReceiptV1,
) -> Result<LinuxCompatThreadCloneAdmittedIdentityV1, LinuxCompatThreadCloneOfferErrorV1> {
    let permit = receipt.permit;
    if decision.decision_kind != ExecutionLifecycleDecisionKindV1::Permit as u16
        || decision.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || receipt.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || receipt.size != EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1
        || receipt.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || receipt.last_complete_transition
            != ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable as u16
        || receipt.acceptance_eligible != 0
        || receipt.release_proof != 0
        || receipt.target_disposition
            != ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16
        || receipt.reason != ExecutionLifecycleReasonV1::None as u16
        || receipt.reserved0 != [0; 2]
        || receipt.reserved1 != [0; 48]
        || receipt.receipt_digest.is_zero()
        || receipt.target_root == 0
        || receipt.target_address_revision == 0
        || receipt.target_address_space_incarnation == 0
        || permit.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || permit.size != EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1
        || permit.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || permit.acceptance_eligible != 0
        || permit.release_proof != 0
        || permit.reserved0 != [0; 2]
        || u32::from(permit.slot_index) != decision.slot_index
        || permit.creator_pid != decision.creator_pid
        || permit.target_pid != decision.target_pid
        || permit.endpoint_pid != decision.endpoint_pid
        || permit.slot_generation != decision.slot_generation
        || permit.binding_generation != decision.binding_generation
        || permit.endpoint_delivery_generation != decision.endpoint_delivery_generation
        || permit.permit_generation == 0
        || permit.creator_delivery_generation == 0
        || permit.offer_digest != decision.offer_digest
        || permit.permit_digest.is_zero()
    {
        return Err(OfferError::InvalidMechanismReceipt);
    }
    Ok(LinuxCompatThreadCloneAdmittedIdentityV1 {
        child_root: receipt.target_root,
        child_address_space_incarnation: receipt.target_address_space_incarnation,
    })
}

/// Validates every byte of one copied ThreadClone invalidation event against
/// the exact bound endpoint descriptor. A ThreadClone slot never rests in a
/// permit phase (the Permit commits synchronously), so only the offer-phase
/// PID-exit and endpoint-reject shapes are accepted. Mutation-zero.
pub(crate) fn parse_thread_clone_invalidation_event_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
    event: &ExecutionLifecycleEndpointEventV1,
) -> Result<LinuxCompatParsedThreadCloneInvalidationV1, LinuxCompatThreadCloneOfferErrorV1> {
    const INVALIDATION_BYTES_V1: usize = EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1 as usize;
    if event.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || event.size != EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1
        || event.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || event.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || event.acceptance_eligible != 0
        || event.release_proof != 0
        || event.reserved0 != [0; 6]
        || event.reserved1 != 0
        || event.reserved2 != [0; 24]
        || event.payload_len != u32::from(EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1)
        || usize::try_from(event.slot_index)
            .ok()
            .is_none_or(|slot| slot >= EXECUTION_LIFECYCLE_MAILBOX_CAPACITY_V1)
        || event.event_sequence == 0
        || event.event_digest.is_zero()
        || event.body[INVALIDATION_BYTES_V1..]
            .iter()
            .any(|byte| *byte != 0)
    {
        return Err(OfferError::InvalidEvent);
    }
    validate_execution_lifecycle_endpoint_descriptor_v1(descriptor)
        .map_err(|_| OfferError::WrongEndpointBinding)?;
    if event.endpoint_pid != descriptor.endpoint_pid
        || event.binding_generation != descriptor.binding_generation
    {
        return Err(OfferError::WrongEndpointBinding);
    }
    let mut bytes = [0u8; INVALIDATION_BYTES_V1];
    bytes.copy_from_slice(&event.body[..INVALIDATION_BYTES_V1]);
    let invalidation = decode_execution_lifecycle_invalidation_v1(&bytes);
    if encode_execution_lifecycle_invalidation_v1(&invalidation) != bytes {
        return Err(OfferError::InvalidEvent);
    }

    let reason_is = |reason: ExecutionLifecycleReasonV1| invalidation.reason == reason as u16;
    let disposition_is = |disposition: ExecutionLifecycleTargetDispositionV1| {
        invalidation.target_disposition == disposition as u16
    };
    let endpoint_audience = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1;
    let known_audience = endpoint_audience | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
    let offer_delivered = invalidation.last_complete_transition
        == ExecutionLifecycleLastTransitionV1::OfferDelivered as u16;
    let offer_phase = offer_delivered
        || invalidation.last_complete_transition
            == ExecutionLifecycleLastTransitionV1::OfferAvailable as u16;
    let pid_exit_shape = (reason_is(ExecutionLifecycleReasonV1::TargetTeardown)
        && disposition_is(ExecutionLifecycleTargetDispositionV1::TargetAbsent))
        || (reason_is(ExecutionLifecycleReasonV1::CreatorLost)
            && disposition_is(ExecutionLifecycleTargetDispositionV1::ClosedPresent)
            && invalidation.audience_mask == endpoint_audience);
    let closed_reject_reason = reason_is(ExecutionLifecycleReasonV1::PolicyRejected)
        || reason_is(ExecutionLifecycleReasonV1::RegistryConflict)
        || reason_is(ExecutionLifecycleReasonV1::MechanismRejected)
        || reason_is(ExecutionLifecycleReasonV1::PayloadInvalid);
    let reject_shape = offer_delivered
        && invalidation.audience_mask == known_audience
        && ((closed_reject_reason
            && disposition_is(ExecutionLifecycleTargetDispositionV1::ClosedPresent))
            || (reason_is(ExecutionLifecycleReasonV1::TargetQuarantined)
                && disposition_is(ExecutionLifecycleTargetDispositionV1::OutcomeUnknown))
            || (reason_is(ExecutionLifecycleReasonV1::TargetAbsent)
                && disposition_is(ExecutionLifecycleTargetDispositionV1::TargetAbsent)));
    if invalidation.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || invalidation.size != EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1
        || invalidation.event_kind != ExecutionLifecycleEventKindV1::Invalidation as u16
        || invalidation.acceptance_eligible != 0
        || invalidation.release_proof != 0
        || invalidation.reserved0 != [0; 64]
        || invalidation.slot_index != event.slot_index
        || invalidation.target_pid != event.target_pid
        || invalidation.creator_pid != event.creator_pid
        || invalidation.endpoint_pid != event.endpoint_pid
        || invalidation.slot_generation != event.slot_generation
        || invalidation.binding_generation != event.binding_generation
        || invalidation.endpoint_delivery_generation != event.endpoint_delivery_generation
        || invalidation.audience_mask & !known_audience != 0
        || invalidation.audience_mask & endpoint_audience == 0
        || !offer_phase
        || (!pid_exit_shape && !reject_shape)
        || !invalidation.permit_digest.is_zero()
        || !is_dynamic_pid_v1(invalidation.target_pid)
        || !is_dynamic_pid_v1(invalidation.creator_pid)
        || !exact_pid_identity_is_valid_v1(invalidation.endpoint_pid)
        || invalidation.target_pid == invalidation.creator_pid
        || invalidation.target_pid == invalidation.endpoint_pid
        || invalidation.creator_pid == invalidation.endpoint_pid
        || invalidation.slot_generation == 0
        || invalidation.binding_generation == 0
        || invalidation.endpoint_delivery_generation == 0
        || invalidation.invalidation_generation == 0
        || invalidation.offer_digest.is_zero()
        || invalidation.invalidation_digest.is_zero()
        || (invalidation.audience_mask & EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1 != 0
            && invalidation.creator_delivery_generation == 0)
    {
        return Err(OfferError::InvalidEvent);
    }
    let outcome = if disposition_is(ExecutionLifecycleTargetDispositionV1::OutcomeUnknown) {
        LinuxCompatThreadCloneInvalidationOutcomeV1::OutcomeUnknown
    } else {
        LinuxCompatThreadCloneInvalidationOutcomeV1::Closed
    };
    Ok(LinuxCompatParsedThreadCloneInvalidationV1 {
        event: *event,
        invalidation,
        outcome,
    })
}

/// Encodes the exact InvalidationAck for one parsed ThreadClone
/// invalidation: the same record the Kernel prebuilt as the expected endpoint
/// ACK (registry identity zero before any permit, reason and disposition
/// copied, digest over the endpoint input profile with no transaction).
pub(crate) fn build_thread_clone_invalidation_ack_v1(
    parsed: &LinuxCompatParsedThreadCloneInvalidationV1,
) -> Result<ExecutionLifecycleEndpointDecisionV1, LinuxCompatThreadCloneOfferErrorV1> {
    let event = parsed.event;
    let invalidation = parsed.invalidation;
    let mut decision = ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: ExecutionLifecycleDecisionKindV1::InvalidationAck as u16,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        endpoint_pid: event.endpoint_pid,
        creator_pid: event.creator_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        registry_generation: 0,
        topology_sequence: 0,
        decision_reason: invalidation.reason,
        target_disposition: invalidation.target_disposition,
        reserved1: 0,
        offer_digest: invalidation.offer_digest,
        endpoint_event_digest: event.event_digest,
        mechanism_plan_or_invalidation_digest: invalidation.invalidation_digest,
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan: empty_mechanism_plan_envelope_v1(),
    };
    decision.decision_digest = execution_lifecycle_endpoint_decision_digest_v1(
        &decision,
        &ExecutionLifecycleDigestContextV1 {
            abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
            record_kind: ExecutionLifecycleDigestRecordKindV1::EndpointDecision as u16,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            slot_index: event.slot_index,
            current_pid: event.endpoint_pid,
            target_pid: event.target_pid,
            creator_pid: event.creator_pid,
            endpoint_pid: event.endpoint_pid,
            resource_id: 0,
            current_root: 0,
            current_address_revision: 0,
            current_address_space_incarnation: 0,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.endpoint_delivery_generation,
            creator_delivery_generation: 0,
            permit_generation: 0,
            transaction_generation: 0,
            resource_authority_generation: 0,
            resource_incarnation: 0,
            outer_digest: event.event_digest,
            secondary_outer_digest: invalidation.invalidation_digest,
            reserved0: [0; 8],
        },
    );
    if validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&decision)
        != Ok(ExecutionLifecycleThreadCloneDecisionV1::InvalidationAck)
    {
        return Err(OfferError::InvalidEvent);
    }
    Ok(decision)
}

const fn empty_mechanism_plan_envelope_v1() -> ExecutionLifecycleMechanismPlanEnvelopeV1 {
    ExecutionLifecycleMechanismPlanEnvelopeV1 {
        version: 0,
        size: 0,
        schema: 0,
        operation: 0,
        payload_len: 0,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 4],
        payload: [0; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1],
        envelope_digest: Digest256::zero(),
        reserved1: [0; 32],
    }
}

fn decision_header_v1(
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
    kind: ExecutionLifecycleDecisionKindV1,
    reason: ExecutionLifecycleReasonV1,
    reserved1: u32,
) -> ExecutionLifecycleEndpointDecisionV1 {
    let event = parsed.event;
    ExecutionLifecycleEndpointDecisionV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_DECISION_SIZE_V1,
        decision_kind: kind as u16,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index: event.slot_index,
        target_pid: event.target_pid,
        endpoint_pid: event.endpoint_pid,
        creator_pid: event.creator_pid,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        registry_generation: 0,
        topology_sequence: 0,
        decision_reason: reason as u16,
        target_disposition: ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
        reserved1,
        offer_digest: parsed.receipt.offer_digest,
        endpoint_event_digest: event.event_digest,
        mechanism_plan_or_invalidation_digest: Digest256::zero(),
        decision_digest: Digest256::zero(),
        reserved2: [0; 48],
        mechanism_plan: empty_mechanism_plan_envelope_v1(),
    }
}

/// Creator input profile of the Kernel-built policy envelope. The parked
/// parent is the creator. There is no creation binding, so the creation
/// registration digest (outer digest) and the creation transaction generation
/// are both zero, exactly as the delivered receipt states.
fn policy_envelope_context_v1(
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
) -> ExecutionLifecycleDigestContextV1 {
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Creator as u16,
        record_kind: ExecutionLifecycleDigestRecordKindV1::PolicyEnvelope as u16,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        slot_index: u32::MAX,
        current_pid: parsed.policy.parent_pid,
        target_pid: parsed.policy.child_pid,
        creator_pid: parsed.policy.parent_pid,
        endpoint_pid: parsed.offer.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: 0,
        binding_generation: parsed.offer.binding_generation,
        endpoint_delivery_generation: 0,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: parsed.receipt.transaction_generation,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest: Digest256::zero(),
        secondary_outer_digest: parsed.offer.endpoint_role_digest,
        reserved0: [0; 8],
    }
}

/// Endpoint input profile for the producer-authored plan and decision.
fn endpoint_input_context_v1(
    parsed: &LinuxCompatParsedThreadCloneOfferV1,
    record_kind: ExecutionLifecycleDigestRecordKindV1,
    outer_digest: Digest256,
    secondary_outer_digest: Digest256,
) -> ExecutionLifecycleDigestContextV1 {
    let event = parsed.event;
    ExecutionLifecycleDigestContextV1 {
        abi_version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        lane: ExecutionLifecycleDigestLaneV1::Endpoint as u16,
        record_kind: record_kind as u16,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        slot_index: event.slot_index,
        current_pid: event.endpoint_pid,
        target_pid: event.target_pid,
        creator_pid: event.creator_pid,
        endpoint_pid: event.endpoint_pid,
        resource_id: 0,
        current_root: 0,
        current_address_revision: 0,
        current_address_space_incarnation: 0,
        slot_generation: event.slot_generation,
        binding_generation: event.binding_generation,
        endpoint_delivery_generation: event.endpoint_delivery_generation,
        creator_delivery_generation: 0,
        permit_generation: 0,
        transaction_generation: parsed.receipt.transaction_generation,
        resource_authority_generation: 0,
        resource_incarnation: 0,
        outer_digest,
        secondary_outer_digest,
        reserved0: [0; 8],
    }
}

fn parse_thread_clone_policy_envelope_v1(
    envelope: &ExecutionLifecyclePolicyEnvelopeV1,
) -> Result<ExecutionLifecycleThreadClonePolicyPayloadV1, LinuxCompatThreadCloneOfferErrorV1> {
    if envelope.version != EXECUTION_LIFECYCLE_ABI_VERSION_V1
        || envelope.size != EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1
        || envelope.schema != EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1
        || envelope.operation != ExecutionLifecycleOperationV1::ThreadClone as u16
        || envelope.payload_len != EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1
        || envelope.acceptance_eligible != 0
        || envelope.release_proof != 0
        || envelope.reserved0 != [0; 4]
        || envelope.payload[POLICY_PAYLOAD_BYTES_V1..]
            .iter()
            .any(|byte| *byte != 0)
        || envelope.envelope_digest.is_zero()
        || envelope.reserved1 != [0; 32]
    {
        return Err(OfferError::InvalidPolicyEnvelope);
    }
    let payload = ExecutionLifecycleThreadClonePolicyPayloadV1::from_le_bytes(
        &envelope.payload[..POLICY_PAYLOAD_BYTES_V1],
    )
    .map_err(|_| OfferError::InvalidPolicyPayload)?;
    validate_thread_clone_policy_payload_v1(&payload)
        .map_err(|_| OfferError::InvalidPolicyPayload)?;
    if !is_dynamic_pid_v1(payload.parent_pid)
        || !is_dynamic_pid_v1(payload.child_pid)
        || payload.to_le_bytes()[..] != envelope.payload[..POLICY_PAYLOAD_BYTES_V1]
    {
        return Err(OfferError::InvalidPolicyPayload);
    }
    Ok(payload)
}

fn decode_thread_clone_offer_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecycleOfferSubmitV1, LinuxCompatThreadCloneOfferErrorV1> {
    if bytes.len() != OFFER_BYTES_V1 {
        return Err(OfferError::InvalidOffer);
    }
    // A Kernel-built clone offer has no creation binding: all 104 bytes zero.
    if bytes[CREATION_BINDING_OFFSET_V1..POLICY_ENVELOPE_OFFSET_V1]
        .iter()
        .any(|byte| *byte != 0)
    {
        return Err(OfferError::InvalidOffer);
    }
    let mut correlation = [0u8; 16];
    correlation.copy_from_slice(&bytes[24..40]);
    let mut reserved0 = [0u8; 6];
    reserved0.copy_from_slice(&bytes[10..16]);
    Ok(ExecutionLifecycleOfferSubmitV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        policy_schema: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        reserved0,
        operation_sequence: get_u64(bytes, 16),
        correlation_nonce: Correlation128::from_bytes(correlation),
        endpoint_pid: get_u32(bytes, 40),
        reserved1: get_u32(bytes, 44),
        binding_generation: get_u64(bytes, 48),
        endpoint_role_digest: get_digest(bytes, 56),
        creation_binding: ExecutionCreationBindingV1::default(),
        policy_envelope: decode_policy_envelope_v1(&bytes[POLICY_ENVELOPE_OFFSET_V1..])?,
    })
}

fn decode_policy_envelope_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecyclePolicyEnvelopeV1, LinuxCompatThreadCloneOfferErrorV1> {
    if bytes.len() != usize::from(EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1) {
        return Err(OfferError::InvalidPolicyEnvelope);
    }
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    payload.copy_from_slice(&bytes[16..448]);
    let mut reserved1 = [0u8; 32];
    reserved1.copy_from_slice(&bytes[480..512]);
    Ok(ExecutionLifecyclePolicyEnvelopeV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        schema: get_u16(bytes, 4),
        operation: get_u16(bytes, 6),
        payload_len: get_u16(bytes, 8),
        acceptance_eligible: bytes[10],
        release_proof: bytes[11],
        reserved0: [bytes[12], bytes[13], bytes[14], bytes[15]],
        payload,
        envelope_digest: get_digest(bytes, 448),
        reserved1,
    })
}

fn decode_mechanism_receipt_v1(
    bytes: &[u8],
) -> Result<ExecutionLifecycleMechanismReceiptV1, LinuxCompatThreadCloneOfferErrorV1> {
    if bytes.len() != RECEIPT_BYTES_V1 {
        return Err(OfferError::InvalidMechanismReceipt);
    }
    let mut reserved0 = [0u8; 6];
    reserved0.copy_from_slice(&bytes[10..16]);
    let mut reserved1 = [0u8; 8];
    reserved1.copy_from_slice(&bytes[184..192]);
    Ok(ExecutionLifecycleMechanismReceiptV1 {
        version: get_u16(bytes, 0),
        size: get_u16(bytes, 2),
        operation: get_u16(bytes, 4),
        observed_closed_phase: get_u16(bytes, 6),
        acceptance_eligible: bytes[8],
        release_proof: bytes[9],
        reserved0,
        slot_index: get_u32(bytes, 16),
        target_pid: get_u32(bytes, 20),
        endpoint_pid: get_u32(bytes, 24),
        creator_pid: get_u32(bytes, 28),
        slot_generation: get_u64(bytes, 32),
        binding_generation: get_u64(bytes, 40),
        endpoint_delivery_generation: get_u64(bytes, 48),
        transaction_generation: get_u64(bytes, 56),
        target_root: get_u64(bytes, 64),
        target_address_revision: get_u64(bytes, 72),
        offer_digest: get_digest(bytes, 80),
        endpoint_binding_digest: get_digest(bytes, 112),
        receipt_digest: get_digest(bytes, 144),
        target_address_space_incarnation: get_u64(bytes, 176),
        reserved1,
    })
}

fn get_u16(input: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([input[offset], input[offset + 1]])
}

fn get_u32(input: &[u8], offset: usize) -> u32 {
    let mut bytes = [0u8; 4];
    bytes.copy_from_slice(&input[offset..offset + 4]);
    u32::from_le_bytes(bytes)
}

fn get_u64(input: &[u8], offset: usize) -> u64 {
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&input[offset..offset + 8]);
    u64::from_le_bytes(bytes)
}

fn get_digest(input: &[u8], offset: usize) -> Digest256 {
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&input[offset..offset + 32]);
    Digest256::from_bytes(bytes)
}

/// Host-test fixture: one exact Kernel-shaped ThreadClone offer event for the
/// given descriptor and policy payload, with the policy envelope digest sealed
/// by the creator input profile. Never compiled into production.
#[cfg(test)]
pub(crate) fn thread_clone_offer_event_for_test_v1(
    descriptor: &ExecutionLifecycleEndpointDescriptorV1,
    policy: ExecutionLifecycleThreadClonePolicyPayloadV1,
    slot_index: u32,
    slot_generation: u64,
    endpoint_delivery_generation: u64,
    event_sequence: u64,
    digest_seed: u8,
) -> ExecutionLifecycleEndpointEventV1 {
    let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
    payload[..POLICY_PAYLOAD_BYTES_V1].copy_from_slice(&policy.to_le_bytes());
    let mut offer = ExecutionLifecycleOfferSubmitV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        policy_schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        operation_sequence: event_sequence,
        correlation_nonce: Correlation128::from_bytes([digest_seed; 16]),
        endpoint_pid: descriptor.endpoint_pid,
        reserved1: 0,
        binding_generation: descriptor.binding_generation,
        endpoint_role_digest: descriptor.endpoint_role_digest,
        creation_binding: ExecutionCreationBindingV1::default(),
        policy_envelope: ExecutionLifecyclePolicyEnvelopeV1 {
            version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
            size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
            schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            payload_len: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 4],
            payload,
            envelope_digest: Digest256::zero(),
            reserved1: [0; 32],
        },
    };
    let receipt = ExecutionLifecycleMechanismReceiptV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        observed_closed_phase: ExecutionLifecycleObservedClosedPhaseV1::ThreadParentCapturedClosed
            as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index,
        target_pid: policy.child_pid,
        endpoint_pid: descriptor.endpoint_pid,
        creator_pid: policy.parent_pid,
        slot_generation,
        binding_generation: descriptor.binding_generation,
        endpoint_delivery_generation,
        transaction_generation: 0,
        target_root: policy.parent_root,
        target_address_revision: policy.parent_address_revision,
        offer_digest: Digest256::from_bytes([digest_seed.wrapping_add(1); 32]),
        endpoint_binding_digest: descriptor.binding_digest,
        receipt_digest: Digest256::from_bytes([digest_seed.wrapping_add(2); 32]),
        target_address_space_incarnation: policy.parent_address_space_incarnation,
        reserved1: [0; 8],
    };
    let mut event = ExecutionLifecycleEndpointEventV1 {
        version: EXECUTION_LIFECYCLE_ABI_VERSION_V1,
        size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
        event_kind: ExecutionLifecycleEventKindV1::Offer as u16,
        operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
        acceptance_eligible: 0,
        release_proof: 0,
        reserved0: [0; 6],
        slot_index,
        target_pid: policy.child_pid,
        endpoint_pid: descriptor.endpoint_pid,
        creator_pid: policy.parent_pid,
        slot_generation,
        binding_generation: descriptor.binding_generation,
        endpoint_delivery_generation,
        event_sequence,
        payload_len: OFFER_EVENT_PAYLOAD_LEN_V1,
        reserved1: 0,
        event_digest: Digest256::from_bytes([digest_seed.wrapping_add(3); 32]),
        reserved2: [0; 24],
        body: [0; 896],
    };
    let unsealed = LinuxCompatParsedThreadCloneOfferV1 {
        event,
        offer,
        receipt,
        policy,
    };
    offer.policy_envelope.envelope_digest = execution_lifecycle_policy_envelope_digest_v1(
        &offer.policy_envelope,
        &policy_envelope_context_v1(&unsealed),
    );
    event.body[..OFFER_BYTES_V1]
        .copy_from_slice(&encode_execution_lifecycle_offer_submit_v1(&offer));
    event.body[OFFER_BYTES_V1..]
        .copy_from_slice(&encode_execution_lifecycle_mechanism_receipt_v1(&receipt));
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clone_plan::{LinuxCloneParentFactsV1, LinuxClonePlanErrorV1, plan_linux_clone_v1};
    use abi::execution_lifecycle::{
        ExecutionLifecycleWireValidationErrorV1, validate_execution_lifecycle_endpoint_decision_v1,
    };
    use abi::execution_lifecycle_clone::{
        EXECUTION_CLONE_PAYLOAD_VERSION_V1, LINUX_CLONE_SYSCALL_NR_V1,
    };
    use abi::proc::PID_INDEX_BITS_V1;
    use abi::protected_endpoint::PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1;

    const ENDPOINT: u32 = (1 << PID_INDEX_BITS_V1) | 700;
    const PARENT: u32 = (3 << PID_INDEX_BITS_V1) | 41;
    const CHILD: u32 = (5 << PID_INDEX_BITS_V1) | 42;
    const GRANDPARENT: u32 = (4 << PID_INDEX_BITS_V1) | 39;
    const PARENT_ROOT: u64 = 0x6b1b_7000;
    const PTHREAD_FLAGS: u64 = 0x3d0f00;

    fn descriptor() -> ExecutionLifecycleEndpointDescriptorV1 {
        ExecutionLifecycleEndpointDescriptorV1 {
            version: 1,
            size: 88,
            acceptance_eligible: 0,
            release_proof: 0,
            reserved0: [0; 2],
            endpoint_pid: ENDPOINT,
            object_kind: PROTECTED_ENDPOINT_OBJECT_KIND_EXECUTION_LIFECYCLE_BINDING_V1,
            reserved1: [0; 2],
            binding_generation: 9,
            endpoint_role_digest: Digest256::from_bytes([0x51; 32]),
            binding_digest: Digest256::from_bytes([0x52; 32]),
        }
    }

    fn policy_payload(raw_flags: u64) -> ExecutionLifecycleThreadClonePolicyPayloadV1 {
        ExecutionLifecycleThreadClonePolicyPayloadV1 {
            version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
            size: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
            syscall_nr: LINUX_CLONE_SYSCALL_NR_V1,
            parent_pid: PARENT,
            child_pid: CHILD,
            raw_flags,
            stack: 0x3687_4a440,
            parent_tid_addr: 0x3687_4ac50,
            child_tid_addr: 0x3687_4ac50,
            tls: 0x3687_4b2c0,
            parent_root: PARENT_ROOT,
            parent_address_space_incarnation: 7,
            parent_address_revision: 3,
            parent_trap_generation: 11,
            ..Default::default()
        }
    }

    struct Fixture {
        offer: ExecutionLifecycleOfferSubmitV1,
        receipt: ExecutionLifecycleMechanismReceiptV1,
        event: ExecutionLifecycleEndpointEventV1,
    }

    impl Fixture {
        fn new(policy: ExecutionLifecycleThreadClonePolicyPayloadV1) -> Self {
            let descriptor = descriptor();
            let mut payload = [0u8; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1];
            payload[..POLICY_PAYLOAD_BYTES_V1].copy_from_slice(&policy.to_le_bytes());
            let offer = ExecutionLifecycleOfferSubmitV1 {
                version: 1,
                size: EXECUTION_LIFECYCLE_OFFER_SUBMIT_SIZE_V1,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                policy_schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: [0; 6],
                operation_sequence: 4,
                correlation_nonce: Correlation128::from_bytes([0x61; 16]),
                endpoint_pid: ENDPOINT,
                reserved1: 0,
                binding_generation: descriptor.binding_generation,
                endpoint_role_digest: descriptor.endpoint_role_digest,
                creation_binding: ExecutionCreationBindingV1::default(),
                policy_envelope: ExecutionLifecyclePolicyEnvelopeV1 {
                    version: 1,
                    size: EXECUTION_LIFECYCLE_ENVELOPE_SIZE_V1,
                    schema: EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1,
                    operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                    payload_len: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
                    acceptance_eligible: 0,
                    release_proof: 0,
                    reserved0: [0; 4],
                    payload,
                    envelope_digest: Digest256::zero(),
                    reserved1: [0; 32],
                },
            };
            let receipt = ExecutionLifecycleMechanismReceiptV1 {
                version: 1,
                size: EXECUTION_LIFECYCLE_MECHANISM_RECEIPT_SIZE_V1,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                observed_closed_phase:
                    ExecutionLifecycleObservedClosedPhaseV1::ThreadParentCapturedClosed as u16,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: [0; 6],
                slot_index: 6,
                target_pid: CHILD,
                endpoint_pid: ENDPOINT,
                creator_pid: PARENT,
                slot_generation: 21,
                binding_generation: descriptor.binding_generation,
                endpoint_delivery_generation: 22,
                transaction_generation: 0,
                target_root: PARENT_ROOT,
                target_address_revision: 3,
                offer_digest: Digest256::from_bytes([0x71; 32]),
                endpoint_binding_digest: descriptor.binding_digest,
                receipt_digest: Digest256::from_bytes([0x72; 32]),
                target_address_space_incarnation: 7,
                reserved1: [0; 8],
            };
            let event = ExecutionLifecycleEndpointEventV1 {
                version: 1,
                size: EXECUTION_LIFECYCLE_ENDPOINT_EVENT_SIZE_V1,
                event_kind: ExecutionLifecycleEventKindV1::Offer as u16,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: [0; 6],
                slot_index: 6,
                target_pid: CHILD,
                endpoint_pid: ENDPOINT,
                creator_pid: PARENT,
                slot_generation: 21,
                binding_generation: descriptor.binding_generation,
                endpoint_delivery_generation: 22,
                event_sequence: 5,
                payload_len: OFFER_EVENT_PAYLOAD_LEN_V1,
                reserved1: 0,
                event_digest: Digest256::from_bytes([0x73; 32]),
                reserved2: [0; 24],
                body: [0; 896],
            };
            let mut fixture = Self {
                offer,
                receipt,
                event,
            };
            fixture.reseal_policy_digest();
            fixture
        }

        fn reseal_policy_digest(&mut self) {
            let parsed = LinuxCompatParsedThreadCloneOfferV1 {
                event: self.event,
                offer: self.offer,
                receipt: self.receipt,
                policy: ExecutionLifecycleThreadClonePolicyPayloadV1::from_le_bytes(
                    &self.offer.policy_envelope.payload[..POLICY_PAYLOAD_BYTES_V1],
                )
                .unwrap(),
            };
            self.offer.policy_envelope.envelope_digest =
                execution_lifecycle_policy_envelope_digest_v1(
                    &self.offer.policy_envelope,
                    &policy_envelope_context_v1(&parsed),
                );
            self.encode_body();
        }

        fn encode_body(&mut self) {
            self.event.body[..OFFER_BYTES_V1]
                .copy_from_slice(&encode_execution_lifecycle_offer_submit_v1(&self.offer));
            self.event.body[OFFER_BYTES_V1..].copy_from_slice(
                &encode_execution_lifecycle_mechanism_receipt_v1(&self.receipt),
            );
        }

        fn parse(&self) -> Result<LinuxCompatParsedThreadCloneOfferV1, OfferError> {
            parse_thread_clone_offer_event_v1(&descriptor(), &self.event)
        }
    }

    fn facts() -> LinuxCloneParentFactsV1 {
        LinuxCloneParentFactsV1 {
            parent_tgid: PARENT,
            parent_group_parent: GRANDPARENT,
        }
    }

    fn permit_for(
        parsed: &LinuxCompatParsedThreadCloneOfferV1,
    ) -> (
        ExecutionCloneMechanismPlanPayloadV1,
        ExecutionLifecycleEndpointDecisionV1,
    ) {
        let policy = plan_linux_clone_v1(parsed.policy_payload(), facts()).expect("planned clone");
        let plan = policy
            .to_mechanism_plan_payload(parsed.plan_correlation(31, 32))
            .expect("valid plan");
        let decision = build_thread_clone_permit_decision_v1(parsed, &plan).expect("permit");
        (plan, decision)
    }

    #[test]
    fn thread_offer_parses_plans_and_encodes_one_exact_permit() {
        let fixture = Fixture::new(policy_payload(PTHREAD_FLAGS));
        let parsed = fixture.parse().expect("exact ThreadClone offer");
        assert_eq!(parsed.child_pid(), CHILD);
        assert_eq!(parsed.parent_pid(), PARENT);
        assert_eq!(parsed.mechanism_generation(), 21);
        let (plan, decision) = permit_for(&parsed);
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::Permit as u16
        );
        assert_eq!(
            decision.operation,
            ExecutionLifecycleOperationV1::ThreadClone as u16
        );
        assert_eq!(decision.reserved1, 0);
        assert_eq!(
            (decision.registry_generation, decision.topology_sequence),
            (31, 32)
        );
        assert_eq!(
            decision.decision_reason,
            ExecutionLifecycleReasonV1::None as u16
        );
        assert_eq!(
            decision.target_disposition,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16
        );
        assert_eq!(decision.offer_digest, fixture.receipt.offer_digest);
        assert_eq!(decision.endpoint_event_digest, fixture.event.event_digest);
        let envelope = decision.mechanism_plan;
        assert_eq!(
            envelope.schema,
            EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1
        );
        assert_ne!(
            envelope.schema,
            EXECUTION_LIFECYCLE_POLICY_SCHEMA_THREAD_CLONE_V1
        );
        assert_eq!(
            envelope.payload_len,
            EXECUTION_CLONE_MECHANISM_PLAN_PAYLOAD_SIZE_V1
        );
        assert_eq!(
            envelope.payload[..PLAN_PAYLOAD_BYTES_V1],
            plan.to_le_bytes()
        );
        assert!(
            envelope.payload[PLAN_PAYLOAD_BYTES_V1..]
                .iter()
                .all(|byte| *byte == 0)
        );
        let decoded = ExecutionCloneMechanismPlanPayloadV1::from_le_bytes(
            &envelope.payload[..PLAN_PAYLOAD_BYTES_V1],
        )
        .unwrap();
        assert_eq!(decoded, plan);
        assert_eq!(
            validate_execution_clone_mechanism_plan_payload_v1(&decoded),
            Ok(())
        );
        assert_eq!(decoded.offer_digest, fixture.receipt.offer_digest);
        assert_eq!(
            decoded.mechanism_receipt_digest,
            fixture.receipt.receipt_digest
        );
        assert_eq!(
            decoded.policy_envelope_digest,
            fixture.offer.policy_envelope.envelope_digest
        );
        assert_eq!(
            decision.mechanism_plan_or_invalidation_digest,
            envelope.envelope_digest
        );
        // Both producer-authored digests recompute exactly from the endpoint
        // input profile.
        assert_eq!(
            execution_lifecycle_mechanism_plan_envelope_digest_v1(
                &envelope,
                &endpoint_input_context_v1(
                    &parsed,
                    ExecutionLifecycleDigestRecordKindV1::MechanismPlanEnvelope,
                    fixture.receipt.offer_digest,
                    fixture.receipt.receipt_digest,
                ),
            ),
            envelope.envelope_digest
        );
        assert_eq!(
            execution_lifecycle_endpoint_decision_digest_v1(
                &decision,
                &endpoint_input_context_v1(
                    &parsed,
                    ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
                    fixture.event.event_digest,
                    envelope.envelope_digest,
                ),
            ),
            decision.decision_digest
        );
        // ThreadClone stays outside every accepted wire record until A4.2-5.
        assert_eq!(
            validate_execution_lifecycle_endpoint_decision_v1(&decision),
            Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedOperation)
        );
    }

    #[test]
    fn rejected_clone_encodes_negative_errno_and_zero_plan() {
        let fixture = Fixture::new(policy_payload(0x1000 | PTHREAD_FLAGS));
        let parsed = fixture.parse().unwrap();
        let LinuxClonePlanErrorV1::Errno(errno) =
            plan_linux_clone_v1(parsed.policy_payload(), facts()).unwrap_err()
        else {
            panic!("unsupported flag must be a Linux verdict");
        };
        let decision = build_thread_clone_reject_decision_v1(
            &parsed,
            LinuxCompatThreadCloneRejectReasonV1::PolicyRejected,
            errno,
        );
        assert_eq!(
            decision.decision_kind,
            ExecutionLifecycleDecisionKindV1::Reject as u16
        );
        assert_eq!(
            decision.operation,
            ExecutionLifecycleOperationV1::ThreadClone as u16
        );
        assert_eq!(decision.reserved1 as i32, -22);
        assert_eq!(
            decision.decision_reason,
            ExecutionLifecycleReasonV1::PolicyRejected as u16
        );
        assert_eq!(
            (decision.registry_generation, decision.topology_sequence),
            (0, 0)
        );
        assert!(decision.mechanism_plan_or_invalidation_digest.is_zero());
        assert_eq!(
            decision.mechanism_plan.payload,
            [0; EXECUTION_LIFECYCLE_PAYLOAD_MAX_V1]
        );
        assert_eq!(decision.mechanism_plan.schema, 0);
        assert_eq!(
            execution_lifecycle_endpoint_decision_digest_v1(
                &decision,
                &endpoint_input_context_v1(
                    &parsed,
                    ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
                    fixture.event.event_digest,
                    Digest256::zero(),
                ),
            ),
            decision.decision_digest
        );
        // The errno is bound by the decision digest.
        let mut altered = decision;
        altered.reserved1 = LinuxCloneErrnoV1::new(abi::errno::EAGAIN)
            .unwrap()
            .decision_word();
        assert_ne!(
            execution_lifecycle_endpoint_decision_digest_v1(
                &altered,
                &endpoint_input_context_v1(
                    &parsed,
                    ExecutionLifecycleDigestRecordKindV1::EndpointDecision,
                    fixture.event.event_digest,
                    Digest256::zero(),
                ),
            ),
            decision.decision_digest
        );
        let conflict = build_thread_clone_reject_decision_v1(
            &parsed,
            LinuxCompatThreadCloneRejectReasonV1::RegistryConflict,
            LinuxCloneErrnoV1::new(abi::errno::EAGAIN).unwrap(),
        );
        assert_eq!(conflict.reserved1 as i32, -11);
        assert_eq!(
            conflict.decision_reason,
            ExecutionLifecycleReasonV1::RegistryConflict as u16
        );
        assert_eq!(
            validate_execution_lifecycle_endpoint_decision_v1(&conflict),
            Err(ExecutionLifecycleWireValidationErrorV1::UnsupportedOperation)
        );
    }

    #[test]
    fn malformed_or_substituted_offer_is_rejected_mutation_zero() {
        type Mutation = fn(&mut Fixture);
        let cases: [(Mutation, OfferError); 22] = [
            (
                |f| f.event.operation = ExecutionLifecycleOperationV1::InitialProcess as u16,
                OfferError::InvalidEvent,
            ),
            (
                |f| f.event.event_kind = ExecutionLifecycleEventKindV1::Invalidation as u16,
                OfferError::InvalidEvent,
            ),
            (|f| f.event.release_proof = 1, OfferError::InvalidEvent),
            (|f| f.event.payload_len = 897, OfferError::InvalidEvent),
            (|f| f.event.reserved2[23] = 1, OfferError::InvalidEvent),
            (
                |f| f.event.event_digest = Digest256::zero(),
                OfferError::InvalidEvent,
            ),
            (|f| f.event.slot_index = 64, OfferError::InvalidEvent),
            (
                |f| f.event.endpoint_pid = (1 << PID_INDEX_BITS_V1) | 701,
                OfferError::WrongEndpointBinding,
            ),
            (
                |f| {
                    f.receipt.endpoint_binding_digest = Digest256::from_bytes([0x53; 32]);
                    f.encode_body();
                },
                OfferError::WrongEndpointBinding,
            ),
            (
                |f| {
                    f.offer.policy_schema = 0x0101;
                    f.encode_body();
                },
                OfferError::InvalidOffer,
            ),
            (
                |f| {
                    f.offer.creation_binding.transaction_generation = 1;
                    f.encode_body();
                },
                OfferError::InvalidOffer,
            ),
            (
                |f| {
                    f.offer.operation_sequence = 0;
                    f.encode_body();
                },
                OfferError::InvalidOffer,
            ),
            (
                |f| {
                    f.offer.policy_envelope.payload[200] = 1;
                    f.reseal_policy_digest();
                },
                OfferError::InvalidPolicyEnvelope,
            ),
            (
                |f| {
                    f.offer.policy_envelope.schema =
                        EXECUTION_LIFECYCLE_MECHANISM_SCHEMA_THREAD_CLONE_V1;
                    f.reseal_policy_digest();
                },
                OfferError::InvalidPolicyEnvelope,
            ),
            (
                |f| {
                    f.offer.policy_envelope.payload[150] = 1;
                    f.reseal_policy_digest();
                },
                OfferError::InvalidPolicyPayload,
            ),
            (
                |f| {
                    // One-bit change of the opaque policy byte breaks its digest.
                    f.offer.policy_envelope.payload[24] ^= 1;
                    f.encode_body();
                },
                OfferError::InvalidPolicyEnvelope,
            ),
            (
                |f| {
                    // The policy names a parent other than the parked creator.
                    f.event.creator_pid = (6 << PID_INDEX_BITS_V1) | 43;
                    f.receipt.creator_pid = f.event.creator_pid;
                    f.encode_body();
                },
                OfferError::InvalidOffer,
            ),
            (
                |f| {
                    f.receipt.observed_closed_phase =
                        ExecutionLifecycleObservedClosedPhaseV1::PreparedClosed as u16;
                    f.encode_body();
                },
                OfferError::InvalidMechanismReceipt,
            ),
            (
                |f| {
                    f.receipt.target_root = PARENT_ROOT + 0x1000;
                    f.encode_body();
                },
                OfferError::InvalidMechanismReceipt,
            ),
            (
                |f| {
                    // A clone has no creation transaction.
                    f.receipt.transaction_generation = 1;
                    f.encode_body();
                },
                OfferError::InvalidMechanismReceipt,
            ),
            (
                |f| {
                    f.receipt.slot_generation += 1;
                    f.encode_body();
                },
                OfferError::InvalidMechanismReceipt,
            ),
            (
                |f| {
                    f.offer.policy_envelope.envelope_digest = Digest256::zero();
                    f.encode_body();
                },
                OfferError::InvalidPolicyEnvelope,
            ),
        ];
        for (index, (mutate, expected)) in cases.into_iter().enumerate() {
            let mut fixture = Fixture::new(policy_payload(PTHREAD_FLAGS));
            mutate(&mut fixture);
            assert_eq!(fixture.parse(), Err(expected), "case {index}");
        }
        // A body byte that the decoded records do not cover is never accepted.
        let mut trailing = Fixture::new(policy_payload(PTHREAD_FLAGS));
        trailing.event.body[OFFER_BYTES_V1 + 190] = 1;
        assert_eq!(trailing.parse(), Err(OfferError::InvalidMechanismReceipt));
        let mut descriptor_drift = descriptor();
        descriptor_drift.endpoint_role_digest = Digest256::from_bytes([0x54; 32]);
        assert_eq!(
            parse_thread_clone_offer_event_v1(
                &descriptor_drift,
                &Fixture::new(policy_payload(PTHREAD_FLAGS)).event
            ),
            Err(OfferError::WrongEndpointBinding)
        );
    }

    #[test]
    fn permit_rejects_a_plan_bound_to_another_offer_or_invalid_shape() {
        let fixture = Fixture::new(policy_payload(PTHREAD_FLAGS));
        let parsed = fixture.parse().unwrap();
        let (plan, _) = permit_for(&parsed);
        type PlanMutation = fn(&mut ExecutionCloneMechanismPlanPayloadV1);
        let cases: [PlanMutation; 7] = [
            |p| p.offer_digest = Digest256::from_bytes([0x7e; 32]),
            |p| p.mechanism_receipt_digest = Digest256::from_bytes([0x7e; 32]),
            |p| p.policy_envelope_digest = Digest256::from_bytes([0x7e; 32]),
            |p| p.endpoint_binding_generation += 1,
            |p| p.parent_pid = GRANDPARENT,
            |p| p.reserved0[0] = 1,
            |p| p.registry_generation = 0,
        ];
        for mutate in cases {
            let mut wrong = plan;
            mutate(&mut wrong);
            assert_eq!(
                build_thread_clone_permit_decision_v1(&parsed, &wrong),
                Err(OfferError::InvalidMechanismPlan)
            );
        }
    }

    fn admitted_receipt_for(
        decision: &ExecutionLifecycleEndpointDecisionV1,
    ) -> ExecutionLifecycleAdmittedReceiptV1 {
        ExecutionLifecycleAdmittedReceiptV1 {
            version: 1,
            size: EXECUTION_LIFECYCLE_ADMITTED_RECEIPT_SIZE_V1,
            operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
            last_complete_transition: ExecutionLifecycleLastTransitionV1::AdmittedReceiptAvailable
                as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: ExecutionLifecycleTargetDispositionV1::AdmittedPresent as u16,
            reason: ExecutionLifecycleReasonV1::None as u16,
            reserved0: [0; 2],
            permit: abi::execution_lifecycle::ExecutionLifecyclePermitSelectorV1 {
                version: 1,
                size: EXECUTION_LIFECYCLE_PERMIT_SELECTOR_SIZE_V1,
                operation: ExecutionLifecycleOperationV1::ThreadClone as u16,
                slot_index: decision.slot_index as u16,
                creator_pid: decision.creator_pid,
                target_pid: decision.target_pid,
                endpoint_pid: decision.endpoint_pid,
                acceptance_eligible: 0,
                release_proof: 0,
                reserved0: [0; 2],
                slot_generation: decision.slot_generation,
                binding_generation: decision.binding_generation,
                endpoint_delivery_generation: decision.endpoint_delivery_generation,
                permit_generation: 1,
                creator_delivery_generation: 2,
                offer_digest: decision.offer_digest,
                permit_digest: Digest256::from_bytes([0x81; 32]),
            },
            target_root: PARENT_ROOT,
            target_address_revision: 3,
            admitted_mirror_generation: 1,
            receipt_digest: Digest256::from_bytes([0x82; 32]),
            target_address_space_incarnation: 7,
            reserved1: [0; 48],
        }
    }

    #[test]
    fn admitted_receipt_binds_only_the_exact_permit_identity() {
        let fixture = Fixture::new(policy_payload(PTHREAD_FLAGS));
        let parsed = fixture.parse().unwrap();
        let (_, decision) = permit_for(&parsed);
        let receipt = admitted_receipt_for(&decision);
        assert_eq!(
            validate_thread_clone_admitted_receipt_v1(&decision, &receipt),
            Ok(LinuxCompatThreadCloneAdmittedIdentityV1 {
                child_root: PARENT_ROOT,
                child_address_space_incarnation: 7,
            })
        );
        type ReceiptMutation = fn(&mut ExecutionLifecycleAdmittedReceiptV1);
        let cases: [ReceiptMutation; 18] = [
            |r| r.operation = ExecutionLifecycleOperationV1::InitialProcess as u16,
            |r| {
                r.last_complete_transition =
                    ExecutionLifecycleLastTransitionV1::AdmittedReceiptDelivered as u16
            },
            |r| r.target_disposition = ExecutionLifecycleTargetDispositionV1::ClosedPresent as u16,
            |r| r.reason = ExecutionLifecycleReasonV1::PolicyRejected as u16,
            |r| r.release_proof = 1,
            |r| r.reserved1[47] = 1,
            |r| r.receipt_digest = Digest256::zero(),
            |r| r.target_root = 0,
            |r| r.target_address_space_incarnation = 0,
            |r| r.permit.operation = ExecutionLifecycleOperationV1::InitialProcess as u16,
            |r| r.permit.slot_index += 1,
            |r| r.permit.creator_pid = GRANDPARENT,
            |r| r.permit.target_pid = GRANDPARENT,
            |r| r.permit.slot_generation += 1,
            |r| r.permit.endpoint_delivery_generation += 1,
            |r| r.permit.offer_digest = Digest256::from_bytes([0x7e; 32]),
            |r| r.permit.permit_digest = Digest256::zero(),
            |r| r.permit.permit_generation = 0,
        ];
        for (index, mutate) in cases.into_iter().enumerate() {
            let mut wrong = receipt;
            mutate(&mut wrong);
            assert_eq!(
                validate_thread_clone_admitted_receipt_v1(&decision, &wrong),
                Err(OfferError::InvalidMechanismReceipt),
                "case {index}"
            );
        }
        // A receipt never answers a Reject.
        let reject = build_thread_clone_reject_decision_v1(
            &parsed,
            LinuxCompatThreadCloneRejectReasonV1::MechanismRejected,
            LinuxCloneErrnoV1::new(abi::errno::ENOMEM).unwrap(),
        );
        assert_eq!(
            validate_thread_clone_admitted_receipt_v1(&reject, &admitted_receipt_for(&reject)),
            Err(OfferError::InvalidMechanismReceipt)
        );
        assert_eq!(
            reject.decision_reason,
            ExecutionLifecycleReasonV1::MechanismRejected as u16
        );
        assert_eq!(reject.reserved1 as i32, -12);
    }

    fn invalidation_event(
        fixture: &Fixture,
        last: ExecutionLifecycleLastTransitionV1,
        reason: ExecutionLifecycleReasonV1,
        disposition: ExecutionLifecycleTargetDispositionV1,
        audience_mask: u16,
    ) -> (
        ExecutionLifecycleEndpointEventV1,
        ExecutionLifecycleInvalidationV1,
    ) {
        let event = fixture.event;
        let invalidation = ExecutionLifecycleInvalidationV1 {
            version: 1,
            size: EXECUTION_LIFECYCLE_INVALIDATION_SIZE_V1,
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            last_complete_transition: last as u16,
            acceptance_eligible: 0,
            release_proof: 0,
            target_disposition: disposition as u16,
            reason: reason as u16,
            audience_mask,
            slot_index: event.slot_index,
            target_pid: event.target_pid,
            creator_pid: event.creator_pid,
            endpoint_pid: event.endpoint_pid,
            slot_generation: event.slot_generation,
            binding_generation: event.binding_generation,
            endpoint_delivery_generation: event.endpoint_delivery_generation + 1,
            creator_delivery_generation: 3,
            invalidation_generation: 1,
            target_root: PARENT_ROOT,
            target_address_revision: 3,
            offer_digest: fixture.receipt.offer_digest,
            permit_digest: Digest256::zero(),
            invalidation_digest: Digest256::from_bytes([0x91; 32]),
            target_address_space_incarnation: 7,
            reserved0: [0; 64],
        };
        (seal_invalidation(event, invalidation), invalidation)
    }

    fn seal_invalidation(
        offer_event: ExecutionLifecycleEndpointEventV1,
        invalidation: ExecutionLifecycleInvalidationV1,
    ) -> ExecutionLifecycleEndpointEventV1 {
        let mut body = [0u8; 896];
        body[..256].copy_from_slice(&encode_execution_lifecycle_invalidation_v1(&invalidation));
        ExecutionLifecycleEndpointEventV1 {
            event_kind: ExecutionLifecycleEventKindV1::Invalidation as u16,
            endpoint_delivery_generation: invalidation.endpoint_delivery_generation,
            event_sequence: offer_event.event_sequence + 1,
            payload_len: 256,
            event_digest: Digest256::from_bytes([0x92; 32]),
            body,
            ..offer_event
        }
    }

    #[test]
    fn thread_clone_invalidation_parses_offer_phase_shapes_and_acks_exactly() {
        let fixture = Fixture::new(policy_payload(PTHREAD_FLAGS));
        let both = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_ENDPOINT_V1
            | EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1;
        for (last, reason, disposition, audience, outcome) in [
            (
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::RegistryConflict,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
                both,
                LinuxCompatThreadCloneInvalidationOutcomeV1::Closed,
            ),
            (
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::TargetAbsent,
                ExecutionLifecycleTargetDispositionV1::TargetAbsent,
                both,
                LinuxCompatThreadCloneInvalidationOutcomeV1::Closed,
            ),
            (
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::TargetQuarantined,
                ExecutionLifecycleTargetDispositionV1::OutcomeUnknown,
                both,
                LinuxCompatThreadCloneInvalidationOutcomeV1::OutcomeUnknown,
            ),
            (
                ExecutionLifecycleLastTransitionV1::OfferAvailable,
                ExecutionLifecycleReasonV1::TargetTeardown,
                ExecutionLifecycleTargetDispositionV1::TargetAbsent,
                both,
                LinuxCompatThreadCloneInvalidationOutcomeV1::Closed,
            ),
        ] {
            let (event, invalidation) =
                invalidation_event(&fixture, last, reason, disposition, audience);
            let parsed = parse_thread_clone_invalidation_event_v1(&descriptor(), &event)
                .expect("exact ThreadClone invalidation");
            assert_eq!(parsed.outcome(), outcome);
            assert_eq!(*parsed.invalidation(), invalidation);
            assert_eq!(parsed.child_pid(), CHILD);
            let ack = build_thread_clone_invalidation_ack_v1(&parsed).expect("exact ACK");
            assert_eq!(
                validate_execution_lifecycle_thread_clone_endpoint_decision_v1(&ack),
                Ok(ExecutionLifecycleThreadCloneDecisionV1::InvalidationAck)
            );
            assert_eq!(
                (
                    ack.registry_generation,
                    ack.topology_sequence,
                    ack.reserved1
                ),
                (0, 0, 0)
            );
            assert_eq!(ack.decision_reason, reason as u16);
            assert_eq!(ack.target_disposition, disposition as u16);
            assert_eq!(ack.offer_digest, fixture.receipt.offer_digest);
            assert_eq!(ack.endpoint_event_digest, event.event_digest);
            assert_eq!(
                ack.mechanism_plan_or_invalidation_digest,
                invalidation.invalidation_digest
            );
            assert_eq!(ack.mechanism_plan, empty_mechanism_plan_envelope_v1());
        }

        type InvalidationMutation = fn(&mut ExecutionLifecycleInvalidationV1);
        let cases: [InvalidationMutation; 12] = [
            |i| {
                i.last_complete_transition =
                    ExecutionLifecycleLastTransitionV1::PermitDelivered as u16
            },
            |i| i.permit_digest = Digest256::from_bytes([0x93; 32]),
            |i| i.audience_mask |= 0x80,
            |i| i.audience_mask = EXECUTION_LIFECYCLE_INVALIDATION_AUDIENCE_CREATOR_V1,
            |i| {
                // A creator-lost invalidation names the endpoint alone.
                i.reason = ExecutionLifecycleReasonV1::CreatorLost as u16;
            },
            |i| {
                // An endpoint reject is published only after OfferDelivered.
                i.last_complete_transition =
                    ExecutionLifecycleLastTransitionV1::OfferAvailable as u16;
            },
            |i| i.target_disposition = ExecutionLifecycleTargetDispositionV1::OutcomeUnknown as u16,
            |i| i.slot_generation += 1,
            |i| i.invalidation_digest = Digest256::zero(),
            |i| i.invalidation_generation = 0,
            |i| i.creator_delivery_generation = 0,
            |i| i.reserved0[63] = 1,
        ];
        for (index, mutate) in cases.into_iter().enumerate() {
            let (event, mut invalidation) = invalidation_event(
                &fixture,
                ExecutionLifecycleLastTransitionV1::OfferDelivered,
                ExecutionLifecycleReasonV1::PolicyRejected,
                ExecutionLifecycleTargetDispositionV1::ClosedPresent,
                both,
            );
            mutate(&mut invalidation);
            let wrong = seal_invalidation(event, invalidation);
            assert_eq!(
                parse_thread_clone_invalidation_event_v1(&descriptor(), &wrong),
                Err(OfferError::InvalidEvent),
                "case {index}"
            );
        }
        let (event, _) = invalidation_event(
            &fixture,
            ExecutionLifecycleLastTransitionV1::OfferDelivered,
            ExecutionLifecycleReasonV1::PolicyRejected,
            ExecutionLifecycleTargetDispositionV1::ClosedPresent,
            both,
        );
        let mut trailing = event;
        trailing.body[256] = 1;
        assert_eq!(
            parse_thread_clone_invalidation_event_v1(&descriptor(), &trailing),
            Err(OfferError::InvalidEvent)
        );
        let mut initial = event;
        initial.operation = ExecutionLifecycleOperationV1::InitialProcess as u16;
        assert_eq!(
            parse_thread_clone_invalidation_event_v1(&descriptor(), &initial),
            Err(OfferError::InvalidEvent)
        );
        let mut descriptor_drift = descriptor();
        descriptor_drift.binding_generation += 1;
        assert_eq!(
            parse_thread_clone_invalidation_event_v1(&descriptor_drift, &event),
            Err(OfferError::WrongEndpointBinding)
        );
    }
}
